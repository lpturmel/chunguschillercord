//! One durable upstream completion attempt per authenticated daily session.
use super::*;
use axum::http::StatusCode;
use serde::Serialize;

pub(super) const VERIFICATION: &str = "upstream response accepted; unverified browser score";
pub(super) const MAX_RESPONSE: usize = 65536;

#[derive(Deserialize, Serialize)]
pub(super) struct Submission {
    pub date: String,
    #[serde(rename = "playerId")]
    pub player_id: String,
    pub score: Option<i64>,
    pub record: bool,
    #[serde(skip)]
    pub request_hash: String,
}
impl Submission {
    pub fn parse(body: &[u8]) -> Result<Self> {
        let value: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
        let mut normalized = value.clone();
        // Preserve the exact upstream payload/hash while allowing an unknown score shape
        // to remain absent locally; an accepted response alone still cannot create a result.
        if normalized
            .get("score")
            .is_some_and(|score| !score.is_null() && !score.is_i64())
        {
            if normalized["score"].is_number() {
                return Err(invalid());
            }
            normalized["score"] = Value::Null;
        }
        let mut submission: Self = serde_json::from_value(normalized).map_err(|_| invalid())?;
        if submission
            .score
            .is_some_and(|score| !(0..=700).contains(&score))
            || submission.player_id.is_empty()
            || submission.player_id.len() > 128
            || !submission
                .player_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(invalid());
        }
        use sha2::{Digest, Sha256};
        submission.request_hash = hex::encode(Sha256::digest(serde_json::to_vec(&value).unwrap()));
        Ok(submission)
    }
    fn hash(&self) -> String {
        if !self.request_hash.is_empty() {
            return self.request_hash.clone();
        }
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(serde_json::to_vec(self).unwrap()))
    }
}
pub(super) enum Reservation {
    Send {
        session: String,
        hash: String,
    },
    Replay {
        status: StatusCode,
        content_type: String,
        body: String,
    },
    Pending,
}
pub(super) fn accepted_stats(status: StatusCode, content_type: &str, bytes: &[u8]) -> bool {
    if !status.is_success()
        || content_type.split(';').next().map(str::trim) != Some("application/json")
    {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let Some(sample) = value["sample"].as_u64() else {
        return false;
    };
    let Some(percentile) = value["betterThan"].as_f64() else {
        return false;
    };
    let Some(distribution) = value["dist"].as_array() else {
        return false;
    };
    if !percentile.is_finite()
        || !(0.0..=100.0).contains(&percentile)
        || distribution.len() != 20
        || value.get("error").is_some()
    {
        return false;
    }
    distribution
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(value.as_u64()?))
        == Some(sample)
}
impl KrillionService {
    pub(super) async fn reserve_completion(
        &self,
        capability: &str,
        input: &Submission,
        now: i64,
    ) -> Result<Reservation> {
        let id = self.verify_link(capability, now)?;
        if !input.record {
            return Err(invalid());
        }
        let hash = input.hash();
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut rows = c
            .query(
                "SELECT puzzle_key,closes_at FROM krillion_sessions WHERE id=?",
                (id.as_str(),),
            )
            .await?;
        let row = rows.next().await?.ok_or_else(invalid)?;
        if row.get::<String>(0)? != input.date || row.get::<i64>(1)? <= now {
            return Err(invalid());
        }
        drop(rows);
        let mut rows = c.query("SELECT request_hash,state,response_status,response_content_type,response_body FROM krillion_completion_attempts WHERE session_id=?", (id.as_str(),)).await?;
        if let Some(row) = rows.next().await? {
            if row.get::<String>(0)? != hash {
                return Err(invalid());
            }
            let state = row.get::<String>(1)?;
            if state == "accepted" {
                return Ok(Reservation::Replay {
                    status: StatusCode::from_u16(row.get::<i64>(2)? as u16)
                        .map_err(|_| invalid())?,
                    content_type: row.get::<String>(3)?,
                    body: row.get::<String>(4)?,
                });
            }
            if state != "rejected" {
                return Ok(Reservation::Pending);
            }
        }
        drop(rows);
        c.execute("INSERT INTO krillion_completion_attempts(session_id,request_hash,score,state,requested_at) VALUES(?,?,?,'sending',?) ON CONFLICT(session_id) DO UPDATE SET state='sending',requested_at=excluded.requested_at,observed_at=NULL,response_status=NULL,response_content_type=NULL,response_body=NULL", (id.as_str(),hash.as_str(),input.score,now)).await?;
        self.database.push().await?; // Intent must be durable before an upstream call.
        Ok(Reservation::Send { session: id, hash })
    }
    pub(super) async fn finish_completion(
        &self,
        session: &str,
        hash: &str,
        status: Option<StatusCode>,
        content_type: &str,
        body: &[u8],
        now: i64,
    ) -> Result<bool> {
        let accepted = status.is_some_and(|status| accepted_stats(status, content_type, body));
        let state = if accepted {
            "accepted"
        } else if status.is_some_and(|status| status.is_client_error()) {
            "rejected"
        } else {
            "uncertain"
        };
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute("BEGIN IMMEDIATE", ()).await?;
        let result = async {
            let mut rows = c.query("SELECT a.score,a.state,s.closes_at FROM krillion_completion_attempts a JOIN krillion_sessions s ON s.id=a.session_id WHERE a.session_id=? AND a.request_hash=?", (session,hash)).await?;
            let row = rows.next().await?.ok_or_else(invalid)?;
            let score = row.get::<Option<i64>>(0)?;
            if row.get::<String>(1)? != "sending" { return Ok(false) }
            let accepted = accepted && row.get::<i64>(2)? > now;
            let state = if state == "accepted" && !accepted { "uncertain" } else { state };
            drop(rows);
            c.execute("UPDATE krillion_completion_attempts SET state=?,observed_at=?,response_status=?,response_content_type=?,response_body=? WHERE session_id=?", (state,now,status.map(|s|s.as_u16() as i64),if accepted { Some(content_type) } else { None },if accepted { std::str::from_utf8(body).ok() } else { None },session)).await?;
            if accepted && let Some(score) = score { record_accepted(&c,session,score,VERIFICATION,now).await? }
            Ok(accepted)
        }.await;
        match result {
            Ok(accepted) => {
                c.execute("COMMIT", ()).await?;
                self.database.push().await?;
                Ok(accepted)
            }
            Err(error) => {
                c.execute("ROLLBACK", ()).await?;
                Err(error)
            }
        }
    }
    pub(super) async fn completion_status(
        &self,
        capability: &str,
        date: &str,
        score: Option<i64>,
        now: i64,
    ) -> Result<Value> {
        let id = self.verify_link(capability, now)?;
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut rows = c.query("SELECT s.puzzle_key,r.score,a.state,a.score FROM krillion_sessions s LEFT JOIN krillion_results r ON r.session_id=s.id LEFT JOIN krillion_completion_attempts a ON a.session_id=s.id WHERE s.id=?", (id,)).await?;
        let row = rows.next().await?.ok_or_else(invalid)?;
        if row.get::<String>(0)? != date {
            return Err(invalid());
        }
        let saved = row.get::<Option<i64>>(1)?;
        let state = row.get::<Option<String>>(2)?;
        let submitted = row.get::<Option<i64>>(3)?;
        if score.is_some_and(|expected| {
            saved.is_some_and(|s| s != expected) || submitted.is_some_and(|s| s != expected)
        }) {
            return Err(invalid());
        }
        Ok(
            json!({"saved":saved.is_some(),"score":saved,"pending":saved.is_none() && matches!(state.as_deref(),Some("sending"|"uncertain"|"accepted")),"state":state,"fallback_available": saved.is_none() && state.as_deref()==Some("accepted") && submitted.is_none() && ai::enabled()}),
        )
    }
    pub(super) async fn recover_completions(&self) -> Result<()> {
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        // Never resend after interruption: the upstream has no known idempotency/receipt lookup.
        c.execute(
            "UPDATE krillion_completion_attempts SET state='uncertain' WHERE state='sending'",
            (),
        )
        .await?;
        c.execute(
            "UPDATE krillion_ai_attempts SET state='uncertain' WHERE state='sending'",
            (),
        )
        .await?;
        self.database.push().await?;
        Ok(())
    }
}
pub(super) async fn record_accepted(
    c: &turso::Connection,
    id: &str,
    score: i64,
    verification: &str,
    now: i64,
) -> Result<()> {
    let mut rows = c
        .query(
            "SELECT score FROM krillion_results WHERE session_id=?",
            (id,),
        )
        .await?;
    if let Some(row) = rows.next().await? {
        if row.get::<i64>(0)? != score {
            return Err(invalid());
        }
        return Ok(());
    }
    drop(rows);
    game::mark_playing(c, id, now).await?;
    c.execute(
        "INSERT INTO krillion_results VALUES(?,?,?,?)",
        (id, score, verification, now),
    )
    .await?;
    c.execute(
        "UPDATE krillion_games SET final_score=?,version=version+1 WHERE session_id=?",
        (score, id),
    )
    .await?;
    game::queue_game(c, id, now).await
}

#[cfg(test)]
mod submission_tests {
    use super::*;
    #[test]
    fn changed_score_shape_stays_absent_with_distinct_full_payload_replay_hash() {
        let a = Submission::parse(
            br#"{"date":"2026-10-08","playerId":"guest","score":{"total":70},"record":true}"#,
        )
        .unwrap();
        let b = Submission::parse(
            br#"{"date":"2026-10-08","playerId":"guest","score":{"total":80},"record":true}"#,
        )
        .unwrap();
        assert!(a.score.is_none());
        assert_ne!(a.hash(), b.hash());
        assert!(
            Submission::parse(
                br#"{"date":"2026-10-08","playerId":"guest","score":701,"record":true}"#
            )
            .is_err()
        );
        assert!(
            Submission::parse(
                br#"{"date":"2026-10-08","playerId":"guest","score":1.5,"record":true}"#
            )
            .is_err()
        );
    }
}
