ALTER TABLE live_import_batch ADD COLUMN next_record INTEGER NOT NULL DEFAULT 0 CHECK (next_record >= 0);
ALTER TABLE live_import_batch ADD COLUMN unresolved INTEGER NOT NULL DEFAULT 0 CHECK (unresolved >= 0);
ALTER TABLE live_import_batch ADD COLUMN conflicts INTEGER NOT NULL DEFAULT 0 CHECK (conflicts >= 0);

CREATE TABLE live_legacy_record (
    record_id TEXT PRIMARY KEY CHECK (length(trim(record_id)) > 0),
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json) AND json_type(payload_json) = 'object')
) STRICT;

CREATE TABLE live_legacy_import_page (
    batch_id TEXT NOT NULL REFERENCES live_import_batch (batch_id),
    first_record INTEGER NOT NULL CHECK (first_record >= 0),
    receipt_json TEXT NOT NULL CHECK (json_valid(receipt_json)),
    PRIMARY KEY (batch_id, first_record)
) STRICT;
