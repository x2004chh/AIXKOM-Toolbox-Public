CREATE TABLE live_schema_migration (
    version INTEGER PRIMARY KEY CHECK (version > 0),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*')
) STRICT;

CREATE TABLE live_event_clock (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    database_generation TEXT NOT NULL CHECK (
        length(database_generation) = 32 AND database_generation NOT GLOB '*[^0-9a-f]*'
    ),
    high_watermark INTEGER NOT NULL CHECK (high_watermark BETWEEN 0 AND 9007199254740991),
    floor INTEGER NOT NULL CHECK (floor BETWEEN 0 AND high_watermark)
) STRICT;

INSERT INTO live_event_clock (singleton, database_generation, high_watermark, floor)
VALUES (1, lower(hex(randomblob(16))), 0, 0);

CREATE TABLE live_monitor (
    room_id TEXT PRIMARY KEY CHECK (length(trim(room_id)) > 0),
    provider TEXT NOT NULL CHECK (length(trim(provider)) > 0),
    room_key TEXT NOT NULL CHECK (length(trim(room_key)) > 0),
    display_name TEXT NOT NULL,
    source_ref TEXT NOT NULL CHECK (length(trim(source_ref)) > 0),
    armed INTEGER NOT NULL CHECK (armed IN (0, 1)),
    poll_at_ms INTEGER CHECK (poll_at_ms >= 0),
    state TEXT NOT NULL CHECK (state IN (
        'offline', 'authorization_required', 'rate_limited', 'resolution_failed',
        'monitoring', 'recording', 'insufficient_evidence', 'paused'
    )),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision BETWEEN 1 AND 9007199254740991),
    media_settings_json TEXT NOT NULL CHECK (json_valid(media_settings_json)),
    route_settings_json TEXT NOT NULL CHECK (json_valid(route_settings_json)),
    UNIQUE (provider, room_key)
) STRICT;

CREATE INDEX live_monitor_poll ON live_monitor (poll_at_ms, room_id) WHERE armed = 1;

CREATE TABLE live_task (
    task_id TEXT PRIMARY KEY CHECK (length(trim(task_id)) > 0),
    request_id TEXT NOT NULL UNIQUE CHECK (length(trim(request_id)) > 0),
    parameters_sha256 TEXT NOT NULL CHECK (
        length(parameters_sha256) = 64 AND parameters_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    kind TEXT NOT NULL,
    priority INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'stopping', 'recovering', 'paused', 'succeeded', 'failed', 'cancelled'
    )),
    input_json TEXT NOT NULL CHECK (json_valid(input_json)),
    input_version INTEGER NOT NULL CHECK (input_version BETWEEN 1 AND 9007199254740991),
    owner_id TEXT CHECK (length(trim(owner_id)) > 0),
    generation INTEGER NOT NULL DEFAULT 0 CHECK (generation BETWEEN 0 AND 9007199254740991),
    fence TEXT UNIQUE CHECK (length(trim(fence)) > 0),
    heartbeat_at_ms INTEGER CHECK (heartbeat_at_ms >= 0),
    lease_until_ms INTEGER CHECK (lease_until_ms > heartbeat_at_ms),
    retry_at_ms INTEGER CHECK (retry_at_ms >= 0),
    attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    max_attempts INTEGER NOT NULL CHECK (max_attempts > 0),
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
    checkpoint_json TEXT CHECK (json_valid(checkpoint_json)),
    error_json TEXT CHECK (json_valid(error_json)),
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    updated_at_ms INTEGER NOT NULL CHECK (updated_at_ms >= created_at_ms),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision BETWEEN 1 AND 9007199254740991),
    CHECK (priority BETWEEN 1 AND 100 AND priority = CASE kind
        WHEN 'recording' THEN 100
        WHEN 'monitor' THEN 90
        WHEN 'import' THEN 60
        WHEN 'rules' THEN 50
        WHEN 'transcribe' THEN 20
        WHEN 'export' THEN 10
        ELSE 0
    END),
    CHECK (
        (state IN ('running', 'stopping', 'recovering') AND generation > 0 AND
         owner_id IS NOT NULL AND fence IS NOT NULL AND
         heartbeat_at_ms IS NOT NULL AND lease_until_ms IS NOT NULL) OR
        (state NOT IN ('running', 'stopping', 'recovering') AND
         owner_id IS NULL AND fence IS NULL AND
         heartbeat_at_ms IS NULL AND lease_until_ms IS NULL)
    ),
    UNIQUE (task_id, request_id),
    CHECK (attempt_count <= max_attempts)
) STRICT;

CREATE INDEX live_task_dispatch ON live_task (state, priority DESC, retry_at_ms, created_at_ms, task_id);
CREATE INDEX live_task_lease ON live_task (lease_until_ms) WHERE owner_id IS NOT NULL;

CREATE TABLE live_event (
    sequence INTEGER PRIMARY KEY CHECK (sequence BETWEEN 1 AND 9007199254740991),
    task_id TEXT NOT NULL REFERENCES live_task (task_id),
    kind TEXT NOT NULL CHECK (length(trim(kind)) > 0),
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
    ts INTEGER NOT NULL CHECK (ts >= 0)
) STRICT;

CREATE INDEX live_event_task ON live_event (task_id, sequence);

CREATE TABLE live_broadcast_queue (
    room_id TEXT NOT NULL REFERENCES live_monitor (room_id),
    broadcast_id TEXT NOT NULL CHECK (broadcast_id = trim(broadcast_id) AND length(broadcast_id) > 0),
    identity_source TEXT NOT NULL CHECK (identity_source IN ('provider_stable', 'confirmed_session')),
    task_id TEXT NOT NULL UNIQUE REFERENCES live_task (task_id),
    queued_at_ms INTEGER NOT NULL CHECK (queued_at_ms >= 0),
    state TEXT NOT NULL CHECK (state IN ('queued', 'recording', 'finished', 'stopped')),
    PRIMARY KEY (room_id, broadcast_id)
) STRICT;

CREATE TABLE live_recording (
    recording_id TEXT PRIMARY KEY CHECK (length(trim(recording_id)) > 0),
    room_id TEXT NOT NULL,
    broadcast_id TEXT NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 0 CHECK (attempt BETWEEN 0 AND 9007199254740991),
    next_segment INTEGER NOT NULL DEFAULT 0 CHECK (next_segment BETWEEN 0 AND 9007199254740991),
    relative_dir TEXT NOT NULL UNIQUE CHECK (length(trim(relative_dir)) > 0),
    writer_task_id TEXT REFERENCES live_task (task_id),
    writer_owner TEXT CHECK (length(trim(writer_owner)) > 0),
    writer_generation INTEGER CHECK (writer_generation BETWEEN 1 AND 9007199254740991),
    writer_fence TEXT UNIQUE CHECK (length(trim(writer_fence)) > 0),
    state TEXT NOT NULL CHECK (state IN (
        'waiting', 'recording', 'interrupted', 'backoff', 'disk_full',
        'paused', 'stopped', 'complete'
    )),
    stop_mode TEXT CHECK (stop_mode IN ('pause', 'save_only', 'save_and_dispatch')),
    config_version INTEGER NOT NULL CHECK (config_version BETWEEN 1 AND 9007199254740991),
    frozen_route_json TEXT NOT NULL CHECK (json_valid(frozen_route_json)),
    started_at_ms INTEGER CHECK (started_at_ms >= 0),
    last_write_at_ms INTEGER CHECK (last_write_at_ms >= started_at_ms),
    retry_at_ms INTEGER CHECK (retry_at_ms >= 0),
    failures INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    error_json TEXT CHECK (json_valid(error_json)),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision BETWEEN 1 AND 9007199254740991),
    FOREIGN KEY (room_id, broadcast_id) REFERENCES live_broadcast_queue (room_id, broadcast_id),
    UNIQUE (room_id, broadcast_id),
    CHECK (
        (writer_task_id IS NULL AND writer_owner IS NULL AND writer_generation IS NULL AND writer_fence IS NULL) OR
        (writer_task_id IS NOT NULL AND writer_owner IS NOT NULL AND writer_generation IS NOT NULL AND writer_fence IS NOT NULL)
    ),
    CHECK (state <> 'recording' OR writer_task_id IS NOT NULL),
    CHECK (last_write_at_ms IS NULL OR started_at_ms IS NOT NULL)
) STRICT;

CREATE INDEX live_recording_state ON live_recording (state, retry_at_ms);

CREATE TABLE live_gap (
    gap_id TEXT PRIMARY KEY CHECK (length(trim(gap_id)) > 0),
    recording_id TEXT NOT NULL REFERENCES live_recording (recording_id),
    observed_at_ms INTEGER NOT NULL CHECK (observed_at_ms >= 0),
    end_ms INTEGER CHECK (end_ms >= observed_at_ms),
    time_basis TEXT NOT NULL CHECK (time_basis IN ('recording_relative', 'utc_unix')),
    reason TEXT NOT NULL CHECK (length(trim(reason)) > 0)
) STRICT;

CREATE INDEX live_gap_recording ON live_gap (recording_id, observed_at_ms);

CREATE TABLE live_media (
    media_id TEXT PRIMARY KEY CHECK (length(trim(media_id)) > 0),
    recording_id TEXT REFERENCES live_recording (recording_id),
    attempt INTEGER CHECK (attempt BETWEEN 1 AND 9007199254740991),
    segment INTEGER CHECK (segment BETWEEN 0 AND 9007199254740991),
    content_sha256 TEXT CHECK (length(content_sha256) = 64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'),
    file_bytes INTEGER CHECK (file_bytes > 0),
    duration_ms INTEGER CHECK (duration_ms >= 0),
    streams_json TEXT CHECK (json_valid(streams_json)),
    first_pts INTEGER,
    timebase_num INTEGER CHECK (timebase_num > 0),
    timebase_den INTEGER CHECK (timebase_den > 0),
    source_start_ms INTEGER,
    source_time_basis TEXT CHECK (source_time_basis IN ('stream_pts', 'recording_relative', 'utc_unix')),
    seal_state TEXT NOT NULL CHECK (seal_state IN ('sealed', 'partial')),
    managed_relative_path TEXT UNIQUE CHECK (length(trim(managed_relative_path)) > 0),
    external_readonly_ref TEXT CHECK (length(trim(external_readonly_ref)) > 0),
    sealed_at_ms INTEGER CHECK (sealed_at_ms >= 0),
    UNIQUE (recording_id, attempt, segment),
    CHECK (
        (recording_id IS NULL AND attempt IS NULL AND segment IS NULL) OR
        (recording_id IS NOT NULL AND attempt IS NOT NULL AND segment IS NOT NULL AND managed_relative_path IS NOT NULL)
    ),
    CHECK ((managed_relative_path IS NULL) <> (external_readonly_ref IS NULL)),
    CHECK ((timebase_num IS NULL) = (timebase_den IS NULL)),
    CHECK (first_pts IS NULL OR timebase_num IS NOT NULL),
    CHECK ((source_start_ms IS NULL) = (source_time_basis IS NULL)),
    CHECK (
        (seal_state = 'sealed' AND sealed_at_ms IS NOT NULL AND content_sha256 IS NOT NULL AND
         file_bytes IS NOT NULL AND duration_ms IS NOT NULL AND streams_json IS NOT NULL) OR
        (seal_state = 'partial' AND sealed_at_ms IS NULL)
    )
) STRICT;

CREATE INDEX live_media_content ON live_media (content_sha256);

CREATE TABLE live_rule_pack (
    pack_id TEXT PRIMARY KEY CHECK (length(trim(pack_id)) > 0),
    display_name TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991)
) STRICT;

CREATE TABLE live_rule_version (
    rule_version_id TEXT PRIMARY KEY CHECK (length(trim(rule_version_id)) > 0),
    pack_id TEXT NOT NULL REFERENCES live_rule_pack (pack_id),
    version INTEGER NOT NULL CHECK (version BETWEEN 1 AND 9007199254740991),
    canonical_json TEXT NOT NULL CHECK (json_valid(canonical_json)),
    content_sha256 TEXT NOT NULL CHECK (
        length(content_sha256) = 64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    source TEXT NOT NULL CHECK (length(trim(source)) > 0),
    restored_from_id TEXT,
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    UNIQUE (pack_id, version),
    UNIQUE (pack_id, rule_version_id),
    FOREIGN KEY (pack_id, restored_from_id) REFERENCES live_rule_version (pack_id, rule_version_id)
) STRICT;

CREATE TABLE live_dispatch (
    media_id TEXT NOT NULL REFERENCES live_media (media_id),
    lane TEXT NOT NULL CHECK (length(trim(lane)) > 0),
    frozen_route_json TEXT NOT NULL CHECK (json_valid(frozen_route_json)),
    rule_version_id TEXT REFERENCES live_rule_version (rule_version_id),
    task_id TEXT NOT NULL UNIQUE REFERENCES live_task (task_id),
    PRIMARY KEY (media_id, lane)
) STRICT;

CREATE TABLE live_project (
    project_id TEXT PRIMARY KEY CHECK (length(trim(project_id)) > 0),
    display_name TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
    updated_at_ms INTEGER NOT NULL CHECK (updated_at_ms >= 0)
) STRICT;

CREATE TABLE live_project_media (
    project_id TEXT NOT NULL REFERENCES live_project (project_id),
    media_id TEXT NOT NULL REFERENCES live_media (media_id),
    state TEXT NOT NULL CHECK (state IN ('linked', 'missing')),
    rebound_readonly_ref TEXT CHECK (length(trim(rebound_readonly_ref)) > 0),
    PRIMARY KEY (project_id, media_id)
) STRICT;

CREATE INDEX live_project_by_media ON live_project_media (media_id);

CREATE TABLE live_transcript (
    transcript_id TEXT PRIMARY KEY CHECK (length(trim(transcript_id)) > 0),
    media_id TEXT NOT NULL REFERENCES live_media (media_id),
    kind TEXT NOT NULL CHECK (kind IN ('raw', 'revision')),
    cache_key TEXT UNIQUE CHECK (length(cache_key) = 64 AND cache_key NOT GLOB '*[^0-9a-f]*'),
    base_transcript_id TEXT,
    parent_transcript_id TEXT,
    revision INTEGER NOT NULL CHECK (revision BETWEEN 0 AND 9007199254740991),
    source TEXT NOT NULL CHECK (source IN ('asr', 'srt', 'manual')),
    state TEXT NOT NULL CHECK (state IN ('pending', 'complete', 'skipped')),
    input_json TEXT NOT NULL CHECK (json_valid(input_json)),
    segments_json TEXT CHECK (json_valid(segments_json)),
    UNIQUE (media_id, transcript_id),
    UNIQUE (base_transcript_id, revision),
    FOREIGN KEY (media_id, base_transcript_id) REFERENCES live_transcript (media_id, transcript_id),
    FOREIGN KEY (media_id, parent_transcript_id) REFERENCES live_transcript (media_id, transcript_id),
    CHECK (
        (kind = 'raw' AND (source = 'asr') = (cache_key IS NOT NULL) AND revision = 0 AND
         base_transcript_id IS NULL AND parent_transcript_id IS NULL AND (source = 'asr' OR (source = 'srt' AND state = 'complete' AND segments_json IS NOT NULL))) OR
        (kind = 'revision' AND cache_key IS NULL AND revision > 0 AND
         base_transcript_id IS NOT NULL AND parent_transcript_id IS NOT NULL AND
         state = 'complete' AND segments_json IS NOT NULL)
    ),
    CHECK (base_transcript_id IS NULL OR base_transcript_id <> transcript_id),
    CHECK (parent_transcript_id IS NULL OR parent_transcript_id <> transcript_id)
) STRICT;

CREATE TABLE live_asr_window (
    transcript_id TEXT NOT NULL REFERENCES live_transcript (transcript_id),
    window_no INTEGER NOT NULL CHECK (window_no BETWEEN 0 AND 9007199254740991),
    decode_start_ms INTEGER NOT NULL CHECK (decode_start_ms >= 0),
    decode_end_ms INTEGER NOT NULL CHECK (decode_end_ms > decode_start_ms),
    core_start_ms INTEGER NOT NULL CHECK (core_start_ms >= decode_start_ms),
    core_end_ms INTEGER NOT NULL CHECK (core_end_ms > core_start_ms AND core_end_ms <= decode_end_ms),
    result_json TEXT NOT NULL CHECK (json_valid(result_json)),
    PRIMARY KEY (transcript_id, window_no),
    UNIQUE (transcript_id, decode_start_ms, decode_end_ms)
) STRICT;

CREATE TABLE live_review (
    review_id TEXT PRIMARY KEY CHECK (length(trim(review_id)) > 0),
    project_id TEXT NOT NULL,
    media_id TEXT NOT NULL,
    transcript_id TEXT NOT NULL,
    rule_version_id TEXT NOT NULL REFERENCES live_rule_version (rule_version_id),
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
    plan_version INTEGER NOT NULL CHECK (plan_version BETWEEN 1 AND 9007199254740991),
    state TEXT NOT NULL CHECK (state IN ('draft', 'approved', 'rejected')),
    FOREIGN KEY (project_id, media_id) REFERENCES live_project_media (project_id, media_id),
    FOREIGN KEY (media_id, transcript_id) REFERENCES live_transcript (media_id, transcript_id)
) STRICT;

CREATE INDEX live_review_project ON live_review (project_id, review_id);

CREATE TABLE live_review_event (
    review_id TEXT NOT NULL REFERENCES live_review (review_id),
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
    plan_version INTEGER NOT NULL CHECK (plan_version BETWEEN 1 AND 9007199254740991),
    plan_sha256 TEXT NOT NULL CHECK (length(plan_sha256) = 64 AND plan_sha256 NOT GLOB '*[^0-9a-f]*'),
    plan_json TEXT NOT NULL CHECK (json_valid(plan_json)),
    transcript_id TEXT NOT NULL REFERENCES live_transcript (transcript_id),
    rule_version_id TEXT NOT NULL REFERENCES live_rule_version (rule_version_id),
    action TEXT NOT NULL CHECK (action IN ('created', 'edited', 'approved', 'rejected', 'undone')),
    operator_id TEXT NOT NULL CHECK (length(trim(operator_id)) > 0),
    decided_at_ms INTEGER NOT NULL CHECK (decided_at_ms >= 0),
    evidence_json TEXT NOT NULL CHECK (json_valid(evidence_json)),
    reason TEXT NOT NULL,
    undo_revision INTEGER CHECK (undo_revision < revision),
    PRIMARY KEY (review_id, revision),
    UNIQUE (review_id, revision, plan_sha256),
    FOREIGN KEY (review_id, undo_revision) REFERENCES live_review_event (review_id, revision),
    CHECK ((action = 'undone') = (undo_revision IS NOT NULL))
) STRICT;

CREATE TABLE live_export (
    export_id TEXT PRIMARY KEY CHECK (length(trim(export_id)) > 0),
    task_id TEXT NOT NULL UNIQUE,
    request_id TEXT NOT NULL UNIQUE,
    review_id TEXT NOT NULL,
    review_revision INTEGER NOT NULL,
    plan_sha256 TEXT NOT NULL CHECK (length(plan_sha256) = 64 AND plan_sha256 NOT GLOB '*[^0-9a-f]*'),
    destination_key TEXT NOT NULL UNIQUE CHECK (length(trim(destination_key)) > 0),
    state TEXT NOT NULL CHECK (state IN ('reserved', 'generating', 'failed', 'partial', 'published', 'cancelled')),
    FOREIGN KEY (task_id, request_id) REFERENCES live_task (task_id, request_id),
    FOREIGN KEY (review_id, review_revision, plan_sha256) REFERENCES live_review_event (review_id, revision, plan_sha256)
) STRICT;

CREATE TABLE live_export_item (
    export_id TEXT NOT NULL REFERENCES live_export (export_id),
    item_no INTEGER NOT NULL CHECK (item_no BETWEEN 0 AND 9007199254740991),
    relative_path TEXT NOT NULL CHECK (length(trim(relative_path)) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('video', 'subtitles', 'manifest')),
    state TEXT NOT NULL CHECK (state IN ('pending', 'verified', 'published', 'failed')),
    content_sha256 TEXT CHECK (length(content_sha256) = 64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'),
    file_bytes INTEGER CHECK (file_bytes >= 0),
    verification_json TEXT CHECK (json_valid(verification_json)),
    error_json TEXT CHECK (json_valid(error_json)),
    PRIMARY KEY (export_id, item_no),
    UNIQUE (export_id, relative_path),
    CHECK (
        state NOT IN ('verified', 'published') OR
        (content_sha256 IS NOT NULL AND file_bytes IS NOT NULL AND verification_json IS NOT NULL)
    )
) STRICT;

CREATE TABLE live_import_batch (
    batch_id TEXT PRIMARY KEY CHECK (length(trim(batch_id)) > 0),
    task_id TEXT NOT NULL UNIQUE REFERENCES live_task (task_id),
    workspace_id TEXT NOT NULL CHECK (length(trim(workspace_id)) > 0),
    snapshot_sha256 TEXT NOT NULL CHECK (
        length(snapshot_sha256) = 64 AND snapshot_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    state TEXT NOT NULL CHECK (state IN ('confirmed', 'importing', 'complete', 'partial', 'failed')),
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    UNIQUE (batch_id, workspace_id)
) STRICT;

CREATE TABLE live_legacy_map (
    workspace_id TEXT NOT NULL,
    source_kind TEXT NOT NULL CHECK (length(trim(source_kind)) > 0),
    source_key TEXT NOT NULL CHECK (length(trim(source_key)) > 0),
    source_version TEXT NOT NULL CHECK (length(trim(source_version)) > 0),
    content_sha256 TEXT NOT NULL CHECK (
        length(content_sha256) = 64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    batch_id TEXT NOT NULL,
    target_kind TEXT,
    target_id TEXT,
    compatibility TEXT NOT NULL CHECK (compatibility IN ('imported', 'missing_reference', 'unsupported', 'quarantined')),
    isolation_reason TEXT,
    missing_refs_json TEXT NOT NULL CHECK (json_valid(missing_refs_json)),
    PRIMARY KEY (workspace_id, source_kind, source_key, source_version, content_sha256),
    FOREIGN KEY (batch_id, workspace_id) REFERENCES live_import_batch (batch_id, workspace_id),
    CHECK ((target_id IS NULL) = (target_kind IS NULL)),
    CHECK (compatibility <> 'imported' OR target_id IS NOT NULL),
    CHECK (compatibility NOT IN ('unsupported', 'quarantined') OR isolation_reason IS NOT NULL)
) STRICT;

CREATE INDEX live_legacy_batch ON live_legacy_map (batch_id);

CREATE TABLE live_file_intent (
    intent_id TEXT PRIMARY KEY CHECK (length(trim(intent_id)) > 0),
    task_id TEXT NOT NULL REFERENCES live_task (task_id),
    owner_id TEXT NOT NULL CHECK (length(trim(owner_id)) > 0),
    generation INTEGER NOT NULL CHECK (generation BETWEEN 1 AND 9007199254740991),
    fence TEXT NOT NULL CHECK (length(trim(fence)) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('recording_segment', 'export_directory')),
    state TEXT NOT NULL CHECK (state IN ('prepared', 'published', 'partial', 'conflict')),
    staging_key TEXT NOT NULL UNIQUE CHECK (length(trim(staging_key)) > 0),
    destination_key TEXT NOT NULL UNIQUE CHECK (length(trim(destination_key)) > 0),
    expected_sha256 TEXT NOT NULL CHECK (
        length(expected_sha256) = 64 AND expected_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    expected_bytes INTEGER NOT NULL CHECK (expected_bytes >= 0),
    publication_json TEXT NOT NULL CHECK (json_valid(publication_json)),
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    finalized_at_ms INTEGER CHECK (finalized_at_ms >= created_at_ms),
    CHECK (staging_key <> destination_key),
    CHECK ((state = 'prepared') = (finalized_at_ms IS NULL))
) STRICT;

CREATE INDEX live_file_intent_recovery ON live_file_intent (state, created_at_ms, intent_id);
