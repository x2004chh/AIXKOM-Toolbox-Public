CREATE TABLE legacy_records (
    source_path TEXT NOT NULL,
    source_table TEXT NOT NULL,
    source_key TEXT NOT NULL,
    source_version TEXT NOT NULL,
    migration_batch TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY(source_path,source_table,source_key,source_version)
);
CREATE TABLE legacy_relocations (
    original TEXT PRIMARY KEY NOT NULL,
    replacement TEXT NOT NULL
);
