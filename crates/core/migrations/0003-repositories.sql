-- Dashboard snapshot (docs/spec.md §13). `data` is one repository row as JSON: the page always
-- reads whole rows, so nothing in it needs a column.
CREATE TABLE repositories (
    connection TEXT NOT NULL,
    name       TEXT NOT NULL,
    data       TEXT NOT NULL,
    PRIMARY KEY (connection, name)
);

-- The last refresh per connection. A failed one sets `error` and keeps the rows and `refreshed_at`
-- of the last success; `warnings` is a JSON array.
CREATE TABLE repository_refreshes (
    connection   TEXT PRIMARY KEY,
    refreshed_at INTEGER,
    error        TEXT,
    warnings     TEXT NOT NULL
);
