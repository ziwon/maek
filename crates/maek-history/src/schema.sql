CREATE TABLE session (id INTEGER PRIMARY KEY, started_ms INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL);
CREATE TABLE stream (id TEXT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE transition (
    session INTEGER NOT NULL REFERENCES session (id),
    stream TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    from_health TEXT NOT NULL,
    to_health TEXT NOT NULL,
    detail TEXT NOT NULL
);
CREATE INDEX transition_stream_at ON transition (stream, at_ms);
PRAGMA user_version = 1;
