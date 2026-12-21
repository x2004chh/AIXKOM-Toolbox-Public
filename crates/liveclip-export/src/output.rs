use crate::{
    ErrorCode, ExportInput, ExportItemKind, ExportStaging, ItemOutcome, StageFailure, TaskError,
    TaskResult, TranscriptContent, VerifiedExportItem, error,
    media::Chunk,
    timeline::{Timeline, bad_cut},
    work::{RunResult, STRATEGY_VERSION, Work, storage, sync_file},
};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub const VIDEO: &str = "clip.mp4";
pub const SRT: &str = "clip.srt";
pub const MANIFEST: &str = "manifest.json";
const KINDS: [ExportItemKind; 3] = [
    ExportItemKind::Video,
    ExportItemKind::Subtitles,
    ExportItemKind::Manifest,
];

#[derive(Default)]
pub struct Progress {
    items: Vec<VerifiedExportItem>,
    active: Option<ExportItemKind>,
    staging_started: bool,
}

impl Progress {
    pub fn staging_started(&mut self) {
        self.staging_started = true;
    }

    pub fn clean_interrupted_staging(&self, staging: &Path) -> TaskResult<()> {
        if self.staging_started {
            for name in [VIDEO, SRT, MANIFEST] {
                crate::work::remove_scratch(&staging.join(name))?;
            }
        }
        Ok(())
    }

    pub fn active(&mut self, kind: ExportItemKind) {
        self.active = Some(kind);
    }

    pub fn verified(&mut self, item: VerifiedExportItem) {
        self.items.push(item);
        self.active = None;
    }

    pub fn items(&self) -> &[VerifiedExportItem] {
        &self.items
    }

    pub fn take(&mut self) -> Vec<VerifiedExportItem> {
        std::mem::take(&mut self.items)
    }

    pub fn failure(mut self, error: TaskError) -> StageFailure {
        let items = KINDS
            .into_iter()
            .map(|kind| {
                if self.items.first().is_some_and(|item| item.kind == kind) {
                    ItemOutcome::Verified(self.items.remove(0))
                } else if self.active == Some(kind) {
                    ItemOutcome::Failed(kind, error.clone())
                } else {
                    ItemOutcome::Pending(kind)
                }
            })
            .collect();
        StageFailure { error, items }
    }
}

pub fn verify_file(
    path: &Path,
    kind: ExportItemKind,
    verification: Value,
    work: &mut Work<'_>,
) -> RunResult<VerifiedExportItem> {
    sync_file(path)?;
    let (sha256, file_bytes) = work.fingerprint(path)?;
    let relative_path = match kind {
        ExportItemKind::Video => VIDEO,
        ExportItemKind::Subtitles => SRT,
        ExportItemKind::Manifest => MANIFEST,
    }
    .to_owned();
    if file_bytes == 0 && kind != ExportItemKind::Subtitles {
        return Err(error(ErrorCode::VerificationFailed, "empty export artifact").into());
    }
    Ok(VerifiedExportItem {
        relative_path,
        kind,
        sha256,
        file_bytes,
        verification,
    })
}

struct Cue {
    start: u64,
    end: u64,
    text: String,
}

pub struct Captions {
    pub text: String,
    pub verification: Value,
    expected: Vec<(u64, u64)>,
}

fn srt_time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

pub fn captions(timeline: &Timeline<'_>, work: &mut Work<'_>) -> RunResult<Captions> {
    let mut cues = Vec::new();
    let mut projection = Vec::new();
    for (index, cut) in timeline.cuts.iter().enumerate() {
        let state = match cut.transcript.map(|track| (track, &track.content)) {
            None => "no_selected_track",
            Some((_, TranscriptContent::NoAudio)) => "no_audio",
            Some((track, TranscriptContent::Complete(segments))) => {
                let prior = cues.len();
                let offset = i128::from(
                    track
                        .offset_ms
                        .ok_or_else(|| bad_cut(index, "transcript time origin is unproven"))?,
                );
                let clip_start = i128::from(cut.segment.source.start_ms);
                let clip_end = i128::from(cut.segment.source.end_ms);
                for segment in segments {
                    work.tick()?;
                    let start = (i128::from(segment.time.start_ms) + offset).max(clip_start);
                    let end = (i128::from(segment.time.end_ms) + offset).min(clip_end);
                    if start >= end {
                        continue;
                    }
                    let text = segment.text.replace("\r\n", "\n").replace('\r', "\n");
                    let text = text
                        .lines()
                        .map(str::trim_end)
                        .filter(|line| !line.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        cues.push(Cue {
                            start: cut.output_start_ms + (start - clip_start) as u64,
                            end: cut.output_start_ms + (end - clip_start) as u64,
                            text,
                        });
                    }
                }
                if cues.len() > prior {
                    "projected"
                } else {
                    "no_matching_cue"
                }
            }
        };
        projection.push(json!({ "segment": index + 1, "state": state }));
    }
    cues.sort_by_key(|cue| cue.start);
    let mut text = String::new();
    let mut expected = Vec::with_capacity(cues.len());
    for (index, cue) in cues.into_iter().enumerate() {
        work.tick()?;
        write!(
            text,
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            srt_time(cue.start),
            srt_time(cue.end),
            cue.text
        )
        .map_err(|_| error(ErrorCode::VerificationFailed, "could not build SRT"))?;
        expected.push((cue.start, cue.end));
    }
    Ok(Captions {
        text,
        verification: json!({ "encoding": "utf-8", "cue_count": expected.len(), "segments": projection }),
        expected,
    })
}

pub fn verify_captions(path: &Path, expected: &Captions) -> TaskResult<()> {
    let content = fs::read_to_string(path).map_err(storage)?;
    let mut blocks = content.split_terminator("\n\n");
    for (index, &(start, end)) in expected.expected.iter().enumerate() {
        let Some(block) = blocks.next() else {
            return Err(invalid_srt());
        };
        let mut lines = block.lines();
        if lines.next() != Some((index + 1).to_string().as_str())
            || lines.next() != Some(format!("{} --> {}", srt_time(start), srt_time(end)).as_str())
            || lines.next().is_none()
        {
            return Err(invalid_srt());
        }
    }
    if blocks.next().is_some() || content != expected.text {
        return Err(invalid_srt());
    }
    Ok(())
}

fn invalid_srt() -> TaskError {
    error(
        ErrorCode::VerificationFailed,
        "export SRT verification failed",
    )
}

pub fn manifest(
    input: &ExportInput<'_>,
    staging: &ExportStaging,
    timeline: &Timeline<'_>,
    chunks: &[Chunk],
    tools: &Value,
    items: &[VerifiedExportItem],
) -> Value {
    let plan = &input.approved;
    let segments = timeline.cuts.iter().zip(chunks).map(|(cut, chunk)| {
        let origin = cut.origin;
        let track = cut.transcript;
        json!({
            "media_id": cut.segment.media_id,
            "sha256": cut.segment.media_sha256,
            "source": cut.segment.source,
            "source_origin": { "stream_index": origin.stream_index, "pts": origin.pts.to_string(),
                "numerator": origin.numerator, "denominator": origin.denominator },
            "output": { "start_ms": cut.output_start_ms, "end_ms": cut.output_start_ms + cut.duration_ms() },
            "transcript": track.map(|track| json!({ "id": track.transcript_id, "revision": track.revision, "offset_ms": track.offset_ms })),
            "subtitle_state": if track.is_none() { "no_selected_track" } else { "selected_track" },
            "media_verification": chunk.evidence,
        })
    }).collect::<Vec<_>>();
    json!({
        "manifest_version": 1,
        "strategy_version": STRATEGY_VERSION,
        "export_id": staging.export_id,
        "review_id": plan.review_id,
        "review_revision": plan.review_revision,
        "rule_version_id": plan.rule_version_id,
        "plan_version": plan.plan.version,
        "plan_sha256": plan.plan_sha256,
        "settings": { "aspect": timeline.aspect.as_str(), "subtitles": "srt" },
        "duration_ms": timeline.duration_ms,
        "segments": segments,
        "tools": tools,
        "outputs": items,
    })
}

pub fn write_manifest(path: &Path, manifest: &Value, work: &Work<'_>) -> TaskResult<()> {
    let mut bytes = serde_json::to_vec_pretty(manifest).map_err(|_| {
        error(
            ErrorCode::VerificationFailed,
            "could not build export manifest",
        )
    })?;
    bytes.push(b'\n');
    work.write_host_file(path, &bytes)?;
    let read = fs::read(path).map_err(storage)?;
    let parsed: Value = serde_json::from_slice(&read).map_err(|_| {
        error(
            ErrorCode::VerificationFailed,
            "could not read export manifest",
        )
    })?;
    if parsed != *manifest {
        return Err(error(
            ErrorCode::VerificationFailed,
            "export manifest verification failed",
        ));
    }
    Ok(())
}

pub fn manifest_verification() -> Value {
    json!({ "manifest_version": 1, "checked_references": [VIDEO, SRT] })
}
