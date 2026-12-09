CREATE TABLE IF NOT EXISTS krillion_sessions (
 id TEXT PRIMARY KEY, guild_id TEXT NOT NULL, channel_id TEXT NOT NULL,
 user_id TEXT NOT NULL, puzzle_key TEXT NOT NULL, opens_at INTEGER NOT NULL,
 closes_at INTEGER NOT NULL, week_start TEXT NOT NULL,
 UNIQUE(guild_id, user_id, puzzle_key)
);
CREATE TABLE IF NOT EXISTS krillion_results (
 session_id TEXT PRIMARY KEY REFERENCES krillion_sessions(id),
 score INTEGER NOT NULL CHECK(score >= 0), verification TEXT NOT NULL,
 completed_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS krillion_outbox (
 id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, payload TEXT NOT NULL,
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','sending','sent','uncertain')),
 attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL DEFAULT 0,
 message_id TEXT
);
CREATE INDEX IF NOT EXISTS krillion_week ON krillion_sessions(guild_id,channel_id,week_start);
