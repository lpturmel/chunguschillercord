CREATE TABLE krillion_completion_attempts (
 session_id TEXT PRIMARY KEY REFERENCES krillion_sessions(id),
 request_hash TEXT NOT NULL,
 score INTEGER CHECK(score BETWEEN 0 AND 700),
 state TEXT NOT NULL CHECK(state IN ('sending','accepted','rejected','uncertain')),
 requested_at INTEGER NOT NULL,
 observed_at INTEGER,
 response_status INTEGER,
 response_body TEXT,
 response_content_type TEXT
);
CREATE TABLE krillion_ai_attempts (
 session_id TEXT PRIMARY KEY REFERENCES krillion_sessions(id),
 budget_day TEXT NOT NULL, evidence_hash TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('sending','saved','uncertain')),
 model TEXT NOT NULL, score INTEGER, input_tokens INTEGER, output_tokens INTEGER
);
