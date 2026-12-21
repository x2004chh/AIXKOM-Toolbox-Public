ALTER TABLE live_media ADD COLUMN container_origin_json TEXT CHECK (json_valid(container_origin_json));
ALTER TABLE live_file_intent ADD COLUMN container_origin_json TEXT CHECK (json_valid(container_origin_json));
ALTER TABLE live_review_event ADD COLUMN plan_hash_version INTEGER NOT NULL DEFAULT 1 CHECK (plan_hash_version IN (1, 2));
ALTER TABLE live_transcript ADD COLUMN media_offset_ms INTEGER;
ALTER TABLE live_transcript ADD COLUMN no_audio_window INTEGER CHECK (no_audio_window >= 0);
ALTER TABLE live_transcript ADD COLUMN completed_order INTEGER CHECK (completed_order > 0);
