use crate::{
    files::{fingerprint_file, managed_export_path},
    manage::map_approved_plan,
    runtime::fault,
    *,
};
use std::path::Path;

/// Private locator passed to the host. It identifies provenance independently of content hash.
pub enum ExportMediaLocator<'a> {
    Managed(&'a Path),
    OriginalReadonly(&'a str),
    ProjectRebind(&'a str),
}

pub struct ExportMediaReference<'a> {
    pub project_id: &'a str,
    pub media_id: &'a str,
    pub locator: ExportMediaLocator<'a>,
    pub expected: &'a FileFingerprint,
}

/// Owns an authorized local path that keeps resolving to the same immutable bytes.
/// The host must hold any required file, directory or private snapshot resources until drop.
pub trait HeldExportMedia: Send + Sync {
    fn readonly_path(&self) -> &Path;
}

/// Internal input with live resource ownership. It intentionally has no serialization API.
pub struct FrozenExportInput {
    pub approved: ApprovedPlan,
    pub primary_media_id: String,
    /// None means a legacy approval. In a present mapping, None means no selected track.
    pub transcript_ids: Option<ApprovedTranscriptIds>,
    pub media: Vec<FrozenExportMedium>,
}

pub struct FrozenExportMedium {
    pub media: VerifiedMedia,
    pub readonly: Box<dyn HeldExportMedia>,
    /// None means no verified container start timestamp was persisted.
    pub container_origin: Option<ContainerOrigin>,
    /// Plans use media-local milliseconds. None means their zero lacks container evidence.
    pub plan_offset_ms: Option<i64>,
    pub continuity: FrozenContinuity,
    pub transcript: FrozenTranscriptSelection,
}

pub struct FrozenContinuity {
    /// None means there is no recording association. An empty list means no persisted observations.
    /// Records preserve their original time basis and optional end, without local PTS projection.
    pub recording_gaps: Option<Vec<CaptureGapView>>,
    /// Versioned capture projection coverage. L7 independently verifies every cut from PTS.
    pub continuous_ranges: Option<Vec<TimeSpan>>,
}

pub enum FrozenTranscriptSelection {
    NoSelectedTrack,
    Selected(FrozenExportTranscript),
}

pub struct FrozenExportTranscript {
    pub transcript_id: String,
    pub revision: u64,
    /// Selected revisions have store state complete. Empty segments are valid.
    pub state: String,
    pub segments: Vec<TranscriptSegment>,
    /// Transcript local zero relative to container zero. None means unverified or legacy.
    pub media_offset_ms: Option<i64>,
}

impl LiveclipService {
    /// Bounds capture ASR windows. A present bound still requires independent PTS continuity
    /// verification. When unknown, callers must not schedule a window across any possible gap.
    pub fn capture_asr_projection_prefix_ms(&self, media_id: &str) -> TaskResult<Option<u64>> {
        self.store.capture_projection_prefix_ms(media_id)
    }

    /// Resolves the leased reservation in one DB snapshot, then acquires and hashes the files.
    pub fn frozen_export_input(
        &self,
        identity: &TaskFence,
        project_id: &str,
    ) -> TaskResult<FrozenExportInput> {
        let snapshot =
            self.store
                .frozen_export_snapshot(identity, project_id, self.clock.now_ms())?;
        let approved = map_approved_plan(snapshot.approved)?;
        let mut media = Vec::with_capacity(snapshot.media.len());
        for source in snapshot.media {
            let meta = &source.media;
            let verified = VerifiedMedia {
                media_id: meta.media_id.clone(),
                sha256: meta.sha256.clone(),
                file_bytes: meta.file_bytes,
                duration_ms: meta.duration_ms,
                streams: meta.streams.clone(),
                first_pts: meta.first_pts,
                timebase: meta.timebase.map(|(numerator, denominator)| TimeBase {
                    numerator,
                    denominator,
                }),
                source_start_ms: meta.source_start_ms,
                source_time_basis: meta
                    .source_time_basis
                    .as_ref()
                    .map(|basis| serde_json::from_value(serde_json::Value::String(basis.clone())))
                    .transpose()?,
            };
            if approved.plan.segments.iter().any(|segment| {
                segment.media_id == verified.media_id
                    && (segment.media_sha256 != verified.sha256
                        || segment.source.start_ms >= segment.source.end_ms
                        || segment.source.end_ms > verified.duration_ms)
            }) {
                return Err(fault(
                    ErrorCode::VerificationFailed,
                    "plan interval or medium fingerprint does not match",
                ));
            }
            let readonly = self.hold_frozen_export_medium(project_id, &source)?;
            let transcript = match source.transcript {
                None => FrozenTranscriptSelection::NoSelectedTrack,
                Some(track) => FrozenTranscriptSelection::Selected(FrozenExportTranscript {
                    transcript_id: track.transcript_id,
                    revision: track.revision,
                    state: track.state,
                    segments: serde_json::from_value(track.segments)?,
                    media_offset_ms: track.media_offset_ms,
                }),
            };
            media.push(FrozenExportMedium {
                media: verified,
                readonly,
                container_origin: source.container_origin,
                plan_offset_ms: source.container_origin.map(|_| 0),
                continuity: FrozenContinuity {
                    recording_gaps: source.recording_gaps,
                    continuous_ranges: source.capture_projection_end_ms.map(|end_ms| {
                        vec![TimeSpan {
                            start_ms: 0,
                            end_ms,
                        }]
                    }),
                },
                transcript,
            });
        }
        self.store.validate_worker(identity, self.clock.now_ms())?;
        Ok(FrozenExportInput {
            approved,
            primary_media_id: snapshot.primary_media_id,
            transcript_ids: snapshot.transcript_ids,
            media,
        })
    }

    fn hold_frozen_export_medium(
        &self,
        project_id: &str,
        source: &StoredExportMedium,
    ) -> TaskResult<Box<dyn HeldExportMedia>> {
        let references = self.media_references()?;
        let expected = FileFingerprint {
            sha256: source.media.sha256.clone(),
            file_bytes: source.media.file_bytes,
        };
        let hold = |locator| {
            references.hold_export_media(&ExportMediaReference {
                project_id,
                media_id: &source.media.media_id,
                locator,
                expected: &expected,
            })
        };
        let managed_path = source
            .managed_relative_path
            .as_deref()
            .map(|path| managed_export_path(self.store.managed_parent(path), path))
            .transpose()?
            .flatten();
        let original = if let Some(path) = &managed_path {
            hold(ExportMediaLocator::Managed(path))?
        } else if let Some(reference) = &source.external_readonly_ref {
            hold(ExportMediaLocator::OriginalReadonly(reference))?
        } else {
            None
        };
        let guard = match (original, &source.rebound_readonly_ref) {
            (Some(guard), _) => Some(guard),
            (None, Some(reference)) => hold(ExportMediaLocator::ProjectRebind(reference))?,
            (None, None) => None,
        }
        .ok_or_else(|| {
            fault(
                ErrorCode::VerificationFailed,
                "authorized export media is missing",
            )
        })?;
        let path = guard.readonly_path();
        if !path.is_absolute() || fingerprint_file(path)? != Some(expected) {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "export media fingerprint does not match",
            ));
        }
        Ok(guard)
    }
}
