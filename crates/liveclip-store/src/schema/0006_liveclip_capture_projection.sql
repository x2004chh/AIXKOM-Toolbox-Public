ALTER TABLE live_file_intent ADD COLUMN capture_projection_json TEXT;
ALTER TABLE live_media ADD COLUMN capture_projection_json TEXT;
ALTER TABLE live_gap ADD COLUMN capture_boundary_json TEXT;
