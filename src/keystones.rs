//! Owner-only SavedVariables import. This module never runs a Lua interpreter.
use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

const DEFAULT_RETAIL: &str = "/Applications/World of Warcraft/_retail_";
const DEFAULT_ALLOWLIST: &str = "config/wow-keystones.json";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const STALE_AFTER: i64 = 6 * 60 * 60;
fn invalid(message: &str) -> Error {
    Error::Config(format!("Keystones: {message}"))
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Character {
    name: String,
    realm: String,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Allowlist {
    characters: Vec<Character>,
}
impl Allowlist {
    fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        if bytes.len() > 65536 {
            return Err(invalid("allowlist too large"));
        }
        let list: Self =
            serde_json::from_slice(&bytes).map_err(|_| invalid("invalid allowlist JSON"))?;
        list.keys()?;
        Ok(list)
    }
    fn keys(&self) -> Result<HashSet<String>> {
        if self.characters.len() > 500 {
            return Err(invalid("too many allowlist entries"));
        }
        let mut keys = HashSet::new();
        for c in &self.characters {
            if !keys.insert(identity(&c.name, &c.realm)?) {
                return Err(invalid("duplicate/ambiguous allowlist identity"));
            }
        }
        Ok(keys)
    }
    fn revision(&self) -> Result<String> {
        let mut keys: Vec<_> = self.keys()?.into_iter().collect();
        keys.sort();
        Ok(hex::encode(Sha256::digest(keys.join("\n").as_bytes())))
    }
    fn generated_lua(&self) -> Result<String> {
        let entries: Vec<_> = self
            .characters
            .iter()
            .map(|c| {
                format!(
                    "    {{ name = {}, realm = {} }},",
                    serde_json::to_string(&c.name).unwrap(),
                    serde_json::to_string(&c.realm).unwrap()
                )
            })
            .collect();
        Ok(format!(
            "-- Generated from config/wow-keystones.json. Edit that source, then run scripts/install-wow-addon.py.\nCCCKeyRecorderAllowlist = {{\n{}\n}}\nCCCKeyRecorderAllowlistRevision = \"{}\"\n",
            entries.join("\n"),
            self.revision()?
        ))
    }
    fn permits(&self, name: &str, realm: &str) -> bool {
        identity(name, realm).ok().is_some_and(|key| {
            self.characters
                .iter()
                .any(|c| identity(&c.name, &c.realm).ok().as_ref() == Some(&key))
        })
    }
}
// Deliberately conservative: ASCII folds only; Unicode letters match EXACTLY.
// Composed/decomposed lookalikes, case variants and connected realms never infer consent.
fn identity(name: &str, realm: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > 64
        || realm.is_empty()
        || realm.len() > 128
        || !name.chars().all(char::is_alphabetic)
        || !realm
            .chars()
            .all(|c| c.is_alphabetic() || c.is_ascii_digit() || matches!(c, ' ' | '\'' | '-'))
    {
        return Err(invalid(
            "identity requires an explicit character name and realm",
        ));
    }
    let realm: String = realm
        .chars()
        .filter(|c| !matches!(c, ' ' | '\'' | '-'))
        .collect();
    if realm.is_empty() {
        return Err(invalid("realm is empty"));
    }
    Ok(format!(
        "{}@{}",
        name.to_ascii_lowercase(),
        realm.to_ascii_lowercase()
    ))
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    #[serde(skip)]
    availability_unknown: bool,
    name: String,
    realm: String,
    key_level: i64,
    #[serde(rename = "challengeMapID")]
    challenge_map_id: i64,
    dungeon_name: String,
    observed_at: i64,
    reset_at: i64,
    source: String,
}
impl Snapshot {
    fn validate(&self, now: i64) -> Result<()> {
        identity(&self.name, &self.realm)?;
        if !(0..=100).contains(&self.key_level)
            || !(0..=100000).contains(&self.challenge_map_id)
            || ((self.key_level == 0) != (self.challenge_map_id == 0))
            || !matches!(self.source.as_str(), "OWN" | "PARTY" | "GUILD")
            || self.dungeon_name.is_empty()
            || self.dungeon_name.len() > 256
            || self.dungeon_name.chars().any(char::is_control)
            || self.observed_at < 1_600_000_000
            || self.observed_at > now + 300
            || self.reset_at <= self.observed_at
            || self.reset_at > self.observed_at + 8 * 86400
        {
            return Err(invalid("invalid snapshot fields/timestamps"));
        }
        Ok(())
    }
    fn freshness(&self, now: i64) -> &'static str {
        if self.availability_unknown {
            "own data unavailable; last verified snapshot"
        } else if now >= self.reset_at {
            "expired (weekly reset)"
        } else if now - self.observed_at > STALE_AFTER {
            "stale"
        } else {
            "fresh recorded snapshot"
        }
    }
}

/// /keys uses independent local SQL readers and authoritative consent checks.
pub(crate) struct KeystoneService {
    database: ReportDatabase,
}
enum ReportDatabase {
    Replica {
        cache: std::sync::Arc<crate::keystone_replica::Replica>,
        consent: crate::keystone_sql::Reader,
    },
    #[cfg(test)]
    Local(BotDatabase),
}
impl KeystoneService {
    pub(crate) async fn initialize(
        database: Option<BotDatabase>,
    ) -> Result<Option<std::sync::Arc<Self>>> {
        let Some(database) = database else {
            return Ok(None);
        };
        let consent = crate::keystone_sql::Reader::from_env()?;
        // connect()/stats() acquire the SDK sync mutex; create every reader before jobs start.
        let cache = crate::keystone_replica::Replica::create(&database).await?;
        cache.start(database);
        Ok(Some(std::sync::Arc::new(Self {
            database: ReportDatabase::Replica { cache, consent },
        })))
    }
    pub(crate) async fn prepare_report(&self) -> Result<String> {
        match &self.database {
            ReportDatabase::Replica { cache, consent } => replica_report(cache, consent).await,
            #[cfg(test)]
            ReportDatabase::Local(database) => {
                let list = database_allowlist(database).await?;
                let mut records = active_keys(database, &list, Utc::now().timestamp()).await?;
                let current = database_allowlist(database).await?;
                let now = Utc::now().timestamp();
                records.retain(|r| current.permits(&r.name, &r.realm) && now < r.reset_at);
                let mut message = format_keys(&records, now);
                if records.is_empty() && unknown_owner_count(database, &current).await? > 0 {
                    message.push_str("\nOwn-key data unavailable; absence has not been confirmed.");
                }
                Ok(message)
            }
        }
    }
}
fn decode_consent(json: &str, revision: &str) -> Result<Allowlist> {
    if json.len() > 65536 {
        return Err(invalid("consent exceeds limit"));
    }
    let list: Allowlist =
        serde_json::from_str(json).map_err(|_| invalid("invalid database consent"))?;
    if list.revision()? != revision {
        return Err(invalid("database consent revision mismatch"));
    }
    Ok(list)
}
async fn remote_allowlist(reader: &crate::keystone_sql::Reader) -> Result<Allowlist> {
    match reader.consent().await? {
        Some((json, revision)) => decode_consent(&json, &revision),
        None => Ok(Allowlist { characters: vec![] }),
    }
}
async fn local_allowlist(connection: &turso::Connection) -> Result<Allowlist> {
    let mut rows = connection
        .query(
            "SELECT characters_json,revision FROM wow_keystone_consent WHERE singleton=1",
            (),
        )
        .await?;
    match rows.next().await? {
        Some(row) => decode_consent(&row.get::<String>(0)?, &row.get::<String>(1)?),
        None => Ok(Allowlist { characters: vec![] }),
    }
}
async fn materialize_keys(
    connection: &turso::Connection,
    list: &Allowlist,
    keys: &[String],
    now: i64,
) -> Result<(Vec<Snapshot>, BTreeMap<String, (String, i64)>)> {
    let placeholders = vec!["?"; keys.len()].join(",");
    // One statement reads snapshots and owner availability atomically. No explicit
    // transaction can survive a cancelled Discord read or a Busy error.
    let sql = format!(
        "SELECT s.character_name,s.realm,s.key_level,s.challenge_map_id,s.dungeon_name,s.observed_at,s.reset_at,s.source,s.identity_key,q.state,q.observed_at FROM wow_keystone_snapshots s LEFT JOIN wow_keystone_owner_state q ON q.identity_key=s.identity_key WHERE s.identity_key IN ({placeholders}) AND NOT EXISTS (SELECT 1 FROM wow_keystone_snapshots n WHERE n.identity_key=s.identity_key AND (n.observed_at>s.observed_at OR (n.observed_at=s.observed_at AND CASE n.source WHEN 'OWN' THEN 0 WHEN 'PARTY' THEN 1 ELSE 2 END < CASE s.source WHEN 'OWN' THEN 0 WHEN 'PARTY' THEN 1 ELSE 2 END))) UNION ALL SELECT NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,q.identity_key,q.state,q.observed_at FROM wow_keystone_owner_state q WHERE q.identity_key IN ({placeholders}) AND NOT EXISTS (SELECT 1 FROM wow_keystone_snapshots s WHERE s.identity_key=q.identity_key)"
    );
    let mut args = keys.to_vec();
    args.extend_from_slice(keys);
    let args: Vec<_> = args.into_iter().map(turso::Value::Text).collect();
    let mut cursor = connection.query(&sql, args).await?;
    let mut records = Vec::new();
    let mut quality = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut count = 0;
    while let Some(row) = cursor.next().await? {
        count += 1;
        if count > 500 || row.column_count() != 11 {
            return Err(invalid("invalid combined snapshot/quality bounds"));
        }
        let key: String = row.get(8)?;
        let state = row.get_value(9)?;
        let at = row.get_value(10)?;
        if !matches!((&state, &at), (turso::Value::Null, turso::Value::Null)) {
            let state: String = row.get(9)?;
            let at: i64 = row.get(10)?;
            if !keys.contains(&key)
                || !matches!(state.as_str(), "unknown" | "present" | "absent")
                || at < 1_600_000_000
                || at > now + 300
                || quality.insert(key.clone(), (state, at)).is_some()
            {
                return Err(invalid("invalid quality identity/state/time"));
            }
        }
        if matches!(row.get_value(0)?, turso::Value::Null) {
            for i in 0..8 {
                if !matches!(row.get_value(i)?, turso::Value::Null) {
                    return Err(invalid("invalid owner-only quality row"));
                }
            }
            continue;
        }
        let mut r = Snapshot {
            availability_unknown: false,
            name: row.get(0)?,
            realm: row.get(1)?,
            key_level: row.get(2)?,
            challenge_map_id: row.get(3)?,
            dungeon_name: row.get(4)?,
            observed_at: row.get(5)?,
            reset_at: row.get(6)?,
            source: row.get(7)?,
        };
        r.validate(now)?;
        if identity(&r.name, &r.realm)? != key
            || !list.permits(&r.name, &r.realm)
            || !seen.insert(key.clone())
        {
            return Err(invalid("database read boundary denied identity"));
        }
        r.availability_unknown = quality
            .get(&key)
            .is_some_and(|(state, at)| state == "unknown" && *at >= r.observed_at);
        if r.key_level > 0 && now < r.reset_at {
            records.push(r);
        }
    }
    Ok((records, quality))
}
async fn replica_report(
    cache: &std::sync::Arc<crate::keystone_replica::Replica>,
    reader: &crate::keystone_sql::Reader,
) -> Result<String> {
    cache.require_fresh()?;
    let lease = cache.lease()?;
    let now = Utc::now().timestamp();
    let (mut records, quality) = crate::keystone_replica::read_with_retry(|| async {
        let list = local_allowlist(&lease).await?;
        let mut keys: Vec<_> = list.keys()?.into_iter().collect();
        keys.sort();
        if keys.is_empty() {
            return Ok((Vec::new(), BTreeMap::new()));
        }
        materialize_keys(&lease, &list, &keys, now).await
    })
    .await
    .map_err(|e| {
        if matches!(e, Error::Database(_)) {
            invalid("local SQL snapshot materialization failed; retry shortly")
        } else {
            e
        }
    })?;
    drop(lease);
    // The one uncached authoritative check is last: revocations override local replica lag.
    let current = remote_allowlist(reader).await?;
    let health = cache.require_fresh()?;
    let now = Utc::now().timestamp();
    records.retain(|r| current.permits(&r.name, &r.realm) && now < r.reset_at);
    records.sort_by(|a, b| {
        b.key_level
            .cmp(&a.key_level)
            .then_with(|| a.dungeon_name.cmp(&b.dungeon_name))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.realm.cmp(&b.realm))
    });
    let mut message = format_keys(&records, now);
    if records.is_empty()
        && current.keys()?.iter().any(|key| {
            quality
                .get(key)
                .is_some_and(|(state, _)| state == "unknown")
        })
    {
        message.push_str("\nOwn-key data unavailable; absence has not been confirmed.");
    }
    message.push_str(&format!(
        "\nLocal replica refreshed <t:{}:R>; background sync every {}s.",
        health.last_success_at.unwrap(),
        crate::keystone_replica::REFRESH_INTERVAL.as_secs()
    ));
    Ok(message)
}
async fn sync_allowlist(database: &BotDatabase, list: &Allowlist) -> Result<()> {
    let revision = list.revision()?;
    let serialized =
        serde_json::to_string(list).map_err(|_| invalid("cannot serialize consent"))?;
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    conn.execute("INSERT INTO wow_keystone_consent (singleton, revision, characters_json, updated_at) VALUES (1, ?, ?, ?)
        ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,characters_json=excluded.characters_json,updated_at=excluded.updated_at
        WHERE wow_keystone_consent.revision!=excluded.revision OR wow_keystone_consent.characters_json!=excluded.characters_json",
        (revision,serialized,Utc::now().timestamp())).await?;
    // A no-op still retries a previously failed cloud push.
    database.push().await?;
    Ok(())
}
async fn database_allowlist(database: &BotDatabase) -> Result<Allowlist> {
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let mut rows = conn
        .query(
            "SELECT characters_json,revision FROM wow_keystone_consent WHERE singleton=1",
            (),
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(Allowlist { characters: vec![] });
    };
    let json = row.get::<String>(0)?;
    if json.len() > 65536 {
        return Err(invalid("database consent exceeds limit"));
    }
    let list: Allowlist =
        serde_json::from_str(&json).map_err(|_| invalid("invalid database consent"))?;
    if list.revision()? != row.get::<String>(1)? {
        return Err(invalid("database consent revision mismatch"));
    }
    Ok(list)
}
fn verify_generated(retail: &Path, list: &Allowlist) -> Result<()> {
    let path = retail.join("Interface/AddOns/CCCKeyRecorder/Allowlist.lua");
    if fs::symlink_metadata(&path)?.file_type().is_symlink()
        || !path.canonicalize()?.starts_with(retail.canonicalize()?)
    {
        return Err(invalid("generated allowlist path is unsafe"));
    }
    if fs::metadata(&path)?.len() > 65536 || fs::read(&path)? != list.generated_lua()?.as_bytes() {
        return Err(invalid(
            "generated addon allowlist differs from maintained JSON; uploads paused. Run installer; adopt independent Lua edits explicitly before overwriting",
        ));
    }
    Ok(())
}

fn default_allowlist_path() -> PathBuf {
    if let Some(path) = std::env::var_os("CHUNGUSCHILLERCORD_KEYSTONE_ALLOWLIST") {
        return PathBuf::from(path);
    }
    let runtime = PathBuf::from(DEFAULT_ALLOWLIST);
    if runtime.exists() {
        runtime
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_ALLOWLIST)
    }
}
#[cfg(test)]
async fn active_keys(database: &BotDatabase, list: &Allowlist, now: i64) -> Result<Vec<Snapshot>> {
    let keys = list.keys()?;
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let mut records = Vec::new();
    for key in keys {
        // Select latest BEFORE filtering positive/reset states: never resurrect an older key.
        let mut rows = conn.query("SELECT character_name, realm, key_level, challenge_map_id, dungeon_name, observed_at, reset_at, source FROM wow_keystone_snapshots WHERE identity_key = ? ORDER BY observed_at DESC, CASE source WHEN 'OWN' THEN 0 WHEN 'PARTY' THEN 1 ELSE 2 END LIMIT 1", (key.clone(),)).await?;
        if let Some(row) = rows.next().await? {
            let mut r = Snapshot {
                availability_unknown: false,
                name: row.get(0)?,
                realm: row.get(1)?,
                key_level: row.get(2)?,
                challenge_map_id: row.get(3)?,
                dungeon_name: row.get(4)?,
                observed_at: row.get(5)?,
                reset_at: row.get(6)?,
                source: row.get(7)?,
            };
            r.validate(now)?;
            if identity(&r.name, &r.realm)? != key || !list.permits(&r.name, &r.realm) {
                return Err(invalid("database read boundary denied mismatched identity"));
            }
            let mut quality = conn
                .query(
                    "SELECT state,observed_at FROM wow_keystone_owner_state WHERE identity_key=?",
                    (key.clone(),),
                )
                .await?;
            if let Some(row) = quality.next().await? {
                r.availability_unknown =
                    row.get::<String>(0)? == "unknown" && row.get::<i64>(1)? >= r.observed_at;
            }
            if r.key_level > 0 && now < r.reset_at {
                records.push(r)
            }
        }
    }
    records.sort_by(|a, b| {
        b.key_level
            .cmp(&a.key_level)
            .then_with(|| a.dungeon_name.cmp(&b.dungeon_name))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.realm.cmp(&b.realm))
    });
    Ok(records)
}
const KEYS_FOOTER: &str = "Addon: every 60s + events; companion: every 10s. WoW saves on /reload, logout or clean exit; unflushed changes won't appear. Party/guild updates need a received broadcast. Stale = over 6h, availability unverified.";
fn discord_escape(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '`' | '~' | '>' | '<' | '[' | ']' | '(' | ')' | '#' | '|'
        ) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}
fn format_keys(records: &[Snapshot], now: i64) -> String {
    if records.is_empty() {
        return format!("No active allowlisted keystone snapshots are available.\n\n{KEYS_FOOTER}");
    }
    let mut message = "**Recorded keystones**\n".to_string();
    let mut shown = 0;
    for r in records {
        let freshness = if r.availability_unknown {
            "own API unavailable; last verified key"
        } else if now - r.observed_at > STALE_AFTER {
            "stale, unverified"
        } else {
            "fresh snapshot"
        };
        let line = format!(
            "**+{} {}** — {} · {} — recorded <t:{}:R> ({})\n",
            r.key_level,
            discord_escape(&r.dungeon_name),
            discord_escape(&r.name),
            discord_escape(&r.realm),
            r.observed_at,
            freshness
        );
        // Reserve room for the footer and the omitted count; never split a row or Unicode.
        if message.encode_utf16().count()
            + line.encode_utf16().count()
            + KEYS_FOOTER.encode_utf16().count()
            + 180
            > 2000
        {
            break;
        }
        message.push_str(&line);
        shown += 1;
    }
    if shown < records.len() {
        message.push_str(&format!(
            "… {} more keys omitted to fit Discord's message limit.\n",
            records.len() - shown
        ));
    }
    message.push('\n');
    message.push_str(KEYS_FOOTER);
    message
}

// Whitelisted Lua grammar: one assignment, tables, strings and integers ONLY.
// No calls, expressions, metatables, long strings, globals or executable code.
struct Lua<'a> {
    input: &'a [u8],
    pos: usize,
    nodes: usize,
}
impl<'a> Lua<'a> {
    fn ws(&mut self) {
        loop {
            while self
                .input
                .get(self.pos)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.pos += 1;
            }
            if self.input.get(self.pos..self.pos + 2) == Some(b"--") {
                while self.input.get(self.pos).is_some_and(|b| *b != b'\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }
    fn byte(&mut self, b: u8) -> Result<()> {
        self.ws();
        if self.input.get(self.pos) != Some(&b) {
            return Err(invalid("unsupported/malformed Lua data"));
        }
        self.pos += 1;
        Ok(())
    }
    fn word(&mut self) -> Result<String> {
        self.ws();
        let start = self.pos;
        while self
            .input
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            self.pos += 1;
        }
        if start == self.pos {
            return Err(invalid("expected a data key"));
        }
        Ok(String::from_utf8(self.input[start..self.pos].to_vec()).unwrap())
    }
    fn string(&mut self) -> Result<String> {
        self.ws();
        let quote = *self
            .input
            .get(self.pos)
            .ok_or_else(|| invalid("truncated string"))?;
        if quote != b'"' && quote != b'\'' {
            return Err(invalid("expected quoted string"));
        }
        self.pos += 1;
        let mut out = Vec::new();
        while let Some(&b) = self.input.get(self.pos) {
            self.pos += 1;
            if b == quote {
                return String::from_utf8(out).map_err(|_| invalid("invalid UTF-8"));
            }
            if b == b'\\' {
                let escape = *self
                    .input
                    .get(self.pos)
                    .ok_or_else(|| invalid("truncated escape"))?;
                self.pos += 1;
                match escape {
                    b'\\' | b'"' | b'\'' => out.push(escape),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'v' => out.push(11),
                    b'0'..=b'9' => {
                        let mut number = (escape - b'0') as u16;
                        for _ in 0..2 {
                            if let Some(&digit) = self.input.get(self.pos) {
                                if digit.is_ascii_digit() {
                                    number = number * 10 + (digit - b'0') as u16;
                                    self.pos += 1;
                                } else {
                                    break;
                                }
                            }
                        }
                        out.push(
                            u8::try_from(number).map_err(|_| invalid("invalid decimal escape"))?,
                        );
                    }
                    _ => return Err(invalid("unsupported string escape")),
                }
            } else {
                if b < 32 {
                    return Err(invalid("unescaped control in string"));
                }
                out.push(b);
            }
        }
        Err(invalid("unterminated string"))
    }
    fn value(&mut self, depth: usize) -> Result<serde_json::Value> {
        self.ws();
        self.nodes += 1;
        if depth > 12 || self.nodes > 50000 {
            return Err(invalid("Lua data complexity limit exceeded"));
        }
        match self.input.get(self.pos).copied() {
            Some(b'{') => {
                self.pos += 1;
                let mut table = serde_json::Map::new();
                loop {
                    self.ws();
                    if self.input.get(self.pos) == Some(&b'}') {
                        self.pos += 1;
                        break;
                    }
                    let key = if self.input.get(self.pos) == Some(&b'[') {
                        self.pos += 1;
                        let key = self.string()?;
                        self.byte(b']')?;
                        key
                    } else {
                        self.word()?
                    };
                    self.byte(b'=')?;
                    let value = self.value(depth + 1)?;
                    if table.insert(key, value).is_some() {
                        return Err(invalid("duplicate Lua table key"));
                    }
                    self.ws();
                    match self.input.get(self.pos) {
                        Some(b',') | Some(b';') => self.pos += 1,
                        Some(b'}') => {}
                        _ => return Err(invalid("malformed table separator")),
                    }
                }
                Ok(table.into())
            }
            Some(b'"') | Some(b'\'') => Ok(self.string()?.into()),
            Some(b'0'..=b'9') => {
                let value = self
                    .word()?
                    .parse::<i64>()
                    .map_err(|_| invalid("expected integer"))?;
                Ok(value.into())
            }
            _ => Err(invalid("executable/unsupported Lua rejected")),
        }
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnState {
    name: String,
    realm: String,
    state: String,
    observed_at: i64,
}
impl OwnState {
    fn validate(&self, list: &Allowlist, now: i64) -> Result<()> {
        if !list.permits(&self.name, &self.realm)
            || !matches!(self.state.as_str(), "present" | "absent" | "unknown")
            || self.observed_at < 1_600_000_000
            || self.observed_at > now + 300
        {
            return Err(invalid("invalid or unapproved own sampling state"));
        }
        Ok(())
    }
}
async fn import_own_state(
    database: &BotDatabase,
    list: &Allowlist,
    state: &OwnState,
) -> Result<()> {
    state.validate(list, Utc::now().timestamp())?;
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let mut rows = conn
        .query(
            "SELECT revision FROM wow_keystone_consent WHERE singleton=1",
            (),
        )
        .await?;
    if rows.next().await?.map(|r| r.get::<String>(0)).transpose()? != Some(list.revision()?) {
        return Err(invalid("own state consent changed"));
    }
    drop(rows);
    conn.execute("INSERT INTO wow_keystone_owner_state(identity_key,character_name,realm,state,observed_at) VALUES (?,?,?,?,?)
        ON CONFLICT(identity_key) DO UPDATE SET character_name=excluded.character_name,realm=excluded.realm,state=excluded.state,observed_at=excluded.observed_at
        WHERE excluded.observed_at >= wow_keystone_owner_state.observed_at",
        (identity(&state.name,&state.realm)?,state.name.clone(),state.realm.clone(),state.state.clone(),state.observed_at)).await?;
    database.push().await?;
    Ok(())
}
async fn unknown_owner_count(database: &BotDatabase, list: &Allowlist) -> Result<usize> {
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let mut count = 0;
    for key in list.keys()? {
        let mut rows = conn
            .query(
                "SELECT state FROM wow_keystone_owner_state WHERE identity_key=?",
                (key,),
            )
            .await?;
        if let Some(row) = rows.next().await?
            && row.get::<String>(0)? == "unknown" {
                count += 1;
            }
    }
    Ok(count)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Export {
    schema_version: u32,
    #[serde(default)]
    last_flush_at: Option<i64>,
    #[serde(default)]
    allowlist_revision: Option<String>,
    #[serde(default)]
    own_state: Option<OwnState>,
    records: BTreeMap<String, serde_json::Value>,
}
struct Parsed {
    own_state: Option<OwnState>,
    loaded_revision: Option<String>,
    allowed: Vec<Snapshot>,
    blocked: usize,
    unverified_zero: usize,
}
fn parse(input: &[u8], list: &Allowlist, now: i64) -> Result<Parsed> {
    if input.len() as u64 > MAX_BYTES {
        return Err(invalid("SavedVariables size limit exceeded"));
    }
    let mut lua = Lua {
        input,
        pos: 0,
        nodes: 0,
    };
    if lua.word()? != "CCCKeystonesDB" {
        return Err(invalid("unexpected SavedVariables global"));
    }
    lua.byte(b'=')?;
    let value = lua.value(0)?;
    lua.ws();
    if lua.pos != input.len() {
        return Err(invalid("trailing/executable Lua rejected"));
    }
    let export: Export =
        serde_json::from_value(value).map_err(|_| invalid("invalid export schema"))?;
    if export.schema_version != 1
        || export
            .last_flush_at
            .is_some_and(|time| time < 1_600_000_000 || time > now + 300)
    {
        return Err(invalid("unsupported schema or invalid flush timestamp"));
    }
    if export.allowlist_revision.as_ref().is_some_and(|r| {
        r.len() != 64
            || !r
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return Err(invalid("invalid loaded allowlist revision"));
    }
    let own_state = match export.own_state {
        Some(state) if list.permits(&state.name, &state.realm) => {
            state.validate(list, now)?;
            Some(state)
        }
        _ => None, // revoked owners cannot be uploaded, including quality metadata.
    };
    let mut parsed = Parsed {
        own_state,
        loaded_revision: export.allowlist_revision,
        allowed: Vec::new(),
        blocked: 0,
        unverified_zero: 0,
    };
    for (key, value) in export.records {
        let record: Snapshot =
            serde_json::from_value(value).map_err(|_| invalid("invalid record schema"))?;
        record.validate(now)?;
        if identity(&record.name, &record.realm)? != key {
            return Err(invalid("record identity/key mismatch"));
        }
        if list.permits(&record.name, &record.realm) {
            if record.source == "OWN"
                && record.key_level == 0
                && !parsed.own_state.as_ref().is_some_and(|s| {
                    s.state == "absent"
                        && s.observed_at == record.observed_at
                        && identity(&s.name, &s.realm).ok()
                            == identity(&record.name, &record.realm).ok()
                })
            {
                parsed.unverified_zero += 1;
                if parsed.own_state.is_none() {
                    parsed.own_state = Some(OwnState {
                        name: record.name.clone(),
                        realm: record.realm.clone(),
                        state: "unknown".into(),
                        observed_at: record.observed_at,
                    });
                }
            } else {
                parsed.allowed.push(record);
            }
        } else {
            parsed.blocked += 1;
        }
    }
    Ok(parsed)
}

fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let account = root.join("WTF/Account");
    let mut paths = Vec::new();
    for entry in fs::read_dir(account)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let file = entry.path().join("SavedVariables/CCCKeyRecorder.lua");
            if file.exists() {
                paths.push(file);
            }
        }
    }
    paths.sort();
    Ok(paths)
}
fn read_export(path: &Path, root: &Path) -> Result<(Vec<u8>, i64)> {
    let root = root.canonicalize()?;
    let path = path.canonicalize()?;
    let relative = path
        .strip_prefix(root.join("WTF/Account"))
        .map_err(|_| invalid("SavedVariables path escapes the selected Retail installation"))?;
    let parts: Vec<_> = relative.components().collect();
    if parts.len() != 3
        || parts[1].as_os_str() != "SavedVariables"
        || parts[2].as_os_str() != "CCCKeyRecorder.lua"
    {
        return Err(invalid(
            "select account SavedVariables/CCCKeyRecorder.lua (not a backup or character file)",
        ));
    }
    let before = fs::metadata(&path)?;
    if !before.is_file() || before.len() > MAX_BYTES {
        return Err(invalid("invalid SavedVariables file/size"));
    }
    let modified = before.modified()?;
    let bytes = fs::read(&path)?;
    let after = fs::metadata(&path)?;
    if before.len() != after.len()
        || modified != after.modified()?
        || bytes.len() as u64 != before.len()
    {
        return Err(invalid(
            "file changed during read; retry after WoW finishes saving",
        ));
    }
    Ok((
        bytes,
        modified
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("invalid file timestamp"))?
            .as_secs() as i64,
    ))
}

async fn import(
    database: &BotDatabase,
    list: &Allowlist,
    records: &[Snapshot],
    file_modified: i64,
) -> Result<usize> {
    // Revalidate consent and all fields at the database boundary too.
    let now = Utc::now().timestamp();
    for record in records {
        record.validate(now)?;
        if !list.permits(&record.name, &record.realm) {
            return Err(invalid("database boundary denied non-allowlisted identity"));
        }
    }
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let mut consent = conn
        .query(
            "SELECT revision FROM wow_keystone_consent WHERE singleton=1",
            (),
        )
        .await?;
    if consent
        .next()
        .await?
        .map(|r| r.get::<String>(0))
        .transpose()?
        != Some(list.revision()?)
    {
        return Err(invalid(
            "upload consent changed or has not been synced; no snapshots inserted",
        ));
    }
    drop(consent);
    conn.execute("BEGIN IMMEDIATE", ()).await?;
    let result: Result<usize> = async {
        let mut inserted = 0;
        for r in records {
            let key = identity(&r.name, &r.realm)?;
            // Same identity/time/source must be identical, not silently replace history.
            let mut previous = conn.query("SELECT key_level, challenge_map_id, reset_at, dungeon_name FROM wow_keystone_snapshots WHERE identity_key = ? AND observed_at = ? AND source = ?", (key.clone(), r.observed_at, r.source.clone())).await?;
            if let Some(row) = previous.next().await? {
                if row.get::<i64>(0)? != r.key_level || row.get::<i64>(1)? != r.challenge_map_id || row.get::<i64>(2)? != r.reset_at || row.get::<String>(3)? != r.dungeon_name { return Err(invalid("conflicting repeat snapshot rejected")); }
                continue;
            }
            inserted += conn.execute("INSERT INTO wow_keystone_snapshots (character_name, realm, identity_key, observed_at, reset_at, key_level, challenge_map_id, dungeon_name, source, imported_at, file_modified_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                (r.name.clone(), r.realm.clone(), key, r.observed_at, r.reset_at, r.key_level, r.challenge_map_id, r.dungeon_name.clone(), r.source.clone(), now, file_modified)).await? as usize;
        }
        Ok(inserted)
    }.await;
    match result {
        Ok(count) => {
            conn.execute("COMMIT", ()).await?;
            database.push().await?;
            Ok(count)
        }
        Err(err) => {
            let _ = conn.execute("ROLLBACK", ()).await;
            Err(err)
        }
    }
}
async fn show(database: &BotDatabase, list: &Allowlist) -> Result<()> {
    let _guard = database.lock().await;
    database.pull().await?;
    let conn = database.connect().await?;
    let now = Utc::now().timestamp();
    let mut count = 0;
    for c in &list.characters {
        let key = identity(&c.name, &c.realm)?;
        let mut rows = conn.query("SELECT character_name, realm, key_level, challenge_map_id, dungeon_name, observed_at, reset_at, source, imported_at, file_modified_at FROM wow_keystone_snapshots WHERE identity_key = ? ORDER BY observed_at DESC, CASE source WHEN 'OWN' THEN 0 WHEN 'PARTY' THEN 1 ELSE 2 END LIMIT 1", (key.clone(),)).await?;
        if let Some(row) = rows.next().await? {
            let mut r = Snapshot {
                availability_unknown: false,
                name: row.get(0)?,
                realm: row.get(1)?,
                key_level: row.get(2)?,
                challenge_map_id: row.get(3)?,
                dungeon_name: row.get(4)?,
                observed_at: row.get(5)?,
                reset_at: row.get(6)?,
                source: row.get(7)?,
            };
            r.validate(now)?;
            let mut quality = conn
                .query(
                    "SELECT state,observed_at FROM wow_keystone_owner_state WHERE identity_key=?",
                    (key,),
                )
                .await?;
            if let Some(row) = quality.next().await? {
                r.availability_unknown =
                    row.get::<String>(0)? == "unknown" && row.get::<i64>(1)? >= r.observed_at;
            }
            println!(
                "{}",
                serde_json::json!({"snapshot": r, "freshness": r.freshness(now), "importedAt": row.get::<i64>(8)?, "fileModifiedAt": row.get::<i64>(9)?})
            );
            count += 1;
        }
    }
    println!(
        "Allowed characters: {}. Database characters with latest snapshots: {count}. History rows are not counted here. Saved file snapshots; not continuous live sync.",
        list.characters.len()
    );
    drop(conn);
    drop(_guard);
    println!(
        "Unknown own-key readings in current consent: {}.",
        unknown_owner_count(database, list).await?
    );
    Ok(())
}

pub(crate) async fn run(args: &[String]) -> Result<()> {
    let command = args.first().map(String::as_str).unwrap_or("help");
    if command == "help" {
        println!(
            "Owner-only keystone companion: --keystones preview|import|watch|show|report|status|sync-allowlist|allowlist\nOptions: --retail PATH --saved-variables PATH --allowlist PATH\nallowlist: list|add|remove NAME REALM (regenerate addon Allowlist.lua via scripts/install-wow-addon.py)\npreview is offline. import/watch/show reuse existing TURSO_DATABASE_URL/TURSO_AUTH_TOKEN. No Discord starts."
        );
        return Ok(());
    }
    let mut retail = PathBuf::from(DEFAULT_RETAIL);
    let mut file = None;
    let mut allow_path = default_allowlist_path();
    let mut positional = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--retail" | "--saved-variables" | "--allowlist" => {
                let option = &args[i];
                i += 1;
                let value = args.get(i).ok_or_else(|| invalid("missing option value"))?;
                match option.as_str() {
                    "--retail" => retail = value.into(),
                    "--allowlist" => allow_path = value.into(),
                    _ => file = Some(PathBuf::from(value)),
                }
            }
            value if value.starts_with('-') => return Err(invalid("unknown option")),
            _ => positional.push(args[i].clone()),
        }
        i += 1;
    }
    let mut list = Allowlist::load(&allow_path)?;
    if command == "allowlist" {
        match positional.first().map(String::as_str).unwrap_or("list") {
            "list" if positional.len() <= 1 => {
                println!("{}", serde_json::to_string_pretty(&list).unwrap())
            }
            action @ ("add" | "remove") if positional.len() == 3 => {
                let c = Character {
                    name: positional[1].clone(),
                    realm: positional[2].clone(),
                };
                let key = identity(&c.name, &c.realm)?;
                list.characters.retain(|existing| {
                    identity(&existing.name, &existing.realm).ok().as_ref() != Some(&key)
                });
                if action == "add" {
                    list.characters.push(c);
                }
                list.keys()?;
                fs::write(
                    &allow_path,
                    format!("{}\n", serde_json::to_string_pretty(&list).unwrap()),
                )?;
                println!(
                    "Allowlist updated. Run the addon installer and safely reload WoW. Existing imported history is retained; removed identities are hidden and never imported again."
                );
            }
            _ => return Err(invalid("allowlist expects list OR add/remove NAME REALM")),
        }
        return Ok(());
    }
    if !positional.is_empty()
        || !matches!(
            command,
            "preview" | "import" | "watch" | "show" | "report" | "status" | "sync-allowlist"
        )
    {
        return Err(invalid("unknown command/argument (see --keystones help)"));
    }
    if command == "report" {
        let db = BotDatabase::required_from_env().await?;
        let service = KeystoneService::initialize(Some(db)).await?.unwrap();
        let cache = match &service.database {
            ReportDatabase::Replica { cache, .. } => cache,
            #[cfg(test)]
            ReportDatabase::Local(_) => unreachable!(),
        };
        let started = std::time::Instant::now();
        while cache.require_fresh().is_err() && started.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let report = crate::discord::validated_keys_report(&service).await;
        // Gracefully finish any SDK operation; dropping a timed-out pull is unsupported.
        cache.stop().await;
        println!("{}", report?);
        return Ok(());
    }
    if command == "show" {
        let db = BotDatabase::required_from_env().await?;
        let remote = database_allowlist(&db).await?;
        println!(
            "Maintained source: {} allowed; database manifest: {} allowed; revision match: {}",
            list.characters.len(),
            remote.characters.len(),
            list.revision()? == remote.revision()?
        );
        return show(&db, &remote).await;
    }
    if command == "sync-allowlist" {
        let db = BotDatabase::required_from_env().await?;
        sync_allowlist(&db, &list).await?;
        println!(
            "Synced derived consent manifest: {} allowed characters, revision {}. No keystone snapshot rows modified. Backend requires updated code rollout.",
            list.characters.len(),
            list.revision()?
        );
        return Ok(());
    }
    let mut database = None;
    loop {
        list = Allowlist::load(&allow_path)?;
        println!(
            "Maintained allowlist source: {}; allowed characters: {}; revision: {}",
            allow_path.display(),
            list.characters.len(),
            list.revision()?
        );
        let generated = verify_generated(&retail, &list);
        match &generated {
            Ok(()) => println!(
                "Generated addon disk file matches source. Running game state is checked only through flushed export metadata."
            ),
            Err(error) => println!("{error}"),
        }
        // Consent sync is independent of export availability, including empty-list revocation.
        if command == "import" || command == "watch" {
            if database.is_none() {
                database = Some(BotDatabase::required_from_env().await?);
            }
            sync_allowlist(database.as_ref().unwrap(), &list).await?;
        }
        let paths = match &file {
            Some(path) => vec![path.clone()],
            None => discover(&retail)?,
        };
        if paths.is_empty() {
            println!(
                "Flushed exported characters: 0; no account export yet. Safely reload/logout later when appropriate."
            );
        }
        let mut batches = Vec::new();
        for path in paths {
            let (bytes, modified) = read_export(&path, &retail)?;
            let parsed = parse(&bytes, &list, Utc::now().timestamp())?;
            let loaded = match &parsed.loaded_revision {
                Some(revision) if revision == &list.revision()? => "matches maintained source",
                Some(_) => "older/different loaded allowlist; safe reload/login required",
                None => "legacy/unknown loaded revision; safe reload/login required",
            };
            println!(
                "Flushed exported characters: {}; currently permitted: {}; blocked: {}; loaded revision: {}; fileModifiedAt={modified}",
                parsed.allowed.len() + parsed.blocked + parsed.unverified_zero,
                parsed.allowed.len(),
                parsed.blocked,
                loaded
            );
            println!(
                "Unconfirmed own no-key records skipped: {}.",
                parsed.unverified_zero
            );
            for r in &parsed.allowed {
                println!(
                    "{}",
                    serde_json::json!({"snapshot":r,"freshness":r.freshness(Utc::now().timestamp())})
                );
            }
            if let Some(state) = &parsed.own_state {
                println!(
                    "Flushed own-key state: {} (observedAt={})",
                    state.state, state.observed_at
                );
            }
            batches.push((parsed.allowed, modified, parsed.own_state));
        }
        if let Some(db) = &database {
            if generated.is_ok() {
                let current = Allowlist::load(&allow_path)?;
                // A change during parsing/cloud operations must not upload against stale consent.
                sync_allowlist(db, &current).await?;
                if current.revision()? == list.revision()?
                    && verify_generated(&retail, &current).is_ok()
                {
                    for (records, modified, state) in &batches {
                        if let Some(state) = state {
                            import_own_state(db, &current, state).await?;
                        }
                        println!(
                            "Inserted {} new snapshots into existing Turso database.",
                            import(db, &current, records, *modified).await?
                        );
                    }
                } else {
                    println!(
                        "Source changed during this pass; snapshot uploads skipped until next pass."
                    );
                }
            } else {
                println!(
                    "Snapshot uploads paused until generated addon is reconciled; consent changes were synced."
                );
            }
            show(db, &database_allowlist(db).await?).await?;
        }
        if command != "watch" {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn test_import(
        db: &BotDatabase,
        allowed: &Allowlist,
        records: &[Snapshot],
        modified: i64,
    ) -> Result<usize> {
        sync_allowlist(db, allowed).await?;
        import(db, allowed, records, modified).await
    }

    fn list() -> Allowlist {
        Allowlist {
            characters: vec![Character {
                name: "Fixtureowner".into(),
                realm: "Zul'jin".into(),
            }],
        }
    }
    fn snapshot(now: i64) -> Snapshot {
        Snapshot {
            availability_unknown: false,
            name: "Fixtureowner".into(),
            realm: "Zul'jin".into(),
            key_level: 16,
            challenge_map_id: 503,
            dungeon_name: "Fixture Dungeon".into(),
            observed_at: now,
            reset_at: now + 3600,
            source: "OWN".into(),
        }
    }
    fn lua_export(r: &Snapshot, key: &str) -> String {
        format!(
            r#"CCCKeystonesDB = {{ ["schemaVersion"] = 1, ["records"] = {{ ["{key}"] = {{ name="{}", realm="{}", keyLevel={}, challengeMapID={}, dungeonName="{}", observedAt={}, resetAt={}, source="{}", }}, }}, }}"#,
            r.name,
            r.realm,
            r.key_level,
            r.challenge_map_id,
            r.dungeon_name,
            r.observed_at,
            r.reset_at,
            r.source
        )
    }
    #[test]
    fn safe_parser_consent_and_identity() {
        let now = Utc::now().timestamp();
        let r = snapshot(now);
        let input = lua_export(&r, "fixtureowner@zuljin");
        assert_eq!(
            parse(input.as_bytes(), &list(), now).unwrap().allowed,
            vec![r]
        );
        let denied = parse(input.as_bytes(), &Allowlist { characters: vec![] }, now).unwrap();
        assert_eq!(denied.blocked, 1);
        assert!(denied.allowed.is_empty());
        assert_eq!(
            identity("FIXTUREOWNER", "Zuljin").unwrap(),
            identity("Fixtureowner", "Zul'jin").unwrap()
        );
        assert_ne!(
            identity("Fixtureowner", "Illidan").unwrap(),
            identity("Fixtureowner", "Zul'jin").unwrap()
        );
        assert_ne!(
            identity("Éclair", "Zuljin").unwrap(),
            identity("éclair", "Zuljin").unwrap()
        );
        assert!(identity("E\u{301}clair", "Zuljin").is_err()); // No fuzzy consent for decomposed accents.
        assert!(identity("Fixtureowner", "").is_err());
        assert!(identity("Fixtureowner-Zuljin", "Zuljin").is_err());
        assert!(
            parse(
                lua_export(&snapshot(now), "fixtureowner@illidan").as_bytes(),
                &list(),
                now
            )
            .is_err()
        );
    }
    #[test]
    fn malformed_executable_and_limits() {
        let now = Utc::now().timestamp();
        let good = lua_export(&snapshot(now), "fixtureowner@zuljin");
        for bad in [
            format!("{good}\nos.execute('touch /tmp/never')"),
            good.replace("keyLevel=16", "keyLevel=tonumber(16)"),
            good.replace("schemaVersion\"] = 1", "schemaVersion\"] = 2"),
            good[..good.len() - 1].into(),
            good.replace("keyLevel=16", "keyLevel=0"),
            good.replace("source=\"OWN\"", "source=\"WHISPER\""),
            good.replace(
                "name=\"Fixtureowner\"",
                "name=\"Fixtureowner\",name=\"Fixtureowner\"",
            ),
        ] {
            assert!(
                parse(bad.as_bytes(), &list(), now).is_err(),
                "must reject {bad}"
            );
        }
        assert!(parse(&vec![b' '; MAX_BYTES as usize + 1], &list(), now).is_err());
        let mut lua = Lua {
            input: b"\"\\195\\137clair\"",
            pos: 0,
            nodes: 0,
        };
        assert_eq!(lua.string().unwrap(), "Éclair");
        let mut future = snapshot(now + 301);
        assert!(future.validate(now).is_err());
        future.observed_at = now;
        future.reset_at = now;
        assert!(future.validate(now).is_err());
    }
    #[test]
    fn freshness_and_no_key() {
        let now = Utc::now().timestamp();
        let mut r = snapshot(now);
        assert_eq!(r.freshness(now), "fresh recorded snapshot");
        r.reset_at = now + 86400;
        assert_eq!(r.freshness(now + STALE_AFTER + 1), "stale");
        assert_eq!(r.freshness(r.reset_at), "expired (weekly reset)");
        r.key_level = 0;
        r.challenge_map_id = 0;
        r.dungeon_name = "No keystone".into();
        r.validate(now).unwrap();
    }
    #[test]
    fn path_selection_and_backup_rejection() {
        let dir = std::env::temp_dir().join(format!("ccc-path-{}", std::process::id()));
        let account = dir.join("_retail_/WTF/Account/FIXTURE/SavedVariables");
        fs::create_dir_all(&account).unwrap();
        let root = dir.join("_retail_");
        let file = account.join("CCCKeyRecorder.lua");
        fs::write(&file, b"CCCKeystonesDB = {}").unwrap();
        assert_eq!(discover(&root).unwrap(), vec![file.clone()]);
        assert!(read_export(&file, &root).is_ok());
        let backup = account.join("CCCKeyRecorder.lua.bak");
        fs::write(&backup, b"ignore").unwrap();
        assert!(read_export(&backup, &root).is_err());
        let outside = dir.join("CCCKeyRecorder.lua");
        fs::write(&outside, b"ignore").unwrap();
        assert!(read_export(&outside, &root).is_err());
        #[cfg(unix)]
        {
            let link = account.join("escape");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(read_export(&link, &root).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn existing_client_database_repeat_update_and_deny() {
        let dir = std::env::temp_dir().join(format!("ccc-keys-db-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        let r = snapshot(now);
        assert_eq!(
            test_import(&db, &list(), &[r.clone()], now).await.unwrap(),
            1
        );
        assert_eq!(
            test_import(&db, &list(), &[r.clone()], now).await.unwrap(),
            0
        );
        let mut updated = r.clone();
        updated.observed_at += 1;
        updated.key_level = 0;
        updated.challenge_map_id = 0;
        updated.dungeon_name = "No keystone".into();
        assert_eq!(test_import(&db, &list(), &[updated], now).await.unwrap(), 1);
        assert!(
            test_import(&db, &Allowlist { characters: vec![] }, &[r.clone()], now)
                .await
                .is_err()
        );
        let mut conflict = r.clone();
        conflict.key_level = 17;
        assert!(test_import(&db, &list(), &[conflict], now).await.is_err());
        let conn = db.connect().await.unwrap();
        let mut rows = conn
            .query("SELECT COUNT(*) FROM wow_keystone_snapshots", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
        let mut latest=conn.query("SELECT key_level, challenge_map_id FROM wow_keystone_snapshots ORDER BY observed_at DESC LIMIT 1",()).await.unwrap();
        let row = latest.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 0);
        assert_eq!(row.get::<i64>(1).unwrap(), 0);
        drop(latest);
        drop(rows);
        drop(conn);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn keys_format_freshness_escaping_and_message_limit() {
        let now = Utc::now().timestamp();
        let empty = format_keys(&[], now);
        assert!(empty.contains("No active allowlisted"));
        assert!(empty.contains("60s") && empty.contains("10s") && empty.contains("/reload"));
        let mut fresh = snapshot(now);
        fresh.name = "Éclair".into();
        fresh.dungeon_name = "Dungeon **name** <@123> [click](https://example.test)".into();
        let mut stale = snapshot(now - STALE_AFTER - 1);
        stale.reset_at = now + 3600;
        let message = format_keys(&[fresh.clone(), stale], now);
        assert!(message.contains("Éclair"));
        assert!(message.contains("Zul'jin"));
        assert!(message.contains(&format!("<t:{now}:R> (fresh snapshot)")));
        assert!(message.contains("stale, unverified"));
        assert!(message.contains(r"\*\*name\*\*"));
        assert!(!message.contains("<@123>"));
        let many = format_keys(&vec![fresh; 500], now);
        assert!(many.encode_utf16().count() <= 2000);
        assert!(many.contains("more keys omitted"));
        assert!(many.ends_with(KEYS_FOOTER));
    }

    #[tokio::test]
    async fn keys_latest_state_consent_reset_and_source_precedence() {
        let dir = std::env::temp_dir().join(format!("ccc-keys-command-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        let old = snapshot(now - 10);
        let mut party = snapshot(now - 2);
        party.source = "PARTY".into();
        party.key_level = 14;
        let mut own = party.clone();
        own.source = "OWN".into();
        own.key_level = 18;
        test_import(&db, &list(), &[old, party, own.clone()], now)
            .await
            .unwrap();
        // Synthetic non-allowlisted row must never leak into the public report.
        let foreign_list = Allowlist {
            characters: vec![Character {
                name: "Fixturepug".into(),
                realm: "Illidan".into(),
            }],
        };
        let mut foreign = snapshot(now);
        foreign.name = "Fixturepug".into();
        foreign.realm = "Illidan".into();
        test_import(&db, &foreign_list, &[foreign], now)
            .await
            .unwrap();
        assert_eq!(active_keys(&db, &list(), now).await.unwrap(), vec![own]);
        let mut no_key = snapshot(now - 1);
        no_key.key_level = 0;
        no_key.challenge_map_id = 0;
        no_key.dungeon_name = "No keystone".into();
        test_import(&db, &list(), &[no_key], now).await.unwrap();
        assert!(active_keys(&db, &list(), now).await.unwrap().is_empty());
        let mut expired = snapshot(now);
        expired.reset_at = now + 1;
        test_import(&db, &list(), &[expired], now).await.unwrap();
        assert!(active_keys(&db, &list(), now + 1).await.unwrap().is_empty());
        sync_allowlist(&db, &list()).await.unwrap();
        let service = KeystoneService {
            database: ReportDatabase::Local(db.clone()),
        };
        assert!(
            !service
                .prepare_report()
                .await
                .unwrap()
                .contains("Fixturepug")
        );
        sync_allowlist(&db, &Allowlist { characters: vec![] })
            .await
            .unwrap();
        assert!(
            service
                .prepare_report()
                .await
                .unwrap()
                .contains("No active allowlisted")
        );
        let conn = db.connect().await.unwrap();
        conn.execute(
            "UPDATE wow_keystone_consent SET characters_json = 'invalid JSON'",
            (),
        )
        .await
        .unwrap();
        assert!(service.prepare_report().await.is_err());
        drop(service);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn keys_reject_corrupt_identity_and_database_errors() {
        let dir = std::env::temp_dir().join(format!("ccc-keys-error-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        test_import(&db, &list(), &[snapshot(now)], now)
            .await
            .unwrap();
        let conn = db.connect().await.unwrap();
        conn.execute("UPDATE wow_keystone_snapshots SET realm = 'Illidan'", ())
            .await
            .unwrap();
        assert!(active_keys(&db, &list(), now).await.is_err());
        conn.execute("DROP TABLE wow_keystone_snapshots", ())
            .await
            .unwrap();
        assert!(active_keys(&db, &list(), now).await.is_err());
        // Default deny avoids even a failed database access.
        assert!(
            active_keys(&db, &Allowlist { characters: vec![] }, now)
                .await
                .unwrap()
                .is_empty()
        );
        drop(conn);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn generated_revision_drift_and_export_metadata() {
        let dir = std::env::temp_dir().join(format!("ccc-consent-drift-{}", std::process::id()));
        let addon = dir.join("Interface/AddOns/CCCKeyRecorder");
        fs::create_dir_all(&addon).unwrap();
        let allowed = list();
        fs::write(
            addon.join("Allowlist.lua"),
            allowed.generated_lua().unwrap(),
        )
        .unwrap();
        assert!(verify_generated(&dir, &allowed).is_ok());
        let mut changed = list();
        changed.characters.push(Character {
            name: "Friend".into(),
            realm: "Sargeras".into(),
        });
        assert!(verify_generated(&dir, &changed).is_err());
        fs::write(
            addon.join("Allowlist.lua"),
            format!("{}\nos.execute('BAD')", allowed.generated_lua().unwrap()),
        )
        .unwrap();
        assert!(verify_generated(&dir, &allowed).is_err());
        let now = Utc::now().timestamp();
        let input = lua_export(&snapshot(now), "fixtureowner@zuljin");
        assert_eq!(
            parse(input.as_bytes(), &allowed, now)
                .unwrap()
                .loaded_revision,
            None
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn shared_consent_default_deny_and_revocation_preserve_history() {
        let dir = std::env::temp_dir().join(format!("ccc-consent-state-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        let r = snapshot(now);
        assert!(database_allowlist(&db).await.unwrap().characters.is_empty());
        assert!(import(&db, &list(), &[r.clone()], now).await.is_err());
        sync_allowlist(&db, &list()).await.unwrap();
        import(&db, &list(), &[r.clone()], now).await.unwrap();
        let service = KeystoneService {
            database: ReportDatabase::Local(db.clone()),
        };
        assert!(
            service
                .prepare_report()
                .await
                .unwrap()
                .contains("Fixtureowner")
        );
        sync_allowlist(&db, &Allowlist { characters: vec![] })
            .await
            .unwrap();
        assert!(import(&db, &list(), &[r], now).await.is_err());
        assert!(
            service
                .prepare_report()
                .await
                .unwrap()
                .contains("No active allowlisted")
        );
        let conn = db.connect().await.unwrap();
        let row = conn
            .query("SELECT COUNT(*) FROM wow_keystone_snapshots", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 1);
        conn.execute("UPDATE wow_keystone_consent SET revision='invalid'", ())
            .await
            .unwrap();
        assert!(database_allowlist(&db).await.is_err());
        drop(conn);
        drop(service);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn own_zero_requires_explicit_confirmed_absence() {
        let now = Utc::now().timestamp();
        let mut r = snapshot(now);
        r.key_level = 0;
        r.challenge_map_id = 0;
        r.dungeon_name = "No keystone".into();
        let legacy = lua_export(&r, "fixtureowner@zuljin");
        let parsed = parse(legacy.as_bytes(), &list(), now).unwrap();
        assert!(parsed.allowed.is_empty());
        assert_eq!(parsed.unverified_zero, 1);
        assert_eq!(parsed.own_state.unwrap().state, "unknown");
        for state in ["unknown", "present", "absent"] {
            let input=legacy.replacen("CCCKeystonesDB = {", &format!("CCCKeystonesDB = {{ ownState = {{ name=\"Fixtureowner\", realm=\"Zul'jin\", state=\"{state}\", observedAt={now} }},"),1);
            let parsed = parse(input.as_bytes(), &list(), now).unwrap();
            assert_eq!(parsed.allowed.len(), usize::from(state == "absent"));
            assert!(
                parse(
                    input.replace("observedAt=", "unexpected=").as_bytes(),
                    &list(),
                    now
                )
                .is_err()
            );
            assert!(
                parse(input.as_bytes(), &Allowlist { characters: vec![] }, now)
                    .unwrap()
                    .own_state
                    .is_none()
            );
        }
    }
    #[tokio::test]
    async fn unknown_quality_preserves_key_time_and_confirmed_absence_suppresses_it() {
        let dir = std::env::temp_dir().join(format!("ccc-own-quality-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        let r = snapshot(now - 10);
        test_import(&db, &list(), &[r.clone()], now).await.unwrap();
        let mut state = OwnState {
            name: r.name.clone(),
            realm: r.realm.clone(),
            state: "unknown".into(),
            observed_at: now - 5,
        };
        import_own_state(&db, &list(), &state).await.unwrap();
        let active = active_keys(&db, &list(), now).await.unwrap();
        assert_eq!(active[0].observed_at, now - 10);
        assert!(active[0].availability_unknown);
        assert!(format_keys(&active, now).contains("last verified key"));
        state.state = "present".into();
        state.observed_at = now - 6;
        import_own_state(&db, &list(), &state).await.unwrap();
        assert!(active_keys(&db, &list(), now).await.unwrap()[0].availability_unknown);
        let replacement = snapshot(now - 2);
        import(&db, &list(), &[replacement], now).await.unwrap();
        assert!(!active_keys(&db, &list(), now).await.unwrap()[0].availability_unknown);
        state.state = "absent".into();
        state.observed_at = now - 1;
        import_own_state(&db, &list(), &state).await.unwrap();
        let mut absent = snapshot(now - 1);
        absent.key_level = 0;
        absent.challenge_map_id = 0;
        absent.dungeon_name = "No keystone".into();
        import(&db, &list(), &[absent], now).await.unwrap();
        assert!(active_keys(&db, &list(), now).await.unwrap().is_empty());
        sync_allowlist(&db, &Allowlist { characters: vec![] })
            .await
            .unwrap();
        assert!(import_own_state(&db, &list(), &state).await.is_err());
        let conn = db.connect().await.unwrap();
        let row = conn
            .query("SELECT COUNT(*) FROM wow_keystone_snapshots", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 3);
        drop(conn);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn replica_report_bypasses_writer_lock_and_revalidates_authoritative_consent() {
        use axum::{Json, Router, extract::State, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        #[derive(Clone)]
        struct Fixture {
            db: BotDatabase,
            calls: Arc<AtomicUsize>,
            revoke_at: Arc<AtomicUsize>,
            outage: Arc<AtomicUsize>,
        }
        async fn query(
            State(state): State<Fixture>,
            Json(request): Json<serde_json::Value>,
        ) -> (axum::http::StatusCode, Json<serde_json::Value>) {
            if state.outage.load(Ordering::SeqCst) > 0 {
                return (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({"secret":"do not log response bodies"})),
                );
            }
            let call = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let conn = state.db.connect().await.unwrap();
            if state.revoke_at.load(Ordering::SeqCst) == call {
                let empty = Allowlist { characters: vec![] };
                conn.execute(
                    "UPDATE wow_keystone_consent SET revision=?,characters_json=?",
                    (
                        empty.revision().unwrap(),
                        serde_json::to_string(&empty).unwrap(),
                    ),
                )
                .await
                .unwrap();
            }
            let sql = request["requests"][0]["stmt"]["sql"].as_str().unwrap();
            assert_eq!(
                sql,
                "SELECT characters_json,revision FROM wow_keystone_consent WHERE singleton=1"
            );
            assert_eq!(request["requests"][1]["type"], "close");
            let args: Vec<turso::Value> = request["requests"][0]["stmt"]["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| turso::Value::Text(arg["value"].as_str().unwrap().into()))
                .collect();
            let mut query = conn.query(sql, args).await.unwrap();
            let mut rows = vec![];
            while let Some(row) = query.next().await.unwrap() {
                let values: Vec<_> = (0..row.column_count())
                    .map(|i| match row.get_value(i).unwrap() {
                        turso::Value::Text(v) => serde_json::json!({"type":"text","value":v}),
                        turso::Value::Integer(v) => {
                            serde_json::json!({"type":"integer","value":v.to_string()})
                        }
                        turso::Value::Null => serde_json::json!({"type":"null"}),
                        _ => panic!("unexpected fixture column type"),
                    })
                    .collect();
                rows.push(values);
            }
            (
                axum::http::StatusCode::OK,
                Json(
                    serde_json::json!({"results":[{"type":"ok","response":{"type":"execute","result":{"rows":rows,"affected_row_count":0}}},{"type":"ok","response":{"type":"close"}}]}),
                ),
            )
        }
        let dir = std::env::temp_dir().join(format!("ccc-http-report-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let now = Utc::now().timestamp();
        let mut consent = list();
        consent.characters.push(Character {
            name: "Fixturefriend".into(),
            realm: "Sargeras".into(),
        });
        let mut friend = snapshot(now - 10);
        friend.name = "Fixturefriend".into();
        friend.realm = "Sargeras".into();
        friend.source = "GUILD".into();
        friend.key_level = 17;
        let owner = snapshot(now - 30);
        test_import(&db, &consent, &[owner, friend.clone()], now)
            .await
            .unwrap();
        let mut party = snapshot(now - 10);
        party.source = "PARTY".into();
        party.key_level = 18;
        let mut absent = snapshot(now - 10);
        absent.key_level = 0;
        absent.challenge_map_id = 0;
        absent.dungeon_name = "No keystone".into();
        import(&db, &consent, &[party, absent], now).await.unwrap();
        let state = Fixture {
            db: db.clone(),
            calls: Arc::new(AtomicUsize::new(0)),
            revoke_at: Arc::new(AtomicUsize::new(0)),
            outage: Arc::new(AtomicUsize::new(0)),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v2/pipeline", post(query))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let cache = crate::keystone_replica::Replica::create(&db).await.unwrap();
        let service = KeystoneService {
            database: ReportDatabase::Replica {
                cache: cache.clone(),
                consent: crate::keystone_sql::Reader::fixture(
                    format!("http://{address}/v2/pipeline").parse().unwrap(),
                    Duration::from_secs(1),
                ),
            },
        };
        cache.set_success(now - 91);
        assert!(
            service
                .prepare_report()
                .await
                .unwrap_err()
                .to_string()
                .contains("stale or still initializing")
        );
        cache.set_success(now);
        let leases: Vec<_> = (0..3).map(|_| cache.lease().unwrap()).collect();
        assert!(
            service
                .prepare_report()
                .await
                .unwrap_err()
                .to_string()
                .contains("readers busy")
        );
        drop(leases);
        let guard = db.lock().await;
        let report = crate::discord::validated_keys_report(&service)
            .await
            .unwrap();
        assert!(report.contains("Fixturefriend") && !report.contains("Fixtureowner"));
        assert!(
            report.contains("background sync every 30s") && report.encode_utf16().count() <= 2000
        );
        drop(guard);
        let replacement = snapshot(now - 5);
        import(&db, &consent, &[replacement.clone()], now)
            .await
            .unwrap();
        let quality = OwnState {
            name: replacement.name,
            realm: replacement.realm,
            state: "unknown".into(),
            observed_at: now - 3,
        };
        import_own_state(&db, &consent, &quality).await.unwrap();
        let report = service.prepare_report().await.unwrap();
        assert!(report.contains("last verified key") && report.contains("Fixturefriend"));
        state
            .revoke_at
            .store(state.calls.load(Ordering::SeqCst) + 1, Ordering::SeqCst);
        assert!(
            service
                .prepare_report()
                .await
                .unwrap()
                .contains("No active allowlisted")
        );
        let calls = state.calls.load(Ordering::SeqCst);
        assert!(
            service
                .prepare_report()
                .await
                .unwrap()
                .contains("No active allowlisted")
        );
        assert_eq!(state.calls.load(Ordering::SeqCst), calls + 1);
        sync_allowlist(&db, &consent).await.unwrap();
        state.outage.store(1, Ordering::SeqCst);
        assert!(
            service
                .prepare_report()
                .await
                .unwrap_err()
                .to_string()
                .contains("status 503")
        );
        state.outage.store(0, Ordering::SeqCst);
        let conn = db.connect().await.unwrap();
        conn.execute("UPDATE wow_keystone_snapshots SET realm='Illidan' WHERE character_name='Fixturefriend'",()).await.unwrap();
        assert!(
            service
                .prepare_report()
                .await
                .unwrap_err()
                .to_string()
                .contains("denied identity")
        );
        server.abort();
        drop(conn);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
}
