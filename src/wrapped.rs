//! `/wrapped`: a private, per-person yearly recap of League and Krillion.
//!
//! The slash command answers ephemerally with a signed link. The page at `/wrapped` is a
//! static story player; it reads the token from the URL fragment (never sent to servers or
//! logs) and fetches `/wrapped/data` with it, which returns only that person's stats plus
//! anonymous server aggregates. Nothing new is stored: everything is computed from League
//! rank snapshots and Krillion games already in the database.

use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use ed25519_dalek::{Signature, Signer, SigningKey};
use reqwest::Client as HttpClient;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tracing::{error, warn};

const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DISCORD_API: &str = "https://discord.com/api/v10";
/// Links stay valid for a week; running /wrapped again always mints a fresh one.
pub(crate) const LINK_TTL: i64 = 7 * 24 * 60 * 60;
const PAGE: &str = include_str!("wrapped_page.html");
const APP_JS: &str = include_str!("wrapped_app.js");

// ---------------------------------------------------------------------------------------
// Raw data
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LeaguePoint {
    pub(crate) date: NaiveDate,
    pub(crate) tier: String,
    pub(crate) division: String,
    pub(crate) lp: i64,
}

impl LeaguePoint {
    fn score(&self) -> i64 {
        let tier = match self.tier.as_str() {
            "IRON" => 0,
            "BRONZE" => 400,
            "SILVER" => 800,
            "GOLD" => 1_200,
            "PLATINUM" => 1_600,
            "EMERALD" => 2_000,
            "DIAMOND" => 2_400,
            "MASTER" | "GRANDMASTER" | "CHALLENGER" => 2_800,
            _ => -400,
        };
        let division = match self.division.as_str() {
            "III" => 100,
            "II" => 200,
            "I" => 300,
            _ => 0,
        };
        tier + division + self.lp
    }

    fn bucket(&self) -> i64 {
        // One bucket per division; apex tiers are a single bucket.
        if self.score() >= 2_800 {
            28
        } else {
            self.score().div_euclid(100)
        }
    }

    fn label(&self) -> String {
        let mut tier = self.tier.to_lowercase();
        if let Some(first) = tier.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        if self.division.is_empty() {
            format!("{tier} {} LP", self.lp)
        } else {
            format!("{tier} {} {} LP", self.division, self.lp)
        }
    }

    fn short_label(&self) -> String {
        let tier = self.tier.chars().next().unwrap_or('?');
        let division = match self.division.as_str() {
            "IV" => "4",
            "III" => "3",
            "II" => "2",
            "I" => "1",
            _ => "",
        };
        format!("{tier}{division}")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LeagueSeries {
    pub(crate) riot_id: String,
    pub(crate) discord_user_id: Option<String>,
    /// One point per local day (the last snapshot of that day), oldest first.
    pub(crate) points: Vec<LeaguePoint>,
}

#[derive(Clone, Debug)]
pub(crate) struct KrillionGame {
    pub(crate) user_id: String,
    pub(crate) puzzle: String,
    /// Round tiers in play order; `None` is a miss.
    pub(crate) rounds: Vec<Option<String>>,
    pub(crate) final_score: Option<i64>,
    pub(crate) completed_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub(crate) struct YearData {
    pub(crate) year: i32,
    pub(crate) time_zone: Tz,
    pub(crate) league: Vec<LeagueSeries>,
    pub(crate) krillion: Vec<KrillionGame>,
    pub(crate) league_snapshot_count: usize,
    /// Aggregates from `--wrapped crawl`, when a crawl exists for this guild and year.
    pub(crate) discord: Option<Arc<crate::wrapped_discord::Crawl>>,
}

// ---------------------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct LeagueStats {
    riot_id: String,
    start: LeaguePoint,
    end: LeaguePoint,
    peak: LeaguePoint,
    low: LeaguePoint,
    net: i64,
    best_day: Option<(NaiveDate, i64)>,
    worst_day: Option<(NaiveDate, i64)>,
    promotions: u32,
    demotions: u32,
    active_days: u32,
    tracked_days: i64,
    longest_idle: Option<(NaiveDate, NaiveDate, i64)>,
    low_bucket_visits: u32,
}

fn league_stats(series: &LeagueSeries) -> Option<LeagueStats> {
    let points = &series.points;
    let (start, end) = (points.first()?.clone(), points.last()?.clone());
    let peak = points
        .iter()
        .max_by_key(|p| (p.score(), -p.date.num_days_from_ce()))?;
    let low = points
        .iter()
        .min_by_key(|p| (p.score(), p.date.num_days_from_ce()))?;
    let mut best_day: Option<(NaiveDate, i64)> = None;
    let mut worst_day: Option<(NaiveDate, i64)> = None;
    let (mut promotions, mut demotions, mut active_days) = (0, 0, 0);
    let mut longest_idle: Option<(NaiveDate, NaiveDate, i64)> = None;
    let mut run_start = start.date;
    let low_bucket = low.bucket();
    let mut low_bucket_visits = u32::from(start.bucket() == low_bucket);
    for pair in points.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        let delta = after.score() - before.score();
        if delta != 0 {
            active_days += 1;
            let idle = (after.date - run_start).num_days();
            if longest_idle.is_none_or(|(_, _, days)| idle > days) {
                longest_idle = Some((run_start, after.date, idle));
            }
            run_start = after.date;
        }
        if best_day.is_none_or(|(_, best)| delta > best) && delta > 0 {
            best_day = Some((after.date, delta));
        }
        if worst_day.is_none_or(|(_, worst)| delta < worst) && delta < 0 {
            worst_day = Some((after.date, delta));
        }
        match after.bucket().cmp(&before.bucket()) {
            std::cmp::Ordering::Greater => promotions += 1,
            std::cmp::Ordering::Less => demotions += 1,
            std::cmp::Ordering::Equal => {}
        }
        if after.bucket() == low_bucket && before.bucket() != low_bucket {
            low_bucket_visits += 1;
        }
    }
    let idle_to_end = (end.date - run_start).num_days();
    if longest_idle.is_none_or(|(_, _, days)| idle_to_end > days) && idle_to_end > 0 {
        longest_idle = Some((run_start, end.date, idle_to_end));
    }
    Some(LeagueStats {
        riot_id: series.riot_id.clone(),
        net: end.score() - start.score(),
        tracked_days: (end.date - start.date).num_days() + 1,
        peak: peak.clone(),
        low: low.clone(),
        start,
        end,
        best_day,
        worst_day,
        promotions,
        demotions,
        active_days,
        longest_idle,
        low_bucket_visits,
    })
}

fn tier_emoji(tier: Option<&str>) -> &'static str {
    match tier {
        None | Some("miss") => "⬛",
        Some("plankton") => "🫧",
        Some("tooclever") => "🤡",
        Some("schooler") => "🐟",
        Some("rare") => "🦑",
        Some("deepcut") => "🏮",
        Some("krillion") => "🌟",
        Some(_) => "❔",
    }
}

const TIER_ORDER: [&str; 7] = [
    "krillion",
    "deepcut",
    "rare",
    "schooler",
    "tooclever",
    "plankton",
    "miss",
];

fn tier_key(tier: &Option<String>) -> &str {
    tier.as_deref().unwrap_or("miss")
}

#[derive(Clone, Debug, Default)]
struct KrillionPlayer {
    user_id: String,
    sessions: u32,
    games: u32,
    total: i64,
    scores: Vec<i64>,
    best: Option<(i64, String, String)>,
    worst: Option<(i64, String)>,
    tiers: BTreeMap<String, u32>,
    rounds: u32,
    daily_wins: u32,
    minutes: Vec<u32>,
}

impl KrillionPlayer {
    fn average(&self) -> f64 {
        if self.games == 0 {
            0.0
        } else {
            self.total as f64 / f64::from(self.games)
        }
    }
    fn tier(&self, key: &str) -> u32 {
        self.tiers.get(key).copied().unwrap_or_default()
    }
    fn per_game(&self, key: &str) -> f64 {
        if self.games == 0 {
            0.0
        } else {
            f64::from(self.tier(key)) / f64::from(self.games)
        }
    }
    fn ghosted(&self) -> u32 {
        self.sessions - self.games
    }
    fn average_minute(&self) -> Option<u32> {
        (!self.minutes.is_empty())
            .then(|| self.minutes.iter().sum::<u32>() / self.minutes.len() as u32)
    }
    fn spread(&self) -> f64 {
        if self.scores.len() < 2 {
            return f64::MAX;
        }
        let mean = self.average();
        let variance = self
            .scores
            .iter()
            .map(|s| (*s as f64 - mean).powi(2))
            .sum::<f64>()
            / self.scores.len() as f64;
        variance.sqrt()
    }
    fn favourite_tier(&self) -> Option<&str> {
        self.tiers
            .iter()
            .max_by_key(|(key, count)| {
                (
                    **count,
                    -(TIER_ORDER.iter().position(|t| t == key).unwrap_or(9) as i64),
                )
            })
            .map(|(key, _)| key.as_str())
    }
}

#[derive(Clone, Debug, Default)]
struct KrillionStats {
    players: Vec<KrillionPlayer>,
    puzzles: usize,
    games: u32,
    total: i64,
    tiers: BTreeMap<String, u32>,
}

impl KrillionStats {
    fn player(&self, user: &str) -> Option<&KrillionPlayer> {
        self.players.iter().find(|p| p.user_id == user)
    }
    fn active(&self) -> impl Iterator<Item = &KrillionPlayer> {
        self.players.iter().filter(|p| p.games > 0)
    }
    /// Players with enough games for averages to mean something.
    fn regulars(&self) -> Vec<&KrillionPlayer> {
        let min = if self.active().filter(|p| p.games >= 5).count() >= 2 {
            5
        } else {
            1
        };
        self.active().filter(|p| p.games >= min).collect()
    }
    fn tier(&self, key: &str) -> u32 {
        self.tiers.get(key).copied().unwrap_or_default()
    }
}

fn krillion_stats(data: &YearData) -> KrillionStats {
    let mut players: BTreeMap<String, KrillionPlayer> = BTreeMap::new();
    let mut by_puzzle: BTreeMap<&str, Vec<(i64, &str)>> = BTreeMap::new();
    let mut stats = KrillionStats::default();
    for game in &data.krillion {
        let player = players
            .entry(game.user_id.clone())
            .or_insert_with(|| KrillionPlayer {
                user_id: game.user_id.clone(),
                ..Default::default()
            });
        player.sessions += 1;
        let Some(score) = game.final_score else {
            continue;
        };
        player.games += 1;
        player.total += score;
        player.scores.push(score);
        let emojis = game
            .rounds
            .iter()
            .map(|t| tier_emoji(t.as_deref()))
            .collect::<String>();
        if player
            .best
            .as_ref()
            .is_none_or(|(best, _, _)| score > *best)
        {
            player.best = Some((score, game.puzzle.clone(), emojis));
        }
        if player
            .worst
            .as_ref()
            .is_none_or(|(worst, _)| score < *worst)
        {
            player.worst = Some((score, game.puzzle.clone()));
        }
        for tier in &game.rounds {
            *player.tiers.entry(tier_key(tier).to_string()).or_default() += 1;
            *stats.tiers.entry(tier_key(tier).to_string()).or_default() += 1;
            player.rounds += 1;
        }
        if let Some(at) = game
            .completed_at
            .and_then(|at| DateTime::from_timestamp(at, 0))
        {
            let local = at.with_timezone(&data.time_zone);
            player.minutes.push(local.hour() * 60 + local.minute());
        }
        by_puzzle
            .entry(game.puzzle.as_str())
            .or_default()
            .push((score, game.user_id.as_str()));
        stats.games += 1;
        stats.total += score;
    }
    stats.puzzles = by_puzzle.len();
    for results in by_puzzle.values() {
        let top = results.iter().map(|(s, _)| *s).max().unwrap_or_default();
        for (score, user) in results {
            if *score == top
                && let Some(player) = players.get_mut(*user)
            {
                player.daily_wins += 1;
            }
        }
    }
    stats.players = players.into_values().collect();
    stats
        .players
        .sort_by(|a, b| b.average().total_cmp(&a.average()));
    stats
}

// ---------------------------------------------------------------------------------------
// One person's story (only their stats plus anonymous server aggregates)
// ---------------------------------------------------------------------------------------

fn iso(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn clock(minute: u32) -> String {
    let (hour, minute) = (minute / 60, minute % 60);
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour12}:{minute:02} {suffix}")
}

fn signed(value: i64) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

fn division_label(point: &LeaguePoint) -> String {
    let label = point.label();
    label
        .rsplitn(3, ' ')
        .nth(2)
        .map(str::to_string)
        .unwrap_or(label)
}

/// Shown right under the big net-LP number, so it never repeats the number itself.
fn net_joke(net: i64, days: i64) -> String {
    match net {
        n if n >= 200 => {
            format!("In {days} days. Genuinely impressive. Who's been playing on your account?")
        }
        n if n > 0 => "Up is up. We'll allow it.".to_string(),
        0 => "Perfectly balanced, as all things should be.".to_string(),
        n if n > -50 => {
            format!("{days} days of ranked for this. A treadmill, but with more flame in chat.")
        }
        _ => "Riot thanks you for your generous donation.".to_string(),
    }
}

fn tier_name(key: &str) -> &'static str {
    match key {
        "krillion" => "Krillion",
        "deepcut" => "Deep cut",
        "rare" => "Rare",
        "schooler" => "Schooler",
        "tooclever" => "Too clever",
        "plankton" => "Plankton",
        _ => "Miss",
    }
}

fn tier_points(key: &str) -> i64 {
    match key {
        "krillion" => 100,
        "deepcut" => 85,
        "rare" => 60,
        "schooler" => 30,
        "tooclever" => 15,
        "plankton" => 10,
        _ => 0,
    }
}

fn spirit(tier: Option<&str>) -> Value {
    let (emoji, title, text) = match tier {
        Some("plankton") => (
            "🫧",
            "Plankton",
            "Small, plentiful, bottom of the food chain, thriving anyway. You pick the obvious answer and you pick it with confidence.",
        ),
        Some("schooler") => (
            "🐟",
            "Schooler",
            "You go with the flow. You think what the group thinks. Safe, social, slightly predictable.",
        ),
        Some("rare") => (
            "🦑",
            "Rare Hunter",
            "Eight arms, all reaching for the slightly-less-obvious answer. Usually right. Insufferable about it.",
        ),
        Some("deepcut") => (
            "🏮",
            "Deep-Cut Anglerfish",
            "You live where the light doesn't reach. Hipster of the sea. Knows things nobody should know.",
        ),
        Some("krillion") => (
            "🌟",
            "The Krillion",
            "One of one. The rarest creature in the ocean. We are not worthy.",
        ),
        Some("tooclever") => (
            "🤡",
            "The Clown",
            "Too clever by exactly one round. Overthinking is a lifestyle.",
        ),
        _ => (
            "⬛",
            "The Void",
            "You stared into the abyss. The abyss gave you 0 points.",
        ),
    };
    json!({"emoji": emoji, "title": title, "text": text})
}

/// How often this player's LP moved the same way as their most in-sync fellow player.
fn duo_for(all: &[LeagueSeries], me: usize) -> Option<(u32, u32)> {
    let deltas = |series: &LeagueSeries| {
        series
            .points
            .windows(2)
            .map(|w| (w[1].date, w[1].score() - w[0].score()))
            .filter(|(_, delta)| *delta != 0)
            .collect::<HashMap<_, _>>()
    };
    let mine = deltas(&all[me]);
    all.iter()
        .enumerate()
        .filter(|(index, _)| *index != me)
        .filter_map(|(_, other)| {
            let theirs = deltas(other);
            let shared = mine
                .iter()
                .filter_map(|(date, delta)| theirs.get(date).map(|t| (delta, t)))
                .collect::<Vec<_>>();
            let same = shared
                .iter()
                .filter(|(a, b)| a.signum() == b.signum())
                .count() as u32;
            let shared = shared.len() as u32;
            (shared >= 5).then(|| (same * 100 / shared, shared))
        })
        .max()
}

fn league_story(all: &[LeagueSeries], index: usize) -> Option<Value> {
    let stats = league_stats(&all[index])?;
    let point = |p: &LeaguePoint| json!({"label": p.label(), "short": p.short_label(), "date": iso(p.date)});
    let swing = |day: Option<(NaiveDate, i64)>| {
        day.map(|(date, delta)| json!({"date": iso(date), "delta": delta}))
    };
    Some(json!({
        "riot_id": stats.riot_id,
        "start": point(&stats.start),
        "end": point(&stats.end),
        "peak": point(&stats.peak),
        "low": point(&stats.low),
        "net": stats.net,
        "net_joke": net_joke(stats.net, stats.tracked_days),
        "tracked_days": stats.tracked_days,
        "active_days": stats.active_days,
        "best_day": swing(stats.best_day),
        "worst_day": swing(stats.worst_day),
        "promotions": stats.promotions,
        "demotions": stats.demotions,
        "low_division": division_label(&stats.low),
        "low_visits": if stats.low.bucket() < stats.start.bucket() { stats.low_bucket_visits } else { 0 },
        "idle": stats.longest_idle.filter(|(_, _, days)| *days >= 5).map(|(from, to, days)| json!({"from": iso(from), "to": iso(to), "days": days})),
        "points": all[index].points.iter().map(|p| json!({"d": iso(p.date), "s": p.score(), "l": p.label()})).collect::<Vec<_>>(),
        "duo": duo_for(all, index).map(|(percent, shared)| json!({"percent": percent, "shared_days": shared})),
    }))
}

fn longest_streak(dates: &mut [NaiveDate]) -> u32 {
    dates.sort();
    let (mut best, mut run) = (0, 0);
    for (index, date) in dates.iter().enumerate() {
        run = match index.checked_sub(1).map(|i| dates[i]) {
            Some(previous) if (*date - previous).num_days() == 1 => run + 1,
            Some(previous) if previous == *date => run,
            _ => 1,
        };
        best = best.max(run);
    }
    best
}

fn krillion_story(data: &YearData, krill: &KrillionStats, user: &str) -> Option<Value> {
    let me = krill.player(user).filter(|p| p.sessions > 0)?;
    let regulars = krill.regulars();
    let rank = regulars.iter().position(|p| p.user_id == user);
    let top_wins = krill
        .active()
        .map(|p| p.daily_wins)
        .max()
        .unwrap_or_default();
    let mut dates = data
        .krillion
        .iter()
        .filter(|g| g.user_id == user && g.final_score.is_some())
        .filter_map(|g| NaiveDate::parse_from_str(&g.puzzle, "%Y-%m-%d").ok())
        .collect::<Vec<_>>();
    let streak = longest_streak(&mut dates);
    let mut hours = [0u32; 24];
    for minute in &me.minutes {
        hours[(minute / 60) as usize % 24] += 1;
    }
    let average_minute = me.average_minute();
    Some(json!({
        "games": me.games,
        "sessions": me.sessions,
        "ghosted": me.ghosted(),
        "puzzles": krill.puzzles,
        "average": (me.average() * 10.0).round() / 10.0,
        "server_average": (krill.total as f64 / f64::from(krill.games.max(1))).round(),
        "rank": rank.map(|r| r + 1),
        "ranked_players": regulars.len(),
        "min_ranked_games": regulars.iter().map(|p| p.games).min().unwrap_or(1),
        "players": krill.active().count(),
        "total": me.total,
        "daily_wins": me.daily_wins,
        "kingpin": me.daily_wins > 0 && me.daily_wins == top_wins,
        "kingpin_wins": top_wins,
        "best": me.best.as_ref().map(|(score, puzzle, emojis)| json!({"score": score, "date": puzzle, "emojis": emojis.chars().map(String::from).collect::<Vec<_>>()})),
        "worst": me.worst.as_ref().map(|(score, puzzle)| json!({"score": score, "date": puzzle})),
        "tiers": TIER_ORDER.iter().map(|key| json!({
            "key": key, "emoji": tier_emoji(Some(key)), "name": tier_name(key),
            "count": me.tier(key), "points": tier_points(key),
            "per_game": (me.per_game(key) * 100.0).round() / 100.0,
            "server_per_game": (f64::from(krill.tier(key)) / f64::from(krill.games.max(1)) * 100.0).round() / 100.0,
        })).collect::<Vec<_>>(),
        "spirit": spirit(me.favourite_tier()),
        "time": average_minute.map(clock),
        "minute": average_minute,
        "hours": hours,
        "spread": (me.games >= 3).then(|| me.spread().round()),
        "streak": streak,
        "first": dates.first().map(|d| iso(*d)),
        "last": dates.last().map(|d| iso(*d)),
    }))
}

fn name_of(people: &Value, id: &Value) -> String {
    id.as_str()
        .and_then(|id| people[id]["name"].as_str())
        .unwrap_or("someone")
        .to_string()
}

fn discord_verdicts(d: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let messages = d["messages"].as_u64().unwrap_or_default();
    let n = |k: &str| d[k].as_u64().unwrap_or_default();
    if d["rank"] == 1 {
        out.push("Top yapper in the server. Discord should be paying you. Or charging you.".into());
    } else if messages > 0 && messages < 25 {
        out.push("Lurker. Reads everything, says nothing. Respectfully: creepy.".into());
    }
    if messages >= 100 && n("night") * 5 >= messages {
        out.push("Nocturnal. Statistically, you are a raccoon.".into());
    }
    if n("swears") >= 100 {
        out.push("Your swear jar could fund a small nation.".into());
    }
    if n("caps") >= 40 {
        out.push("Your caps lock key is load-bearing.".into());
    }
    if messages >= 50 && n("edited") * 100 >= messages * 15 {
        out.push("You edit messages like a lawyer drafting a ransom note.".into());
    }
    if d["nemesis"].is_object() {
        out.push("You have a nemesis. That's character development.".into());
    }
    if d["rot"]["rank"] == 1 {
        out.push("#1 on the Rot Meter. Your brain is fully composted.".into());
    } else if messages >= 200 && d["rot"]["total"] == 0 {
        out.push("Zero rot. You say normal words like a normal person. Get out.".into());
    }
    if d["pings"]["rank"] == 1 {
        out.push("Loudest person in the server. Every phone buzzes in fear when you type.".into());
    }
    if d["hype"]["moments"].as_u64().unwrap_or_default() >= 20 {
        out.push("Professional hype man. Nobody pays you, yet you clock in every day.".into());
    }
    out
}

fn verdicts(league: &[Value], krill: Option<&Value>, discord: &Value) -> Vec<String> {
    let mut out = discord_verdicts(discord);
    for series in league {
        let net = series["net"].as_i64().unwrap_or_default();
        out.push(match net {
            n if n > 0 => "You actually climbed in League. Suspicious. We're checking for a boosting service.",
            0 => "Exactly zero LP gained. You didn't play ranked; ranked played you.",
            _ => "You paid for League with LP this year. Bold investment strategy.",
        }.to_string());
        if series["promotions"].as_u64().unwrap_or_default() > 2
            && series["demotions"].as_u64().unwrap_or_default() > 2
        {
            out.push(
                "Promoted and demoted so often your rank should come with a revolving door.".into(),
            );
        }
    }
    if let Some(k) = krill {
        let games = k["games"].as_u64().unwrap_or_default();
        let rank = k["rank"].as_u64();
        let ranked = k["ranked_players"].as_u64().unwrap_or_default();
        if k["kingpin"].as_bool() == Some(true) {
            out.push("Krillion Kingpin. You are not a player, you are the ocean.".into());
        } else if rank == Some(1) {
            out.push("Best Krillion average in the server. Please touch some actual sea.".into());
        } else if rank.is_some() && rank == Some(ranked) && ranked > 2 {
            out.push(
                "Last place in Krillion average. First place in our hearts. (Not really.)".into(),
            );
        }
        if games == 1 {
            out.push(
                "One Krillion game all year. A tourist with a camera and zero commitment.".into(),
            );
        } else if games > 1 && rank.is_none() {
            out.push("Too few Krillion games to be ranked. Strategic cowardice. Respect.".into());
        }
        if k["ghosted"].as_u64().unwrap_or_default() >= 3 {
            out.push(
                "You opened Krillion links and walked away. Commitment issues, but nautical."
                    .into(),
            );
        }
        if games == 0 {
            out.push(
                "You opened Krillion and never finished a single game. The krill are hurt.".into(),
            );
        }
    }
    if out.is_empty() {
        out.push("Solid year. Unremarkable in the most reassuring way.".into());
    }
    out
}

fn prophecies(
    year: i32,
    league: &[Value],
    krill: Option<&Value>,
    discord: &Value,
    people: &Value,
) -> Vec<String> {
    let next = year + 1;
    let mut out = vec![
        format!("In {next} you will swear off League in January. You will be back by January 3rd."),
        "The krill have spoken: ⬛⬛🫧. Interpret that however you like.".to_string(),
        "A 🌟 Krillion is in your future. Immediately followed by three ⬛ in a row.".to_string(),
        "You will dodge a promo game because your duo \"had to eat\". Again.".to_string(),
        "You will type a very confident Krillion answer. It will be 🤡.".to_string(),
        format!("{next} is your year. (This prophecy is legally non-binding.)"),
        "A Yuumi will decide your fate in a pivotal game. She will be AFK on your face."
            .to_string(),
        "You will finally touch grass. The grass will be in a League splash art.".to_string(),
    ];
    if let Some(messages) = discord["messages"].as_u64().filter(|m| *m > 0) {
        out.push(format!(
            "In {next} you will send {} messages. None of them productive.",
            messages * 115 / 100 + 1
        ));
        if discord["nemesis"].is_object() {
            out.push(format!(
                "Your feud with {} will escalate to a 1v1 in a game neither of you is good at.",
                name_of(people, &discord["nemesis"]["id"])
            ));
        }
        if let Some(count) = discord["ride_or_die"]["count"].as_u64() {
            out.push(format!(
                "{} will reply to you {} times in {next}. Marriage is the logical next step.",
                name_of(people, &discord["ride_or_die"]["id"]),
                count + 50
            ));
        }
        if let Some(word) = discord["rot"]["favourite"]["name"].as_str() {
            out.push(format!(
                "In {next} you will say \"{word}\" {} times. Doctors will be concerned.",
                discord["rot"]["favourite"]["count"].as_u64().unwrap_or_default() * 2 + 7
            ));
        }
        if let Some(emoji) = discord["emojis"][0]["emoji"].as_str() {
            out.push(format!("Your entire {next} will be summarized by one emoji: {emoji}"));
        }
    }
    for series in league {
        out.push(format!(
            "In {next} you will finally pass {}… for exactly 14 minutes.",
            series["peak"]["label"].as_str().unwrap_or("your peak")
        ));
        out.push(format!(
            "Your {next} net LP will be {}. Not better, not worse. Destiny is a flat line.",
            signed(series["net"].as_i64().unwrap_or_default())
        ));
    }
    if let Some(k) = krill.filter(|k| k["games"].as_u64().unwrap_or_default() > 0) {
        out.push(format!(
            "Your {next} Krillion average will rise to {:.0}. Someone will still beat you every single day.",
            k["average"].as_f64().unwrap_or_default() + 25.0
        ));
        if k["kingpin"].as_bool() != Some(true) {
            out.push(
                "You will out-krill the Kingpin exactly once. You will bring it up for six months."
                    .into(),
            );
        } else {
            out.push(
                "Someone will dethrone you for one day. You will not sleep that night.".into(),
            );
        }
    }
    out
}

/// Every person a story names besides its owner: pair metrics, server awards, feud of the year.
pub(crate) fn mentioned_people(data: &YearData, user: &str) -> Vec<String> {
    let Some(crawl) = data.discord.as_ref() else {
        return Vec::new();
    };
    let mut ids = vec![user.to_string()];
    if let Some(d) = crawl.users.get(user) {
        for key in ["ride_or_die", "pinged_most", "pinged_by", "nemesis"] {
            ids.extend(d[key]["id"].as_str().map(str::to_string));
        }
        ids.extend(d["hype"]["partner"]["id"].as_str().map(str::to_string));
    }
    for key in ["a", "b"] {
        ids.extend(crawl.server["feud_of_year"][key].as_str().map(str::to_string));
    }
    let named = crawl.server["awards"].as_array().into_iter().flatten();
    let loudest = crawl.server["pings"]["loudest"].as_array().into_iter().flatten();
    for person in named.chain(loudest) {
        ids.extend(person["id"].as_str().map(str::to_string));
    }
    ids.sort();
    ids.dedup();
    ids
}

/// One person's story: their own League, Krillion and Discord stats, server aggregates, and
/// the names/avatars of people their pair metrics point at (`people`, keyed by user ID).
pub(crate) fn story(data: &YearData, user: &str, name: &str, people: &Value) -> Value {
    let league = data
        .league
        .iter()
        .enumerate()
        .filter(|(_, s)| s.discord_user_id.as_deref() == Some(user))
        .filter_map(|(index, _)| league_story(&data.league, index))
        .collect::<Vec<_>>();
    let krill = krillion_stats(data);
    let krillion = krillion_story(data, &krill, user);
    let league_nets = data
        .league
        .iter()
        .filter_map(|s| Some(s.points.last()?.score() - s.points.first()?.score()))
        .collect::<Vec<_>>();
    let discord = data
        .discord
        .as_ref()
        .and_then(|c| c.users.get(user).cloned())
        .unwrap_or(Value::Null);
    json!({
        "year": data.year,
        "name": name,
        "user": user,
        "people": people,
        "league": league,
        "krillion": krillion,
        "discord": discord,
        "discord_server": data.discord.as_ref().map(|c| c.server.clone()),
        "verdicts": verdicts(&league, krillion.as_ref(), &discord),
        "prophecies": prophecies(data.year, &league, krillion.as_ref(), &discord, people),
        "server": {
            "krillion_games": krill.games,
            "krillion_players": krill.active().count(),
            "league_players": data.league.len(),
            "league_net": league_nets.iter().sum::<i64>(),
            "league_climbers": league_nets.iter().filter(|n| **n > 0).count(),
            "league_snapshots": data.league_snapshot_count,
        },
    })
}

// ---------------------------------------------------------------------------------------
// Service: signed links, loading and caching
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Claims {
    pub(crate) guild: String,
    pub(crate) user: String,
    pub(crate) year: i32,
    pub(crate) expiry: i64,
}

type YearCache = HashMap<(String, i32), (Instant, Arc<YearData>)>;

pub(crate) struct WrappedService {
    database: BotDatabase,
    time_zone: Tz,
    /// League Riot ID -> Discord user ID, from the existing rank configuration.
    league_links: HashMap<String, String>,
    http: HttpClient,
    bot_token: Option<String>,
    /// Derived from the existing bot token (no new secret); without it links are off.
    signing: Option<SigningKey>,
    /// Public origin serving `/wrapped`, e.g. `https://chunguschillercord.fly.dev`.
    origin: Option<String>,
    /// Where `--wrapped crawl` stored Discord aggregates (normally the same database).
    discord_db: BotDatabase,
    cache: Mutex<YearCache>,
    profiles: Mutex<HashMap<String, Value>>,
}

pub(crate) fn signing_from_bot_token(token: &str) -> SigningKey {
    use sha2::{Digest, Sha256};
    let seed: [u8; 32] =
        Sha256::digest(format!("chunguschillercord/wrapped-links/v1\0{token}").as_bytes()).into();
    SigningKey::from_bytes(&seed)
}

/// `WRAPPED_ORIGIN`, else the bot origin Krillion already uses on this deployment.
pub(crate) fn origin_from_env() -> Option<String> {
    [
        "WRAPPED_ORIGIN",
        "KRILLION_BOT_ORIGIN",
        "KRILLION_PROXY_ORIGIN",
    ]
    .iter()
    .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
    .map(|origin| origin.trim().trim_end_matches('/').to_string())
}

impl WrappedService {
    pub(crate) fn new(
        database: BotDatabase,
        time_zone: Tz,
        league_links: HashMap<String, String>,
        bot_token: Option<String>,
        origin: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            discord_db: database.clone(),
            database,
            time_zone,
            league_links,
            http: HttpClient::builder()
                .timeout(Duration::from_secs(10))
                .user_agent("chunguschillercord/0.1 wrapped")
                .build()?,
            signing: bot_token.as_deref().map(signing_from_bot_token),
            bot_token,
            origin,
            cache: Mutex::new(HashMap::new()),
            profiles: Mutex::new(HashMap::new()),
        })
    }

    /// Read and write Discord aggregates somewhere else (e.g. a local test file).
    pub(crate) fn with_discord_db(mut self, db: BotDatabase) -> Self {
        self.discord_db = db;
        self
    }

    pub(crate) fn discord_db(&self) -> &BotDatabase {
        &self.discord_db
    }

    pub(crate) fn time_zone(&self) -> Tz {
        self.time_zone
    }

    pub(crate) fn current_year(&self) -> i32 {
        Utc::now().with_timezone(&self.time_zone).year()
    }

    /// A private link for one person; the token rides in the fragment so it never reaches
    /// server logs or referrers.
    pub(crate) fn link(
        &self,
        guild: &str,
        user: &str,
        year: i32,
        now: i64,
    ) -> Option<(String, i64)> {
        let (signing, origin) = (self.signing.as_ref()?, self.origin.as_ref()?);
        let expiry = now + LINK_TTL;
        let claims = format!("{guild}.{user}.{year}.{expiry}");
        let signature = hex::encode(signing.sign(claims.as_bytes()).to_bytes());
        Some((format!("{origin}/wrapped#{claims}.{signature}"), expiry))
    }

    pub(crate) fn verify(&self, token: &str, now: i64) -> Option<Claims> {
        let signing = self.signing.as_ref()?;
        if token.len() > 300 {
            return None;
        }
        let fields = token.split('.').collect::<Vec<_>>();
        let [guild, user, year, expiry, signature] = fields[..] else {
            return None;
        };
        let numeric =
            |v: &str| !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit());
        if !(numeric(guild) && numeric(user) && numeric(year) && numeric(expiry)) {
            return None;
        }
        let (year, expiry) = (year.parse().ok()?, expiry.parse::<i64>().ok()?);
        if expiry <= now || expiry > now + LINK_TTL {
            return None;
        }
        let signature = Signature::from_slice(&hex::decode(signature).ok()?).ok()?;
        signing
            .verifying_key()
            .verify_strict(
                format!("{guild}.{user}.{year}.{expiry}").as_bytes(),
                &signature,
            )
            .ok()?;
        Some(Claims {
            guild: guild.into(),
            user: user.into(),
            year,
            expiry,
        })
    }

    pub(crate) async fn story_for(&self, claims: &Claims) -> Result<Value> {
        let data = self.year_data(&claims.guild, claims.year).await?;
        Ok(self.story_with_people(&claims.guild, &data, &claims.user, "you").await)
    }

    async fn story_with_people(&self, guild: &str, data: &YearData, user: &str, fallback: &str) -> Value {
        let mut people = serde_json::Map::new();
        for id in mentioned_people(data, user).into_iter().chain([user.to_string()]) {
            if let Some(profile) = self.profile(guild, &id).await {
                people.insert(id, profile);
            }
        }
        let name = people
            .get(user)
            .and_then(|p| p["name"].as_str())
            .unwrap_or(fallback)
            .to_string();
        story(data, user, &name, &Value::Object(people))
    }

    pub(crate) async fn year_data(&self, guild: &str, year: i32) -> Result<Arc<YearData>> {
        let key = (guild.to_string(), year);
        if let Some((at, data)) = self.cache.lock().expect("wrapped cache").get(&key)
            && at.elapsed() < CACHE_TTL
        {
            return Ok(Arc::clone(data));
        }
        let mut data = self.load(guild, year).await?;
        data.discord = match crate::wrapped_discord::load(&self.discord_db, guild, year).await {
            Ok(crawl) => crawl.map(Arc::new),
            Err(err) => {
                warn!(year, "Wrapped could not read Discord aggregates: {err}");
                None
            }
        };
        let data = Arc::new(data);
        self.cache
            .lock()
            .expect("wrapped cache")
            .insert(key, (Instant::now(), Arc::clone(&data)));
        Ok(data)
    }

    async fn load(&self, guild: &str, year: i32) -> Result<YearData> {
        let _guard = self.database.lock().await;
        if let Err(err) = self.database.pull().await {
            warn!("Wrapped could not refresh the replica; using local rows: {err}");
        }
        let connection = self.database.connect().await?;
        let mut rows = connection
            .query(
                "SELECT riot_id, captured_at, tier, division, league_points
                 FROM league_rank_snapshots ORDER BY captured_at, id",
                (),
            )
            .await?;
        let mut league: BTreeMap<String, BTreeMap<NaiveDate, LeaguePoint>> = BTreeMap::new();
        // The year's very first snapshot is the true starting rank, even when a later
        // snapshot on that same day replaces it as the day's point.
        let mut first: HashMap<String, LeaguePoint> = HashMap::new();
        let mut league_snapshot_count = 0;
        while let Some(row) = rows.next().await? {
            let captured = DateTime::parse_from_rfc3339(&row.get::<String>(1)?)
                .map_err(|err| Error::Config(format!("Bad League snapshot time: {err}")))?
                .with_timezone(&self.time_zone);
            if captured.year() != year {
                continue;
            }
            league_snapshot_count += 1;
            let point = LeaguePoint {
                date: captured.date_naive(),
                tier: row.get::<String>(2)?,
                division: row.get::<String>(3)?,
                lp: row.get::<i64>(4)?,
            };
            let riot_id = row.get::<String>(0)?;
            first
                .entry(riot_id.clone())
                .or_insert_with(|| point.clone());
            league.entry(riot_id).or_default().insert(point.date, point);
        }
        drop(rows);
        let mut rows = connection
            .query(
                "SELECT s.user_id, s.puzzle_key, COALESCE(g.rounds_json, '[]'),
                        COALESCE(g.final_score, r.score), r.completed_at
                 FROM krillion_sessions s
                 LEFT JOIN krillion_games g ON g.session_id = s.id
                 LEFT JOIN krillion_results r ON r.session_id = s.id
                 WHERE s.guild_id = ? AND s.puzzle_key LIKE ?
                 ORDER BY s.puzzle_key, s.user_id",
                (guild, format!("{year}-%")),
            )
            .await?;
        let mut krillion = Vec::new();
        while let Some(row) = rows.next().await? {
            krillion.push(KrillionGame {
                user_id: row.get::<String>(0)?,
                puzzle: row.get::<String>(1)?,
                rounds: parse_rounds(&row.get::<String>(2)?),
                final_score: row.get::<Option<i64>>(3)?,
                completed_at: row.get::<Option<i64>>(4)?,
            });
        }
        Ok(YearData {
            year,
            time_zone: self.time_zone,
            league: league
                .into_iter()
                .map(|(riot_id, points)| {
                    let mut points = points.into_values().collect::<Vec<_>>();
                    if let Some(start) = first.remove(&riot_id)
                        && points.first() != Some(&start)
                    {
                        points.insert(0, start);
                    }
                    LeagueSeries {
                        discord_user_id: self.league_links.get(&riot_id).cloned(),
                        riot_id,
                        points,
                    }
                })
                .collect(),
            krillion,
            league_snapshot_count,
            discord: None,
        })
    }

    /// Server display name and avatar URL for one user (cached).
    async fn profile(&self, guild: &str, user: &str) -> Option<Value> {
        if let Some(profile) = self.profiles.lock().expect("wrapped profiles").get(user) {
            return Some(profile.clone());
        }
        let member = self.discord_get(&format!("guilds/{guild}/members/{user}")).await;
        let account = match &member {
            Some(member) => member["user"].clone(),
            None => self.discord_get(&format!("users/{user}")).await?,
        };
        let name = first_name(&[
            member.as_ref().map(|m| &m["nick"]).unwrap_or(&Value::Null),
            &account["global_name"],
            &account["username"],
        ])?;
        let hash = |v: &Value| {
            v.as_str()
                .filter(|h| h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                .map(str::to_string)
        };
        let avatar = match (member.as_ref().and_then(|m| hash(&m["avatar"])), hash(&account["avatar"])) {
            (Some(h), _) => format!("https://cdn.discordapp.com/guilds/{guild}/users/{user}/avatars/{h}.png?size=128"),
            (None, Some(h)) => format!("https://cdn.discordapp.com/avatars/{user}/{h}.png?size=128"),
            _ => format!(
                "https://cdn.discordapp.com/embed/avatars/{}.png",
                user.parse::<u64>().map(|id| (id >> 22) % 6).unwrap_or(0)
            ),
        };
        let profile = json!({"name": name, "avatar": avatar});
        self.profiles
            .lock()
            .expect("wrapped profiles")
            .insert(user.to_string(), profile.clone());
        Some(profile)
    }

    async fn discord_get(&self, path: &str) -> Option<Value> {
        let token = self.bot_token.as_ref()?;
        let response = self
            .http
            .get(format!("{DISCORD_API}/{path}"))
            .header("Authorization", format!("Bot {token}"))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }
}

fn first_name(values: &[&Value]) -> Option<String> {
    values
        .iter()
        .find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
        .map(str::to_string)
}

fn parse_rounds(json: &str) -> Vec<Option<String>> {
    serde_json::from_str::<Vec<Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|round| round["tier"].as_str().map(str::to_string))
        .collect()
}

// ---------------------------------------------------------------------------------------
// HTTP routes
// ---------------------------------------------------------------------------------------

/// Paths the shared-origin host guard lets through to the bot (all stateless: the page
/// and script are static, and data requires a signed bearer token; no cookies anywhere).
pub(crate) const ROUTES: [&str; 3] = ["/wrapped", "/wrapped/app.js", "/wrapped/data"];

pub(crate) fn routes(service: Arc<WrappedService>) -> Router {
    Router::new()
        .route(ROUTES[0], get(page))
        .route(ROUTES[1], get(script))
        .route(ROUTES[2], get(data))
        .with_state(service)
}

fn secure(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (key, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src data: https://cdn.discordapp.com; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        headers.insert(
            axum::http::HeaderName::from_static(key),
            axum::http::HeaderValue::from_static(value),
        );
    }
    response
}

async fn page() -> Response {
    secure(Html(PAGE).into_response())
}

async fn script() -> Response {
    secure(([("content-type", "text/javascript; charset=utf-8")], APP_JS).into_response())
}

async fn data(State(service): State<Arc<WrappedService>>, headers: HeaderMap) -> Response {
    let claims = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .and_then(|token| service.verify(token, Utc::now().timestamp()));
    let Some(claims) = claims else {
        return secure(
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "This Wrapped link is invalid or expired. Run /wrapped again in Discord."})),
            )
                .into_response(),
        );
    };
    match service.story_for(&claims).await {
        Ok(story) => secure(axum::Json(story).into_response()),
        Err(err) => {
            error!(year = claims.year, "Wrapped story failed: {err}");
            secure(
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(json!({"error": "Wrapped got lost at sea. Try again in a minute."})),
                )
                    .into_response(),
            )
        }
    }
}

/// The page with one story inlined, for opening straight from disk (no server, no token).
pub(crate) fn standalone_page(story: &Value) -> String {
    let data = serde_json::to_string(story)
        .unwrap_or_default()
        .replace("</", "<\\/");
    PAGE.replace(
        r#"<script src="/wrapped/app.js"></script>"#,
        &format!(
            "<script>window.WRAPPED_DATA = {data};</script>\n<script>{}</script>",
            APP_JS.replace("</script", "<\\/script")
        ),
    )
}

/// `--wrapped preview [YEAR]`: write every person's page to `target/wrapped-preview/`
/// from the real database (read-only) and print a one-line summary each.
pub(crate) async fn preview(service: &WrappedService, guild: &str, year: i32) -> Result<()> {
    let data = service.year_data(guild, year).await?;
    let mut users = data
        .krillion
        .iter()
        .map(|g| g.user_id.clone())
        .chain(data.league.iter().filter_map(|s| s.discord_user_id.clone()))
        .chain(data.discord.iter().flat_map(|c| c.users.keys().cloned()))
        .collect::<Vec<_>>();
    users.sort();
    users.dedup();
    let dir = std::path::Path::new("target/wrapped-preview");
    std::fs::create_dir_all(dir)?;
    for user in &users {
        let story = service.story_with_people(guild, &data, user, user).await;
        let name = story["name"].as_str().unwrap_or(user).to_string();
        let path = dir.join(format!("{user}.html"));
        std::fs::write(&path, standalone_page(&story))?;
        println!(
            "{name:<32} league:{} krillion:{:<3} messages:{:<6} → {}",
            story["league"].as_array().map(Vec::len).unwrap_or_default(),
            story["krillion"]["games"].as_u64().unwrap_or_default(),
            story["discord"]["messages"].as_u64().unwrap_or_default(),
            path.display()
        );
    }
    if users.is_empty() {
        warn!(year, "No League, Krillion or Discord data for this year");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    fn point(date: &str, division: &str, lp: i64) -> LeaguePoint {
        LeaguePoint {
            date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            tier: "DIAMOND".into(),
            division: division.into(),
            lp,
        }
    }

    fn game(user: &str, puzzle: &str, tiers: &[Option<&str>], score: Option<i64>) -> KrillionGame {
        KrillionGame {
            user_id: user.into(),
            puzzle: puzzle.into(),
            rounds: tiers.iter().map(|t| t.map(str::to_string)).collect(),
            final_score: score,
            completed_at: score.map(|_| 1_791_484_885),
        }
    }

    fn sample() -> YearData {
        let a = vec![
            point("2026-08-09", "III", 26),
            point("2026-08-10", "III", 40),
            point("2026-08-19", "IV", 78),
            point("2026-08-28", "II", 1),
            point("2026-09-21", "III", 63),
            point("2026-10-09", "III", 83),
            point("2026-12-04", "III", 18),
        ];
        let b = a
            .iter()
            .map(|p| LeaguePoint {
                lp: p.lp + 2,
                ..p.clone()
            })
            .collect();
        YearData {
            year: 2026,
            time_zone: chrono_tz::America::Toronto,
            league: vec![
                LeagueSeries {
                    riot_id: "liights#6957".into(),
                    discord_user_id: Some("176".into()),
                    points: a,
                },
                LeagueSeries {
                    riot_id: "rems#6666".into(),
                    discord_user_id: Some("154".into()),
                    points: b,
                },
            ],
            krillion: vec![
                game(
                    "176",
                    "2026-10-08",
                    &[Some("krillion"), Some("rare"), None],
                    Some(160),
                ),
                game("2", "2026-10-08", &[Some("plankton"), None, None], Some(10)),
                game("176", "2026-10-09", &[Some("deepcut")], Some(85)),
                game("2", "2026-10-09", &[Some("tooclever")], Some(15)),
                game("3", "2026-10-09", &[], None),
                game("3", "2026-10-10", &[Some("schooler")], Some(30)),
                game("176", "2026-10-11", &[Some("rare")], Some(60)),
            ],
            league_snapshot_count: 14,
            discord: None,
        }
    }

    #[test]
    fn league_stats_track_peak_net_and_idle_streaks() {
        let data = sample();
        let stats = league_stats(&data.league[0]).unwrap();
        assert_eq!(stats.net, -8);
        assert_eq!(stats.peak.label(), "Diamond II 1 LP");
        assert_eq!(stats.low.label(), "Diamond IV 78 LP");
        assert_eq!(stats.promotions, 1); // D4 -> D2 in one day is one promotion
        assert_eq!(stats.demotions, 2);
        assert_eq!(stats.longest_idle.unwrap().2, 56);
        assert_eq!(duo_for(&data.league, 0), Some((100, 6)));
        assert_eq!(division_label(&stats.low), "Diamond IV");
    }

    #[test]
    fn discord_stats_and_named_people_reach_the_story() {
        let mut data = sample();
        data.discord = Some(Arc::new(crate::wrapped_discord::Crawl {
            users: HashMap::from([
                (
                    "176".to_string(),
                    json!({"messages": 900, "rank": 1, "night": 300, "swears": 150,
                           "nemesis": {"id": "42", "exchanges": 3, "messages": 40},
                           "ride_or_die": {"id": "7", "count": 80}}),
                ),
                ("42".to_string(), json!({"messages": 10, "secret": "theirs"})),
            ]),
            server: json!({"messages": 910, "feud_of_year": {"a": "42", "b": "99"}}),
        }));
        assert_eq!(mentioned_people(&data, "176"), ["176", "42", "7", "99"]);
        let people = json!({"42": {"name": "Rival"}, "7": {"name": "Bestie"}});
        let story = story(&data, "176", "liights", &people);
        assert_eq!(story["discord"]["messages"], 900);
        assert_eq!(story["discord_server"]["messages"], 910);
        let text = story.to_string();
        assert!(!text.contains("theirs"), "another person's stats leaked");
        assert!(story["verdicts"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("raccoon")));
        assert!(story["prophecies"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("Rival")));
    }

    #[test]
    fn story_contains_only_the_owner_and_anonymous_aggregates() {
        let data = sample();
        let story = story(&data, "176", "liights", &json!({}));
        assert_eq!(story["name"], "liights");
        assert_eq!(story["league"].as_array().unwrap().len(), 1);
        assert_eq!(story["league"][0]["riot_id"], "liights#6957");
        let krill = &story["krillion"];
        assert_eq!(krill["games"], 3);
        assert_eq!(krill["daily_wins"], 3);
        assert_eq!(krill["kingpin"], true);
        assert_eq!(krill["streak"], 2);
        assert_eq!(krill["best"]["emojis"], json!(["🌟", "🦑", "⬛"]));
        let text = story.to_string();
        assert!(
            !text.contains("rems#6666"),
            "another player's Riot ID leaked"
        );
        assert!(!text.contains("\"154\"") && !text.contains("\"2\""));
        assert!(!story["verdicts"].as_array().unwrap().is_empty());
        assert!(story["prophecies"].as_array().unwrap().len() >= 8);
    }

    #[test]
    fn ghosts_and_lurkers_get_stories_too() {
        let data = sample();
        let ghost = story(&data, "3", "ghost", &json!({}));
        assert_eq!(ghost["krillion"]["ghosted"], 1);
        let lurker = story(&data, "999", "lurker", &json!({}));
        assert_eq!(lurker["league"], json!([]));
        assert!(lurker["krillion"].is_null());
        assert_eq!(lurker["verdicts"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn streaks_count_consecutive_days_once() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let mut dates = vec![
            d("2026-10-03"),
            d("2026-10-01"),
            d("2026-10-02"),
            d("2026-10-02"),
            d("2026-10-09"),
        ];
        assert_eq!(longest_streak(&mut dates), 3);
        assert_eq!(longest_streak(&mut []), 0);
    }

    async fn make_service(token: Option<&str>) -> (WrappedService, std::path::PathBuf) {
        crate::install_rustls_crypto_provider();
        let path = std::env::temp_dir().join(format!(
            "wrapped-{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let database = BotDatabase::new_local(&path).await.unwrap();
        let service = WrappedService::new(
            database,
            chrono_tz::America::Toronto,
            HashMap::new(),
            token.map(str::to_string),
            Some("https://bot.test".into()),
        )
        .unwrap();
        (service, path)
    }

    #[tokio::test]
    async fn links_are_signed_scoped_and_expire() {
        let (service, path) = make_service(Some("bot-token")).await;
        let (link, expiry) = service.link("456", "789", 2026, 1_000).unwrap();
        assert_eq!(expiry, 1_000 + LINK_TTL);
        let token = link.strip_prefix("https://bot.test/wrapped#").unwrap();
        let claims = service.verify(token, 1_001).unwrap();
        assert_eq!(
            (claims.guild.as_str(), claims.user.as_str(), claims.year),
            ("456", "789", 2026)
        );
        assert!(service.verify(token, expiry).is_none(), "expired");
        let forged = token.replacen(".789.", ".790.", 1);
        assert!(service.verify(&forged, 1_001).is_none(), "user swapped");
        assert!(service.verify("1.2.3", 1_001).is_none());
        let (other, _) = make_service(Some("other-token")).await;
        assert!(other.verify(token, 1_001).is_none(), "different bot key");
        let (unsigned, _) = make_service(None).await;
        assert!(unsigned.link("456", "789", 2026, 1_000).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn routes_serve_a_locked_down_page_and_reject_missing_tokens() {
        let (service, path) = make_service(Some("bot-token")).await;
        let service = Arc::new(service);
        let request = |uri: &str, auth: Option<&str>| {
            let mut builder = axum::http::Request::get(uri);
            if let Some(auth) = auth {
                builder = builder.header("authorization", auth);
            }
            builder.body(axum::body::Body::empty()).unwrap()
        };
        let page = routes(Arc::clone(&service))
            .oneshot(request("/wrapped", None))
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert!(
            page.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
        let js = routes(Arc::clone(&service))
            .oneshot(request("/wrapped/app.js", None))
            .await
            .unwrap();
        assert_eq!(js.status(), StatusCode::OK);
        let missing = routes(Arc::clone(&service))
            .oneshot(request("/wrapped/data", None))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
        let bad = routes(Arc::clone(&service))
            .oneshot(request("/wrapped/data", Some("Bearer 1.2.2026.9.00")))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
        let (link, _) = service
            .link("456", "789", 2026, Utc::now().timestamp())
            .unwrap();
        let token = link.split('#').nth(1).unwrap();
        let ok = routes(Arc::clone(&service))
            .oneshot(request("/wrapped/data", Some(&format!("Bearer {token}"))))
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let body = axum::body::to_bytes(ok.into_body(), 1 << 20).await.unwrap();
        let story: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(story["year"], 2026);
        assert!(story["krillion"].is_null());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn standalone_page_inlines_data_and_script() {
        let html = standalone_page(&json!({"name": "</script><b>x"}));
        assert!(html.contains("window.WRAPPED_DATA"));
        assert!(!html.contains(r#"src="/wrapped/app.js""#));
        assert!(!html.contains("</script><b>x"));
    }
}
