-- Per-person yearly Discord aggregates for /wrapped (counts only; no message text).
CREATE TABLE IF NOT EXISTS wrapped_discord_stats (
  guild_id TEXT NOT NULL,
  year INTEGER NOT NULL,
  user_id TEXT NOT NULL,
  stats TEXT NOT NULL,
  PRIMARY KEY (guild_id, year, user_id)
);
CREATE TABLE IF NOT EXISTS wrapped_discord_server (
  guild_id TEXT NOT NULL,
  year INTEGER NOT NULL,
  stats TEXT NOT NULL,
  crawled_at TEXT NOT NULL,
  PRIMARY KEY (guild_id, year)
);
