CREATE TABLE documents (
    kind TEXT NOT NULL CHECK(kind IN ('setting','preset','template')),
    key TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY(kind,key)
);
CREATE TABLE jobs (
    job_id TEXT PRIMARY KEY NOT NULL,
    request_id TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','cancelled')),
    generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
    owner TEXT,
    heartbeat INTEGER,
    lease_until INTEGER,
    started_at INTEGER,
    finished_at INTEGER,
    error TEXT CHECK(error IS NULL OR json_valid(error))
);
CREATE TABLE events (
    sequence INTEGER PRIMARY KEY CHECK(sequence BETWEEN 1 AND 9007199254740991),
    job_id TEXT NOT NULL REFERENCES jobs(job_id),
    kind TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    ts INTEGER NOT NULL
);
CREATE TABLE event_clock (
    id INTEGER PRIMARY KEY CHECK(id=1),
    high INTEGER NOT NULL CHECK(high BETWEEN 0 AND 9007199254740991),
    floor INTEGER NOT NULL CHECK(floor BETWEEN 0 AND high)
);
INSERT INTO event_clock VALUES (1,0,0);
