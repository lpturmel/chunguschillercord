ALTER TABLE krillion_sessions ADD COLUMN play_status TEXT NOT NULL DEFAULT 'delivered';
ALTER TABLE krillion_sessions ADD COLUMN attempt_id TEXT NOT NULL DEFAULT '';
ALTER TABLE krillion_sessions ADD COLUMN lease_until INTEGER NOT NULL DEFAULT 0;
ALTER TABLE krillion_outbox ADD COLUMN kind TEXT NOT NULL DEFAULT 'create';
ALTER TABLE krillion_outbox ADD COLUMN session_id TEXT;
ALTER TABLE krillion_outbox ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE krillion_outbox ADD COLUMN superseded INTEGER NOT NULL DEFAULT 0;
CREATE TABLE krillion_games (
 session_id TEXT PRIMARY KEY REFERENCES krillion_sessions(id),
 message_id TEXT, rounds_json TEXT NOT NULL DEFAULT '[]',
 final_score INTEGER, version INTEGER NOT NULL DEFAULT 0,
 last_sent_at INTEGER NOT NULL DEFAULT 0, replacement_used INTEGER NOT NULL DEFAULT 0
);
INSERT INTO krillion_games(session_id,message_id,final_score)
SELECT s.id,o.message_id,r.score FROM krillion_sessions s
LEFT JOIN krillion_results r ON r.session_id=s.id
LEFT JOIN krillion_outbox o ON o.id='result:'||s.id;
-- Legacy unsent score-only messages are replaced by the one-message protocol.
UPDATE krillion_outbox SET superseded=1 WHERE id LIKE 'result:%' AND status='pending';

