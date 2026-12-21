CREATE TABLE event_keys (
    job_id TEXT NOT NULL REFERENCES jobs(job_id),
    event_key TEXT NOT NULL,
    sequence INTEGER NOT NULL UNIQUE CHECK(sequence BETWEEN 1 AND 9007199254740991),
    PRIMARY KEY(job_id,event_key)
);
