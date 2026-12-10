-- The connection's user login as of the last sync, so re-proposal (§5.6) can compute `direct`
-- without a forge call.
ALTER TABLE poll_state ADD COLUMN login TEXT;
