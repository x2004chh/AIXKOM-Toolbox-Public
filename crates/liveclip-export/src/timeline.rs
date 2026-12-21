use crate::{
    ErrorCode, ExportInput, ExportMedia, ExportTranscript, MediaOrigin, PlanHashVersion,
    SpaceEstimate, TaskError, TaskResult, TranscriptContent, error,
};
use liveclip_service::{PlanSegment, ReviewPlan};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const SAMPLE_RATE: u64 = 48_000;
pub const PCM_BYTES_PER_SECOND: u64 = SAMPLE_RATE * 2 * 2;
const VIDEO_BYTES_PER_SECOND: u64 = 2_000_000;
const VIDEO_BURST_BYTES: u64 = 4_000_000;
const WORKSPACE_MARGIN: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aspect {
    Original,
    Portrait,
}

impl Aspect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Portrait => "9:16",
        }
    }
}

pub struct Cut<'a> {
    pub segment: &'a PlanSegment,
    pub source: &'a ExportMedia<'a>,
    /// The source's persisted container origin, proven present for this cut.
    pub origin: &'a MediaOrigin,
    pub transcript: Option<&'a ExportTranscript>,
    pub output_start_ms: u64,
}

impl Cut<'_> {
    pub fn duration_ms(&self) -> u64 {
        self.segment.source.end_ms - self.segment.source.start_ms
    }

    pub fn samples(&self) -> u64 {
        self.duration_ms() * (SAMPLE_RATE / 1000)
    }
}

pub struct Timeline<'a> {
    pub aspect: Aspect,
    pub cuts: Vec<Cut<'a>>,
    pub duration_ms: u64,
}

pub fn invalid(message: &'static str) -> TaskError {
    error(ErrorCode::InvalidInput, message)
}

pub fn bad_cut(index: usize, reason: &str) -> TaskError {
    error(
        ErrorCode::VerificationFailed,
        format!("export segment {}: {reason}", index + 1),
    )
}

pub fn ticks_to_us(pts: i64, numerator: u32, denominator: u32) -> TaskResult<i64> {
    if numerator == 0 || denominator == 0 {
        return Err(invalid("invalid media timebase"));
    }
    let scaled = i128::from(pts) * i128::from(numerator) * 1_000_000;
    // NEAR_INF matches FFmpeg's set timebase rounding.
    let rounded = (scaled.abs() + i128::from(denominator) / 2) / i128::from(denominator);
    i64::try_from(rounded * scaled.signum())
        .map_err(|_| invalid("media time exceeds supported range"))
}

pub fn source_tick(
    origin: &crate::MediaOrigin,
    local_ms: u64,
    numerator: u32,
    denominator: u32,
) -> TaskResult<i64> {
    if numerator == 0 || denominator == 0 || origin.numerator == 0 || origin.denominator == 0 {
        return Err(invalid("invalid media timebase"));
    }
    let origin_den = i128::from(origin.denominator);
    let source = i128::from(origin.pts) * i128::from(origin.numerator) * 1000
        + i128::from(local_ms) * origin_den;
    let top = source
        .checked_mul(i128::from(denominator))
        .ok_or_else(|| invalid("media time exceeds supported range"))?;
    let bottom = origin_den * 1000 * i128::from(numerator);
    let ceil = top.div_euclid(bottom) + i128::from(top.rem_euclid(bottom) != 0);
    i64::try_from(ceil).map_err(|_| invalid("media time exceeds supported range"))
}

fn hash_shaped(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The private store's approved plan hash: serialize, sort every object's keys, emit compact
/// JSON and take the lowercase SHA-256. Version 2 wraps the plan as
/// `["liveclip-approved-plan", 2, plan]` before the same steps.
pub fn plan_sha256(plan: &ReviewPlan, version: PlanHashVersion) -> TaskResult<String> {
    let plan = serde_json::to_value(plan).map_err(|_| invalid("invalid approved plan"))?;
    let mut canonical = match version {
        PlanHashVersion::Legacy => plan,
        PlanHashVersion::Frozen => {
            serde_json::to_value(("liveclip-approved-plan", version.number(), plan))
                .map_err(|_| invalid("invalid approved plan"))?
        }
    };
    canonical.sort_all_objects();
    let bytes = serde_json::to_vec(&canonical).map_err(|_| invalid("invalid approved plan"))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// Reads a frozen mapping entry: a non-empty ID, or JSON null for no selected track.
fn frozen_entry(value: &Value) -> TaskResult<Option<&str>> {
    match value {
        Value::Null => Ok(None),
        Value::String(id) if !id.is_empty() => Ok(Some(id)),
        _ => Err(invalid("invalid frozen transcript ID")),
    }
}

impl<'a> Timeline<'a> {
    pub fn new(input: &'a ExportInput<'a>) -> TaskResult<Self> {
        let plan = &input.approved.plan;
        if !hash_shaped(&input.approved.plan_sha256) || plan.segments.is_empty() {
            return Err(invalid("missing approved export plan"));
        }
        if plan_sha256(plan, input.plan_hash)? != input.approved.plan_sha256 {
            return Err(error(
                ErrorCode::VerificationFailed,
                "approved export plan fingerprint changed",
            ));
        }
        let settings = match &plan.settings {
            serde_json::Value::Null => None,
            serde_json::Value::Object(settings) => Some(settings),
            _ => return Err(invalid("invalid export settings")),
        };
        if settings.is_some_and(|s| {
            s.keys()
                .any(|key| !matches!(key.as_str(), "aspect" | "subtitles" | "transcript_ids"))
        }) {
            return Err(invalid("unsupported export setting"));
        }
        let aspect = match settings.and_then(|s| s.get("aspect")) {
            None => Aspect::Original,
            Some(value) if value == "original" => Aspect::Original,
            Some(value) if value == "9:16" => Aspect::Portrait,
            _ => return Err(invalid("unsupported export aspect")),
        };
        if settings
            .and_then(|s| s.get("subtitles"))
            .is_some_and(|value| value != "srt")
        {
            return Err(invalid("unsupported export subtitle mode"));
        }
        // Primary: the approval row's track. Value None: no selected track for that medium.
        let mut selected: BTreeMap<&str, Option<&str>> = BTreeMap::from([(
            input.primary_media_id.as_str(),
            Some(input.approved.transcript_id.as_str()),
        )]);
        // A legacy approval projects only the primary track. A same-named legacy settings key
        // is not a frozen selection and is ignored, as in the private store.
        let frozen = match input.plan_hash {
            PlanHashVersion::Legacy => None,
            PlanHashVersion::Frozen => Some(
                settings
                    .and_then(|s| s.get("transcript_ids"))
                    .and_then(Value::as_object)
                    .ok_or_else(|| invalid("invalid frozen transcript map"))?,
            ),
        };
        if let Some(frozen) = frozen {
            for (id, entry) in frozen {
                let entry = frozen_entry(entry)?;
                if selected.insert(id, entry).is_some_and(|old| old != entry) {
                    return Err(invalid(
                        "frozen primary transcript conflicts with approved revision",
                    ));
                }
            }
        }
        let sources: BTreeMap<_, _> = input
            .media
            .iter()
            .map(|source| (source.media.media_id.as_str(), source))
            .collect();
        let transcripts: BTreeMap<_, _> = input
            .transcripts
            .iter()
            .map(|track| {
                (
                    (track.media_id.as_str(), track.transcript_id.as_str()),
                    track,
                )
            })
            .collect();
        let used: BTreeSet<_> = plan
            .segments
            .iter()
            .map(|segment| segment.media_id.as_str())
            .collect();
        if frozen.is_some_and(|frozen| {
            used.iter()
                .copied()
                .chain([input.primary_media_id.as_str()])
                .any(|id| !frozen.contains_key(id))
        }) {
            return Err(invalid(
                "frozen transcript map does not cover the approved plan",
            ));
        }
        if sources.len() != input.media.len()
            || transcripts.len() != input.transcripts.len()
            || !sources.contains_key(input.primary_media_id.as_str())
            || selected
                .keys()
                .any(|id| !used.contains(id) && *id != input.primary_media_id)
        {
            return Err(invalid("invalid frozen export input identity"));
        }
        for (&id, &revision) in &selected {
            let Some(revision) = revision else {
                continue;
            };
            let track = transcripts
                .get(&(id, revision))
                .ok_or_else(|| invalid("missing frozen export transcript"))?;
            if let TranscriptContent::Complete(segments) = &track.content
                && segments
                    .iter()
                    .any(|cue| cue.time.start_ms >= cue.time.end_ms)
            {
                return Err(invalid("invalid frozen transcript interval"));
            }
        }
        let mut duration_ms = 0_u64;
        let mut cuts = Vec::with_capacity(plan.segments.len());
        for (index, segment) in plan.segments.iter().enumerate() {
            let source = sources
                .get(segment.media_id.as_str())
                .ok_or_else(|| bad_cut(index, "missing sealed media"))?;
            let range = &segment.source;
            if !hash_shaped(&segment.media_sha256)
                || segment.media_sha256 != source.media.sha256
                || source.media.file_bytes == 0
                || range.start_ms >= range.end_ms
                || range.end_ms > source.media.duration_ms
            {
                return Err(bad_cut(
                    index,
                    "invalid sealed media fingerprint or interval",
                ));
            }
            let origin = source
                .origin
                .as_ref()
                .ok_or_else(|| bad_cut(index, "sealed container origin is unproven"))?;
            let transcript = selected
                .get(segment.media_id.as_str())
                .copied()
                .flatten()
                .and_then(|id| transcripts.get(&(segment.media_id.as_str(), id)))
                .copied();
            if transcript.is_some_and(|track| {
                matches!(track.content, TranscriptContent::Complete(_)) && track.offset_ms.is_none()
            }) {
                return Err(bad_cut(index, "transcript time origin is unproven"));
            }
            cuts.push(Cut {
                segment,
                source,
                origin,
                transcript,
                output_start_ms: duration_ms,
            });
            duration_ms = duration_ms
                .checked_add(range.end_ms - range.start_ms)
                .filter(|duration| *duration <= u64::from(u32::MAX))
                .ok_or_else(|| invalid("export duration exceeds supported range"))?;
        }
        Ok(Self {
            aspect,
            cuts,
            duration_ms,
        })
    }

    pub fn estimate(&self) -> TaskResult<SpaceEstimate> {
        let duration = self.duration_ms.div_ceil(1000);
        let pcm_bytes = self.duration_ms * (PCM_BYTES_PER_SECOND / 1000);
        let video = duration * VIDEO_BYTES_PER_SECOND + self.cuts.len() as u64 * VIDEO_BURST_BYTES;
        let staging_bytes = video + duration * 32_000 + WORKSPACE_MARGIN;
        let scratch_bytes = video
            .checked_add(pcm_bytes * 2)
            .and_then(|bytes| bytes.checked_add(WORKSPACE_MARGIN))
            .ok_or_else(|| invalid("export space estimate overflow"))?;
        Ok(SpaceEstimate {
            scratch_bytes,
            staging_bytes,
            pcm_bytes,
        })
    }
}
