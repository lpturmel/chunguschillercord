CREATE TABLE IF NOT EXISTS wow_team_runs (
    source TEXT NOT NULL CHECK (source = 'raiderio'),
    season TEXT NOT NULL,
    run_id INTEGER NOT NULL CHECK (run_id > 0),
    dungeon TEXT NOT NULL,
    mythic_level INTEGER NOT NULL CHECK (mythic_level > 0),
    completed_at TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status = 'finished'),
    timed INTEGER CHECK (timed IN (0, 1)),
    clear_time_ms INTEGER CHECK (clear_time_ms >= 0),
    timer_ms INTEGER CHECK (timer_ms >= 0),
    logged_deaths INTEGER CHECK (logged_deaths >= 0),
    boss_splits_json TEXT,
    roster_json TEXT NOT NULL,
    source_crawled_at TEXT,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    PRIMARY KEY (source, season, run_id)
);
CREATE INDEX IF NOT EXISTS wow_team_runs_completed ON wow_team_runs(completed_at);
CREATE INDEX IF NOT EXISTS wow_team_runs_dungeon_level ON wow_team_runs(dungeon, mythic_level);
