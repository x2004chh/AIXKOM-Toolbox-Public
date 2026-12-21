CREATE TABLE live_media_reference (
    reference TEXT PRIMARY KEY,
    purpose TEXT NOT NULL CHECK (purpose IN ('rebind', 'local_import')),
    object_key TEXT NOT NULL CHECK (length(object_key)=64 AND object_key NOT GLOB '*[^0-9a-f]*'),
    sha256 TEXT NOT NULL CHECK (length(sha256)=64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
    file_bytes INTEGER NOT NULL CHECK (file_bytes>0),
    display_name TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms>=0),
    consumed_task_id TEXT REFERENCES live_task(task_id)
) STRICT;

CREATE TABLE live_local_media_import (
    task_id TEXT NOT NULL REFERENCES live_task(task_id),
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 0 AND 15),
    reference TEXT NOT NULL UNIQUE REFERENCES live_media_reference(reference),
    media_id TEXT NOT NULL UNIQUE,
    evidence_json TEXT CHECK (evidence_json IS NULL OR json_valid(evidence_json)),
    published INTEGER NOT NULL DEFAULT 0 CHECK (published IN (0,1)),
    CHECK (published=0 OR evidence_json IS NOT NULL),
    PRIMARY KEY (task_id,ordinal)
) STRICT;

ALTER TABLE live_recording ADD COLUMN actual_quality TEXT;
ALTER TABLE live_recording ADD COLUMN actual_quality_attempt INTEGER CHECK (actual_quality_attempt>=1);
