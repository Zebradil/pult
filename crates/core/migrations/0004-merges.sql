-- One entry per pull request pult tried to merge from the dashboard (docs/spec.md §13.5), failures
-- included. Apart from `audit_log`, whose entries are about notification threads.
CREATE TABLE merges (
    id         INTEGER PRIMARY KEY,
    at         INTEGER NOT NULL,
    connection TEXT    NOT NULL,
    repo       TEXT    NOT NULL,
    number     INTEGER NOT NULL,
    title      TEXT    NOT NULL,
    head       TEXT    NOT NULL,
    user       TEXT    NOT NULL,
    result     TEXT    NOT NULL
);
