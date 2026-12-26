mod coverage;
mod gpu;
mod process;
pub(crate) mod resident;
pub(crate) use process::transcribe_publish;
mod pts;
mod recheck;

use super::{
    fault,
    resources::{ArtifactKind, ResourceFailure, ResourceIssue, Resources},
    scheduler::{ClaimedWork, WORK_LEASE},
};
use liveclip_service::{
    AsrInput, AsrWindow, ContainerOrigin, ErrorCode, LiveclipService, LiveclipStore, ShutdownHook,
    SpeechRunOutcome, StoredPreviewLocator, StoredPreviewSource, SubmissionReceipt, TaskFinish,
    TaskKind, TaskResult, TaskService, TaskSubmission, TimeBase, TimeSpan, VerifiedMedia,
    WorkerQueue,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc};

const CORE_MS: u64 = 600_000;
const OVERLAP_MS: u64 = 2000;
const MAX_WINDOW_MS: u64 = CORE_MS + OVERLAP_MS * 2;
const RATE: u64 = 16_000;
const LANGUAGE: &str = "zh";

/// Demuxer for the sealed file, decided from what the store recorded for the medium.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SealedContainer {
    /// Capture recordings: MPEG-TS, behaviour unchanged since L10.
    Recording,
    /// Published local import sealed as `media/<ref>/sealed.ts`.
    ImportTs,
    /// Published local import sealed as `media/<ref>/sealed.mp4`.
    ImportMp4,
}

impl SealedContainer {
    /// The single `-format_whitelist` value for this file: TS only `mpegts`, MP4 only `mov`
    /// (the `mov,mp4,m4a,3gp,3g2,mj2` demuxer; measured with the bundled ffprobe 9.0.2).
    /// Never both, so a file whose bytes disagree with its sealed name fails to open.
    pub(super) fn demuxer(self) -> &'static str {
        match self {
            Self::Recording | Self::ImportTs => "mpegts",
            Self::ImportMp4 => "mov",
        }
    }

    /// File name the service must hand over for a local import; recordings are not constrained.
    pub(super) fn sealed_name(self) -> Option<&'static str> {
        match self {
            Self::Recording => None,
            Self::ImportTs => Some("sealed.ts"),
            Self::ImportMp4 => Some("sealed.mp4"),
        }
    }

    /// Container of a published local import from its store-recorded relative path
    /// (`local_media_path`, `liveclip-store/src/host_media.rs:321–323`). Anything else is refused.
    pub(super) fn of_import(relative_path: &str) -> TaskResult<Self> {
        match relative_path.rsplit('/').next() {
            Some("sealed.ts") => Ok(Self::ImportTs),
            Some("sealed.mp4") => Ok(Self::ImportMp4),
            _ => Err(invalid("liveclip_speech_container_unsupported")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeechCapability {
    Deferred,
    ArtifactsVerified,
    Unavailable(ResourceIssue),
}

pub(crate) struct SpeechRuntime {
    pub(super) resources: Arc<Resources>,
    pub(super) service: Arc<LiveclipService>,
    pub(super) store: LiveclipStore,
    pub(super) scratch: PathBuf,
}

impl SpeechRuntime {
    pub(crate) fn prefers_gpu(&self) -> bool {
        self.resources
            .path(ArtifactKind::SpeechWorker)
            .ok()
            .and_then(gpu::verified)
            .is_some()
    }

    pub(crate) fn window_status(&self, transcript: &str) -> TaskResult<(String, Vec<(u64, u64)>)> {
        self.store.speech_window_status(transcript)
    }

    pub(crate) fn review_summary(&self, transcript: &str) -> TaskResult<(u64, Vec<(u64, u64)>)> {
        self.store.speech_review_summary(transcript)
    }

    /// Use one quality pass on earlier machine tracks with apparent omissions,
    /// repetition or overlapping times. Never resubmit a checked track in a loop.
    pub(crate) fn preferred_asr(
        &self,
        media: &str,
        tracks: &[liveclip_service::TranscriptView],
    ) -> TaskResult<Option<String>> {
        let Some((id, version)) = self.store.latest_asr_version(media)? else {
            return Ok(None);
        };
        let Some(track) = tracks.iter().find(|t| {
            t.transcript_id == id
                && t.media_id == media
                && t.state == "complete"
                && t.source == "asr"
        }) else {
            return Err(invalid("liveclip_speech_track_changed"));
        };
        if version < 5
            && let Some(cues) = track.segments.as_ref().and_then(|s| s.as_array())
        {
            let parsed = cues
                .iter()
                .cloned()
                .map(serde_json::from_value)
                .collect::<Result<Vec<liveclip_service::TranscriptSegment>, _>>();
            if let Ok(rows) = parsed
                && (coverage::needs_review(&rows)
                    || version < 4 && !recheck::ranges(&rows).is_empty())
            {
                return Ok(None);
            }
        }
        Ok(Some(id))
    }

    /// No I/O. Verified artifact bytes are distinct from L11's inference gate.
    pub(crate) fn capability(&self) -> SpeechCapability {
        let mut deferred = false;
        for artifact in [
            ArtifactKind::Ffmpeg,
            ArtifactKind::Ffprobe,
            ArtifactKind::SpeechModel,
            ArtifactKind::SpeechWorker,
        ] {
            match self.resources.path(artifact) {
                Ok(_) => {}
                Err(ResourceFailure::NotChecked) => deferred = true,
                Err(reason) => {
                    return SpeechCapability::Unavailable(ResourceIssue { artifact, reason });
                }
            }
        }
        if deferred {
            SpeechCapability::Deferred
        } else {
            SpeechCapability::ArtifactsVerified
        }
    }

    /// Explicit retry on a native worker thread. Successful pins stay held for this instance.
    pub(crate) fn retry_resources(&self) -> TaskResult<()> {
        self.resources.prepare_speech(true).map_err(resource_error)
    }

    /// Consume a task already reserved by the single transcription lane.
    pub(crate) fn run(&self, work: ClaimedWork) -> TaskResult<SpeechRunOutcome> {
        self.run_with(work, |_| {})
    }

    fn run_with(
        &self,
        work: ClaimedWork,
        configure: impl FnOnce(&mut process::SpeechAdapter<'_>),
    ) -> TaskResult<SpeechRunOutcome> {
        let ClaimedWork { task, mut slot } = work;
        if task.request.kind != TaskKind::Transcribe {
            return Err(invalid("liveclip_speech_claim_invalid"));
        }
        let owner = task.lease.identity;
        let result = (|| {
            if task.request.input_version != 1 {
                return Err(invalid("liveclip_speech_input_version_invalid"));
            }
            let request = &task.request.input;
            let media_id = request["media_id"]
                .as_str()
                .ok_or_else(|| invalid("liveclip_speech_media_id_required"))?;
            if !matches!(&request["language"], serde_json::Value::Null)
                && request["language"].as_str() != Some(LANGUAGE)
            {
                return Err(invalid("liveclip_speech_language_unsupported"));
            }
            let generation = match &request["force_generation"] {
                serde_json::Value::Null => 0,
                generation => generation
                    .as_u64()
                    .ok_or_else(|| invalid("liveclip_speech_generation_invalid"))?,
            };
            self.service.heartbeat(&owner, WORK_LEASE)?;
            let prepared = self.prepare(media_id, generation)?;
            let stop = || {
                if !self.service.drain_progress()?.accepting_tasks {
                    return Err(fault(
                        ErrorCode::ShuttingDown,
                        "liveclip_speech_draining",
                        true,
                    ));
                }
                if self.service.task(&owner.task_id)?.cancel_requested {
                    return Err(fault(
                        ErrorCode::Cancelled,
                        "liveclip_speech_cancelled",
                        false,
                    ));
                }
                Ok(())
            };
            let mut adapter = process::SpeechAdapter::new(
                &self.resources,
                &self.scratch,
                &owner,
                prepared.origin,
                prepared.container,
                prepared.threads,
                &stop,
            )?;
            if generation == 0 {
                // Prefer previous context repairs over the raw earlier run. Each
                // cache must match the settings, window layout and decoded PCM.
                for previous_version in [4, 3] {
                    let mut prior = prepared.input.clone();
                    prior.decode_spec_version = previous_version;
                    prior.cache_key = cache_key(&prior, &prepared.windows)?;
                    let specs = prepared
                        .windows
                        .iter()
                        .map(|w| liveclip_service::SpeechWindowSpec {
                            number: w.number,
                            decode_start_ms: w.decode.start_ms,
                            decode_end_ms: w.decode.end_ms,
                            core_start_ms: w.core.start_ms,
                            core_end_ms: w.core.end_ms,
                        })
                        .collect();
                    adapter.previous.push((
                        previous_version,
                        &self.store,
                        liveclip_service::SpeechTrackInput {
                            media_id: media_id.to_owned(),
                            media_sha256: prior.media.sha256.clone(),
                            cache_key: prior.cache_key.clone(),
                            parameters: serde_json::to_value(&prior)
                                .map_err(|_| invalid("liveclip_speech_cache_input_invalid"))?,
                            windows: specs,
                        },
                    ));
                }
            }
            configure(&mut adapter);
            self.service.run_transcription_with_offset(
                &owner,
                &prepared.input,
                &prepared.windows,
                &adapter,
                WORK_LEASE,
                Some(0),
            )
        })();
        if let Err(error) = &result {
            if error.code == ErrorCode::WriterUnverified {
                slot.retain_unverified();
            } else if !matches!(error.code, ErrorCode::StaleFence | ErrorCode::LeaseExpired) {
                let completion = match error.code {
                    ErrorCode::Cancelled => TaskFinish::Cancelled,
                    ErrorCode::ShuttingDown => TaskFinish::Yielded,
                    _ => TaskFinish::Failed(error.clone()),
                };
                self.service.finish(&owner, &completion)?;
            }
        }
        result
    }

    fn verified_piece(
        &self,
        media_id: &str,
    ) -> TaskResult<(VerifiedMedia, ContainerOrigin, SealedContainer)> {
        let mut media = self.verified_media(media_id)?;
        let origin = self.store.media_container_origin(media_id)?;
        let container = self.container(media_id, &media)?;
        let bound = match container {
            SealedContainer::Recording => {
                self.service.capture_asr_projection_prefix_ms(media_id)?
            }
            // A published local import is one sealed file; its sealed duration is the whole piece.
            // Packet coverage of every window is still proven by `pts::Coverage::verify`.
            SealedContainer::ImportTs | SealedContainer::ImportMp4 => Some(media.duration_ms),
        };
        let origin = origin
            .filter(|_| bound.is_some_and(|end| end >= media.duration_ms))
            .ok_or_else(pts::unproven)?;
        media.first_pts = Some(origin.pts);
        media.timebase = Some(TimeBase {
            numerator: origin.numerator,
            denominator: origin.denominator,
        });
        Ok((media, origin, container))
    }

    /// Positive local-import identification through the store's read-only preview locator
    /// (`liveclip-store/src/preview.rs:119–136`): `ManagedImport` is returned only for a sealed
    /// `live_media` row with `recording_id` NULL whose `live_local_media_import` is published,
    /// whose reference has purpose `local_import`, was consumed by the importing task, matches
    /// sha256 and bytes, and whose `managed_relative_path` equals `local_media_path`. Every other
    /// medium keeps the recording rules.
    fn container(&self, media_id: &str, media: &VerifiedMedia) -> TaskResult<SealedContainer> {
        match self.store.preview_media_source(None, media_id)? {
            StoredPreviewSource::Ready {
                locator: StoredPreviewLocator::ManagedImport { relative_path, .. },
                sha256,
                file_bytes,
                ..
            } if sha256.eq_ignore_ascii_case(&media.sha256) && file_bytes == media.file_bytes => {
                SealedContainer::of_import(&relative_path)
            }
            _ => Ok(SealedContainer::Recording),
        }
    }

    /// Refuse unsupported media before enqueuing a native request.
    pub(crate) fn submit(&self, request: &TaskSubmission) -> TaskResult<SubmissionReceipt> {
        if request.kind != TaskKind::Transcribe || request.input_version != 1 {
            return Err(invalid("liveclip_speech_claim_invalid"));
        }
        let media_id = request.input["media_id"]
            .as_str()
            .ok_or_else(|| invalid("liveclip_speech_media_id_required"))?;
        self.verified_piece(media_id)?;
        self.service.submit(request)
    }

    fn prepare(&self, media_id: &str, generation: u64) -> TaskResult<Prepared> {
        let (media, origin, container) = self.verified_piece(media_id)?;
        self.resources
            .media_tools()
            .map_err(|error| fault(ErrorCode::CapabilityUnavailable, error.code(), false))?;
        self.resources
            .prepare_speech(false)
            .map_err(resource_error)?;
        let sha256 = |artifact| {
            self.resources
                .sha256(artifact)
                .map(hex)
                .map_err(|reason| resource_error(ResourceIssue { artifact, reason }))
        };
        let model_sha256 = sha256(ArtifactKind::SpeechModel)?;
        let worker_sha256 = sha256(ArtifactKind::SpeechWorker)?;
        let acceleration = self
            .resources
            .path(ArtifactKind::SpeechWorker)
            .ok()
            .and_then(gpu::verified)
            .map(|_| gpu::TREE);
        let threads = std::thread::available_parallelism().map_or(1, usize::from) / 4;
        let threads = threads.clamp(1, 4) as u8;
        let windows = windows(media.duration_ms)?;
        let mut input = AsrInput {
            media,
            cache_key: String::new(),
            engine_build: worker_sha256,
            model_sha256,
            language: Some(LANGUAGE.into()),
            decode_parameters: json!({
                "ffmpeg_sha256": sha256(ArtifactKind::Ffmpeg)?,
                "ffprobe_sha256": sha256(ArtifactKind::Ffprobe)?,
                "sample_rate_hz": RATE,
                "channels": 1,
                "encoding": "s16le",
                "local_accelerator": acceleration,
                "stream": "first_audio",
                "container_origin": origin,
                "threads": threads,
                "force_generation": generation,
            }),
            window_strategy_version: 1,
            decode_spec_version: 5,
            transcript_schema_version: 1,
        };
        input.cache_key = cache_key(&input, &windows)?;
        Ok(Prepared {
            input,
            windows,
            origin,
            container,
            threads,
        })
    }

    /// Use the existing indexed page reader, starting immediately below the stable ID's prefix.
    pub(super) fn verified_media(&self, id: &str) -> TaskResult<VerifiedMedia> {
        let Some((last, _)) = id.char_indices().next_back() else {
            return Err(invalid("liveclip_speech_media_id_required"));
        };
        let mut after = id[..last].to_owned();
        let missing = || {
            fault(
                ErrorCode::NotFound,
                "liveclip_speech_sealed_media_missing",
                false,
            )
        };
        loop {
            let page = self.store.media(128, Some(&after))?;
            if page.is_empty() {
                return Err(missing());
            }
            for media in page {
                if media.media_id == id {
                    let Some((sha256, file_bytes, duration_ms)) = media
                        .sha256
                        .zip(media.file_bytes)
                        .zip(media.duration_ms)
                        .map(|((hash, bytes), duration)| (hash, bytes, duration))
                        .filter(|(_, bytes, duration)| media.sealed && *bytes > 0 && *duration > 0)
                    else {
                        return Err(missing());
                    };
                    return Ok(VerifiedMedia {
                        media_id: media.media_id,
                        sha256,
                        file_bytes,
                        duration_ms,
                        streams: json!([]),
                        first_pts: None,
                        timebase: None,
                        source_start_ms: None,
                        source_time_basis: None,
                    });
                }
                if media.media_id.as_str() > id {
                    return Err(missing());
                }
                after = media.media_id;
            }
        }
    }
}

struct Prepared {
    input: AsrInput,
    windows: Vec<AsrWindow>,
    origin: ContainerOrigin,
    container: SealedContainer,
    threads: u8,
}

fn windows(duration: u64) -> TaskResult<Vec<AsrWindow>> {
    let count = duration.div_ceil(CORE_MS);
    if count == 0 || count > 10_000 {
        return Err(invalid("liveclip_speech_window_count_invalid"));
    }
    Ok((0..count)
        .map(|number| {
            let start_ms = number * CORE_MS;
            let end_ms = (start_ms + CORE_MS).min(duration);
            AsrWindow {
                number,
                core: TimeSpan { start_ms, end_ms },
                decode: TimeSpan {
                    start_ms: start_ms.saturating_sub(OVERLAP_MS),
                    end_ms: (end_ms + OVERLAP_MS).min(duration),
                },
            }
        })
        .collect())
}

fn cache_key(input: &AsrInput, windows: &[AsrWindow]) -> TaskResult<String> {
    let mut hash = Sha256::new();
    hash.update(b"liveclip-speech-v1\0");
    let stable = (
        &input.media,
        &input.model_sha256,
        &input.engine_build,
        &input.language,
        &input.decode_parameters,
        input.window_strategy_version,
        input.decode_spec_version,
        input.transcript_schema_version,
        windows,
    );
    hash.update(
        serde_json::to_vec(&stable).map_err(|_| invalid("liveclip_speech_cache_input_invalid"))?,
    );
    Ok(format!("{:x}", hash.finalize()))
}

fn hex(bytes: [u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn invalid(message: &'static str) -> liveclip_service::TaskError {
    fault(ErrorCode::InvalidInput, message, false)
}

fn resource_error(issue: ResourceIssue) -> liveclip_service::TaskError {
    fault(ErrorCode::CapabilityUnavailable, issue.reason.code(), false)
}

#[cfg(test)]
pub(super) mod tests;
