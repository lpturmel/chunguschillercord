-- A derived consent manifest, synchronized only from the companion's maintained source.
CREATE TABLE IF NOT EXISTS wow_keystone_consent (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision TEXT NOT NULL,
    characters_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
