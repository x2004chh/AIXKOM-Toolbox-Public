CREATE TABLE live_source_authorization (
    room_id TEXT NOT NULL REFERENCES live_monitor(room_id),
    authorization_id TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider='direct-hls'),
    room_key TEXT NOT NULL,
    reference TEXT NOT NULL UNIQUE,
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
    mode TEXT NOT NULL CHECK (mode IN ('provider', 'session_only')),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    granted_at_ms INTEGER NOT NULL CHECK (granted_at_ms>=0),
    revoked_at_ms INTEGER CHECK (revoked_at_ms>=granted_at_ms),
    revoked_revision INTEGER CHECK (revoked_revision=revision),
    revoked_reason TEXT CHECK (revoked_reason IN ('operator', 'provider', 'policy')),
    CHECK ((enabled=1 AND revoked_at_ms IS NULL AND revoked_revision IS NULL AND revoked_reason IS NULL)
        OR (enabled=0 AND revoked_at_ms IS NOT NULL AND revoked_revision IS NOT NULL AND revoked_reason IS NOT NULL)),
    PRIMARY KEY (room_id,revision)
) STRICT;

CREATE TABLE live_media_reference_cleanup (
    reference TEXT PRIMARY KEY REFERENCES live_media_reference(reference) ON DELETE CASCADE,
    directory_key TEXT CHECK (length(directory_key)=64),
    retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0,1)),
    next_check_ms INTEGER NOT NULL DEFAULT 0,
    issue TEXT CHECK (issue IN ('occupied', 'identity_mismatch', 'missing', 'storage_unavailable')),
    CHECK (retired=0 OR directory_key IS NOT NULL)
) STRICT;

CREATE INDEX live_media_reference_expiry ON live_media_reference(expires_at_ms,reference)
    WHERE consumed_task_id IS NULL;

CREATE INDEX live_media_reference_project_binding ON live_project_media(rebound_readonly_ref)
    WHERE rebound_readonly_ref IS NOT NULL;
CREATE INDEX live_media_reference_original_binding ON live_media(external_readonly_ref)
    WHERE external_readonly_ref IS NOT NULL;
