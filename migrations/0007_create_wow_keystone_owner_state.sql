-- Current own-key sampling quality; historical keystone snapshot rows stay immutable.
CREATE TABLE IF NOT EXISTS wow_keystone_owner_state (
    identity_key TEXT PRIMARY KEY,
    character_name TEXT NOT NULL,
    realm TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('present','absent','unknown')),
    observed_at INTEGER NOT NULL
);
