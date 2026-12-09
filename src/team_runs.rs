//! Raider.IO recent-run collector. This consent roster is separate from addon keys.
use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, path::PathBuf, time::Duration};
use tracing::{info, warn};

const API: &str = "https://raider.io/api/v1";
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

fn invalid(message: &str) -> Error {
    Error::Config(message.into())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Character {
    region: String,
    name: String,
    realm: String,
}
impl Character {
    fn key(&self) -> Result<String> {
        if !["us", "eu", "kr", "tw", "cn"].contains(&self.region.as_str())
            || self.name.is_empty()
            || self.name.len() > 64
            || !self.name.chars().all(char::is_alphabetic)
            || self.realm.is_empty()
            || self.realm.len() > 128
            || !self
                .realm
                .chars()
                .all(|c| c.is_alphanumeric() || " '-".contains(c))
        {
            return Err(invalid("Invalid run-history character identity"));
        }
        // ASCII folding only: never conflate accented names or connected realms.
        let realm: String = self.realm.chars().filter(|c| !" '-".contains(*c)).collect();
        if realm.is_empty() {
            return Err(invalid("Empty normalized realm"));
        }
        Ok(format!(
            "{}:{}@{}",
            self.region,
            self.name.to_ascii_lowercase(),
            realm.to_ascii_lowercase()
        ))
    }
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Config {
    target: Character,
    roster: Vec<Character>,
    #[serde(default = "default_interval")]
    interval_seconds: u64,
}
fn default_interval() -> u64 {
    600
}
impl Config {
    fn validate(&self) -> Result<()> {
        if !(60..=86400).contains(&self.interval_seconds) {
            return Err(invalid("Run polling interval must be 60..86400 seconds"));
        }
        let members = self
            .roster
            .iter()
            .map(Character::key)
            .collect::<Result<HashSet<_>>>()?;
        if self.roster.len() != 6 || members.len() != 6 || !members.contains(&self.target.key()?) {
            return Err(invalid(
                "Run roster requires six distinct region/name/realm identities including the target",
            ));
        }
        Ok(())
    }
}
fn config_path() -> PathBuf {
    std::env::var_os("CHUNGUSCHILLERCORD_TEAM_RUNS_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config/wow-team-runs.json"))
}
fn load_config() -> Result<Config> {
    let data = std::fs::read(config_path())?;
    if data.len() > 65536 {
        return Err(invalid("Run configuration too large"));
    }
    let config: Config = serde_json::from_slice(&data)
        .map_err(|_| invalid("Invalid run-history JSON configuration"))?;
    config.validate()?;
    Ok(config)
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
struct Run {
    season: String,
    run_id: i64,
    dungeon: String,
    level: i64,
    completed_at: String,
    status: String,
    timed: Option<bool>,
    clear_time_ms: Option<i64>,
    timer_ms: Option<i64>,
    deaths: Option<i64>,
    source_crawled_at: Option<String>,
    splits: Option<Value>,
    roster: Vec<Character>,
}
fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(|| invalid("Missing or invalid Raider.IO text field"))
}
fn number(value: &Value, name: &str) -> Result<Option<i64>> {
    match value.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| invalid("Invalid Raider.IO numeric field")),
    }
}
fn character(value: &Value) -> Result<Character> {
    let c = Character {
        name: text(value, "name")?.into(),
        region: text(&value["region"], "slug")?.to_ascii_lowercase(),
        realm: text(&value["realm"], "slug")?.into(),
    };
    c.key()?;
    Ok(c)
}
fn qualifying(value: &Value, config: &Config, season: &str, id: i64) -> Result<Option<Run>> {
    config.validate()?;
    if text(value, "season")? != season || number(value, "keystone_run_id")? != Some(id) || id <= 0
    {
        return Err(invalid("Raider.IO run identity mismatch"));
    }
    if !value["deleted_at"].is_null() || value["status"].as_str() != Some("finished") {
        return Ok(None);
    }
    let Some(roster) = value["roster"].as_array() else {
        return Ok(None);
    };
    if roster.len() != 5 {
        return Ok(None);
    }
    let allowed = config
        .roster
        .iter()
        .map(Character::key)
        .collect::<Result<HashSet<_>>>()?;
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    for member in roster {
        let Ok(c) = character(&member["character"]) else {
            return Ok(None);
        };
        let key = c.key()?;
        if !allowed.contains(&key) || !seen.insert(key) {
            return Ok(None);
        }
        // Persist the consented spelling, never raw profile/gear/guild payloads.
        members.push(
            config
                .roster
                .iter()
                .find(|m| m.key().ok() == c.key().ok())
                .unwrap()
                .clone(),
        );
    }
    if !seen.contains(&config.target.key()?) {
        return Ok(None);
    }
    members.sort_by_key(|m| m.key().unwrap());
    let completed = DateTime::parse_from_rfc3339(text(value, "completed_at")?)
        .map_err(|_| invalid("Invalid Raider.IO completion timestamp"))?
        .with_timezone(&Utc)
        .to_rfc3339();
    let level = number(value, "mythic_level")?
        .filter(|n| *n > 0 && *n <= 1000)
        .ok_or_else(|| invalid("Missing run level"))?;
    let clear = number(value, "clear_time_ms")?;
    let timer = number(value, "keystone_time_ms")?;
    let chests = number(value, "num_chests")?;
    let timed = chests.map(|n| n > 0);
    // Logged death count measures recorded deaths, not guaranteed complete telemetry.
    let deaths = value["logged_details"]["deaths"]
        .as_array()
        .map(|a| a.len() as i64);
    // Strip player-level encounter rosters and death identities. Keep source timings only.
    let splits = value["logged_details"]["encounters"]
        .as_array()
        .map(|entries| {
            Value::Array(
                entries
                    .iter()
                    .filter(|e| e["is_success"].as_bool() == Some(true))
                    .map(|e| {
                        let mut safe = serde_json::Map::new();
                        for field in [
                            "id",
                            "pull_started_at",
                            "pull_ended_at",
                            "duration_ms",
                            "approximate_relative_started_at",
                            "approximate_relative_ended_at",
                        ] {
                            if let Some(v) = e
                                .get(field)
                                .filter(|v| v.is_number() || v.is_string() || v.is_null())
                            {
                                safe.insert(field.into(), v.clone());
                            }
                        }
                        if let Some(boss) = e.get("boss").and_then(Value::as_object) {
                            safe.insert(
                                "boss".into(),
                                Value::Object(
                                    boss.iter()
                                        .filter(|(k, v)| {
                                            ["id", "name"].contains(&k.as_str())
                                                && (v.is_string() || v.is_number())
                                        })
                                        .map(|(k, v)| (k.clone(), v.clone()))
                                        .collect(),
                                ),
                            );
                        }
                        Value::Object(safe)
                    })
                    .collect(),
            )
        });
    Ok(Some(Run {
        season: season.into(),
        run_id: id,
        dungeon: text(&value["dungeon"], "name")?.into(),
        level,
        completed_at: completed,
        status: "finished".into(),
        timed,
        clear_time_ms: clear,
        timer_ms: timer,
        deaths,
        source_crawled_at: None,
        splits,
        roster: members,
    }))
}

// The live endpoint's run_id is the linked combat-log ID, not the normal run ID.
fn merge_live_telemetry(run: &mut Run, response: &Value, config: &Config) -> Result<()> {
    let live = qualifying(&response["keystoneRun"], config, &run.season, run.run_id)?
        .ok_or_else(|| invalid("Live telemetry run does not match consent"))?;
    if live.dungeon != run.dungeon
        || live.level != run.level
        || live.completed_at != run.completed_at
        || live.roster != run.roster
    {
        return Err(invalid("Live telemetry differs from verified run identity"));
    }
    if run.deaths.is_none() {
        run.deaths = live.deaths;
    }
    if run.splits.is_none() {
        run.splits = live.splits;
    }
    Ok(())
}

#[derive(Clone)]
struct Collector {
    api: String,
    database: Option<BotDatabase>,
    client: reqwest::Client,
}
impl Collector {
    fn new(database: Option<BotDatabase>) -> Result<Self> {
        Ok(Self {
            api: API.into(),
            database,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("chunguschillercord-team-runs/0.1")
                .build()?,
        })
    }
    async fn get(&self, endpoint: &str, params: &[(&str, String)]) -> Result<Value> {
        let mut response = self
            .client
            .get(format!("{}/{endpoint}", self.api))
            .query(params)
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > MAX_RESPONSE {
                return Err(invalid("Raider.IO response exceeds size limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| invalid("Malformed Raider.IO JSON response"))
    }
    async fn poll(&self, config: &Config) -> Result<Vec<Run>> {
        config.validate()?;
        let profile = self
            .get(
                "characters/profile",
                &[
                    ("region", config.target.region.clone()),
                    ("realm", config.target.realm.clone()),
                    ("name", config.target.name.clone()),
                    ("fields", "mythic_plus_recent_runs".into()),
                ],
            )
            .await?;
        let profile_identity = Character {
            name: text(&profile, "name")?.into(),
            realm: text(&profile, "realm")?.into(),
            region: text(&profile, "region")?.into(),
        };
        if profile_identity.key()? != config.target.key()? {
            return Err(invalid("Raider.IO profile identity mismatch"));
        }
        let recent = profile["mythic_plus_recent_runs"]
            .as_array()
            .ok_or_else(|| invalid("Missing Raider.IO recent runs"))?;
        if recent.len() > 10 {
            return Err(invalid(
                "Raider.IO recent-run contract changed; refusing partial processing",
            ));
        }
        let mut accepted = Vec::new();
        let mut seen = HashSet::new();
        let mut failures = 0;
        for summary in recent {
            let id = number(summary, "keystone_run_id")?
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("Missing source run ID"))?;
            // API IDs are unique within a season, not globally. Validate the fixed URL origin/path.
            let url = reqwest::Url::parse(text(summary, "url")?)
                .map_err(|_| invalid("Invalid source run URL"))?;
            let segments: Vec<_> = url
                .path_segments()
                .ok_or_else(|| invalid("Invalid run URL"))?
                .collect();
            if url.scheme() != "https"
                || url.host_str() != Some("raider.io")
                || segments.len() != 3
                || segments[0] != "mythic-plus-runs"
                || !segments[1].starts_with("season-")
                || !segments[1]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                return Err(invalid("Invalid source season URL"));
            }
            let season = segments[1];
            if !seen.insert((season.to_owned(), id)) {
                continue;
            }
            let result = async {
                let detail = self
                    .get(
                        "mythic-plus/run-details",
                        &[("season", season.into()), ("id", id.to_string())],
                    )
                    .await?;
                let Some(mut run) = qualifying(&detail, config, season, id)? else {
                    return Ok(None);
                };
                if (run.deaths.is_none() || run.splits.is_none())
                    && let Some(logged_id) = number(&detail, "logged_run_id")?.filter(|id| *id > 0)
                {
                    let telemetry = self.get("live-tracking/user/activity/mythic-plus",
                        &[("season",season.into()),("run_id",logged_id.to_string())]).await;
                    match telemetry {
                        Ok(value) => {
                            if merge_live_telemetry(&mut run, &value, config).is_err() {
                                warn!("Linked live telemetry failed identity/consent validation; retaining verified run with missing metrics");
                            }
                        }
                        Err(_) => warn!("Linked live telemetry unavailable; retaining verified run and retrying next poll"),
                    }
                }
                Ok::<_, Error>(Some(run))
            }
            .await;
            match result {
                Ok(Some(mut run)) => {
                    run.source_crawled_at = profile
                        .get("last_crawled_at")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|t| t.with_timezone(&Utc).to_rfc3339());
                    if let Some(db) = &self.database {
                        // Consent can change while HTTP or cloud requests are in flight.
                        let current = load_config()?;
                        store(db, &current, &run).await?;
                    }
                    accepted.push(run);
                }
                Ok(None) => {}
                Err(_) => {
                    failures += 1;
                    warn!("Raider.IO run detail unavailable or invalid; will retry next poll");
                }
            }
        }
        info!(
            recent_count = recent.len(),
            qualifying_count = accepted.len(),
            detail_failures = failures,
            "Team run poll completed; source window is ten current-season runs"
        );
        if failures > 0 {
            return Err(invalid(
                "One or more run details failed; successful qualifying rows are retained; retry next poll",
            ));
        }
        Ok(accepted)
    }
}
async fn store(database: &BotDatabase, config: &Config, run: &Run) -> Result<()> {
    // Defense in depth: direct callers cannot bypass consent or cardinality.
    config.validate()?;
    let allowed = config
        .roster
        .iter()
        .map(Character::key)
        .collect::<Result<HashSet<_>>>()?;
    let members = run
        .roster
        .iter()
        .map(Character::key)
        .collect::<Result<HashSet<_>>>()?;
    if run.roster.len() != 5
        || members.len() != 5
        || !members.is_subset(&allowed)
        || !members.contains(&config.target.key()?)
    {
        return Err(invalid("Run roster failed database consent validation"));
    }
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let roster =
        serde_json::to_string(&run.roster).map_err(|_| invalid("Invalid roster serialization"))?;
    let now = Utc::now().to_rfc3339();
    let splits = run.splits.as_ref().map(Value::to_string);
    let changed = conn.execute("INSERT INTO wow_team_runs (source,season,run_id,dungeon,mythic_level,completed_at,status,timed,clear_time_ms,timer_ms,logged_deaths,boss_splits_json,roster_json,source_crawled_at,first_seen_at,last_seen_at)
        VALUES ('raiderio',?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
        ON CONFLICT(source,season,run_id) DO UPDATE SET last_seen_at=excluded.last_seen_at,
        source_crawled_at=COALESCE(excluded.source_crawled_at,wow_team_runs.source_crawled_at),
        timed=COALESCE(excluded.timed,wow_team_runs.timed),
        clear_time_ms=COALESCE(excluded.clear_time_ms,wow_team_runs.clear_time_ms),
        timer_ms=COALESCE(excluded.timer_ms,wow_team_runs.timer_ms),
        logged_deaths=COALESCE(excluded.logged_deaths,wow_team_runs.logged_deaths),
        boss_splits_json=COALESCE(excluded.boss_splits_json,wow_team_runs.boss_splits_json)
        WHERE wow_team_runs.roster_json=excluded.roster_json AND wow_team_runs.completed_at=excluded.completed_at
        AND wow_team_runs.mythic_level=excluded.mythic_level AND wow_team_runs.dungeon=excluded.dungeon",
        turso::params![run.season.clone(), run.run_id, run.dungeon.clone(), run.level,run.completed_at.clone(),run.status.clone(),
            run.timed.map(i64::from),run.clear_time_ms,run.timer_ms,run.deaths,splits,roster,run.source_crawled_at.clone(),now.clone(),now]).await?;
    if changed != 1 {
        return Err(invalid(
            "Conflicting Raider.IO run identity; existing row preserved",
        ));
    }
    // Always push, even for repeated rows: retries recover a previously failed push.
    database.push().await?;
    Ok(())
}

pub(crate) fn initialize(database: Option<BotDatabase>) -> Result<()> {
    match std::env::var("WOW_TEAM_RUNS_ENABLED").as_deref() {
        Err(_) | Ok("0") | Ok("false") => {
            info!("Team run polling disabled (WOW_TEAM_RUNS_ENABLED)");
            return Ok(());
        }
        Ok("1") | Ok("true") => {}
        _ => return Err(invalid("WOW_TEAM_RUNS_ENABLED must be true/false or 1/0")),
    }
    let config = load_config()?;
    let database = database
        .ok_or_else(|| invalid("Team run polling requires the existing Turso configuration"))?;
    let collector = Collector::new(Some(database))?;
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(config.interval_seconds));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            // Reload on every tick so revoked consent is applied without a restart.
            match load_config() {
                Ok(current) => {
                    if current.interval_seconds != config.interval_seconds {
                        warn!("Polling interval change requires backend restart");
                    }
                    if collector.poll(&current).await.is_err() {
                        warn!(
                            "Team run poll failed; no unverified data will be stored; retry at next interval"
                        );
                    }
                }
                Err(_) => warn!("Team run configuration invalid or missing; poll skipped"),
            }
        }
    });
    Ok(())
}

pub(crate) async fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("preview") | Some("sync") if args.len() == 1 => {
            let config = load_config()?;
            let database = if args[0] == "sync" {
                Some(BotDatabase::required_from_env().await?)
            } else {
                None
            };
            let runs = Collector::new(database)?.poll(&config).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&runs).map_err(|_| invalid("Cannot format runs"))?
            );
            Ok(())
        }
        Some("show") if args.len() == 1 => {
            let database = BotDatabase::required_from_env().await?;
            let _guard = database.lock().await;
            database.pull().await?;
            let conn = database.connect().await?;
            let mut rows=conn.query("SELECT season,run_id,dungeon,mythic_level,completed_at,timed,logged_deaths,boss_splits_json,source_crawled_at,first_seen_at,last_seen_at FROM wow_team_runs ORDER BY completed_at DESC LIMIT 100",()).await?;
            let mut output = Vec::new();
            while let Some(row) = rows.next().await? {
                output.push(json!({"season":row.get::<String>(0)?,"run_id":row.get::<i64>(1)?,"dungeon":row.get::<String>(2)?,"level":row.get::<i64>(3)?,"completed_at":row.get::<String>(4)?,"timed":row.get::<Option<i64>>(5)?.map(|n|n==1),"logged_deaths":row.get::<Option<i64>>(6)?,"boss_splits_json":row.get::<Option<String>>(7)?,"source_crawled_at":row.get::<Option<String>>(8)?,"first_seen_at":row.get::<String>(9)?,"last_seen_at":row.get::<String>(10)?}));
            }
            println!("{}", serde_json::to_string_pretty(&output).unwrap());
            Ok(())
        }
        _ => Err(invalid(
            "Usage: --team-runs preview|sync|show (one-shot; does not start bot or Discord jobs)",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture_config() -> Config {
        let roster = (0..6)
            .map(|i| Character {
                region: "us".into(),
                name: format!("Player{}", char::from(b'A' + i)),
                realm: if i == 5 { "Sargeras" } else { "Zul'jin" }.into(),
            })
            .collect::<Vec<_>>();
        Config {
            target: roster[0].clone(),
            roster,
            interval_seconds: 600,
        }
    }
    fn detail(c: &Config) -> Value {
        json!({"season":"season-fixture","keystone_run_id":42,"status":"finished","dungeon":{"name":"Fixture Dungeon"},"mythic_level":18,"completed_at":"2026-09-30T03:01:16Z","clear_time_ms":1808158,"keystone_time_ms":1800999,"num_chests":0,"roster":c.roster.iter().take(5).map(|m| json!({"character":{"name":m.name,"realm":{"slug":m.realm},"region":{"slug":m.region}}})).collect::<Vec<_>>()})
    }
    #[test]
    fn exact_consent_and_distinct_roster() {
        let c = fixture_config();
        let v = detail(&c);
        assert!(qualifying(&v, &c, "season-fixture", 42).unwrap().is_some());
        for field in ["name", "realm", "region"] {
            let mut bad = v.clone();
            match field {
                "name" => bad["roster"][1]["character"]["name"] = json!("Stranger"),
                "realm" => bad["roster"][1]["character"]["realm"]["slug"] = json!("Sargeras"),
                _ => bad["roster"][1]["character"]["region"]["slug"] = json!("eu"),
            };
            assert!(
                qualifying(&bad, &c, "season-fixture", 42)
                    .unwrap()
                    .is_none()
            );
        }
        let mut duplicate = v.clone();
        duplicate["roster"][1] = duplicate["roster"][0].clone();
        assert!(
            qualifying(&duplicate, &c, "season-fixture", 42)
                .unwrap()
                .is_none()
        );
        let mut no_target = v.clone();
        no_target["roster"][0] = json!({"character":{"name":c.roster[5].name,"realm":{"slug":"Sargeras"},"region":{"slug":"us"}}});
        assert!(
            qualifying(&no_target, &c, "season-fixture", 42)
                .unwrap()
                .is_none()
        );
        let mut with_sixth = v.clone();
        with_sixth["roster"][1] = no_target["roster"][0].clone();
        assert!(
            qualifying(&with_sixth, &c, "season-fixture", 42)
                .unwrap()
                .is_some()
        );
        let mut six = v.clone();
        six["roster"]
            .as_array_mut()
            .unwrap()
            .push(no_target["roster"][0].clone());
        assert!(
            qualifying(&six, &c, "season-fixture", 42)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn nullable_metrics_and_safe_splits() {
        let c = fixture_config();
        let mut v = detail(&c);
        let run = qualifying(&v, &c, "season-fixture", 42).unwrap().unwrap();
        assert_eq!(run.timed, Some(false));
        assert_eq!(run.deaths, None);
        assert_eq!(run.splits, None);
        v["logged_details"] = json!({"deaths":[{"character_id":999}],"encounters":[{"id":1,"is_success":true,"duration_ms":12345,"approximate_relative_ended_at":54321,"boss":{"id":1,"name":"Fixture Boss"},"roster":["PRIVATE"]},{"id":2,"is_success":false}]});
        let run = qualifying(&v, &c, "season-fixture", 42).unwrap().unwrap();
        assert_eq!(run.deaths, Some(1));
        assert_eq!(run.splits.as_ref().unwrap().as_array().unwrap().len(), 1);
        assert!(!run.splits.unwrap().to_string().contains("PRIVATE"));
        v.as_object_mut().unwrap().remove("num_chests");
        assert_eq!(
            qualifying(&v, &c, "season-fixture", 42)
                .unwrap()
                .unwrap()
                .timed,
            None
        );
        v["clear_time_ms"] = json!(-1);
        assert!(qualifying(&v, &c, "season-fixture", 42).is_err());
    }
    #[test]
    fn identities_configuration_and_source_validation() {
        let c = fixture_config();
        c.validate().unwrap();
        let mut invalid = c.clone();
        invalid.roster.pop();
        assert!(invalid.validate().is_err());
        let mut invalid = c.clone();
        invalid.roster[1] = invalid.roster[0].clone();
        assert!(invalid.validate().is_err());
        let mut invalid = c.clone();
        invalid.interval_seconds = 0;
        assert!(invalid.validate().is_err());
        let mut a = c.target.clone();
        a.name = "Éxample".into();
        let mut b = a.clone();
        b.name = "Example".into();
        assert_ne!(a.key().unwrap(), b.key().unwrap());
        assert!(qualifying(&detail(&c), &c, "season-other", 42).is_err());
        assert!(qualifying(&detail(&c), &c, "season-fixture", 43).is_err());
        let mut v = detail(&c);
        v["completed_at"] = json!("oops");
        assert!(qualifying(&v, &c, "season-fixture", 42).is_err());
        v = detail(&c);
        v["deleted_at"] = json!("2026-09-30T04:00:00Z");
        assert!(qualifying(&v, &c, "season-fixture", 42).unwrap().is_none());
    }
    #[tokio::test]
    async fn restart_safe_dedup_and_database_defense() {
        let path = std::env::temp_dir().join(format!(
            "ccc-team-runs-test-{}-{}.db",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let c = fixture_config();
        let mut run = qualifying(&detail(&c), &c, "season-fixture", 42)
            .unwrap()
            .unwrap();
        {
            let db = BotDatabase::new_local(&path).await.unwrap();
            store(&db, &c, &run).await.unwrap();
            store(&db, &c, &run).await.unwrap();
        }
        let db = BotDatabase::new_local(&path).await.unwrap();
        run.deaths = Some(3);
        store(&db, &c, &run).await.unwrap();
        let conn = db.connect().await.unwrap();
        let row = conn
            .query("SELECT COUNT(*),MAX(logged_deaths) FROM wow_team_runs", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 1);
        assert_eq!(row.get::<i64>(1).unwrap(), 3);
        let mut conflict = run.clone();
        conflict.dungeon = "Conflicting dungeon".into();
        assert!(store(&db, &c, &conflict).await.is_err());
        run.deaths = None;
        store(&db, &c, &run).await.unwrap();
        let row = conn
            .query("SELECT logged_deaths FROM wow_team_runs", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 3);
        run.season = "season-other".into();
        store(&db, &c, &run).await.unwrap();
        let row = conn
            .query("SELECT COUNT(*) FROM wow_team_runs", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 2);
        run.roster[1].name = "Stranger".into();
        assert!(store(&db, &c, &run).await.is_err());
        drop(conn);
        drop(db);
        let _ = std::fs::remove_file(&path);
        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
    #[tokio::test]
    async fn http_collector_validates_profile_details_and_failures() {
        use axum::{Json, Router, routing::get};
        let config = fixture_config();
        let value = detail(&config);
        let profile = json!({"name":config.target.name,"region":"us","realm":"Zul'jin",
            "last_crawled_at":"2026-09-30T04:00:00Z",
            "mythic_plus_recent_runs":[{"keystone_run_id":42,"url":"https://raider.io/mythic-plus-runs/season-fixture/42-fixture"}]});
        let app = Router::new()
            .route(
                "/characters/profile",
                get(move || {
                    let profile = profile.clone();
                    async move { Json(profile) }
                }),
            )
            .route(
                "/mythic-plus/run-details",
                get(move || {
                    let value = value.clone();
                    async move { Json(value) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut collector = Collector::new(None).unwrap();
        collector.api = format!("http://{addr}");
        let runs = collector.poll(&config).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].source_crawled_at.as_deref(),
            Some("2026-09-30T04:00:00+00:00")
        );
        let mut wrong = config.clone();
        wrong.target.name = "Other".into();
        wrong.roster[0] = wrong.target.clone();
        assert!(collector.poll(&wrong).await.is_err());
        assert!(collector.get("missing-endpoint", &[]).await.is_err());
        server.abort();
    }
    #[tokio::test]
    async fn live_telemetry_uses_linked_id_and_preserves_consent() {
        use axum::{Json, Router, extract::Query, routing::get};
        use std::collections::HashMap;
        let config = fixture_config();
        let mut value = detail(&config);
        value["logged_run_id"] = json!(900);
        let profile = json!({"name":config.target.name,"region":"us","realm":"Zul'jin",
            "mythic_plus_recent_runs":[{"keystone_run_id":42,"url":"https://raider.io/mythic-plus-runs/season-fixture/42-fixture"}]});
        let mut live = detail(&config);
        // Shape and timing values observed in the logged public control; identities fictional.
        live["logged_details"] = json!({"deaths":(0..12).map(|_|json!({"character_id":999})).collect::<Vec<_>>(),
            "encounters":[{"id":1,"is_success":true,"duration_ms":170525,"approximate_relative_started_at":438794,"approximate_relative_ended_at":609319,"roster":["PRIVATE"]},
            {"id":2,"is_success":false},{"id":3,"is_success":true},{"id":4,"is_success":true}]});
        let expected = live.clone();
        let app = Router::new()
            .route(
                "/characters/profile",
                get(move || {
                    let v = profile.clone();
                    async move { Json(v) }
                }),
            )
            .route(
                "/mythic-plus/run-details",
                get(move || {
                    let v = value.clone();
                    async move { Json(v) }
                }),
            )
            .route(
                "/live-tracking/user/activity/mythic-plus",
                get(move |Query(p): Query<HashMap<String, String>>| {
                    let v = live.clone();
                    async move {
                        assert_eq!(p.get("run_id").map(String::as_str), Some("900"));
                        assert_eq!(p.get("season").map(String::as_str), Some("season-fixture"));
                        Json(json!({"keystoneRun":v}))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut collector = Collector::new(None).unwrap();
        collector.api = format!("http://{addr}");
        let runs = collector.poll(&config).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].deaths, Some(12));
        assert_eq!(
            runs[0].splits.as_ref().unwrap().as_array().unwrap().len(),
            3
        );
        assert!(
            !runs[0]
                .splits
                .as_ref()
                .unwrap()
                .to_string()
                .contains("PRIVATE")
        );
        server.abort();
        let original = qualifying(&detail(&config), &config, "season-fixture", 42)
            .unwrap()
            .unwrap();
        for mutation in ["id", "roster", "dungeon"] {
            let mut wrong = expected.clone();
            match mutation {
                "id" => wrong["keystone_run_id"] = json!(43),
                "roster" => wrong["roster"][0]["character"]["name"] = json!("Stranger"),
                _ => wrong["dungeon"]["name"] = json!("Other dungeon"),
            }
            let mut run = original.clone();
            assert!(
                merge_live_telemetry(&mut run, &json!({"keystoneRun":wrong}), &config).is_err()
            );
            assert_eq!(run.deaths, None);
            assert_eq!(run.splits, None);
        }
    }
}
