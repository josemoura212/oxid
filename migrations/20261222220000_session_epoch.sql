-- Which generation of the account's credentials is current. Sessions and reset
-- links carry the value they were issued under, and stop working once it moves.
ALTER TABLE users ADD COLUMN session_epoch INTEGER NOT NULL DEFAULT 0;
