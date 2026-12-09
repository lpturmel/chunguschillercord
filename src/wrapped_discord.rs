//! One-shot crawl of a server's Discord history for `/wrapped`.
//!
//! `--wrapped crawl YEAR` reads every text channel and thread once, folds each message into
//! per-person counters, and stores only the aggregates (no message text) in
//! `wrapped_discord_stats` / `wrapped_discord_server`. Re-running replaces that year.

use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use chrono::{DateTime, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use reqwest::{Client as HttpClient, StatusCode};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};
use tracing::{info, warn};

const DISCORD_API: &str = "https://discord.com/api/v10";
const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;
/// A roast with no reply or ping is aimed at whoever spoke within this window before it.
const ROAST_TARGET_SECS: i64 = 4 * 60;
/// Subjects for "favourite subject": name, emoji, and keywords (French and English). Ambiguous
/// words ("job" as in "bonne job", "work", "mid", "wow", "show") are left out on purpose.
pub(crate) const TOPICS: [(&str, &str, &[&str]); 15] = [
    ("League", "🎮", &["league", "ranked", "lp", "elo", "jungle", "jungler", "jg", "adc", "supp", "support", "toplane", "botlane", "champ", "nerf", "buff", "riot", "soloq", "solo", "duo", "flex", "promo", "gank", "baron", "drake", "inting", "int", "feed", "feeding", "tilt", "tilted", "diamond", "emerald", "plat", "platine", "master", "challenger", "worlds", "t1", "faker", "yasuo", "yuumi", "teemo", "lane", "laner", "kda", "ff15", "lck", "lec", "msi", "patch"]),
    ("WoW", "🐉", &["warcraft", "azeroth", "m+", "keystone", "raid", "raids", "mythic", "keystone", "dungeon", "donjon", "heroic", "tank", "healer", "dps", "ilvl", "loot", "vault", "weekly", "wipe", "guild", "affix", "rio"]),
    ("Sports", "⚽", &["football", "soccer", "foot", "match", "goal", "messi", "ronaldo", "fifa", "mondial", "worldcup", "hockey", "habs", "canadiens", "nhl", "nba", "nfl", "playoffs", "coupe", "stanley", "ballon", "argentine", "argentina", "arbitre", "ref"]),
    ("Food", "🍔", &["manger", "mange", "bouffe", "food", "pizza", "poutine", "burger", "sushi", "mcdo", "mcdonald", "mcdonalds", "souper", "diner", "dîner", "lunch", "dejeuner", "déjeuner", "faim", "hungry", "poulet", "chicken", "shawarma", "resto", "restaurant", "cook", "cuisine", "steak", "pâtes", "pates", "tacos", "ramen", "pho", "kfc"]),
    ("Work & school", "💼", &["travail", "travaille", "meeting", "shift", "salaire", "paye", "patron", "boss", "school", "école", "ecole", "cegep", "cégep", "uni", "université", "exam", "examen", "prof", "bureau", "office", "collègue", "coworker", "client"]),
    ("Money", "💸", &["money", "cash", "argent", "stock", "stocks", "crypto", "bitcoin", "btc", "invest", "investir", "loyer", "rent", "prix", "price", "cher", "expensive", "dollars", "piasses", "piastres", "hypothèque", "mortgage", "banque", "bank", "impôt", "impot", "taxes"]),
    ("Politics", "🏛️", &["trump", "politique", "politics", "gouvernement", "government", "election", "élection", "élections", "carney", "poilievre", "legault", "pq", "caq", "libéral", "liberal", "conservateur", "israel", "palestine", "ukraine", "russie", "russia", "war", "guerre", "president", "président", "ministre", "tarif", "tarifs"]),
    ("Romance", "💘", &["girl", "girls", "girlfriend", "gf", "blonde", "tinder", "bumble", "hinge", "crush", "wife", "femme", "rizz", "mariage", "marier", "copine", "bf", "boyfriend", "chum", "kiss"]),
    ("Partying", "🍺", &["bière", "biere", "beer", "beers", "drink", "drinks", "boire", "saoul", "soûl", "drunk", "party", "club", "bar", "shot", "shots", "vodka", "weed", "joint", "gin", "rhum", "vin", "wine"]),
    ("Shows & movies", "📺", &["film", "films", "movie", "movies", "série", "netflix", "anime", "episode", "épisode", "saison", "season", "marvel", "arcane", "trailer", "cinéma", "cinema"]),
    ("Music", "🎵", &["song", "songs", "chanson", "music", "musique", "album", "spotify", "rap", "rapper", "concert", "playlist"]),
    ("Tech", "🖥️", &["pc", "gpu", "cpu", "nvidia", "amd", "code", "chatgpt", "gpt", "claude", "openai", "llm", "iphone", "apple", "android", "setup", "monitor", "écran", "ecran", "clavier", "keyboard", "windows", "linux"]),
    ("Krillion", "🦐", &["krillion", "krill", "krills", "plankton", "deepcut"]),
    ("Wordle", "🟩", &["wordle", "wordles"]),
    ("Other games", "🕹️", &["steam", "nintendo", "xbox", "playstation", "ps5", "minecraft", "fortnite", "gta", "elden", "poe", "valorant", "valo", "csgo", "overwatch", "apex", "hots", "aion", "tft", "deadlock"]),
];
/// The subjects one message touches, each at most once. Only words count, not the channel:
/// otherwise every message in #wow would make WoW everyone's favourite subject.
pub(crate) fn message_topics(text: &str) -> Vec<&'static str> {
    let mut words = words(text).into_iter().collect::<HashSet<_>>();
    // Keep tokens like "m+" that the word splitter would cut.
    words.extend(text.to_lowercase().split_whitespace().map(|w| {
        w.trim_matches(|c: char| !c.is_alphanumeric() && c != '+').to_string()
    }));
    TOPICS
        .iter()
        .filter(|(_, _, keys)| keys.iter().any(|k| words.contains(*k)))
        .map(|(name, _, _)| *name)
        .collect()
}

fn topic_emoji(name: &str) -> &'static str {
    TOPICS
        .iter()
        .map(|(n, e, _)| (*n, *e))
        .find(|(n, _)| *n == name)
        .map_or("💬", |(_, e)| e)
}

/// Messages further apart than this end a hype burst.
const HYPE_GAP_SECS: i64 = 90;
const HYPE_MIN_MESSAGES: usize = 6;
/// The rot words: saying them raises your Rot Meter. Display name, then accepted spellings.
pub(crate) const ROT: [(&str, &[&str]); 6] = [
    ("Denis", &["denis"]),
    ("Greg", &["greg"]),
    ("Daniel", &["daniel"]),
    ("Chorba", &["chorba"]),
    ("L3dess", &["l3dess", "ledess"]),
    ("Loubia", &["loubia"]),
];

// ---------------------------------------------------------------------------------------
// Text analysis
// ---------------------------------------------------------------------------------------

fn is_emoji_base(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1F3FA | 0x1F400..=0x1FAFF | 0x2600..=0x27BF | 0x2B05..=0x2B55
        | 0x231A..=0x231B | 0x23E9..=0x23FA | 0x2934..=0x2935 | 0x3030 | 0x303D | 0x3297 | 0x3299
        | 0x203C | 0x2049 | 0x25AA..=0x25FE | 0x2194..=0x21AA)
}

fn is_emoji_modifier(c: char) -> bool {
    matches!(c as u32, 0xFE0F | 0x1F3FB..=0x1F3FF | 0x20E3 | 0xE0020..=0xE007F)
}

/// Unicode emoji clusters (ZWJ sequences, skin tones and flags kept together).
pub(crate) fn unicode_emojis(text: &str) -> Vec<String> {
    let chars = text.chars().collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !is_emoji_base(c) {
            i += 1;
            continue;
        }
        let mut cluster = String::from(c);
        i += 1;
        // Regional indicator pairs are flags.
        if (0x1F1E6..=0x1F1FF).contains(&(c as u32))
            && chars.get(i).is_some_and(|n| (0x1F1E6..=0x1F1FF).contains(&(*n as u32)))
        {
            cluster.push(chars[i]);
            i += 1;
        }
        loop {
            match chars.get(i) {
                Some(m) if is_emoji_modifier(*m) => {
                    cluster.push(*m);
                    i += 1;
                }
                Some('\u{200D}') if chars.get(i + 1).is_some_and(|n| is_emoji_base(*n)) => {
                    cluster.push('\u{200D}');
                    cluster.push(chars[i + 1]);
                    i += 2;
                }
                _ => break,
            }
        }
        out.push(cluster);
    }
    out
}

/// Custom emojis written as `<:name:id>` / `<a:name:id>`: (id, name, animated).
pub(crate) fn custom_emojis(text: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else { break };
        let inner = &rest[..end];
        let parts = inner.split(':').collect::<Vec<_>>();
        if let [animated @ ("" | "a"), name, id] = parts[..]
            && !name.is_empty()
            && id.len() >= 15
            && id.bytes().all(|b| b.is_ascii_digit())
        {
            out.push((id.to_string(), name.to_string(), animated == "a"));
        }
    }
    out
}

/// User mentions written as `<@id>` / `<@!id>`.
pub(crate) fn mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (index, _) in text.match_indices("<@") {
        let rest = text[index + 2..].trim_start_matches('!');
        let id = rest
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>();
        if id.len() >= 15 && rest[id.len()..].starts_with('>') {
            out.push(id);
        }
    }
    out
}

fn strip_markup(text: &str) -> String {
    text.split_whitespace()
        .filter(|w| !(w.starts_with("http://") || w.starts_with("https://") || w.starts_with("<")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn words(text: &str) -> Vec<String> {
    strip_markup(text)
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_matches('\'').to_string())
        .collect()
}

pub(crate) fn is_caps_rage(text: &str) -> bool {
    let text = strip_markup(text);
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let upper = text.chars().filter(|c| c.is_uppercase()).count();
    letters >= 6 && upper * 10 >= letters * 8
}

/// lol, loool, lmao, mdr, ptdr, xddd, ahah, hahaha, hehe…
pub(crate) fn is_laugh(word: &str) -> bool {
    let only = |set: &str| word.chars().all(|c| set.contains(c));
    let repeats = |a: &str, b: &str| word.matches(a).count() + word.matches(b).count();
    matches!(word, "lmao" | "lmfao" | "lul" | "kek")
        || word.starts_with("mdr")
        || word.starts_with("ptdr")
        || (word.len() >= 3
            && word.starts_with('l')
            && word.ends_with('l')
            && word[1..word.len() - 1].chars().all(|c| c == 'o'))
        || (word.len() >= 2 && word.starts_with('x') && word[1..].chars().all(|c| c == 'd'))
        || (word.len() >= 4 && only("ah") && repeats("ha", "ah") >= 3)
        || (word.len() >= 4 && only("he") && word.matches("he").count() >= 2)
}

fn is_bro(word: &str) -> bool {
    matches!(word, "bruh" | "brah" | "frero" | "frérot" | "frerot" | "brother")
        || (word.starts_with("bro") && word[3..].chars().all(|c| c == 'o'))
}

/// English and Québécois swears. Returns the canonical word for the swear jar.
pub(crate) fn swear(word: &str) -> Option<&'static str> {
    const CONTAINS: [(&str, &str); 9] = [
        ("fuck", "fuck"),
        ("shit", "shit"),
        ("bitch", "bitch"),
        ("tabarn", "tabarnak"),
        ("câliss", "câlisse"),
        ("caliss", "câlisse"),
        ("ciboire", "ciboire"),
        ("sacrament", "sacrament"),
        ("crisse", "crisse"),
    ];
    if let Some((_, canonical)) = CONTAINS.iter().find(|(stem, _)| word.contains(stem)) {
        return Some(canonical);
    }
    Some(match word {
        "damn" | "dammit" => "damn",
        "wtf" => "wtf",
        "stfu" => "stfu",
        "ass" | "asshole" | "asses" => "ass",
        "dick" | "dickhead" => "dick",
        "cunt" => "cunt",
        "crap" => "crap",
        "bastard" => "bastard",
        "criss" | "christ" => "crisse",
        "calice" | "câlice" | "calisse" => "câlisse",
        "osti" | "ostie" | "esti" | "estie" | "hostie" | "astie" => "osti",
        "merde" => "merde",
        "putain" => "putain",
        "tabarnak" | "tabarnac" | "tabarnaque" => "tabarnak",
        _ => return None,
    })
}

/// Second-person words: the roast is aimed at someone.
const SECOND_PERSON: [&str; 15] = [
    "tu", "t'es", "tes", "t", "toi", "ton", "ta", "you", "you're", "youre", "ur", "your", "u",
    "yourself", "t'as",
];
const INSULTS: [&str; 56] = [
    "cave", "con", "conne", "mongol", "mongole", "idiot", "dumb", "dumbass", "stupid", "retard",
    "retarded", "autiste", "clown", "trash", "noob", "loser", "niaiseux", "épais", "epais", "tata",
    "imbécile", "imbecile", "moron", "fraud", "fraude", "bozo", "cope", "mald", "malding", "mad",
    "cry", "pleure", "chiale", "fdp", "ntm", "pute", "salope", "shut", "stfu", "tg", "ferme",
    "yeule", "gueule", "dogshit", "garbage", "nul", "nulle", "pathetic", "pathétique", "ridicule",
    "delusional", "menteur", "liar", "wrong", "faux", "ratio",
];

/// A shot at someone: "you"/"tu" plus an insult or swear, or a swear in CAPS, and no laughing.
pub(crate) fn is_roast(text: &str) -> bool {
    let words = words(text);
    if words.iter().any(|w| is_laugh(w)) {
        return false;
    }
    let swears = words.iter().any(|w| swear(w).is_some());
    let insults = words.iter().any(|w| INSULTS.contains(&w.as_str()));
    let aimed = words.iter().any(|w| SECOND_PERSON.contains(&w.as_str()));
    (aimed && (swears || insults)) || (swears && is_caps_rage(text))
}

const HYPE_WORDS: [&str; 22] = [
    "yes", "lets", "let's", "go", "goat", "insane", "crazy", "fou", "malade", "holy", "omg",
    "wow", "clutch", "banger", "gg", "hype", "sheesh", "lfg", "incroyable", "ayo", "w", "oh",
];
const HYPE_EMOJIS: [char; 12] = ['🔥', '🗣', '😭', '🤣', '💀', '😂', '🎉', '🚀', '😱', '🤯', '👑', '🐐'];

/// CAPS, laughing, "!!", stretched words (YESSSS), short hype words or hype emojis.
pub(crate) fn is_hype(text: &str) -> bool {
    let words = words(text);
    let stretched = |w: &String| {
        let c = w.chars().collect::<Vec<_>>();
        c.len() >= 4 && c[c.len() - 4..].iter().all(|x| *x == c[c.len() - 1])
    };
    is_caps_rage(text)
        || text.matches('!').count() >= 2
        || words.iter().any(|w| is_laugh(w) || stretched(w))
        || (words.len() <= 4 && words.iter().any(|w| HYPE_WORDS.contains(&w.as_str())))
        || text.chars().any(|c| HYPE_EMOJIS.contains(&c))
}

/// `word` contains `term`, letting a letter repeat ("danieeeel", "l3desss", "mcdenis").
fn stretchy_contains(word: &str, term: &str) -> bool {
    let w = word.chars().collect::<Vec<_>>();
    let t = term.chars().collect::<Vec<_>>();
    (0..w.len()).any(|start| {
        let mut i = start;
        for (k, c) in t.iter().enumerate() {
            if w.get(i) != Some(c) {
                return false;
            }
            i += 1;
            if t.get(k + 1) != Some(c) {
                while w.get(i) == Some(c) {
                    i += 1;
                }
            }
        }
        true
    })
}

/// How many times each `ROT` word appears, in words and custom emoji names.
pub(crate) fn rot_hits(text: &str) -> [u32; ROT.len()] {
    let mut hits = [0; ROT.len()];
    let emoji_names = custom_emojis(text).into_iter().map(|(_, name, _)| name.to_lowercase());
    for word in words(text).into_iter().chain(emoji_names) {
        for (i, (_, spellings)) in ROT.iter().enumerate() {
            if spellings.iter().any(|s| stretchy_contains(&word, s)) {
                hits[i] += 1;
            }
        }
    }
    hits
}

// ---------------------------------------------------------------------------------------
// Aggregation
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct Msg {
    pub(crate) id: String,
    pub(crate) channel: String,
    pub(crate) author: String,
    pub(crate) bot: bool,
    pub(crate) at: DateTime<Utc>,
    pub(crate) content: String,
    pub(crate) edited: bool,
    pub(crate) reply_to: Option<String>,
    pub(crate) reactions: Vec<(String, Option<String>, bool, u32)>,
    pub(crate) images: u32,
    pub(crate) gifs: u32,
    pub(crate) videos: u32,
    pub(crate) files: u32,
    pub(crate) stickers: u32,
    /// @everyone or @here.
    pub(crate) everyone: bool,
    pub(crate) roles: Vec<String>,
}

impl Msg {
    pub(crate) fn from_api(channel: &str, m: &Value) -> Option<Self> {
        // Only normal messages and replies; joins, pins, boosts etc. are not speech.
        if !matches!(m["type"].as_u64(), Some(0 | 19)) {
            return None;
        }
        let content = m["content"].as_str().unwrap_or_default().to_string();
        let (mut images, mut gifs, mut videos, mut files) = (0, 0, 0, 0);
        for a in m["attachments"].as_array().into_iter().flatten() {
            let kind = a["content_type"].as_str().unwrap_or_default();
            let name = a["filename"].as_str().unwrap_or_default().to_lowercase();
            if kind == "image/gif" || name.ends_with(".gif") {
                gifs += 1;
            } else if kind.starts_with("image/") {
                images += 1;
            } else if kind.starts_with("video/") {
                videos += 1;
            } else {
                files += 1;
            }
        }
        let gif_embed = m["embeds"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|e| e["type"] == "gifv");
        let gif_link = content.contains("tenor.com/") || content.contains("giphy.com/");
        if gifs == 0 && (gif_embed || gif_link) {
            gifs = 1;
        }
        Some(Self {
            id: m["id"].as_str()?.to_string(),
            channel: channel.to_string(),
            author: m["author"]["id"].as_str()?.to_string(),
            bot: m["author"]["bot"].as_bool().unwrap_or(false)
                || m["webhook_id"].is_string(),
            at: DateTime::parse_from_rfc3339(m["timestamp"].as_str()?)
                .ok()?
                .with_timezone(&Utc),
            edited: m["edited_timestamp"].is_string(),
            reply_to: (m["type"] == 19)
                .then(|| m["referenced_message"]["author"]["id"].as_str().map(str::to_string))
                .flatten(),
            reactions: m["reactions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    Some((
                        r["emoji"]["name"].as_str()?.to_string(),
                        r["emoji"]["id"].as_str().map(str::to_string),
                        r["emoji"]["animated"].as_bool().unwrap_or(false),
                        r["count"].as_u64()? as u32,
                    ))
                })
                .collect(),
            stickers: m["sticker_items"].as_array().map(Vec::len).unwrap_or(0) as u32,
            everyone: m["mention_everyone"].as_bool().unwrap_or(false),
            roles: m["mention_roles"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r.as_str().map(str::to_string))
                .collect(),
            images,
            gifs,
            videos,
            files,
            content,
        })
    }

    fn links(&self) -> u32 {
        self.content
            .split_whitespace()
            .filter(|w| {
                (w.starts_with("http://") || w.starts_with("https://"))
                    && !w.contains("tenor.com/")
                    && !w.contains("giphy.com/")
            })
            .count() as u32
    }
}

fn emoji_key(name: &str, id: Option<&str>, animated: bool) -> String {
    match id {
        Some(id) => format!("{}:{name}:{id}", if animated { "a" } else { "c" }),
        None => format!("u:{name}"),
    }
}

fn emoji_json(key: &str, count: u32) -> Value {
    let mut parts = key.splitn(3, ':');
    let (kind, name, id) = (parts.next(), parts.next(), parts.next());
    match (kind, name, id) {
        (Some(kind @ ("a" | "c")), Some(name), Some(id)) => {
            json!({"name": name, "id": id, "animated": kind == "a", "count": count})
        }
        _ => json!({"emoji": key.strip_prefix("u:").unwrap_or(key), "count": count}),
    }
}

/// Reactions, channel, message ID, time and top reaction emojis of someone's most-reacted message.
type TopMessage = (u32, String, String, DateTime<Utc>, Vec<(String, u32)>);
/// A roast's reactions, time, channel and message ID.
type Shot = (u32, DateTime<Utc>, String, String);
/// One server award's stat.
type Stat<'a> = &'a dyn Fn(&Person) -> u32;

#[derive(Default)]
struct Person {
    messages: u32,
    chars: u64,
    words: u64,
    hours: [u32; 24],
    days: BTreeMap<NaiveDate, u32>,
    caps: u32,
    edited: u32,
    replies: u32,
    laughs: u32,
    bros: u32,
    rot: [u32; ROT.len()],
    topics: HashMap<&'static str, u32>,
    channels: HashMap<String, u32>,
    hype_moments: u32,
    hype_messages: u32,
    hype_biggest: Option<Burst>,
    hype_with: HashMap<String, u32>,
    swears: u32,
    swear_words: HashMap<&'static str, u32>,
    emojis: HashMap<String, u32>,
    images: u32,
    gifs: u32,
    videos: u32,
    links: u32,
    stickers: u32,
    everyone_pings: u32,
    role_pings: u32,
    roles_pinged: HashMap<String, u32>,
    files: u32,
    reactions_received: u32,
    top_message: Option<TopMessage>,
    replied_to: HashMap<String, u32>,
    pinged: HashMap<String, u32>,
}

/// Roasts from one person at another, and the one that got the most reactions.
#[derive(Clone, Debug, Default)]
struct Shots {
    count: u32,
    best: Option<Shot>,
}

/// A qualifying hype burst: messages, people, minutes, start, channel, first message.
#[derive(Clone, Debug)]
struct Burst {
    messages: usize,
    people: usize,
    minutes: i64,
    start: DateTime<Utc>,
    channel: String,
    first_id: String,
}

struct BurstMsg {
    author: String,
    at: DateTime<Utc>,
    id: String,
    channel: String,
    hype: bool,
}

/// Folds messages (each channel oldest-first) into per-person and server aggregates.
pub(crate) struct Aggregator {
    guild: String,
    time_zone: Tz,
    people: HashMap<String, Person>,
    channels: BTreeMap<String, u32>,
    server_days: BTreeMap<NaiveDate, u32>,
    server_emojis: HashMap<String, u32>,
    /// (from, to) -> roasts.
    shots: HashMap<(String, String), Shots>,
    previous: Option<Msg>,
    /// Role ID -> name, for role-ping stats.
    role_names: HashMap<String, String>,
    burst: Vec<BurstMsg>,
    hype_moments: u32,
    hype_of_year: Option<Burst>,
    rot: [u32; ROT.len()],
    topics: HashMap<&'static str, u32>,
}

impl Aggregator {
    pub(crate) fn new(guild: &str, time_zone: Tz) -> Self {
        Self {
            guild: guild.into(),
            time_zone,
            people: HashMap::new(),
            channels: BTreeMap::new(),
            server_days: BTreeMap::new(),
            server_emojis: HashMap::new(),
            shots: HashMap::new(),
            previous: None,
            role_names: HashMap::new(),
            burst: Vec::new(),
            hype_moments: 0,
            hype_of_year: None,
            rot: [0; ROT.len()],
            topics: HashMap::new(),
        }
    }

    pub(crate) fn set_role_names(&mut self, names: HashMap<String, String>) {
        self.role_names = names;
    }

    fn role_name(&self, id: &str) -> String {
        self.role_names.get(id).cloned().unwrap_or_else(|| "a mystery role".into())
    }

    /// Call between channels so bursts and roast targets never span two channels.
    pub(crate) fn end_channel(&mut self) {
        self.flush_burst();
        self.previous = None;
    }

    pub(crate) fn add(&mut self, channel_name: &str, m: Msg) {
        if m.bot {
            return;
        }
        let local = m.at.with_timezone(&self.time_zone);
        *self.channels.entry(channel_name.to_string()).or_default() += 1;
        *self.server_days.entry(local.date_naive()).or_default() += 1;
        let words = words(&m.content);
        let unicode = unicode_emojis(&m.content);
        let custom = custom_emojis(&m.content);
        let p = self.people.entry(m.author.clone()).or_default();
        p.messages += 1;
        p.chars += m.content.chars().count() as u64;
        p.words += words.len() as u64;
        p.hours[local.hour() as usize] += 1;
        *p.days.entry(local.date_naive()).or_default() += 1;
        p.caps += u32::from(is_caps_rage(&m.content));
        p.edited += u32::from(m.edited);
        p.laughs += words.iter().filter(|w| is_laugh(w)).count() as u32;
        *p.channels.entry(channel_name.to_string()).or_default() += 1;
        for topic in message_topics(&m.content) {
            *p.topics.entry(topic).or_default() += 1;
            *self.topics.entry(topic).or_default() += 1;
        }
        for (i, n) in rot_hits(&m.content).into_iter().enumerate() {
            p.rot[i] += n;
            self.rot[i] += n;
        }
        p.bros += words.iter().filter(|w| is_bro(w)).count() as u32;
        for word in words.iter().filter_map(|w| swear(w)) {
            p.swears += 1;
            *p.swear_words.entry(word).or_default() += 1;
        }
        for e in &unicode {
            *p.emojis.entry(format!("u:{e}")).or_default() += 1;
            *self.server_emojis.entry(format!("u:{e}")).or_default() += 1;
        }
        for (id, name, animated) in &custom {
            let key = emoji_key(name, Some(id), *animated);
            *p.emojis.entry(key.clone()).or_default() += 1;
            *self.server_emojis.entry(key).or_default() += 1;
        }
        p.images += m.images;
        p.gifs += m.gifs;
        p.videos += m.videos;
        p.files += m.files;
        p.stickers += m.stickers;
        p.everyone_pings += u32::from(m.everyone);
        for role in m.roles.iter().collect::<HashSet<_>>() {
            p.role_pings += 1;
            *p.roles_pinged.entry(role.clone()).or_default() += 1;
        }
        p.links += m.links();
        let reactions = m.reactions.iter().map(|r| r.3).sum::<u32>();
        p.reactions_received += reactions;
        if reactions > 0 && p.top_message.as_ref().is_none_or(|t| reactions > t.0) {
            let mut emojis = m
                .reactions
                .iter()
                .map(|(name, id, animated, n)| (emoji_key(name, id.as_deref(), *animated), *n))
                .collect::<Vec<_>>();
            emojis.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            emojis.truncate(4);
            p.top_message = Some((reactions, m.channel.clone(), m.id.clone(), m.at, emojis));
        }
        if let Some(target) = m.reply_to.as_ref().filter(|t| **t != m.author) {
            p.replies += 1;
            *p.replied_to.entry(target.clone()).or_default() += 1;
        }
        for target in mentions(&m.content).into_iter().collect::<HashSet<_>>() {
            if target != m.author && m.reply_to.as_ref() != Some(&target) {
                *p.pinged.entry(target).or_default() += 1;
            }
        }
        self.track_roast(&m);
        self.track_burst(&m);
        self.previous = Some(m);
    }

    /// Credit a roast to its target: the reply target, else the first person pinged, else
    /// whoever spoke just before.
    fn track_roast(&mut self, m: &Msg) {
        if !is_roast(&m.content) {
            return;
        }
        let target = m
            .reply_to
            .clone()
            .or_else(|| mentions(&m.content).into_iter().next())
            .or_else(|| {
                self.previous
                    .as_ref()
                    .filter(|p| (m.at - p.at).num_seconds() <= ROAST_TARGET_SECS)
                    .map(|p| p.author.clone())
            });
        let Some(target) = target.filter(|t| *t != m.author) else {
            return;
        };
        let reactions = m.reactions.iter().map(|r| r.3).sum::<u32>();
        let shots = self.shots.entry((m.author.clone(), target)).or_default();
        shots.count += 1;
        if shots.best.as_ref().is_none_or(|b| reactions >= b.0) {
            shots.best = Some((reactions, m.at, m.channel.clone(), m.id.clone()));
        }
    }

    /// Both directions of a beef: (fired by `a`, fired by `b`, best shot either way).
    fn beef(&self, a: &str, b: &str) -> (u32, u32, Option<&Shot>) {
        let ab = self.shots.get(&(a.to_string(), b.to_string()));
        let ba = self.shots.get(&(b.to_string(), a.to_string()));
        let best = [ab, ba]
            .into_iter()
            .flatten()
            .filter_map(|s| s.best.as_ref())
            .max_by_key(|b| (b.0, b.1));
        (ab.map_or(0, |s| s.count), ba.map_or(0, |s| s.count), best)
    }

    /// Pairs where both people have roasted each other, with their total shots.
    fn feuds(&self) -> Vec<(String, String, u32)> {
        let mut pairs = self
            .shots
            .keys()
            .filter(|(a, b)| a < b)
            .chain(self.shots.keys().filter(|(a, b)| a > b).filter(|(a, b)| {
                !self.shots.contains_key(&(b.clone(), a.clone()))
            }))
            .map(|(a, b)| if a < b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) })
            .collect::<Vec<_>>();
        pairs.sort();
        pairs.dedup();
        pairs
            .into_iter()
            .filter_map(|(a, b)| {
                let (ab, ba, _) = self.beef(&a, &b);
                (ab > 0 && ba > 0).then_some((a, b, ab + ba))
            })
            .collect()
    }

    fn shot_json(&self, best: Option<&Shot>) -> Value {
        best.map_or(Value::Null, |(reactions, at, channel, id)| {
            json!({
                "reactions": reactions,
                "date": at.with_timezone(&self.time_zone).date_naive().to_string(),
                "url": self.url(channel, id),
            })
        })
    }

    /// A hype moment is a fast burst (2+ messages a minute) from 2+ people that is mostly hype.
    fn track_burst(&mut self, m: &Msg) {
        if self
            .burst
            .last()
            .is_some_and(|last| (m.at - last.at).num_seconds() > HYPE_GAP_SECS)
        {
            self.flush_burst();
        }
        self.burst.push(BurstMsg {
            author: m.author.clone(),
            at: m.at,
            id: m.id.clone(),
            channel: m.channel.clone(),
            hype: is_hype(&m.content),
        });
    }

    fn flush_burst(&mut self) {
        let run = std::mem::take(&mut self.burst);
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            return;
        };
        let seconds = (last.at - first.at).num_seconds().max(60);
        let hype = run.iter().filter(|m| m.hype).count();
        let mut authors = HashMap::<&str, u32>::new();
        for m in &run {
            *authors.entry(&m.author).or_default() += 1;
        }
        if run.len() < HYPE_MIN_MESSAGES
            || authors.len() < 2
            || hype * 2 < run.len()
            || (run.len() as i64) * 60 < seconds * 2
        {
            return;
        }
        let burst = Burst {
            messages: run.len(),
            people: authors.len(),
            minutes: (seconds + 59) / 60,
            start: first.at,
            channel: first.channel.clone(),
            first_id: first.id.clone(),
        };
        self.hype_moments += 1;
        if self.hype_of_year.as_ref().is_none_or(|b| burst.messages > b.messages) {
            self.hype_of_year = Some(burst.clone());
        }
        for (author, count) in &authors {
            let p = self.people.entry(author.to_string()).or_default();
            p.hype_moments += 1;
            p.hype_messages += count;
            if p.hype_biggest.as_ref().is_none_or(|b| burst.messages > b.messages) {
                p.hype_biggest = Some(burst.clone());
            }
            for other in authors.keys().filter(|o| *o != author) {
                *p.hype_with.entry(other.to_string()).or_default() += 1;
            }
        }
    }

    fn burst_json(&self, b: &Burst) -> Value {
        json!({
            "messages": b.messages, "people": b.people, "minutes": b.minutes,
            "date": b.start.with_timezone(&self.time_zone).date_naive().to_string(),
            "url": self.url(&b.channel, &b.first_id),
        })
    }

    /// Top subjects by count, and the "obsession": the subject this person brings up most
    /// often compared with the whole server (at least 10 messages and 1.3x the server rate).
    fn subjects_json(&self, p: &Person) -> Value {
        let server_messages = f64::from(self.people.values().map(|p| p.messages).sum::<u32>().max(1));
        let mut top = p.topics.iter().collect::<Vec<_>>();
        top.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let obsession = p
            .topics
            .iter()
            .filter(|(_, n)| **n >= 10)
            .map(|(name, n)| {
                let mine = f64::from(*n) / f64::from(p.messages.max(1));
                let theirs = f64::from(self.topics.get(name).copied().unwrap_or(1)) / server_messages;
                (*name, mine / theirs)
            })
            .filter(|(_, lift)| *lift >= 1.3)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let home = p
            .channels
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(name, n)| json!({"name": name, "count": n, "share": n * 100 / p.messages.max(1)}));
        json!({
            "home": home,
            "top": top.iter().take(3).map(|(name, n)| json!({
                "name": name, "emoji": topic_emoji(name), "count": n,
                "share": (f64::from(**n) * 1000.0 / f64::from(p.messages.max(1))).round() / 10.0,
            })).collect::<Vec<_>>(),
            "obsession": obsession.map(|(name, lift)| json!({
                "name": name, "emoji": topic_emoji(name), "lift": (lift * 10.0).round() / 10.0,
            })),
        })
    }

    fn url(&self, channel: &str, message: &str) -> String {
        format!("https://discord.com/channels/{}/{channel}/{message}", self.guild)
    }

    /// Per-person stats and the server summary. `members` maps user ID -> member JSON.
    pub(crate) fn finish(mut self, members: &HashMap<String, Value>) -> (HashMap<String, Value>, Value) {
        self.end_channel();
        let mut ranking = self
            .people
            .iter()
            .map(|(id, p)| (p.messages, id.clone()))
            .collect::<Vec<_>>();
        ranking.sort_by(|a, b| b.cmp(a));
        let rank_of = ranking
            .iter()
            .enumerate()
            .map(|(i, (_, id))| (id.clone(), i + 1))
            .collect::<HashMap<_, _>>();
        let top = |map: &HashMap<String, u32>| {
            map.iter()
                .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(id, n)| json!({"id": id, "count": n}))
        };
        // Inverse maps: who pings / replies to each person.
        let mut pinged_by: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut mutual: HashMap<String, HashMap<String, u32>> = HashMap::new();
        for (from, p) in &self.people {
            for (to, n) in &p.pinged {
                *pinged_by.entry(to.clone()).or_default().entry(from.clone()).or_default() += n;
            }
            for (to, n) in &p.replied_to {
                *mutual.entry(from.clone()).or_default().entry(to.clone()).or_default() += n;
                *mutual.entry(to.clone()).or_default().entry(from.clone()).or_default() += n;
            }
        }
        let feuds = self.feuds();
        let mut users = HashMap::new();
        for (id, p) in &self.people {
            let days = p.days.keys().copied().collect::<Vec<_>>();
            let silence = days
                .windows(2)
                .map(|w| (w[0], w[1], (w[1] - w[0]).num_days() - 1))
                .max_by_key(|(_, _, gap)| *gap)
                .filter(|(_, _, gap)| *gap > 0);
            let worst_day = p.days.iter().max_by_key(|(d, n)| (**n, std::cmp::Reverse(**d)));
            let mut emojis = p.emojis.iter().collect::<Vec<_>>();
            emojis.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let mut swear_words = p.swear_words.iter().collect::<Vec<_>>();
            swear_words.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let nemesis = feuds
                .iter()
                .filter_map(|(a, b, total)| {
                    (a == id).then_some((b, total)).or_else(|| (b == id).then_some((a, total)))
                })
                .max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0)))
                .map(|(other, total)| {
                    let (fired, taken, best) = self.beef(id, other);
                    json!({"id": other, "fired": fired, "taken": taken, "total": total, "best": self.shot_json(best)})
                });
            let fired = self.shots.iter().filter(|((from, _), _)| from == id).map(|(_, s)| s.count).sum::<u32>();
            let taken = self.shots.iter().filter(|((_, to), _)| to == id).map(|(_, s)| s.count).sum::<u32>();
            let member = members.get(id);
            users.insert(
                id.clone(),
                json!({
                    "messages": p.messages,
                    "rank": rank_of.get(id),
                    "people": ranking.len(),
                    "chars": p.chars,
                    "words": p.words,
                    "active_days": days.len(),
                    "first": days.first().map(NaiveDate::to_string),
                    "last": days.last().map(NaiveDate::to_string),
                    "hours": p.hours,
                    "night": p.hours[1..5].iter().sum::<u32>(),
                    "worst_day": worst_day.map(|(d, n)| json!({"date": d.to_string(), "count": n})),
                    "silence": silence.map(|(from, to, days)| json!({"from": from.to_string(), "to": to.to_string(), "days": days})),
                    "caps": p.caps,
                    "edited": p.edited,
                    "replies": p.replies,
                    "laughs": p.laughs,
                    "rot": rot_json(p, &self.people),
                    "subjects": self.subjects_json(p),
                    "hype": (p.hype_moments > 0).then(|| json!({
                        "moments": p.hype_moments,
                        "messages": p.hype_messages,
                        "biggest": p.hype_biggest.as_ref().map(|b| self.burst_json(b)),
                        "partner": top(&p.hype_with),
                    })),
                    "bros": p.bros,
                    "swears": p.swears,
                    "swear_words": swear_words.iter().take(3).map(|(w, n)| json!({"word": w, "count": n})).collect::<Vec<_>>(),
                    "emojis": emojis.iter().take(6).map(|(k, n)| emoji_json(k, **n)).collect::<Vec<_>>(),
                    "media": {"images": p.images, "gifs": p.gifs, "videos": p.videos, "links": p.links, "stickers": p.stickers, "files": p.files},
                    "reactions_received": p.reactions_received,
                    "top_message": p.top_message.as_ref().map(|(n, channel, message, at, emojis)| json!({
                        "reactions": n,
                        "date": at.with_timezone(&self.time_zone).date_naive().to_string(),
                        "url": self.url(channel, message),
                        "emojis": emojis.iter().map(|(k, n)| emoji_json(k, *n)).collect::<Vec<_>>(),
                    })),
                    "ride_or_die": mutual.get(id).and_then(top),
                    "pinged_most": top(&p.pinged),
                    "pinged_by": pinged_by.get(id).and_then(top),
                    "nemesis": nemesis,
                    "shots": {"fired": fired, "taken": taken},
                    "pings": {
                        "everyone": p.everyone_pings,
                        "roles": p.role_pings,
                        "total": p.everyone_pings + p.role_pings,
                        "rank": (p.everyone_pings + p.role_pings > 0).then(|| {
                            1 + self.people.values().filter(|o| o.everyone_pings + o.role_pings > p.everyone_pings + p.role_pings).count()
                        }),
                        "favourite_role": p.roles_pinged.iter()
                            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                            .map(|(id, n)| json!({"name": self.role_name(id), "count": n})),
                    },
                    "joined_at": member.and_then(|m| m["joined_at"].as_str()),
                    "boosting_since": member.and_then(|m| m["premium_since"].as_str()),
                }),
            );
        }
        let mut channels = self.channels.iter().collect::<Vec<_>>();
        channels.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let mut server_emojis = self.server_emojis.iter().collect::<Vec<_>>();
        server_emojis.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let feud_of_year = feuds
            .iter()
            .max_by(|x, y| x.2.cmp(&y.2).then(y.0.cmp(&x.0)))
            .map(|(a, b, total)| {
                let (ab, ba, best) = self.beef(a, b);
                json!({"a": a, "b": b, "a_to_b": ab, "b_to_a": ba, "total": total, "best": self.shot_json(best)})
            });
        let busiest = self.server_days.iter().max_by_key(|(d, n)| (**n, std::cmp::Reverse(**d)));
        let mut topics = self.topics.iter().collect::<Vec<_>>();
        topics.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let subjects = topics
            .iter()
            .take(5)
            .map(|(name, n)| json!({"name": name, "emoji": topic_emoji(name), "count": n}))
            .collect::<Vec<_>>();
        let sum = |f: &dyn Fn(&Person) -> u64| self.people.values().map(f).sum::<u64>();
        let mut hours = [0u32; 24];
        for p in self.people.values() {
            for (h, n) in p.hours.iter().enumerate() {
                hours[h] += n;
            }
        }
        let quietest = self.server_days.iter().min_by_key(|(d, n)| (**n, **d));
        let messages = sum(&|p| u64::from(p.messages));
        let server = json!({
            "messages": messages,
            "people": self.people.len(),
            "words": sum(&|p| p.words),
            "active_days": self.server_days.len(),
            "per_day": messages as f64 / self.server_days.len().max(1) as f64,
            "hours": hours,
            "quietest_day": quietest.map(|(d, n)| json!({"date": d.to_string(), "count": n})),
            "totals": {
                "swears": sum(&|p| u64::from(p.swears)),
                "laughs": sum(&|p| u64::from(p.laughs)),
                "caps": sum(&|p| u64::from(p.caps)),
                "edited": sum(&|p| u64::from(p.edited)),
                "gifs": sum(&|p| u64::from(p.gifs)),
                "images": sum(&|p| u64::from(p.images)),
                "links": sum(&|p| u64::from(p.links)),
                "reactions": sum(&|p| u64::from(p.reactions_received)),
                "replies": sum(&|p| u64::from(p.replies)),
            },
            "awards": self.awards(),
            "pings": self.pings_json(),
            "channels": channels.iter().map(|(name, n)| json!({"name": name, "count": n})).collect::<Vec<_>>(),
            "busiest_day": busiest.map(|(d, n)| json!({"date": d.to_string(), "count": n})),
            "top_emojis": server_emojis.iter().take(5).map(|(k, n)| emoji_json(k, **n)).collect::<Vec<_>>(),
            "feuds": feuds.len(),
            "shots": self.shots.values().map(|s| s.count).sum::<u32>(),
            "hype_moments": self.hype_moments,
            "hype_of_year": self.hype_of_year.as_ref().map(|b| self.burst_json(b)),
            "subjects": subjects,
            "rot": {
                "total": self.rot.iter().sum::<u32>(),
                "rotters": self.people.values().filter(|p| p.rot.iter().sum::<u32>() > 0).count(),
                "words": ROT.iter().enumerate().map(|(i, (name, _))| json!({"name": name, "count": self.rot[i]})).collect::<Vec<_>>(),
            },
            "feud_of_year": feud_of_year,
        });
        (users, server)
    }
}

impl Aggregator {
    /// Server-wide mass pings: totals, the most-pinged role, and the loudest people.
    fn pings_json(&self) -> Value {
        let mut roles = HashMap::<&String, u32>::new();
        for p in self.people.values() {
            for (role, n) in &p.roles_pinged {
                *roles.entry(role).or_default() += n;
            }
        }
        let mut loudest = self
            .people
            .iter()
            .map(|(id, p)| (p.everyone_pings + p.role_pings, id, p))
            .filter(|(n, _, _)| *n > 0)
            .collect::<Vec<_>>();
        loudest.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        json!({
            "everyone": self.people.values().map(|p| p.everyone_pings).sum::<u32>(),
            "roles": self.people.values().map(|p| p.role_pings).sum::<u32>(),
            "pingers": loudest.len(),
            "top_role": roles.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(id, n)| json!({"name": self.role_name(id), "count": n})),
            "loudest": loudest.iter().take(5).map(|(n, id, p)| json!({
                "id": id, "total": n, "everyone": p.everyone_pings, "roles": p.role_pings,
            })).collect::<Vec<_>>(),
        })
    }

    /// Server awards: the leader for each stat (ties go to the smaller user ID).
    fn awards(&self) -> Vec<Value> {
        let rot = |p: &Person| p.rot.iter().sum::<u32>();
        let awards: [(&str, &str, &str, Stat); 10] = [
            ("yapper", "🗣️", "Top yapper", &|p| p.messages),
            ("reacted", "🏆", "Most reacted", &|p| p.reactions_received),
            ("rot", "🧠", "Most rotted brain", &rot),
            ("hype", "🔊", "Hype champion", &|p| p.hype_moments),
            ("swears", "🤬", "Swear jar champion", &|p| p.swears),
            ("caps", "🔠", "CAPS LOCK menace", &|p| p.caps),
            ("night", "🦝", "Night owl", &|p| p.hours[1..5].iter().sum()),
            ("gifs", "🎞️", "GIF dealer", &|p| p.gifs),
            ("laughs", "😂", "Laugh track", &|p| p.laughs),
            ("pings", "📢", "Mass pinger", &|p| p.everyone_pings + p.role_pings),
        ];
        awards
            .iter()
            .filter_map(|(key, emoji, title, stat)| {
                self.people
                    .iter()
                    .map(|(id, p)| (stat(p), id))
                    .filter(|(n, _)| *n > 0)
                    .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(a.1)))
                    .map(|(n, id)| json!({"key": key, "emoji": emoji, "title": title, "id": id, "count": n}))
            })
            .collect()
    }
}

/// One person's Rot Meter: total, leaderboard rank (most rot = #1), favourite rot word,
/// and each word's count.
fn rot_json(p: &Person, people: &HashMap<String, Person>) -> Value {
    let total = p.rot.iter().sum::<u32>();
    let totals = people.values().map(|o| o.rot.iter().sum::<u32>());
    let favourite = p
        .rot
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(&a.0)))
        .map(|(i, n)| json!({"name": ROT[i].0, "count": n}));
    json!({
        "total": total,
        "rank": (total > 0).then(|| 1 + totals.clone().filter(|t| *t > total).count()),
        "rotters": totals.filter(|t| *t > 0).count(),
        "favourite": favourite,
        "words": ROT.iter().enumerate().map(|(i, (name, _))| json!({"name": name, "count": p.rot[i]})).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------------------
// Crawling
// ---------------------------------------------------------------------------------------

fn snowflake_at(at: DateTime<Utc>) -> u64 {
    ((at.timestamp_millis() - DISCORD_EPOCH_MS).max(0) as u64) << 22
}

struct Api {
    http: HttpClient,
    token: String,
}

impl Api {
    /// GET with rate-limit handling; `Ok(None)` for channels the bot cannot read.
    async fn get(&self, path: &str) -> Result<Option<Value>> {
        for _ in 0..8 {
            let response = match self
                .http
                .get(format!("{DISCORD_API}/{path}"))
                .header("Authorization", format!("Bot {}", self.token))
                .send()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    warn!(path, "Discord request failed, retrying: {err}");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            let status = response.status();
            let remaining = response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u32>().ok());
            let reset = response
                .headers()
                .get("x-ratelimit-reset-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<f64>().ok());
            if status == StatusCode::TOO_MANY_REQUESTS {
                let body: Value = response.json().await.unwrap_or_default();
                let wait = body["retry_after"].as_f64().or(reset).unwrap_or(1.0);
                tokio::time::sleep(Duration::from_secs_f64(wait + 0.1)).await;
                continue;
            }
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
                return Ok(None);
            }
            if status.is_server_error() {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            if !status.is_success() {
                return Err(Error::Config(format!("Discord GET {path} failed ({status})")));
            }
            // A body cut off mid-transfer is retried, not fatal.
            let body = match response.bytes().await.map(|b| serde_json::from_slice(&b)) {
                Ok(Ok(body)) => body,
                Ok(Err(err)) => {
                    warn!(path, "Discord sent an unreadable body, retrying: {err}");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(err) => {
                    warn!(path, "Discord response was cut off, retrying: {err}");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            if remaining == Some(0) {
                tokio::time::sleep(Duration::from_secs_f64(reset.unwrap_or(1.0))).await;
            }
            return Ok(Some(body));
        }
        Err(Error::Config(format!("Discord GET {path} kept failing")))
    }
}

/// Text channels, voice-channel chats, and every thread that could hold this year's messages.
async fn readable_channels(api: &Api, guild: &str, since: DateTime<Utc>) -> Result<Vec<(String, String)>> {
    let channels = api
        .get(&format!("guilds/{guild}/channels"))
        .await?
        .unwrap_or_default();
    let channels = channels.as_array().cloned().unwrap_or_default();
    let names = channels
        .iter()
        .filter_map(|c| Some((c["id"].as_str()?.to_string(), c["name"].as_str()?.to_string())))
        .collect::<HashMap<_, _>>();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for c in &channels {
        let (Some(id), Some(kind)) = (c["id"].as_str(), c["type"].as_u64()) else {
            continue;
        };
        if matches!(kind, 0 | 2 | 5 | 13) && seen.insert(id.to_string()) {
            out.push((id.to_string(), names[id].clone()));
        }
        if matches!(kind, 0 | 5 | 15 | 16) {
            for scope in ["public", "private"] {
                let mut before: Option<String> = None;
                loop {
                    let path = match &before {
                        Some(b) => format!("channels/{id}/threads/archived/{scope}?limit=100&before={b}"),
                        None => format!("channels/{id}/threads/archived/{scope}?limit=100"),
                    };
                    let Some(page) = api.get(&path).await? else { break };
                    let threads = page["threads"].as_array().cloned().unwrap_or_default();
                    for t in &threads {
                        if let Some(tid) = t["id"].as_str()
                            && seen.insert(tid.to_string())
                        {
                            out.push((tid.to_string(), format!("{} › {}", names[id], t["name"].as_str().unwrap_or("thread"))));
                        }
                    }
                    let oldest = threads
                        .last()
                        .and_then(|t| t["thread_metadata"]["archive_timestamp"].as_str())
                        .map(str::to_string);
                    let too_old = oldest
                        .as_deref()
                        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                        .is_some_and(|t| t < since);
                    if page["has_more"] != true || oldest.is_none() || too_old {
                        break;
                    }
                    before = oldest;
                }
            }
        }
    }
    if let Some(active) = api.get(&format!("guilds/{guild}/threads/active")).await? {
        for t in active["threads"].as_array().into_iter().flatten() {
            if let Some(tid) = t["id"].as_str()
                && seen.insert(tid.to_string())
            {
                let parent = t["parent_id"].as_str().and_then(|p| names.get(p)).cloned().unwrap_or_default();
                out.push((tid.to_string(), format!("{parent} › {}", t["name"].as_str().unwrap_or("thread"))));
            }
        }
    }
    Ok(out)
}

async fn members(api: &Api, guild: &str) -> Result<HashMap<String, Value>> {
    let mut out = HashMap::new();
    let mut after = "0".to_string();
    loop {
        let Some(page) = api
            .get(&format!("guilds/{guild}/members?limit=1000&after={after}"))
            .await?
        else {
            break;
        };
        let list = page.as_array().cloned().unwrap_or_default();
        for m in &list {
            if let Some(id) = m["user"]["id"].as_str() {
                after = id.to_string();
                out.insert(id.to_string(), m.clone());
            }
        }
        if list.len() < 1000 {
            break;
        }
    }
    Ok(out)
}

#[derive(Debug)]
pub(crate) struct Crawl {
    pub(crate) users: HashMap<String, Value>,
    pub(crate) server: Value,
}

pub(crate) async fn crawl(token: &str, guild: &str, year: i32, time_zone: Tz) -> Result<Crawl> {
    let api = Api {
        http: HttpClient::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("chunguschillercord/0.1 wrapped crawl")
            .build()?,
        token: token.to_string(),
    };
    let since = time_zone
        .with_ymd_and_hms(year, 1, 1, 0, 0, 0)
        .single()
        .ok_or_else(|| Error::Config("bad year".into()))?
        .with_timezone(&Utc);
    let until = time_zone
        .with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0)
        .single()
        .ok_or_else(|| Error::Config("bad year".into()))?
        .with_timezone(&Utc);
    let channels = readable_channels(&api, guild, since).await?;
    let mut agg = Aggregator::new(guild, time_zone);
    let mut total = 0;
    for (id, name) in &channels {
        let mut before = snowflake_at(until).to_string();
        let mut messages = Vec::new();
        'pages: loop {
            let Some(page) = api
                .get(&format!("channels/{id}/messages?limit=100&before={before}"))
                .await?
            else {
                break;
            };
            let page = page.as_array().cloned().unwrap_or_default();
            for m in &page {
                if let Some(msg_id) = m["id"].as_str() {
                    before = msg_id.to_string();
                }
                match Msg::from_api(id, m) {
                    Some(msg) if msg.at < since => break 'pages,
                    Some(msg) => messages.push(msg),
                    None => {}
                }
            }
            if page.len() < 100 {
                break;
            }
        }
        if messages.is_empty() {
            continue;
        }
        messages.reverse();
        total += messages.len();
        info!(channel = %name, messages = messages.len(), "Wrapped crawl read channel");
        println!("  #{name:<40} {:>6} messages", messages.len());
        for m in messages {
            agg.add(name, m);
        }
        agg.end_channel();
    }
    if total == 0 {
        warn!(year, "Wrapped crawl found no messages");
    }
    let roles = api
        .get(&format!("guilds/{guild}/roles"))
        .await?
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?.to_string(), r["name"].as_str()?.to_string())))
        .collect();
    agg.set_role_names(roles);
    let members = members(&api, guild).await?;
    let (users, server) = agg.finish(&members);
    Ok(Crawl { users, server })
}

// ---------------------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------------------

pub(crate) async fn save(db: &BotDatabase, guild: &str, year: i32, crawl: &Crawl) -> Result<()> {
    let _guard = db.lock().await;
    let c = db.connect().await?;
    c.execute("BEGIN IMMEDIATE", ()).await?;
    let result = async {
        c.execute(
            "DELETE FROM wrapped_discord_stats WHERE guild_id = ? AND year = ?",
            (guild, year),
        )
        .await?;
        c.execute(
            "DELETE FROM wrapped_discord_server WHERE guild_id = ? AND year = ?",
            (guild, year),
        )
        .await?;
        for (user, stats) in &crawl.users {
            c.execute(
                "INSERT INTO wrapped_discord_stats (guild_id, year, user_id, stats) VALUES (?, ?, ?, ?)",
                (guild, year, user.as_str(), stats.to_string()),
            )
            .await?;
        }
        c.execute(
            "INSERT INTO wrapped_discord_server (guild_id, year, stats, crawled_at) VALUES (?, ?, ?, ?)",
            (guild, year, crawl.server.to_string(), Utc::now().to_rfc3339()),
        )
        .await?;
        Ok::<_, Error>(())
    }
    .await;
    c.execute(if result.is_ok() { "COMMIT" } else { "ROLLBACK" }, ())
        .await?;
    result?;
    drop(c);
    db.push().await?;
    Ok(())
}

pub(crate) async fn load(db: &BotDatabase, guild: &str, year: i32) -> Result<Option<Crawl>> {
    let _guard = db.lock().await;
    let c = db.connect().await?;
    let mut rows = c
        .query(
            "SELECT stats FROM wrapped_discord_server WHERE guild_id = ? AND year = ?",
            (guild, year),
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let server = serde_json::from_str(&row.get::<String>(0)?).unwrap_or_default();
    drop(rows);
    let mut rows = c
        .query(
            "SELECT user_id, stats FROM wrapped_discord_stats WHERE guild_id = ? AND year = ?",
            (guild, year),
        )
        .await?;
    let mut users = HashMap::new();
    while let Some(row) = rows.next().await? {
        users.insert(
            row.get::<String>(0)?,
            serde_json::from_str(&row.get::<String>(1)?).unwrap_or_default(),
        );
    }
    Ok(Some(Crawl { users, server }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_analysis_finds_emojis_swears_and_rage() {
        assert_eq!(unicode_emojis("lol 💀💀 👍🏽 🇨🇦 👨‍👩‍👧 ❤️"), vec!["💀", "💀", "👍🏽", "🇨🇦", "👨‍👩‍👧", "❤️"]);
        assert_eq!(
            custom_emojis("hi <:pepe:123456789012345678> <a:dance:223456789012345678> <@123456789012345678>"),
            vec![
                ("123456789012345678".into(), "pepe".into(), false),
                ("223456789012345678".into(), "dance".into(), true)
            ]
        );
        assert_eq!(mentions("<@123456789012345678> and <@!223456789012345678>").len(), 2);
        assert!(is_caps_rage("WHY WOULD YOU DO THAT"));
        assert!(!is_caps_rage("OK"));
        assert!(!is_caps_rage("https://EXAMPLE.COM/ABCDEFG"));
        assert_eq!(swear("tabarnak"), Some("tabarnak"));
        assert_eq!(swear("fucking"), Some("fuck"));
        assert_eq!(swear("assume"), None);
        assert!(is_laugh("loool") && is_laugh("lmao") && is_laugh("ahahah") && is_laugh("hahaha"));
        assert!(is_laugh("mdrrr") && is_laugh("xddd") && !is_laugh("lil") && !is_laugh("aha") && !is_laugh("ahh"));
        assert_eq!(rot_hits("DENIS et mcdenis, danieeeel <:greg:123456789012345678> l3desss ledess daniel's"), [2, 1, 2, 0, 2, 0]);
        assert!(is_hype("LETSSSSS GO") && is_hype("AHAHAHA") && is_hype("YES YES YES") && !is_hype("je vais manger"));
        assert!(is_roast("t'es tellement cave") && is_roast("FUCK YOU BASTARD") && is_roast("you're dumb"));
        assert!(!is_roast("tu cave ahahah") && !is_roast("fuck it on y va") && !is_roast("tu viens?"));
        assert_eq!(message_topics("on mange une poutine après le ranked?"), ["League", "Food"]);
        assert_eq!(message_topics("on fait des m+ ce soir"), ["WoW"]);
        assert!(message_topics("it works, bonne job, j’ai wow").is_empty());
        assert!(is_bro("brooo") && is_bro("bruh") && !is_bro("broke"));
    }

    fn msg(id: u64, author: &str, secs: i64, content: &str) -> Msg {
        Msg {
            id: id.to_string(),
            channel: "c1".into(),
            author: author.into(),
            bot: false,
            at: DateTime::from_timestamp(1_790_000_000 + secs, 0).unwrap(),
            content: content.into(),
            edited: false,
            reply_to: None,
            reactions: vec![],
            images: 0,
            gifs: 0,
            videos: 0,
            files: 0,
            stickers: 0,
            everyone: false,
            roles: vec![],
        }
    }

    #[test]
    fn mutual_roasts_make_a_feud_one_way_roasts_do_not() {
        let mut agg = Aggregator::new("g", chrono_tz::America::Toronto);
        let lines = [("1", "t'es cave"), ("2", "toi t'es nul"), ("1", "you're dumb"), ("2", "ok"), ("3", "tu es un clown")];
        for (i, (author, line)) in lines.iter().enumerate() {
            agg.add("general", msg(i as u64, author, i as i64 * 30, line));
        }
        // A reply aims the roast even with someone else in between.
        let mut reply = msg(10, "2", 400, "ferme ta gueule");
        reply.reply_to = Some("1".into());
        reply.reactions = vec![("💀".into(), None, false, 4)];
        agg.add("general", reply);
        let (users, server) = agg.finish(&HashMap::new());
        assert_eq!(users["1"]["nemesis"]["id"], "2");
        // The opening roast has nobody before it to aim at.
        assert_eq!(users["1"]["nemesis"]["fired"], 1);
        assert_eq!(users["1"]["nemesis"]["taken"], 2);
        assert_eq!(users["1"]["nemesis"]["best"]["reactions"], 4);
        // 3 roasted 2 once, never back: no feud.
        assert!(users["3"]["nemesis"].is_null());
        assert_eq!(users["2"]["shots"]["taken"], 2);
        assert_eq!(server["feuds"], 1);
        assert_eq!(server["feud_of_year"]["total"], 3);
    }

    #[test]
    fn hype_bursts_rot_meter_and_hype_partner() {
        let mut agg = Aggregator::new("g", chrono_tz::America::Toronto);
        let lines = ["LETSSSS GO", "AHAHAHAH", "YES YES YES", "denis denis", "GOOOOAL", "😭😭", "omg", "INSANE", "greg"];
        for (i, line) in lines.iter().enumerate() {
            let author = if i % 2 == 0 { "1" } else { "2" };
            agg.add("general", msg(i as u64, author, i as i64 * 10, line));
        }
        // Slow, calm chat is not a hype moment.
        for i in 0..9 {
            agg.add("general", msg(100 + i, if i % 2 == 0 { "3" } else { "4" }, 10_000 + i as i64 * 80, "ok sure"));
        }
        let (users, server) = agg.finish(&HashMap::new());
        assert_eq!(server["hype_moments"], 1);
        assert_eq!(server["hype_of_year"]["messages"], 9);
        assert_eq!(users["1"]["hype"]["partner"]["id"], "2");
        assert!(users["3"]["hype"].is_null());
        assert_eq!(users["2"]["rot"]["total"], 2);
        assert_eq!(users["2"]["rot"]["rank"], 1);
        assert_eq!(users["2"]["rot"]["favourite"]["name"], "Denis");
        assert_eq!(users["1"]["rot"]["rank"], 2);
        assert!(users["3"]["rot"]["rank"].is_null());
        assert_eq!(server["rot"]["total"], 3);
        let award = |key: &str| server["awards"].as_array().unwrap().iter().find(|a| a["key"] == key).cloned();
        assert_eq!(award("rot").unwrap()["id"], "2");
        assert_eq!(award("hype").unwrap()["count"], 1);
        assert!(award("night").is_none(), "no award without anyone earning it");
        assert_eq!(server["hours"].as_array().unwrap().len(), 24);
    }

    #[test]
    fn everyone_and_role_pings_rank_the_loudest() {
        let mut agg = Aggregator::new("g", chrono_tz::America::Toronto);
        agg.set_role_names(HashMap::from([("9".to_string(), "League gang".to_string())]));
        for (i, (author, everyone, roles)) in [("1", true, vec![]), ("1", false, vec!["9", "9"]), ("2", false, vec!["9"]), ("1", true, vec![])].into_iter().enumerate() {
            let mut m = msg(i as u64, author, i as i64 * 600, "game?");
            m.everyone = everyone;
            m.roles = roles.into_iter().map(String::from).collect();
            agg.add("general", m);
        }
        agg.add("general", msg(9, "3", 9000, "hi"));
        let (users, server) = agg.finish(&HashMap::new());
        assert_eq!(users["1"]["pings"]["everyone"], 2);
        assert_eq!(users["1"]["pings"]["roles"], 1, "a role pinged twice in one message counts once");
        assert_eq!(users["1"]["pings"]["rank"], 1);
        assert_eq!(users["1"]["pings"]["favourite_role"]["name"], "League gang");
        assert!(users["3"]["pings"]["rank"].is_null());
        assert_eq!(server["pings"]["everyone"], 2);
        assert_eq!(server["pings"]["top_role"]["count"], 2);
        assert_eq!(server["pings"]["loudest"][0]["id"], "1");
        assert_eq!(server["pings"]["loudest"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn people_stats_count_replies_pings_media_and_reactions() {
        let mut agg = Aggregator::new("g", chrono_tz::America::Toronto);
        let mut a = msg(1, "1", 0, "LOOK AT THIS <@222222222222222222> 💀 https://x.com/y");
        a.reactions = vec![("💀".into(), None, false, 5), ("pepe".into(), Some("9".into()), false, 2)];
        a.images = 2;
        agg.add("memes", a);
        let mut b = msg(2, "2", 4000, "fuck off lol");
        b.reply_to = Some("1".into());
        agg.add("memes", b);
        let (users, server) = agg.finish(&HashMap::new());
        let one = &users["1"];
        assert_eq!(one["caps"], 1);
        assert_eq!(one["media"]["images"], 2);
        assert_eq!(one["media"]["links"], 1);
        assert_eq!(one["reactions_received"], 7);
        assert_eq!(one["top_message"]["url"], "https://discord.com/channels/g/c1/1");
        assert_eq!(one["pinged_most"]["id"], "222222222222222222");
        assert_eq!(one["ride_or_die"]["id"], "2");
        assert_eq!(users["2"]["swears"], 1);
        assert_eq!(users["2"]["laughs"], 1);
        assert_eq!(server["channels"][0]["name"], "memes");
    }
}
