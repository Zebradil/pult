-- Initial schema (docs/spec.md §3, §5). Timestamps are Unix nanoseconds (INTEGER), so they sort
-- and compare numerically; tiers, actions and kinds are stored by their config names.

-- Mirror of notification threads (§3.1). `done`: pult marked this version done.
CREATE TABLE threads (
    connection  TEXT    NOT NULL,
    thread_id   TEXT    NOT NULL,
    repo        TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    title       TEXT    NOT NULL,
    number      INTEGER,
    reason      TEXT    NOT NULL,
    unread      INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    web_url     TEXT    NOT NULL,
    first_seen  INTEGER NOT NULL,
    last_synced INTEGER NOT NULL,
    done        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (connection, thread_id)
);

-- Pull request facts (§3.2); reviewer and team lists are JSON arrays.
CREATE TABLE pull_facts (
    connection          TEXT    NOT NULL,
    repo                TEXT    NOT NULL,
    number              INTEGER NOT NULL,
    author              TEXT    NOT NULL,
    author_bot          INTEGER NOT NULL,
    state               TEXT    NOT NULL,
    draft               INTEGER NOT NULL,
    requested_reviewers TEXT    NOT NULL,
    requested_teams     TEXT    NOT NULL,
    web_url             TEXT    NOT NULL,
    fetched_at          INTEGER NOT NULL,
    PRIMARY KEY (connection, repo, number)
);

-- The failed workflow run a CheckSuite thread version reports (§3.3); run columns are NULL when
-- the lookup found none.
CREATE TABLE workflow_runs (
    connection        TEXT    NOT NULL,
    thread_id         TEXT    NOT NULL,
    thread_updated_at INTEGER NOT NULL,
    run_id            INTEGER,
    name              TEXT,
    branch            TEXT,
    web_url           TEXT,
    run_updated_at    INTEGER,
    looked_up_at      INTEGER NOT NULL,
    PRIMARY KEY (connection, thread_id),
    FOREIGN KEY (connection, thread_id) REFERENCES threads (connection, thread_id) ON DELETE CASCADE
);

-- Live ownership lookups (§3.4).
CREATE TABLE ownership_cache (
    connection TEXT    NOT NULL,
    repo       TEXT    NOT NULL,
    owned      INTEGER NOT NULL,
    why        TEXT    NOT NULL,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (connection, repo)
);

-- Poll state per connection (§3.5); `cursor` is the adapter's PollCursor as JSON.
CREATE TABLE poll_state (
    connection   TEXT PRIMARY KEY,
    cursor       TEXT NOT NULL,
    next_poll_at INTEGER,
    seeded_at    INTEGER
);

-- Proposals (§5.1). `updated_at` is the thread version the proposal is for.
CREATE TABLE proposals (
    id          INTEGER PRIMARY KEY,
    connection  TEXT    NOT NULL,
    thread_id   TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL,
    rule        TEXT    NOT NULL,
    tier        TEXT    NOT NULL,
    action      TEXT    NOT NULL,
    auto        INTEGER NOT NULL,
    fingerprint TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    status      TEXT    NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'decided', 'superseded')),
    FOREIGN KEY (connection, thread_id) REFERENCES threads (connection, thread_id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX proposals_one_pending ON proposals (connection, thread_id) WHERE status = 'pending';
CREATE INDEX proposals_thread ON proposals (connection, thread_id, updated_at);

-- Decisions (§5.2, §5.3). No foreign keys: decisions outlive pruned threads and proposals (§3.7),
-- so they copy what they need to stay readable.
CREATE TABLE decisions (
    id                INTEGER PRIMARY KEY,
    proposal_id       INTEGER NOT NULL UNIQUE,
    connection        TEXT    NOT NULL,
    thread_id         TEXT    NOT NULL,
    thread_updated_at INTEGER NOT NULL,
    repo              TEXT    NOT NULL,
    title             TEXT    NOT NULL,
    rule              TEXT    NOT NULL,
    tier              TEXT    NOT NULL,
    proposed_action   TEXT    NOT NULL,
    final_action      TEXT    NOT NULL,
    override          TEXT CHECK (override IN ('changed', 'excluded')),
    origin            TEXT    NOT NULL,
    decided_at        INTEGER NOT NULL
);

-- One entry per forge write, failed ones included (§5.5), with the thread version written.
CREATE TABLE audit_log (
    id         INTEGER PRIMARY KEY,
    at         INTEGER NOT NULL,
    connection TEXT    NOT NULL,
    thread_id  TEXT    NOT NULL,
    thread_updated_at INTEGER NOT NULL,
    repo       TEXT    NOT NULL,
    title      TEXT    NOT NULL,
    action     TEXT    NOT NULL,
    origin     TEXT    NOT NULL,
    rule       TEXT,
    result     TEXT    NOT NULL
);

-- Each thread with its link (§6.6), the proposal for its current version that was not superseded,
-- that proposal's decision, the effective action and whether it is an attention item (§9.1).
CREATE VIEW thread_view AS
SELECT
    t.*,
    COALESCE(w.web_url, f.web_url, t.web_url) AS url,
    p.id AS proposal_id,
    p.status,
    p.rule,
    p.tier,
    p.action,
    p.auto,
    d.final_action,
    COALESCE(d.final_action, CASE WHEN p.status = 'pending' THEN p.action END, 'keep') AS effective_action,
    t.unread AND NOT t.done
        AND COALESCE(d.final_action, CASE WHEN p.status = 'pending' THEN p.action END, 'keep') = 'keep'
        AS attention
FROM threads t
LEFT JOIN workflow_runs w
    ON w.connection = t.connection AND w.thread_id = t.thread_id AND w.thread_updated_at = t.updated_at
LEFT JOIN pull_facts f
    ON t.kind = 'PullRequest' AND f.connection = t.connection AND f.repo = t.repo AND f.number = t.number
LEFT JOIN proposals p ON p.id = (
    SELECT max(q.id) FROM proposals q
    WHERE q.connection = t.connection AND q.thread_id = t.thread_id
        AND q.updated_at = t.updated_at AND q.status != 'superseded'
)
LEFT JOIN decisions d ON d.proposal_id = p.id;
