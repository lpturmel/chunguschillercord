use super::*;
use serde::Serialize;

#[derive(Clone)]
pub(super) struct Channels {
    pub announcement: String,
    pub daily: String,
    pub weekly: String,
}
impl Channels {
    pub(super) async fn validate_guild(
        &self,
        client: &reqwest::Client,
        token: &str,
        guild: &str,
    ) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for channel in [&self.announcement, &self.daily, &self.weekly] {
            if !seen.insert(channel) {
                continue;
            }
            let mut response = client
                .get(format!("https://discord.com/api/v10/channels/{channel}"))
                .header("Authorization", format!("Bot {token}"))
                .send()
                .await
                .map_err(|_| invalid())?;
            if !response.status().is_success()
                || response.content_length().is_some_and(|n| n > 32768)
            {
                return Err(Error::Config(
                    "Cannot verify Krillion configured channels in Discord guild".into(),
                ));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
                if bytes.len() + chunk.len() > 32768 {
                    return Err(invalid());
                }
                bytes.extend_from_slice(&chunk)
            }
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if !same_guild(&value, channel, guild) {
                return Err(Error::Config(
                    "Krillion channel does not belong to configured Discord guild".into(),
                ));
            }
        }
        Ok(())
    }
    pub(super) fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }
    fn from_lookup(mut value: impl FnMut(&str) -> Option<String>) -> Result<Self> {
        let shared = value("KRILLION_CHANNEL_ID").ok_or_else(|| {
            Error::Config("Set KRILLION_CHANNEL_ID for all public Krillion messages; DISCORD_CHANNEL_ID is reserved for regular bot updates".into())
        })?;
        let channel = shared
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && shared.is_ascii() && shared.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| {
                Error::Config(
                    "KRILLION_CHANNEL_ID must be a positive numeric Discord channel ID".into(),
                )
            })?;
        if value("DISCORD_CHANNEL_ID").and_then(|v| v.parse::<u64>().ok()) == Some(channel) {
            return Err(Error::Config("KRILLION_CHANNEL_ID must differ from DISCORD_CHANNEL_ID; Krillion requires a separate channel".into()));
        }
        let shared = channel.to_string();
        Ok(Self {
            announcement: shared.clone(),
            daily: shared.clone(),
            weekly: shared,
        })
    }
}
fn same_guild(value: &Value, channel: &str, guild: &str) -> bool {
    value["id"].as_str() == Some(channel)
        && value["guild_id"].as_str() == Some(guild)
        && value["type"]
            .as_u64()
            .is_some_and(|t| matches!(t, 0 | 5 | 10 | 11 | 12))
}
pub(super) fn signing_from_bot_token(token: &str) -> SigningKey {
    use sha2::{Digest, Sha256};
    let seed: [u8; 32] =
        Sha256::digest(format!("chunguschillercord/krillion-links/v1\0{token}").as_bytes()).into();
    SigningKey::from_bytes(&seed)
}
pub(crate) struct PlayReply {
    pub(crate) content: String,
    pub(crate) ticket: Option<(String, String)>,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Round {
    pub tier: Option<String>,
    pub score: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    pub date: String,
    pub rounds: Vec<Round>,
}
fn tier(t: Option<&str>) -> Option<(i64, &'static str)> {
    match t {
        None | Some("miss") => Some((0, "⬛")),
        Some("plankton") => Some((10, "🫧")),
        Some("tooclever") => Some((15, "🤡")),
        Some("schooler") => Some((30, "🐟")),
        Some("rare") => Some((60, "🦑")),
        Some("deepcut") => Some((85, "🏮")),
        Some("krillion") => Some((100, "🌟")),
        _ => None,
    }
}
fn wait_text(closes: i64, now: i64) -> String {
    let seconds = (closes - now).max(0);
    format!(
        "Wait {}h {}m {}s until the next play (Krillion resets <t:{closes}:R>).",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}
fn payload(id: &str, user: &str, rounds: &[Round], final_score: Option<i64>) -> Value {
    let symbols = rounds
        .iter()
        .filter_map(|r| tier(r.tier.as_deref()).map(|(_, emoji)| emoji))
        .collect::<Vec<_>>()
        .join("");
    let content = match final_score {
        Some(score) => format!("<@{user}> completed Krillion: **{score}/700** points.\n{symbols}"),
        None => format!(
            "<@{user}> is playing Krillion.\n{symbols} {} of 7 rounds answered.",
            rounds.len()
        ),
    };
    json!({"content":content,"allowed_mentions":{"parse":[],"users":[user]},"nonce":nonce(&format!("game:{id}")),"enforce_nonce":true})
}
pub(super) async fn queue_game(c: &turso::Connection, id: &str, now: i64) -> Result<()> {
    let mut rows=c.query("SELECT s.user_id,s.channel_id,g.rounds_json,g.final_score,g.version,g.last_sent_at FROM krillion_sessions s JOIN krillion_games g ON g.session_id=s.id WHERE s.id=?",(id,)).await?;
    let r = rows.next().await?.ok_or_else(invalid)?;
    let rounds: Vec<Round> = serde_json::from_str(&r.get::<String>(2)?).map_err(|_| invalid())?;
    let data = payload(id, &r.get::<String>(0)?, &rounds, r.get::<Option<i64>>(3)?);
    let channel = r.get::<String>(1)?;
    let version = r.get::<i64>(4)?;
    let ready = (r.get::<i64>(5)? + 5).max(now);
    drop(rows);
    c.execute("INSERT INTO krillion_outbox(id,channel_id,payload,kind,session_id,version,next_attempt) VALUES(?,?,?,'game',?,?,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,version=excluded.version,next_attempt=MAX(krillion_outbox.next_attempt,excluded.next_attempt),status=CASE WHEN krillion_outbox.status='sent' THEN 'pending' ELSE krillion_outbox.status END",(format!("game:{id}"),channel,data.to_string(),id,version,ready)).await?;
    Ok(())
}
pub(super) async fn mark_playing(c: &turso::Connection, id: &str, now: i64) -> Result<()> {
    c.execute(
        "UPDATE krillion_sessions SET play_status='delivered',lease_until=0 WHERE id=?",
        (id,),
    )
    .await?;
    c.execute(
        "INSERT OR IGNORE INTO krillion_games(session_id) VALUES(?)",
        (id,),
    )
    .await?;
    queue_game(c, id, now).await
}
pub(super) async fn recover_legacy(c: &turso::Connection, now: i64) -> Result<()> {
    let mut rows=c.query("SELECT g.session_id FROM krillion_games g JOIN krillion_outbox o ON o.id='result:'||g.session_id WHERE o.status='pending' AND o.superseded=1 AND NOT EXISTS(SELECT 1 FROM krillion_outbox n WHERE n.id='game:'||g.session_id)",()).await?;
    let mut ids = vec![];
    while let Some(row) = rows.next().await? {
        ids.push(row.get::<String>(0)?)
    }
    drop(rows);
    for id in ids {
        c.execute("UPDATE krillion_games SET version=MAX(version,1) WHERE session_id=? AND final_score IS NOT NULL",(id.as_str(),)).await?;
        queue_game(c, &id, now).await?;
    }
    Ok(())
}
impl KrillionService {
    pub(crate) async fn begin_play(
        &self,
        user: &str,
        guild: &str,
        channel: &str,
    ) -> Result<PlayReply> {
        let puzzle = self.current_puzzle().await?;
        self.prepare_play(user, guild, channel, &puzzle, Utc::now().timestamp())
            .await
    }
    pub(super) async fn prepare_play(
        &self,
        user: &str,
        guild: &str,
        channel: &str,
        puzzle: &Puzzle,
        now: i64,
    ) -> Result<PlayReply> {
        let url = self.issue(user, guild, channel, puzzle, now).await?;
        let id = url
            .split('#')
            .nth(1)
            .ok_or_else(invalid)?
            .split('.')
            .next()
            .unwrap()
            .to_string();
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut rows = c
            .query(
                "SELECT play_status,lease_until FROM krillion_sessions WHERE id=?",
                (id.as_str(),),
            )
            .await?;
        let r = rows.next().await?.ok_or_else(invalid)?;
        let delivered = r.get::<String>(0)? == "delivered";
        let lease = r.get::<i64>(1)?;
        drop(rows);
        if delivered || lease > now {
            return Ok(PlayReply {
                content: wait_text(puzzle.closes, now),
                ticket: None,
            });
        }
        let mut bytes = [0u8; 24];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let attempt = hex::encode(bytes);
        c.execute(
            "UPDATE krillion_sessions SET attempt_id=?,lease_until=? WHERE id=?",
            (attempt.as_str(), now + 60, id.as_str()),
        )
        .await?;
        self.database.push().await?;
        Ok(PlayReply {
            content: format!("Your private daily play link (expires in 30 minutes): {url}"),
            ticket: Some((id, attempt)),
        })
    }
    pub(crate) async fn finish_link_delivery(
        &self,
        ticket: &(String, String),
        delivered: bool,
    ) -> Result<()> {
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute("BEGIN IMMEDIATE", ()).await?;
        let result = async {
            let mut rows = c
                .query(
                    "SELECT play_status,attempt_id FROM krillion_sessions WHERE id=?",
                    (ticket.0.as_str(),),
                )
                .await?;
            let r = rows.next().await?.ok_or_else(invalid)?;
            let active = r.get::<String>(0)? == "delivered";
            let attempt = r.get::<String>(1)?;
            drop(rows);
            if active || attempt != ticket.1 {
                return Ok(());
            }
            if delivered {
                mark_playing(&c, &ticket.0, Utc::now().timestamp()).await?;
            } else {
                c.execute(
                    "UPDATE krillion_sessions SET lease_until=0,attempt_id='' WHERE id=?",
                    (ticket.0.as_str(),),
                )
                .await?;
            }
            Ok::<_, Error>(())
        }
        .await;
        if result.is_ok() {
            c.execute("COMMIT", ()).await?;
            self.database.push().await?;
        } else {
            c.execute("ROLLBACK", ()).await?;
        }
        result
    }
    pub(super) async fn apply_progress(
        &self,
        capability: &str,
        input: Progress,
        now: i64,
    ) -> Result<bool> {
        let id = self.verify_link(capability, now)?;
        if input.rounds.len() > 7
            || input
                .rounds
                .iter()
                .any(|r| tier(r.tier.as_deref()).is_none_or(|(score, _)| score != r.score))
        {
            return Err(invalid());
        }
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute("BEGIN IMMEDIATE", ()).await?;
        let result=async{
            let mut rows=c.query("SELECT s.puzzle_key,s.closes_at,g.rounds_json,g.final_score FROM krillion_sessions s LEFT JOIN krillion_games g ON g.session_id=s.id WHERE s.id=?",(id.as_str(),)).await?;
            let r=rows.next().await?.ok_or_else(invalid)?;
            if r.get::<String>(0)?!=input.date || r.get::<i64>(1)?<=now{return Err(invalid())}
            let prior:Vec<Round>=serde_json::from_str(&r.get::<Option<String>>(2)?.unwrap_or_else(||"[]".into())).map_err(|_|invalid())?;
            if r.get::<Option<i64>>(3)?.is_some(){return Ok(false)}drop(rows);
            if input.rounds.len()<prior.len(){return Ok(false)}
            if !input.rounds.starts_with(&prior){return Err(invalid())}
            if input.rounds==prior{return Ok(false)}
            mark_playing(&c,&id,now).await?;
            c.execute("UPDATE krillion_games SET rounds_json=?,version=version+1 WHERE session_id=?",(serde_json::to_string(&input.rounds).map_err(|_|invalid())?,id.as_str())).await?;
            queue_game(&c,&id,now).await?;Ok(true)
        }.await;
        match result {
            Ok(v) => {
                c.execute("COMMIT", ()).await?;
                self.database.push().await?;
                Ok(v)
            }
            Err(e) => {
                c.execute("ROLLBACK", ()).await?;
                Err(e)
            }
        }
    }
    pub(super) async fn complete_game(
        &self,
        capability: &str,
        score: i64,
        verification: &str,
        now: i64,
    ) -> Result<bool> {
        let id = self.verify_link(capability, now)?;
        if !(0..=700).contains(&score) {
            return Err(invalid());
        }
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute("BEGIN IMMEDIATE", ()).await?;
        let result = async {
            let mut rows = c
                .query(
                    "SELECT closes_at FROM krillion_sessions WHERE id=?",
                    (id.as_str(),),
                )
                .await?;
            if rows.next().await?.ok_or_else(invalid)?.get::<i64>(0)? <= now {
                return Err(invalid());
            }
            drop(rows);
            let mut previous = c
                .query(
                    "SELECT score,verification FROM krillion_results WHERE session_id=?",
                    (id.as_str(),),
                )
                .await?;
            if let Some(r) = previous.next().await? {
                if r.get::<i64>(0)? != score || r.get::<String>(1)? != verification {
                    return Err(invalid());
                }
                return Ok(false);
            }
            drop(previous);
            mark_playing(&c, &id, now).await?;
            c.execute(
                "INSERT INTO krillion_results VALUES(?,?,?,?)",
                (id.as_str(), score, verification, now),
            )
            .await?;
            c.execute(
                "UPDATE krillion_games SET final_score=?,version=version+1 WHERE session_id=?",
                (score, id.as_str()),
            )
            .await?;
            queue_game(&c, &id, now).await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(v) => {
                c.execute("COMMIT", ()).await?;
                self.database.push().await?;
                Ok(v)
            }
            Err(e) => {
                c.execute("ROLLBACK", ()).await?;
                Err(e)
            }
        }
    }
    pub(super) async fn dispatch_one<F, Fut>(&self, now: i64, sender: F) -> Result<bool>
    where
        F: FnOnce(String, Value, Option<String>) -> Fut,
        Fut: std::future::Future<Output = Delivery>,
    {
        let item = {
            let _guard = self.database.lock().await;
            let c = self.database.connect().await?;
            let mut rows=c.query("SELECT o.id,o.channel_id,o.payload,o.session_id,o.version,g.message_id,COALESCE(g.replacement_used,0),s.user_id FROM krillion_outbox o LEFT JOIN krillion_games g ON g.session_id=o.session_id LEFT JOIN krillion_sessions s ON s.id=o.session_id WHERE o.status='pending' AND o.superseded=0 AND o.next_attempt<=? ORDER BY o.next_attempt,o.id LIMIT 1",(now,)).await?;
            let Some(r) = rows.next().await? else {
                return Ok(false);
            };
            let id = r.get::<String>(0)?;
            let channel = r.get::<String>(1)?;
            if self
                .channels
                .as_ref()
                .is_some_and(|configured| configured.announcement != channel)
            {
                // Preserve history when configuration changes; never send an old queued
                // announcement/board outside the explicitly selected Krillion channel.
                drop(rows);
                c.execute(
                    "UPDATE krillion_outbox SET status='uncertain' WHERE id=? AND status='pending'",
                    (id.as_str(),),
                )
                .await?;
                self.database.push().await?;
                tracing::warn!(
                    "Krillion queued message quarantined because its saved channel differs from KRILLION_CHANNEL_ID"
                );
                return Ok(true);
            }
            let mut payload: Value =
                serde_json::from_str(&r.get::<String>(2)?).map_err(|_| invalid())?;
            let session = r.get::<Option<String>>(3)?;
            let mut version = r.get::<i64>(4)?;
            let message_id = r.get::<Option<String>>(5)?;
            let replacement = r.get::<i64>(6)?;
            // A persisted start must be created before any newer progress/final edit, even
            // when completion raced the worker or happened while the worker was offline.
            if message_id.is_none() && replacement == 0
                && let Some(session) = session.as_ref() {
                    payload = super::game::payload(session, &r.get::<String>(7)?, &[], None);
                    version = 0;
                }
            if message_id.is_some() || replacement > 0 {
                payload["allowed_mentions"] = json!({"parse":[]});
            }
            if message_id.is_some() {
                payload.as_object_mut().unwrap().remove("nonce");
                payload.as_object_mut().unwrap().remove("enforce_nonce");
            } else if replacement > 0 {
                payload["nonce"] = json!(nonce(&format!(
                    "replacement:{}:1",
                    session.as_ref().ok_or_else(invalid)?
                )));
            }
            drop(rows);
            c.execute("UPDATE krillion_outbox SET status='sending',attempts=attempts+1 WHERE id=? AND status='pending'",(id.as_str(),)).await?;
            self.database.push().await?;
            (
                id,
                channel,
                payload,
                session,
                version,
                message_id,
                replacement,
            )
        };
        let delivery = sender(item.1, item.2, item.5.clone()).await;
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute("BEGIN IMMEDIATE", ()).await?;
        let result=async{match delivery{
            Delivery::Sent(message_id)=>{
                if let Some(session)=item.3.as_ref(){c.execute("UPDATE krillion_games SET message_id=?,last_sent_at=? WHERE session_id=?",(message_id.as_str(),now,session.as_str())).await?;}
                c.execute("UPDATE krillion_outbox SET message_id=?,status=CASE WHEN version>? THEN 'pending' ELSE 'sent' END,next_attempt=MAX(next_attempt,?) WHERE id=?",(message_id,item.4,now+5,item.0.as_str())).await?;
            }
            Delivery::DefinitelyNotSent{retry_after}=>{let next=now+retry_after.clamp(1,86400);c.execute("UPDATE krillion_outbox SET status='pending',next_attempt=? WHERE id=?",(next,item.0.as_str())).await?;c.execute("UPDATE krillion_outbox SET next_attempt=MAX(next_attempt,?) WHERE status='pending'",(next,)).await?;}
            Delivery::Deleted if self.replace_deleted && item.6==0 && item.3.is_some()=>{let session=item.3.as_ref().unwrap();c.execute("UPDATE krillion_games SET message_id=NULL,replacement_used=1 WHERE session_id=?",(session.as_str(),)).await?;c.execute("UPDATE krillion_outbox SET status='pending',next_attempt=? WHERE id=?",(now+5,item.0.as_str())).await?;}
            Delivery::Uncertain if item.5.is_some()=>{c.execute("UPDATE krillion_outbox SET status='pending',next_attempt=? WHERE id=?",(now+30,item.0.as_str())).await?;}
            _=>{c.execute("UPDATE krillion_outbox SET status='uncertain' WHERE id=?",(item.0.as_str(),)).await?;}
        }Ok::<_,Error>(())}.await;
        if result.is_ok() {
            c.execute("COMMIT", ()).await?;
            self.database.push().await?;
        } else {
            c.execute("ROLLBACK", ()).await?;
        }
        result?;
        Ok(true)
    }
    pub(super) async fn enqueue_leaderboards(&self, now: DateTime<Utc>) -> Result<()> {
        self.enqueue_daily(now).await?;
        self.enqueue_weekly(now).await
    }
    async fn enqueue_daily(&self, now: DateTime<Utc>) -> Result<()> {
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut groups=c.query("SELECT DISTINCT s.guild_id,s.puzzle_key,MIN(s.channel_id) FROM krillion_sessions s JOIN krillion_results r ON r.session_id=s.id WHERE s.closes_at<=? GROUP BY s.guild_id,s.puzzle_key",(now.timestamp()-self.daily_delay,)).await?;
        let mut keys = vec![];
        while let Some(r) = groups.next().await? {
            keys.push((
                r.get::<String>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
            ))
        }
        drop(groups);
        for (guild, puzzle, fallback) in keys {
            let channel = self
                .channels
                .as_ref()
                .map(|c| c.daily.as_str())
                .unwrap_or(&fallback);
            let sql = "SELECT s.user_id,r.score,1 FROM krillion_sessions s JOIN krillion_results r ON r.session_id=s.id WHERE s.guild_id=? AND s.puzzle_key=? ORDER BY r.score DESC,LENGTH(s.user_id),s.user_id LIMIT 15";
            leaderboard(
                &c,
                &format!("day:{guild}:{puzzle}"),
                channel,
                &format!("Daily Krillion leaderboard · {puzzle}"),
                sql,
                &guild,
                &puzzle,
                false,
            )
            .await?;
        }
        self.database.push().await?;
        Ok(())
    }
    pub(super) async fn enqueue_weekly(&self, now: DateTime<Utc>) -> Result<()> {
        let local = now.with_timezone(&self.timezone);
        let mut cutoff = week_start(local.date_naive());
        if local.weekday() == chrono::Weekday::Mon && local.time() < self.weekly_time {
            cutoff -= Duration::days(7)
        }
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut groups=c.query("SELECT DISTINCT s.guild_id,s.week_start,MIN(s.channel_id) FROM krillion_sessions s JOIN krillion_results r ON r.session_id=s.id WHERE s.week_start<? AND s.closes_at<=? GROUP BY s.guild_id,s.week_start",(cutoff.to_string(),now.timestamp())).await?;
        let mut keys = vec![];
        while let Some(r) = groups.next().await? {
            keys.push((
                r.get::<String>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
            ))
        }
        drop(groups);
        for (guild, week, fallback) in keys {
            let mut open=c.query("SELECT 1 FROM krillion_sessions WHERE guild_id=? AND week_start=? AND closes_at>? LIMIT 1",(guild.as_str(),week.as_str(),now.timestamp())).await?;
            if open.next().await?.is_some() {
                continue;
            }
            drop(open);
            let channel = self
                .channels
                .as_ref()
                .map(|c| c.weekly.as_str())
                .unwrap_or(&fallback);
            let sql = "SELECT s.user_id,SUM(r.score),COUNT(*) FROM krillion_sessions s JOIN krillion_results r ON r.session_id=s.id WHERE s.guild_id=? AND s.week_start=? GROUP BY s.user_id ORDER BY SUM(r.score) DESC,COUNT(*) DESC,LENGTH(s.user_id),s.user_id LIMIT 15";
            leaderboard(
                &c,
                &format!("week:{guild}:{week}"),
                channel,
                &format!("Weekly Krillion leaderboard · {week}"),
                sql,
                &guild,
                &week,
                true,
            )
            .await?;
        }
        self.database.push().await?;
        Ok(())
    }
}
async fn leaderboard(
    c: &turso::Connection,
    id: &str,
    channel: &str,
    title: &str,
    sql: &str,
    guild: &str,
    key: &str,
    weekly: bool,
) -> Result<()> {
    let mut rows = c.query(sql, (guild, key)).await?;
    let mut text = format!("**{title}**\nMissing days count as zero.\n");
    let mut previous = None;
    let mut rank = 0;
    let mut position = 0;
    while let Some(r) = rows.next().await? {
        position += 1;
        let score = r.get::<i64>(1)?;
        let days = r.get::<i64>(2)?;
        if previous != Some((score, days)) {
            rank = position
        }
        previous = Some((score, days));
        let medal = match rank {
            1 => "🥇",
            2 => "🥈",
            3 => "🥉",
            _ => "",
        };
        text.push_str(&format!(
            "{medal} {rank}. <@{}> — {score} points{}\n",
            r.get::<String>(0)?,
            if weekly {
                format!(" · {days} days")
            } else {
                "".into()
            }
        ));
    }
    drop(rows);
    let data = json!({"content":text,"allowed_mentions":{"parse":[]},"nonce":nonce(id),"enforce_nonce":true});
    c.execute(
        "INSERT OR IGNORE INTO krillion_outbox(id,channel_id,payload) VALUES(?,?,?)",
        (id, channel, data.to_string()),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{service, token_of};
    use super::*;
    #[test]
    fn dedicated_channel_is_required_without_general_fallback() {
        assert!(
            Channels::from_lookup(|key| (key == "DISCORD_CHANNEL_ID").then(|| "333".into()))
                .is_err()
        );
        for value in [
            "",
            "0",
            "+333",
            "-1",
            " 333",
            "text",
            "18446744073709551616",
        ] {
            let error =
                Channels::from_lookup(|key| (key == "KRILLION_CHANNEL_ID").then(|| value.into()))
                    .err()
                    .unwrap();
            assert!(error.to_string().contains("KRILLION_CHANNEL_ID"));
        }
        assert!(
            Channels::from_lookup(|key| match key {
                "KRILLION_CHANNEL_ID" => Some("0333".into()),
                "DISCORD_CHANNEL_ID" => Some("333".into()),
                _ => None,
            })
            .is_err()
        );
    }
    #[test]
    fn every_public_krillion_destination_uses_only_its_dedicated_channel() {
        let channels = Channels::from_lookup(|key| match key {
            "KRILLION_CHANNEL_ID" => Some("444".into()),
            "DISCORD_CHANNEL_ID" => Some("333".into()),
            // Obsolete split overrides cannot divert any Krillion board.
            "KRILLION_DAILY_CHANNEL_ID" | "KRILLION_WEEKLY_CHANNEL_ID" => Some("999".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(channels.announcement, "444");
        assert_eq!(channels.daily, "444");
        assert_eq!(channels.weekly, "444");
    }
    #[tokio::test]
    async fn persisted_message_cannot_send_outside_new_dedicated_channel() {
        let mut s = service(false).await;
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        s.record(token_of(&link), 10, "unverified", now)
            .await
            .unwrap();
        Arc::get_mut(&mut s).unwrap().channels = Some(
            Channels::from_lookup(|key| (key == "KRILLION_CHANNEL_ID").then(|| "444".into()))
                .unwrap(),
        );
        assert!(
            s.deliver_one(now, |_, _, _| async {
                panic!("no Discord call outside dedicated channel")
            })
            .await
            .unwrap()
        );
        assert_eq!(s.outbox().await.unwrap()[0]["status"], "uncertain");
        assert!(
            !s.deliver_one(now + 100, |_, _, _| async {
                panic!("quarantine cannot retry")
            })
            .await
            .unwrap()
        );
    }
    fn current() -> (Puzzle, i64) {
        let now = Utc::now().timestamp();
        (
            Puzzle {
                key: "test-current-day".into(),
                opens: now - 1,
                closes: now + 50000,
            },
            now,
        )
    }
    fn progress(p: &Puzzle, tiers: &[Option<&str>]) -> Progress {
        Progress {
            date: p.key.clone(),
            rounds: tiers
                .iter()
                .map(|t| Round {
                    tier: t.map(str::to_string),
                    score: tier(*t).unwrap().0,
                })
                .collect(),
        }
    }
    #[tokio::test]
    async fn private_delivery_reservation_failure_and_daily_repeat() {
        let s = service(false).await;
        let (p, now) = current();
        let first = s.prepare_play("111", "222", "333", &p, now).await.unwrap();
        assert!(first.content.contains('#'));
        assert!(s.outbox().await.unwrap().as_array().unwrap().is_empty());
        let repeat = s.prepare_play("111", "222", "333", &p, now).await.unwrap();
        assert!(repeat.ticket.is_none());
        assert!(repeat.content.contains("Wait 13h 53m 20s"));
        s.finish_link_delivery(first.ticket.as_ref().unwrap(), false)
            .await
            .unwrap();
        let retry = s
            .prepare_play("111", "222", "333", &p, now + 1)
            .await
            .unwrap();
        assert!(retry.ticket.is_some());
        s.finish_link_delivery(first.ticket.as_ref().unwrap(), false)
            .await
            .unwrap(); // stale attempt cannot release the new reservation
        assert!(
            s.prepare_play("111", "222", "333", &p, now + 2)
                .await
                .unwrap()
                .ticket
                .is_none()
        );
        s.finish_link_delivery(retry.ticket.as_ref().unwrap(), true)
            .await
            .unwrap();
        let final_repeat = s
            .prepare_play("111", "222", "333", &p, now + 60)
            .await
            .unwrap();
        assert!(final_repeat.ticket.is_none());
        assert!(!final_repeat.content.contains('#'));
        assert!(final_repeat.content.contains("Wait 13h 52m 20s"));
        let outbox = s.outbox().await.unwrap();
        assert_eq!(outbox.as_array().unwrap().len(), 1);
        assert!(
            outbox[0]["message"]["content"]
                .as_str()
                .unwrap()
                .contains("<@111> is playing")
        );
        assert_eq!(
            outbox[0]["message"]["allowed_mentions"],
            json!({"parse":[],"users":["111"]})
        );
    }
    #[tokio::test]
    async fn one_message_monotonic_progress_throttle_and_final_without_pings() {
        let s = service(false).await;
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let token = token_of(&link);
        s.apply_progress(token, progress(&p, &[Some("plankton")]), now)
            .await
            .unwrap();
        s.deliver_one(now, |channel, data, id| async move {
            assert_eq!(channel, "333");
            assert!(id.is_none());
            assert!(data["content"].as_str().unwrap().contains("is playing"));
            assert!(data["content"].as_str().unwrap().contains("0 of 7"));
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
        assert!(
            !s.apply_progress(token, progress(&p, &[]), now + 1)
                .await
                .unwrap()
        );
        s.apply_progress(
            token,
            progress(&p, &[Some("plankton"), Some("rare")]),
            now + 1,
        )
        .await
        .unwrap();
        assert!(
            !s.deliver_one(now + 4, |_, _, _| async { panic!("edit throttle") })
                .await
                .unwrap()
        );
        s.deliver_one(now + 5, |_, data, id| async move {
            assert_eq!(id.as_deref(), Some("555"));
            assert_eq!(data["allowed_mentions"], json!({"parse":[]}));
            assert!(data["content"].as_str().unwrap().contains("🫧🦑"));
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
        s.record(token, 70, "unverified browser completion", now + 6)
            .await
            .unwrap();
        assert!(
            !s.apply_progress(
                token,
                progress(&p, &[Some("plankton"), Some("rare"), None]),
                now + 7
            )
            .await
            .unwrap()
        );
        s.deliver_one(now + 10, |_, data, id| async move {
            assert_eq!(id.as_deref(), Some("555"));
            assert!(data["content"].as_str().unwrap().contains("**70/700**"));
            assert_eq!(data["allowed_mentions"], json!({"parse":[]}));
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
        assert_eq!(s.outbox().await.unwrap().as_array().unwrap().len(), 1);
    }
    #[tokio::test]
    async fn progress_during_create_is_coalesced_into_next_edit() {
        let s = service(false).await;
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let token = token_of(&link);
        s.apply_progress(token, progress(&p, &[Some("rare")]), now)
            .await
            .unwrap();
        s.deliver_one(now, |_, _, _| async {
            s.apply_progress(
                token,
                progress(&p, &[Some("rare"), Some("deepcut")]),
                now + 1,
            )
            .await
            .unwrap();
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
        assert_eq!(s.outbox().await.unwrap()[0]["status"], "pending");
        s.deliver_one(now + 6, |_, data, id| async move {
            assert_eq!(id.as_deref(), Some("555"));
            assert!(data["content"].as_str().unwrap().contains("🦑🏮"));
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn deleted_message_has_at_most_one_opt_in_replacement_without_ping() {
        let mut s = service(false).await;
        Arc::get_mut(&mut s).unwrap().replace_deleted = true;
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let token = token_of(&link);
        s.apply_progress(token, progress(&p, &[Some("rare")]), now)
            .await
            .unwrap();
        s.deliver_one(now, |_, _, _| async { Delivery::Sent("555".into()) })
            .await
            .unwrap();
        s.apply_progress(token, progress(&p, &[Some("rare"), None]), now + 5)
            .await
            .unwrap();
        s.deliver_one(now + 5, |_, _, _| async { Delivery::Deleted })
            .await
            .unwrap();
        s.deliver_one(now + 10, |_, data, id| async move {
            assert!(id.is_none());
            assert_eq!(data["allowed_mentions"], json!({"parse":[]}));
            assert!(data.get("nonce").is_some());
            Delivery::Sent("556".into())
        })
        .await
        .unwrap();
        s.apply_progress(token, progress(&p, &[Some("rare"), None, None]), now + 15)
            .await
            .unwrap();
        s.deliver_one(now + 15, |_, _, _| async { Delivery::Deleted })
            .await
            .unwrap();
        assert_eq!(s.outbox().await.unwrap()[0]["status"], "uncertain");
        assert!(
            !s.deliver_one(now + 100, |_, _, _| async {
                panic!("no second replacement")
            })
            .await
            .unwrap()
        );
    }
    #[tokio::test]
    async fn daily_weekly_medals_routing_cutoffs_and_restart_dedup() {
        let mut s = service(false).await;
        Arc::get_mut(&mut s).unwrap().channels = Some(Channels {
            announcement: "800".into(),
            daily: "801".into(),
            weekly: "802".into(),
        });
        let opens = DateTime::parse_from_rfc3339("2026-10-05T04:00:00Z")
            .unwrap()
            .timestamp();
        let p = Puzzle {
            key: "2026-10-05".into(),
            opens,
            closes: opens + 86400,
        };
        for (user, score) in [("3", 100), ("20", 75), ("100", 10)] {
            let link = s.issue(user, "222", "999", &p, opens + 1).await.unwrap();
            s.record(token_of(&link), score, "unverified", opens + 1)
                .await
                .unwrap();
        }
        s.enqueue_leaderboards(DateTime::from_timestamp(p.closes + 299, 0).unwrap())
            .await
            .unwrap();
        assert_eq!(s.outbox().await.unwrap().as_array().unwrap().len(), 3);
        let monday = DateTime::parse_from_rfc3339("2026-10-12T13:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        s.enqueue_leaderboards(monday).await.unwrap();
        s.enqueue_leaderboards(monday + Duration::days(1))
            .await
            .unwrap();
        let items = s.outbox().await.unwrap();
        assert_eq!(items.as_array().unwrap().len(), 5);
        for item in items.as_array().unwrap() {
            let content = item["message"]["content"].as_str().unwrap();
            if item["id"].as_str().unwrap().starts_with("game:") {
                assert_eq!(item["channel"], "800");
                continue;
            }
            assert!(content.contains("🥇 1. <@3>"));
            assert!(content.contains("🥈 2. <@20>"));
            assert!(content.contains("🥉 3. <@100>"));
            assert_eq!(item["message"]["allowed_mentions"], json!({"parse":[]}));
            assert!(item["channel"] == "801" || item["channel"] == "802");
        }
    }
    #[test]
    fn signing_is_stable_and_domain_separated_without_new_credentials() {
        assert_eq!(
            signing_from_bot_token("fixture").verifying_key(),
            signing_from_bot_token("fixture").verifying_key()
        );
        assert_ne!(
            signing_from_bot_token("fixture").verifying_key(),
            signing_from_bot_token("rotated").verifying_key()
        );
    }
    #[tokio::test]
    async fn reject_wrong_date_unknown_tier_changed_prefix_and_spoofed_identity() {
        let s = service(false).await;
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let token = token_of(&link);
        let mut wrong = progress(&p, &[Some("rare")]);
        wrong.date = "other-puzzle".into();
        assert!(s.apply_progress(token, wrong, now).await.is_err());
        assert!(
            serde_json::from_value::<Progress>(json!({"date":p.key,"rounds":[],"user_id":"999"}))
                .is_err()
        );
        assert!(
            s.apply_progress(
                token,
                Progress {
                    date: p.key.clone(),
                    rounds: vec![Round {
                        tier: Some("invented".into()),
                        score: 100
                    }]
                },
                now
            )
            .await
            .is_err()
        );
        s.apply_progress(token, progress(&p, &[Some("rare")]), now)
            .await
            .unwrap();
        assert!(
            s.apply_progress(token, progress(&p, &[Some("deepcut")]), now + 1)
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn stable_signing_restart_and_interrupted_edit_retry_same_message() {
        let mut s = service(false).await;
        Arc::get_mut(&mut s).unwrap().signing = signing_from_bot_token("existing-test-token");
        let (p, now) = current();
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let token = token_of(&link);
        s.apply_progress(token, progress(&p, &[Some("plankton")]), now)
            .await
            .unwrap();
        s.deliver_one(now, |_, data, id| async move {
            assert!(id.is_none());
            assert!(data["content"].as_str().unwrap().contains("is playing"));
            Delivery::Sent("555".into())
        })
        .await
        .unwrap();
        let mut restarted = KrillionService::new(
            s.database.clone(),
            s.origin.clone(),
            s.timezone,
            s.weekly_time,
            false,
        )
        .unwrap();
        restarted.signing = signing_from_bot_token("existing-test-token");
        assert!(restarted.verify_link(token, now + 1).is_ok());
        {
            let _guard = s.database.lock().await;
            s.database
                .connect()
                .await
                .unwrap()
                .execute("UPDATE krillion_outbox SET status='sending'", ())
                .await
                .unwrap();
        }
        restarted.recover_outbox().await.unwrap();
        assert_eq!(restarted.outbox().await.unwrap()[0]["status"], "pending");
        restarted
            .deliver_one(now + 5, |_, data, id| async move {
                assert_eq!(id.as_deref(), Some("555"));
                assert_eq!(data["allowed_mentions"], json!({"parse":[]}));
                Delivery::Uncertain
            })
            .await
            .unwrap();
        assert!(
            !restarted
                .deliver_one(now + 6, |_, _, _| async { panic!("retry must wait") })
                .await
                .unwrap()
        );
        restarted
            .deliver_one(now + 35, |_, _, id| async move {
                assert_eq!(id.as_deref(), Some("555"));
                Delivery::Sent("555".into())
            })
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn migration_upgrades_v8_results_messages_and_reopens_without_repeating_alters() {
        let path = std::env::temp_dir().join(format!(
            "krillion-upgrade-{}.db",
            nonce(&format!("{}", Utc::now().timestamp_nanos_opt().unwrap()))
        ));
        let db = turso::Builder::new_local(path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let c = db.connect().unwrap();
        c.execute_batch(include_str!(
            "../migrations/0001_create_schema_migrations.sql"
        ))
        .await
        .unwrap();
        c.execute_batch(include_str!("../migrations/0008_create_krillion.sql"))
            .await
            .unwrap();
        for (v, name) in [
            (1, "create_schema_migrations"),
            (2, "create_league_rank_snapshots"),
            (3, "create_valorant_rank_snapshots"),
            (4, "create_wow_keystone_snapshots"),
            (5, "create_wow_team_runs"),
            (6, "create_wow_keystone_consent"),
            (7, "create_wow_keystone_owner_state"),
            (8, "create_krillion"),
        ] {
            c.execute(
                "INSERT INTO chunguschillercord_schema_migrations VALUES(?,?,'fixture')",
                (v, name),
            )
            .await
            .unwrap();
        }
        c.execute("INSERT INTO krillion_sessions VALUES('legacy','222','333','111','2026-10-08',1,2,'2026-10-05')",()).await.unwrap();
        c.execute(
            "INSERT INTO krillion_results VALUES('legacy',50,'unverified',1)",
            (),
        )
        .await
        .unwrap();
        c.execute("INSERT INTO krillion_outbox(id,channel_id,payload,status,message_id) VALUES('result:legacy','333','{}','sent','555')",()).await.unwrap();
        drop(c);
        drop(db);
        let upgraded = BotDatabase::new_local(&path).await.unwrap();
        let c = upgraded.connect().await.unwrap();
        let mut rows = c
            .query(
                "SELECT message_id,final_score FROM krillion_games WHERE session_id='legacy'",
                (),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "555");
        assert_eq!(row.get::<i64>(1).unwrap(), 50);
        drop(rows);
        drop(c);
        drop(upgraded);
        BotDatabase::new_local(&path).await.unwrap();
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn channel_metadata_rejects_other_guild_dm_and_wrong_identity() {
        assert!(same_guild(
            &json!({"id":"333","guild_id":"222","type":0}),
            "333",
            "222"
        ));
        for v in [
            json!({"id":"333","guild_id":"999","type":0}),
            json!({"id":"333","type":1}),
            json!({"id":"444","guild_id":"222","type":0}),
            json!({"id":"333","guild_id":"222","type":4}),
        ] {
            assert!(!same_guild(&v, "333", "222"))
        }
    }
    #[tokio::test]
    async fn pending_legacy_result_recovers_into_one_game_but_uncertain_create_is_not_repeated() {
        let s = service(false).await;
        let (p, now) = current();
        for (user, status) in [("111", "pending"), ("112", "uncertain")] {
            let link = s.issue(user, "222", "333", &p, now).await.unwrap();
            let id = token_of(&link).split('.').next().unwrap();
            let _guard = s.database.lock().await;
            let c = s.database.connect().await.unwrap();
            c.execute(
                "INSERT INTO krillion_results VALUES(?,50,'unverified',?)",
                (id, now),
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO krillion_games(session_id,final_score) VALUES(?,50)",
                (id,),
            )
            .await
            .unwrap();
            c.execute("INSERT INTO krillion_outbox(id,channel_id,payload,status,superseded) VALUES(?,'333','{}',?,1)",(format!("result:{id}"),status)).await.unwrap();
        }
        s.recover_outbox().await.unwrap();
        s.recover_outbox().await.unwrap();
        let box_ = s.outbox().await.unwrap();
        assert_eq!(box_.as_array().unwrap().len(), 1);
        assert!(
            box_[0]["message"]["content"]
                .as_str()
                .unwrap()
                .contains("<@111> completed")
        );
        assert!(
            s.deliver_one(now + 10, |_, data, id| async move {
                assert!(id.is_none());
                assert!(data["content"].as_str().unwrap().contains("is playing"));
                Delivery::Sent("555".into())
            })
            .await
            .unwrap()
        );
        assert!(
            s.deliver_one(now + 15, |_, data, id| async move {
                assert_eq!(id.as_deref(), Some("555"));
                assert!(data["content"].as_str().unwrap().contains("**50/700**"));
                Delivery::Sent("555".into())
            })
            .await
            .unwrap()
        );
        assert!(
            !s.deliver_one(now + 100, |_, _, _| async {
                panic!("uncertain legacy send must not repeat")
            })
            .await
            .unwrap()
        );
    }
}
