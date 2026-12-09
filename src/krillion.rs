//! Daily Discord sessions, immutable results, and durable delivery for the isolated proxy.
use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, sync::Arc};

pub(crate) const BLOCKED: &str = "Krillion runs on its isolated proxy origin. Open the private link from /krillion-play to play.";
const LINK_TTL: i64 = 1800;
#[path = "krillion_game.rs"]
mod game;
pub(crate) use game::PlayReply;
#[path = "krillion_ai.rs"]
mod ai;
#[path = "krillion_completion.rs"]
mod completion;
#[path = "krillion_proxy.rs"]
mod proxy;

#[derive(Clone)]
pub(crate) struct KrillionService {
    database: BotDatabase,
    runner_guard: Option<Arc<std::fs::File>>,
    signing: SigningKey, // Production derives from existing bot token; previews use ephemeral keys.
    origin: String,
    timezone: Tz,
    weekly_time: NaiveTime,
    fixture: bool,
    client: reqwest::Client,
    channels: Option<game::Channels>,
    daily_delay: i64,
    replace_deleted: bool,
    proxy_limits: Arc<proxy::Limits>,
    daily_cache: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Puzzle)>>>,
}
#[derive(Clone, Debug)]
pub(crate) struct Puzzle {
    pub key: String,
    pub opens: i64,
    pub closes: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    timezone: String,
    weekly_monday_time: String,
    proxy_origin: String,
    #[serde(default)]
    #[serde(rename = "proxy_listen")]
    _unused_proxy_listen: Option<String>,
    #[serde(default)]
    live_delivery: bool,
}

pub(crate) async fn initialize(
    database: Option<BotDatabase>,
    runner_guard: Option<Arc<std::fs::File>>,
) -> Result<Option<Arc<KrillionService>>> {
    if !configured()? || runner_guard.is_none() {
        return Ok(None);
    }
    let raw: Config = match std::env::var("KRILLION_CONFIG") {
        Ok(path) => serde_json::from_str(&std::fs::read_to_string(path)?)
            .map_err(|_| Error::Config("Invalid KRILLION_CONFIG JSON".into()))?,
        Err(_) => serde_json::from_str(include_str!("../config/krillion.example.json")).unwrap(),
    };
    let proxy_origin = std::env::var("KRILLION_PROXY_ORIGIN").unwrap_or(raw.proxy_origin.clone());
    let timezone = std::env::var("KRILLION_TIMEZONE")
        .unwrap_or(raw.timezone.clone())
        .parse()
        .map_err(|_| Error::Config("Krillion timezone must be IANA".into()))?;
    let weekly_time = NaiveTime::parse_from_str(
        &std::env::var("KRILLION_WEEKLY_MONDAY_TIME").unwrap_or(raw.weekly_monday_time.clone()),
        "%H:%M",
    )
    .map_err(|_| Error::Config("Krillion Monday time must be HH:MM".into()))?;
    let database = database
        .ok_or_else(|| Error::Config("Krillion needs the existing Turso database".into()))?;
    let origin = reqwest::Url::parse(&proxy_origin).map_err(|_| invalid())?;
    if origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || !(origin.scheme() == "https"
            || (origin.scheme() == "http"
                && matches!(origin.host_str(), Some("127.0.0.1" | "localhost"))))
    {
        return Err(Error::Config(
            "Krillion needs a HTTPS game origin (HTTP allowed only on explicit loopback previews)"
                .into(),
        ));
    }
    let mut configured = KrillionService::new(
        database,
        proxy_origin.trim_end_matches('/').into(),
        timezone,
        weekly_time,
        false,
    )?;
    configured.runner_guard = runner_guard;
    configured.channels = Some(game::Channels::from_env()?);
    configured.daily_delay = std::env::var("KRILLION_DAILY_DELAY_MINUTES")
        .unwrap_or_else(|_| "5".into())
        .parse::<i64>()
        .ok()
        .filter(|n| (0..=1440).contains(n))
        .ok_or_else(|| Error::Config("KRILLION_DAILY_DELAY_MINUTES must be 0..1440".into()))?
        * 60;
    configured.replace_deleted = env_bool("KRILLION_REPLACE_DELETED_MESSAGE", false)?;
    let bot_token = std::env::var("DISCORD_BOT_TOKEN").map_err(|_| {
        Error::Config(
            "Krillion needs existing DISCORD_BOT_TOKEN for restart-safe signed links".into(),
        )
    })?;
    configured.signing = game::signing_from_bot_token(&bot_token);
    let service = Arc::new(configured);
    let live = env_bool("KRILLION_LIVE_DELIVERY", raw.live_delivery)?;
    if live {
        let guild = std::env::var("DISCORD_GUILD_ID").map_err(|_| invalid())?;
        if let Err(error) = service
            .channels
            .as_ref()
            .unwrap()
            .validate_guild(&service.client, &bot_token, &guild)
            .await
        {
            tracing::error!(%error, "Krillion disabled because its dedicated channel cannot be verified; regular bot features continue");
            return Ok(None);
        }
    }
    service.recover_completions().await?;
    service.recover_outbox().await?;
    let worker = service.clone();
    let bot_token = if live { Some(bot_token) } else { None };
    tokio::spawn(async move {
        let mut board_check = std::time::Instant::now() - std::time::Duration::from_secs(60);
        loop {
            if board_check.elapsed().as_secs() >= 60 {
                board_check = std::time::Instant::now();
                if worker.enqueue_leaderboards(Utc::now()).await.is_err() {
                    tracing::warn!("Krillion leaderboard job failed")
                }
            }
            if let Some(token) = bot_token.as_ref() {
                let delivery_client = worker.client.clone();
                let _ = worker
                    .deliver_one(
                        Utc::now().timestamp(),
                        |channel, payload, message_id| async move {
                            let url = format!(
                                "https://discord.com/api/v10/channels/{channel}/messages{}",
                                message_id
                                    .as_ref()
                                    .map(|id| format!("/{id}"))
                                    .unwrap_or_default()
                            );
                            let response = delivery_client
                                .request(
                                    if message_id.is_some() {
                                        reqwest::Method::PATCH
                                    } else {
                                        reqwest::Method::POST
                                    },
                                    url,
                                )
                                .header("Authorization", format!("Bot {token}"))
                                .json(&payload)
                                .send()
                                .await;
                            match response {
                                Ok(response) if response.status().is_success() => match response
                                    .json::<Value>()
                                    .await
                                    .ok()
                                    .and_then(|v| v["id"].as_str().map(String::from))
                                {
                                    Some(id) => Delivery::Sent(id),
                                    None => Delivery::Uncertain,
                                },
                                Ok(response) if response.status().as_u16() == 429 => {
                                    Delivery::DefinitelyNotSent {
                                        retry_after: response
                                            .json::<Value>()
                                            .await
                                            .ok()
                                            .and_then(|v| v["retry_after"].as_f64())
                                            .unwrap_or(60.0)
                                            .ceil()
                                            as i64,
                                    }
                                }
                                Ok(response)
                                    if response.status().as_u16() == 404
                                        && message_id.is_some() =>
                                {
                                    Delivery::Deleted
                                }
                                _ => Delivery::Uncertain,
                            }
                        },
                    )
                    .await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
    tracing::info!("Krillion proxy enabled; command registration remains manual");
    Ok(Some(service))
}
impl KrillionService {
    fn new(
        database: BotDatabase,
        origin: String,
        timezone: Tz,
        weekly_time: NaiveTime,
        fixture: bool,
    ) -> Result<Self> {
        let mut seed = [0u8; 32];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
        Ok(Self {
            database,
            runner_guard: None,
            signing: SigningKey::from_bytes(&seed),
            origin,
            timezone,
            weekly_time,
            fixture,
            channels: None,
            daily_delay: 300,
            replace_deleted: false,
            proxy_limits: Arc::new(proxy::Limits::default()),
            daily_cache: Default::default(),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(15))
                .build()?,
        })
    }
    async fn current_puzzle(&self) -> Result<Puzzle> {
        let mut cache = self.daily_cache.lock().await;
        if let Some((saved, puzzle)) = cache.as_ref().filter(|(saved, p)| {
            saved.elapsed().as_secs() < 10 && p.closes > Utc::now().timestamp()
        }) {
            let _ = saved;
            return Ok(puzzle.clone());
        }
        let puzzle = proxy::today(&self.client).await?;
        *cache = Some((std::time::Instant::now(), puzzle.clone()));
        Ok(puzzle)
    }
    pub(crate) fn routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/krillion", get(page))
            .route("/krillion/fixture.js", get(script))
            .route("/krillion/session", get(session_info))
            .route("/krillion/complete", post(complete_fixture))
            .route("/krillion/proxy/{*path}", get(blocked_proxy))
            .layer(DefaultBodyLimit::max(4096))
            .with_state(self.clone())
    }
    async fn preview_link(&self, user: &str, guild: &str, channel: &str) -> Result<String> {
        if !self.fixture {
            let puzzle = self.current_puzzle().await?;
            return self
                .issue(user, guild, channel, &puzzle, Utc::now().timestamp())
                .await;
        }
        let now = Utc::now();
        let opens = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp();
        let puzzle = Puzzle {
            key: format!("fixture-{}", now.date_naive()),
            opens,
            closes: opens + 86400,
        };
        self.issue(user, guild, channel, &puzzle, now.timestamp())
            .await
    }
    async fn issue(
        &self,
        user: &str,
        guild: &str,
        channel: &str,
        puzzle: &Puzzle,
        now: i64,
    ) -> Result<String> {
        for id in [user, guild, channel] {
            if id.parse::<u64>().ok().is_none_or(|n| n == 0) {
                return Err(invalid());
            }
        }
        if puzzle.opens > now
            || puzzle.closes <= now
            || puzzle.key.is_empty()
            || puzzle.key.len() > 128
        {
            return Err(invalid());
        }
        let channel = self
            .channels
            .as_ref()
            .map(|c| c.announcement.as_str())
            .unwrap_or(channel);
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut rows=c.query("SELECT id, closes_at FROM krillion_sessions WHERE guild_id=? AND user_id=? AND puzzle_key=?",(guild,user,puzzle.key.as_str())).await?;
        let id = if let Some(row) = rows.next().await? {
            if row.get::<i64>(1)? != puzzle.closes {
                return Err(invalid());
            }
            row.get::<String>(0)?
        } else {
            let mut random = [0u8; 24];
            std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
            let id = hex::encode(random);
            let local = DateTime::from_timestamp(puzzle.opens, 0)
                .ok_or_else(invalid)?
                .with_timezone(&self.timezone)
                .date_naive();
            let week = week_start(local).to_string();
            c.execute("INSERT INTO krillion_sessions(id,guild_id,channel_id,user_id,puzzle_key,opens_at,closes_at,week_start,play_status) VALUES(?,?,?,?,?,?,?,?,'pending')",(id.as_str(),guild,channel,user,puzzle.key.as_str(),puzzle.opens,puzzle.closes,week.as_str())).await?;
            id
        };
        drop(rows);
        self.database.push().await?;
        let expiry = (now + LINK_TTL).min(puzzle.closes);
        let opaque = format!("{id}.{expiry}");
        let signature = hex::encode(self.signing.sign(opaque.as_bytes()).to_bytes());
        Ok(format!(
            "{}{}#{}.{}",
            self.origin,
            if self.fixture { "/krillion" } else { "/" },
            opaque,
            signature
        ))
    }
    fn verify_link(&self, token: &str, now: i64) -> Result<String> {
        if token.len() > 250 {
            return Err(invalid());
        }
        let fields: Vec<_> = token.split('.').collect();
        if fields.len() != 3 || fields[0].len() != 48 || hex::decode(fields[0]).is_err() {
            return Err(invalid());
        }
        let expiry = fields[1].parse::<i64>().map_err(|_| invalid())?;
        if expiry <= now || expiry > now + LINK_TTL {
            return Err(invalid());
        }
        let signature = Signature::from_slice(&hex::decode(fields[2]).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        self.signing
            .verifying_key()
            .verify_strict(
                format!("{}.{}", fields[0], fields[1]).as_bytes(),
                &signature,
            )
            .map_err(|_| invalid())?;
        Ok(fields[0].into())
    }
    async fn record(&self, token: &str, score: i64, verification: &str, now: i64) -> Result<bool> {
        self.complete_game(token, score, verification, now).await
    }
    async fn enqueue_weeks(&self, now: DateTime<Utc>) -> Result<()> {
        self.enqueue_weekly(now).await
    }
    /// Recover an interrupted send conservatively: never automatically repeat an ambiguous delivery.
    async fn recover_outbox(&self) -> Result<()> {
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        c.execute(
            "UPDATE krillion_outbox SET status=CASE WHEN session_id IN (SELECT session_id FROM krillion_games WHERE message_id IS NOT NULL) THEN 'pending' ELSE 'uncertain' END WHERE status='sending'",
            (),
        )
        .await?;
        game::recover_legacy(&c, Utc::now().timestamp()).await?;
        self.database.push().await?;
        Ok(())
    }
    /// Called by a reviewed rollout worker. No network sender is installed by default.
    async fn deliver_one<F, Fut>(&self, now: i64, sender: F) -> Result<bool>
    where
        F: FnOnce(String, Value, Option<String>) -> Fut,
        Fut: std::future::Future<Output = Delivery>,
    {
        self.dispatch_one(now, sender).await
    }
    /// Dry-run outbox is inspectable and never creates a Discord client.
    async fn outbox(&self) -> Result<Value> {
        let _guard = self.database.lock().await;
        let c = self.database.connect().await?;
        let mut rows = c
            .query(
                "SELECT id,channel_id,payload,status,attempts,version,message_id FROM krillion_outbox WHERE superseded=0 ORDER BY id",
                (),
            )
            .await?;
        let mut items = vec![];
        while let Some(row) = rows.next().await? {
            items.push(json!({"id":row.get::<String>(0)?,"channel":row.get::<String>(1)?,"message":serde_json::from_str::<Value>(&row.get::<String>(2)?).map_err(|_|invalid())?,"status":row.get::<String>(3)?,"attempts":row.get::<i64>(4)?,"version":row.get::<i64>(5)?,"message_id":row.get::<Option<String>>(6)?}))
        }
        Ok(json!(items))
    }
}

#[allow(dead_code)]
enum Delivery {
    Sent(String),
    DefinitelyNotSent { retry_after: i64 },
    Uncertain,
    Deleted,
}
fn env_bool(name: &str, default: bool) -> Result<bool> {
    match std::env::var(name).ok().as_deref() {
        None => Ok(default),
        Some("true" | "1") => Ok(true),
        Some("false" | "0") => Ok(false),
        _ => Err(Error::Config(format!("{name} must be true or false"))),
    }
}
fn week_start(date: NaiveDate) -> NaiveDate {
    date - Duration::days(date.weekday().num_days_from_monday() as i64)
}
fn invalid() -> Error {
    Error::Config("Invalid, expired, or conflicting Krillion session".into())
}
fn nonce(key: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(key.as_bytes()))[..24].into()
}
fn token(headers: &HeaderMap) -> Result<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(invalid)
}
fn secure(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (key, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        headers.insert(
            axum::http::HeaderName::from_static(key),
            axum::http::HeaderValue::from_static(value),
        );
    }
    response
}
async fn page(State(service): State<Arc<KrillionService>>) -> Response {
    if !service.fixture {
        return secure((StatusCode::SERVICE_UNAVAILABLE, BLOCKED).into_response());
    }
    secure(Html(include_str!("krillion_fixture.html")).into_response())
}
async fn script(State(service): State<Arc<KrillionService>>) -> Response {
    if !service.fixture {
        return secure((StatusCode::SERVICE_UNAVAILABLE, BLOCKED).into_response());
    }
    secure(
        (
            [("content-type", "text/javascript")],
            include_str!("krillion_fixture.js"),
        )
            .into_response(),
    )
}
async fn blocked_proxy() -> Response {
    secure((StatusCode::SERVICE_UNAVAILABLE, BLOCKED).into_response())
}
async fn session_info(State(service): State<Arc<KrillionService>>, headers: HeaderMap) -> Response {
    let result=async {let id=service.verify_link(token(&headers)?,Utc::now().timestamp())?;let _guard=service.database.lock().await;let c=service.database.connect().await?;let mut rows=c.query("SELECT puzzle_key,closes_at,(SELECT score FROM krillion_results WHERE session_id=s.id),(SELECT state FROM krillion_completion_attempts WHERE session_id=s.id),(SELECT score FROM krillion_completion_attempts WHERE session_id=s.id) FROM krillion_sessions s WHERE id=?",(id,)).await?;let row=rows.next().await?.ok_or_else(invalid)?;let score=row.get::<Option<i64>>(2)?;Ok::<_,Error>(json!({"puzzle":row.get::<String>(0)?,"closes_at":row.get::<i64>(1)?,"score":score,"completion_state":row.get::<Option<String>>(3)?,"fallback_available":score.is_none() && row.get::<Option<String>>(3)?.as_deref()==Some("accepted") && row.get::<Option<i64>>(4)?.is_none() && ai::enabled(),"fixture":service.fixture}))}.await;
    secure(match result {
        Ok(value) => Json(value).into_response(),
        Err(_) => (
            StatusCode::UNAUTHORIZED,
            "Session unavailable. Reopen your original private link or wait for the next puzzle.",
        )
            .into_response(),
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureCompletion {
    answers: Vec<String>,
}
async fn complete_fixture(
    State(service): State<Arc<KrillionService>>,
    headers: HeaderMap,
    Json(input): Json<FixtureCompletion>,
) -> Response {
    if !service.fixture {
        return secure((StatusCode::SERVICE_UNAVAILABLE, BLOCKED).into_response());
    }
    if input.answers.len() != 7 || input.answers.iter().any(|a| a.len() > 40) {
        return secure((StatusCode::BAD_REQUEST, "Seven fixture answers required").into_response());
    }
    let score = input
        .answers
        .iter()
        .enumerate()
        .filter(|(i, a)| a.trim() == (i + 2).to_string())
        .count() as i64
        * 100;
    let result = async {
        service
            .record(
                token(&headers)?,
                score,
                "fixture only",
                Utc::now().timestamp(),
            )
            .await
    }
    .await;
    secure(match result {
        Ok(created) => Json(json!({"score":score,"created":created,"delivery":"dry-run outbox"}))
            .into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            "Session expired or already completed with another score",
        )
            .into_response(),
    })
}
pub(crate) async fn proxy_preview() -> Result<()> {
    let database = BotDatabase::new_local(std::path::Path::new(
        "/tmp/chunguschillercord-krillion-proxy-preview.db",
    ))
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8788").await?;
    let service = Arc::new(KrillionService::new(
        database,
        "http://127.0.0.1:8788".into(),
        chrono_tz::America::Toronto,
        NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        false,
    )?);
    service.recover_outbox().await?;
    let preview_user = std::env::args().nth(2).unwrap_or_else(|| "111".into());
    let link = service.preview_link(&preview_user, "222", "333").await?;
    println!(
        "LOCAL PUBLIC-GAME PROXY — local DB, dry-run Discord outbox.\n{link}\nOutbox: http://127.0.0.1:8788/_ccc/outbox"
    );
    let s = service.clone();
    let app = proxy::routes(service).route(
        "/_ccc/outbox",
        get(move || {
            let s = s.clone();
            async move {
                match s.outbox().await {
                    Ok(value) => secure(Json(value).into_response()),
                    Err(_) => secure(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                }
            }
        }),
    );
    // Exercise the same route boundary used on the existing Fly hostname.
    let bot = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/ready", get(|| async { "ok" }))
        .route(
            "/discord/interactions",
            post(|| async { StatusCode::UNAUTHORIZED }),
        );
    let app = shared_origin_router(bot, "127.0.0.1:8788".into(), app);
    axum::serve(listener, app).await?;
    Ok(())
}
pub(crate) async fn preview() -> Result<()> {
    let database = BotDatabase::new_local(std::path::Path::new(
        "/tmp/chunguschillercord-krillion-preview.db",
    ))
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8787").await?;
    let service = Arc::new(KrillionService::new(
        database,
        "http://127.0.0.1:8787".into(),
        chrono_tz::America::Toronto,
        NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        true,
    )?);
    let link = service.preview_link("111", "222", "333").await?;
    // Deliberately printed only by explicit local preview, never interaction handlers or logs.
    println!(
        "LOCAL FIXTURE ONLY — no Krillion assets, Discord messages, or remote DB.\n{link}\nDry-run messages: http://127.0.0.1:8787/krillion/outbox"
    );
    let worker = service.clone();
    tokio::spawn(async move {
        loop {
            if worker.enqueue_weeks(Utc::now()).await.is_err() {
                tracing::warn!("Fixture weekly job failed")
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
    let app = service.routes().route(
        "/krillion/outbox",
        get(move || {
            let s = service.clone();
            async move {
                match s.outbox().await {
                    Ok(value) => secure(Json(value).into_response()),
                    Err(_) => secure(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                }
            }
        }),
    );
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    pub(super) async fn service(fixture: bool) -> Arc<KrillionService> {
        let path = std::env::temp_dir().join(format!(
            "krillion-test-{}-{}.db",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let db = BotDatabase::new_local(&path).await.unwrap();
        Arc::new(
            KrillionService::new(
                db,
                "http://localhost".into(),
                chrono_tz::America::Toronto,
                NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                fixture,
            )
            .unwrap(),
        )
    }
    pub(super) fn puzzle() -> Puzzle {
        Puzzle {
            key: "provider-puzzle-123".into(),
            opens: 1_791_158_400,
            closes: 1_791_244_800,
        }
    }
    pub(super) fn token_of(link: &str) -> &str {
        link.split_once('#').unwrap().1
    }
    #[tokio::test]
    async fn reentry_renews_one_session_and_keeps_original_channel() {
        let s = service(true).await;
        let p = puzzle();
        let now = p.opens + 100;
        let a = s.issue("111", "222", "333", &p, now).await.unwrap();
        let b = s.issue("111", "222", "444", &p, now + 2000).await.unwrap();
        assert_eq!(
            token_of(&a).split('.').next(),
            token_of(&b).split('.').next()
        );
        assert!(s.verify_link(token_of(&a), now + 2000).is_err());
        s.record(token_of(&b), 700, "unverified", now + 2000)
            .await
            .unwrap();
        assert_eq!(s.outbox().await.unwrap()[0]["channel"], "333");
    }
    #[tokio::test]
    async fn expiry_tampering_rollover_and_cross_guild_are_rejected_or_isolated() {
        let s = service(true).await;
        let p = puzzle();
        let now = p.opens + 1;
        let a = s.issue("111", "222", "333", &p, now).await.unwrap();
        let t = token_of(&a);
        assert!(s.verify_link(t, now + LINK_TTL).is_err());
        assert!(s.verify_link(&t.replacen(".179", ".199", 1), now).is_err());
        let b = s.issue("111", "999", "333", &p, now).await.unwrap();
        assert_ne!(t.split('.').next(), token_of(&b).split('.').next());
        let mut next = p.clone();
        next.key = "provider-puzzle-124".into();
        next.opens = p.closes;
        next.closes = p.closes + 86400;
        assert!(s.issue("111", "222", "333", &next, now).await.is_err());
        let c = s
            .issue("111", "222", "333", &next, next.opens + 1)
            .await
            .unwrap();
        assert_ne!(t.split('.').next(), token_of(&c).split('.').next());
        let near = s
            .issue("444", "222", "333", &p, p.closes - 1)
            .await
            .unwrap();
        assert!(
            s.record(token_of(&near), 1, "unverified", p.closes)
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn duplicate_completion_is_atomic_and_conflicting_score_cannot_overwrite() {
        let s = service(true).await;
        let p = puzzle();
        let now = p.opens + 1;
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        let t = token_of(&link);
        let (a, b) = tokio::join!(
            s.record(t, 700, "unverified", now),
            s.record(t, 700, "unverified", now)
        );
        assert_ne!(a.unwrap(), b.unwrap());
        assert!(s.record(t, 701, "unverified", now).await.is_err());
        let outbox = s.outbox().await.unwrap();
        assert_eq!(outbox.as_array().unwrap().len(), 1);
        assert_eq!(
            outbox[0]["message"]["allowed_mentions"],
            json!({"parse":[],"users":["111"]})
        );
        assert_eq!(outbox[0]["message"]["enforce_nonce"], true);
    }
    #[tokio::test]
    async fn retries_do_not_duplicate_and_ambiguous_send_requires_reconciliation() {
        let s = service(true).await;
        let p = puzzle();
        let now = p.opens + 1;
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        s.record(token_of(&link), 100, "unverified", now)
            .await
            .unwrap();
        s.deliver_one(now, |_, _, _| async {
            Delivery::DefinitelyNotSent { retry_after: 30 }
        })
        .await
        .unwrap();
        assert!(
            !s.deliver_one(now + 1, |_, _, _| async {
                panic!("must not send before retry")
            })
            .await
            .unwrap()
        );
        s.deliver_one(now + 30, |_, _, _| async { Delivery::Sent("123".into()) })
            .await
            .unwrap();
        assert!(
            !s.deliver_one(now + 31, |_, _, _| async { panic!("must not send twice") })
                .await
                .unwrap()
        );
        s.deliver_one(now + 35, |_, data, id| async move {
            assert_eq!(id.as_deref(), Some("123"));
            assert!(data["content"].as_str().unwrap().contains("**100/700**"));
            Delivery::Sent("123".into())
        })
        .await
        .unwrap();
        let second = s.issue("444", "222", "333", &p, now).await.unwrap();
        s.record(token_of(&second), 100, "unverified", now)
            .await
            .unwrap();
        s.deliver_one(now, |_, _, _| async { Delivery::Uncertain })
            .await
            .unwrap();
        assert!(
            !s.deliver_one(now + 100000, |_, _, _| async {
                panic!("must not repeat ambiguous send")
            })
            .await
            .unwrap()
        );
        assert!(
            s.outbox()
                .await
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["status"] == "uncertain")
        );
    }
    #[tokio::test]
    async fn restart_invalidates_links_but_preserves_result_and_outbox() {
        let s = service(true).await;
        let p = puzzle();
        let now = p.opens + 1;
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        s.record(token_of(&link), 100, "unverified", now)
            .await
            .unwrap();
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
        let restarted = KrillionService::new(
            s.database.clone(),
            "http://localhost".into(),
            s.timezone,
            s.weekly_time,
            true,
        )
        .unwrap();
        restarted.recover_outbox().await.unwrap();
        assert!(restarted.verify_link(token_of(&link), now).is_err());
        let renewed = restarted.issue("111", "222", "333", &p, now).await.unwrap();
        assert!(
            !restarted
                .record(token_of(&renewed), 100, "unverified", now)
                .await
                .unwrap()
        );
        assert_eq!(restarted.outbox().await.unwrap()[0]["status"], "uncertain");
    }
    #[tokio::test]
    async fn weekly_ties_missing_days_boundaries_and_restarts() {
        let s = service(true).await;
        let opens = DateTime::parse_from_rfc3339("2026-10-05T12:00:00Z")
            .unwrap()
            .timestamp();
        let p = Puzzle {
            key: "daily-001".into(),
            opens,
            closes: opens + 86400,
        };
        for user in ["20", "3", "100"] {
            let link = s.issue(user, "222", "333", &p, opens + 1).await.unwrap();
            s.record(
                token_of(&link),
                if user == "100" { 10 } else { 100 },
                "unverified",
                opens + 1,
            )
            .await
            .unwrap();
        }
        let monday_early = DateTime::parse_from_rfc3339("2026-10-12T12:59:00Z")
            .unwrap()
            .with_timezone(&Utc);
        s.enqueue_weeks(monday_early).await.unwrap();
        assert_eq!(s.outbox().await.unwrap().as_array().unwrap().len(), 3);
        let monday_post = DateTime::parse_from_rfc3339("2026-10-12T13:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        s.enqueue_weeks(monday_post).await.unwrap();
        s.enqueue_weeks(monday_post + Duration::days(1))
            .await
            .unwrap();
        let items = s.outbox().await.unwrap();
        assert_eq!(items.as_array().unwrap().len(), 4);
        let text = items[3]["message"]["content"].as_str().unwrap();
        assert!(text.contains("1. <@3> — 100"));
        assert!(text.contains("1. <@20> — 100"));
        assert!(text.contains("3. <@100> — 10"));
        assert_eq!(items[3]["message"]["allowed_mentions"], json!({"parse":[]}));
    }
    #[test]
    fn weekly_calendar_handles_dst() {
        let summer = DateTime::parse_from_rfc3339("2026-10-12T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono_tz::America::Toronto);
        let winter = DateTime::parse_from_rfc3339("2026-11-09T14:00:00Z")
            .unwrap()
            .with_timezone(&chrono_tz::America::Toronto);
        assert_eq!(summer.time(), winter.time());
        assert_eq!(summer.hour(), 9);
        assert_eq!(
            week_start(NaiveDate::from_ymd_opt(2026, 10, 11).unwrap()).to_string(),
            "2026-10-05"
        );
    }
    #[tokio::test]
    async fn bot_origin_never_serves_third_party_game() {
        let s = service(false).await;

        let response = page(State(s.clone())).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert!(
            response.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert_eq!(
            blocked_proxy().await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    #[tokio::test]
    async fn http_fixture_completes_whole_round_without_client_score_or_identity() {
        crate::install_rustls_crypto_provider();
        let s = service(true).await;
        let link = s.preview_link("111", "222", "333").await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = s.routes();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let url = format!("http://{address}/krillion/complete");
        let auth = format!("Bearer {}", token_of(&link));
        let answers = json!({"answers":["2","3","4","5","6","7","8"]});
        let response = client
            .post(&url)
            .header("authorization", &auth)
            .json(&answers)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let data: Value = response.json().await.unwrap();
        assert_eq!(data["score"], 700);
        assert_eq!(data["created"], true);
        let second: Value = client
            .post(&url)
            .header("authorization", &auth)
            .json(&answers)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(second["created"], false);
        assert_eq!(
            client
                .post(&url)
                .header("authorization", &auth)
                .json(
                    &json!({"answers":["2","3","4","5","6","7","8"],"user_id":"999","score":9999})
                )
                .send()
                .await
                .unwrap()
                .status(),
            422
        );
        assert_eq!(
            client
                .post(&url)
                .json(&answers)
                .send()
                .await
                .unwrap()
                .status(),
            409
        );
        assert_eq!(s.outbox().await.unwrap().as_array().unwrap().len(), 1);
        server.abort();
    }
    use chrono::Timelike;
}

pub(crate) fn configured() -> Result<bool> {
    env_bool(
        "KRILLION_ENABLED",
        std::env::var_os("KRILLION_CONFIG").is_some(),
    )
}
pub(crate) fn check_channel_configuration() -> Result<bool> {
    if !configured()? {
        return Ok(true);
    }
    match game::Channels::from_env() {
        Ok(_) => Ok(true),
        Err(error) => {
            tracing::error!(%error, "Krillion disabled because its dedicated channel is missing or invalid; regular bot features continue");
            Ok(false)
        }
    }
}
fn origin_host(value: &str) -> Result<String> {
    let u = reqwest::Url::parse(value).map_err(|_| invalid())?;
    if u.scheme() != "https"
        || u.host_str().is_none()
        || u.port().is_some()
        || u.path() != "/"
        || u.query().is_some()
        || u.fragment().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err(Error::Config("Production Krillion origins must be HTTPS origins without credentials, ports, or paths".into()));
    }
    Ok(u.host_str().unwrap().to_ascii_lowercase())
}
pub(crate) fn preflight() -> Result<()> {
    if !configured()? {
        return Ok(());
    }
    for key in [
        "DISCORD_APPLICATION_ID",
        "DISCORD_PUBLIC_KEY",
        "DISCORD_BOT_TOKEN",
        "DISCORD_GUILD_ID",
        "TURSO_DATABASE_URL",
        "TURSO_AUTH_TOKEN",
    ] {
        if std::env::var(key).ok().is_none_or(|v| v.trim().is_empty()) {
            return Err(Error::Config(format!("Krillion requires existing {key}")));
        }
    }
    for key in ["DISCORD_APPLICATION_ID", "DISCORD_GUILD_ID"] {
        if std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .is_none_or(|n| n == 0)
        {
            return Err(Error::Config(format!(
                "{key} must be a positive Discord ID"
            )));
        }
    }
    if std::env::var("DISCORD_PUBLIC_KEY")
        .ok()
        .and_then(|v| hex::decode(v).ok())
        .is_none_or(|v| v.len() != 32)
    {
        return Err(Error::Config(
            "DISCORD_PUBLIC_KEY must be the existing 32-byte public verification key".into(),
        ));
    }
    let game = std::env::var("KRILLION_PROXY_ORIGIN").map_err(|_| {
        Error::Config("Set KRILLION_PROXY_ORIGIN to the existing Fly HTTPS origin".into())
    })?;
    origin_host(&game)?;
    if let Ok(bot) = std::env::var("KRILLION_BOT_ORIGIN") {
        origin_host(&bot)?;
    }
    game::Channels::from_env()?;
    Ok(())
}
pub(crate) fn isolate_hosts(app: Router, service: Option<Arc<KrillionService>>) -> Result<Router> {
    let game_origin = service
        .as_ref()
        .map(|s| s.origin.clone())
        .or_else(|| std::env::var("KRILLION_PROXY_ORIGIN").ok());
    let Some(game_origin) = game_origin else {
        return Ok(app);
    };
    let bot = origin_host(&std::env::var("KRILLION_BOT_ORIGIN").unwrap_or(game_origin.clone()))?;
    let game = origin_host(&game_origin)?;
    let proxy = match service {
        Some(service) => proxy::routes(service),
        None => Router::new().fallback(|| async {
            secure(
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Krillion is temporarily disabled.",
                )
                    .into_response(),
            )
        }),
    };
    Ok(if bot == game {
        shared_origin_router(app, game, proxy)
    } else {
        host_router(app, bot, game, proxy)
    })
}
fn stateless_bot_route(request: &axum::extract::Request) -> bool {
    let read = matches!(
        request.method(),
        &axum::http::Method::GET | &axum::http::Method::HEAD
    );
    matches!(
        (request.method(), request.uri().path()),
        (
            &axum::http::Method::GET | &axum::http::Method::HEAD,
            "/health" | "/ready"
        ) | (&axum::http::Method::POST, "/discord/interactions")
    ) || (read && crate::wrapped::ROUTES.contains(&request.uri().path()))
}
// Shared-origin mode has NO ambient browser authentication. Only these stateless routes reach
// the bot; /discord/interactions independently verifies Discord's Ed25519 signature, and the
// /wrapped page is static while /wrapped/data requires a signed bearer token (no cookies). A future
// browser/admin route stays unreachable until the operator configures a separate bot origin.
fn shared_origin_router(app: Router, host: String, proxy: Router) -> Router {
    use axum::{
        extract::Request,
        middleware::{self, Next},
    };
    use tower::ServiceExt;
    app.layer(middleware::from_fn(move |request: Request, next: Next| {
        let host = host.clone();
        let proxy = proxy.clone();
        async move {
            let incoming = request
                .headers()
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            if stateless_bot_route(&request)
                && (incoming == host || matches!(request.uri().path(), "/health" | "/ready"))
            {
                return next.run(request).await;
            }
            if incoming != host {
                return secure((StatusCode::MISDIRECTED_REQUEST, "Unknown host").into_response());
            }
            proxy
                .oneshot(request)
                .await
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
    }))
}
fn host_router(app: Router, bot: String, game: String, proxy: Router) -> Router {
    use axum::{
        extract::Request,
        middleware::{self, Next},
    };
    use tower::ServiceExt;
    app.layer(middleware::from_fn(move |request: Request, next: Next| {
        let bot = bot.clone();
        let game = game.clone();
        let proxy = proxy.clone();
        async move {
            let host = request
                .headers()
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            if host == game {
                return proxy
                    .oneshot(request)
                    .await
                    .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
            }
            // Internal Fly health checks need no public hostname. Never permit another route here.
            if host == bot
                || (request.method() == axum::http::Method::GET
                    && matches!(request.uri().path(), "/health" | "/ready"))
            {
                return next.run(request).await;
            }
            secure((StatusCode::MISDIRECTED_REQUEST, "Unknown host").into_response())
        }
    }))
}
#[cfg(test)]
mod deployment_tests {
    use super::*;
    use tower::ServiceExt;
    #[tokio::test]
    async fn proxy_host_cannot_reach_bot_routes_and_bot_host_cannot_reach_bridge() {
        let bot = Router::new().route("/secret", get(|| async { "bot-secret" }));
        let game = Router::new().route("/_ccc/bridge.js", get(|| async { "bridge" }));
        let router = host_router(bot, "bot.test".into(), "game.test".into(), game);
        for (host, path, status) in [
            ("bot.test", "/secret", 200),
            ("game.test", "/secret", 404),
            ("bot.test", "/_ccc/bridge.js", 404),
            ("game.test", "/_ccc/bridge.js", 200),
            ("evil.test", "/secret", 421),
        ] {
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(path)
                        .header("host", host)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
        }
        for bad in [
            "http://game.test",
            "https://user:secret@game.test",
            "https://game.test/route",
            "https://game.test:8443",
            "https://game.test?url=x",
        ] {
            assert!(origin_host(bad).is_err())
        }
    }
    #[tokio::test]
    async fn shared_fly_origin_exposes_only_signed_stateless_bot_routes_and_game() {
        let bot = Router::new()
            .route("/health", get(|| async { "ok" }))
            .route("/ready", get(|| async { "ok" }))
            .route(
                "/discord/interactions",
                post(|| async { StatusCode::UNAUTHORIZED }),
            )
            .route("/future-admin", get(|| async { "secret" }));
        let proxy = Router::new().route("/_ccc/bridge.js", get(|| async { "bridge" }));
        let router = shared_origin_router(bot, "bot.fly.dev".into(), proxy);
        for (method, path, status) in [
            ("GET", "/health", 200),
            ("GET", "/ready", 200),
            ("POST", "/discord/interactions", 401),
            ("GET", "/future-admin", 404),
            ("GET", "/_ccc/bridge.js", 200),
        ] {
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(method)
                        .uri(path)
                        .header("host", "bot.fly.dev")
                        .header("cookie", "admin=forged")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
        }
    }
}
