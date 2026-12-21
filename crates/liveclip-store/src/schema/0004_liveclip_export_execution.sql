ALTER TABLE live_export ADD COLUMN scratch_json TEXT CHECK (json_valid(scratch_json));
ALTER TABLE live_file_intent ADD COLUMN export_identity_required INTEGER NOT NULL DEFAULT 0
    CHECK (export_identity_required IN (0, 1));
