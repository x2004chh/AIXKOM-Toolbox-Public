use crate::{
    files::{WorkerControl, checked_path, fingerprint_with_progress},
    runtime::fault,
    *,
};
use serde_json::json;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechRunOutcome {
    Complete {
        transcript_id: String,
        skipped: bool,
    },
    Suspended {
        transcript_id: String,
        decision: CheckpointDecision,
    },
}

impl LiveclipService {
    pub fn run_transcription(
        &self,
        identity: &TaskFence,
        input: &AsrInput,
        windows: &[AsrWindow],
        adapter: &dyn SpeechPort,
        lease_for: Duration,
    ) -> TaskResult<SpeechRunOutcome> {
        self.run_transcription_with_offset(identity, input, windows, adapter, lease_for, None)
    }

    /// An explicit offset declares transcript local zero relative to sealed media local zero.
    pub fn run_transcription_with_offset(
        &self,
        identity: &TaskFence,
        input: &AsrInput,
        windows: &[AsrWindow],
        adapter: &dyn SpeechPort,
        lease_for: Duration,
        media_offset_ms: Option<i64>,
    ) -> TaskResult<SpeechRunOutcome> {
        let specs = windows
            .iter()
            .map(|window| SpeechWindowSpec {
                number: window.number,
                decode_start_ms: window.decode.start_ms,
                decode_end_ms: window.decode.end_ms,
                core_start_ms: window.core.start_ms,
                core_end_ms: window.core.end_ms,
            })
            .collect();
        let (track, no_audio) = self.store.open_speech_track_with_offset(
            identity,
            &SpeechTrackInput {
                media_id: input.media.media_id.clone(),
                media_sha256: input.media.sha256.clone(),
                cache_key: input.cache_key.clone(),
                parameters: serde_json::to_value(input)?,
                windows: specs,
            },
            media_offset_ms,
            self.clock.now_ms(),
        )?;
        self.wake.wake();
        if track.state != "pending"
            || no_audio.is_some()
            || track.completed_windows.len() == windows.len()
        {
            return self.finish_transcription_run(identity, track.transcript_id, windows.len());
        }
        let path = if let Some(relative) = &track.managed_relative_path {
            checked_path(self.store.managed_parent(relative), relative)?
        } else {
            let reference = track.readonly_ref.as_deref().ok_or_else(|| {
                fault(
                    ErrorCode::VerificationFailed,
                    "missing speech media reference",
                )
            })?;
            self.media_references()?.resolve_readonly(reference)?
        };
        let control = WorkerControl {
            service: self,
            identity,
            lease_for,
        };
        // A multi-GB fingerprint on a slow disk can outlast the worker's lease.
        let mut pulse = std::time::Instant::now();
        let interval = Duration::from_secs(2).min(lease_for / 2);
        if fingerprint_with_progress(&path, || {
            if pulse.elapsed() >= interval {
                control.heartbeat()?;
                pulse = std::time::Instant::now();
            }
            Ok(())
        })? != Some(FileFingerprint {
            sha256: input.media.sha256.clone(),
            file_bytes: input.media.file_bytes,
        }) {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "speech media fingerprint does not match",
            ));
        }
        let mut completed = track.completed_windows.len();
        for window in windows {
            if track
                .completed_windows
                .binary_search(&window.number)
                .is_ok()
            {
                continue;
            }
            control.heartbeat()?;
            let decision = control.checkpoint(&Checkpoint {
                version: 1,
                position: json!({
                    "transcript_id":track.transcript_id, "next_window":window.number,
                    "completed_windows":completed, "total_windows":windows.len(),
                }),
            })?;
            if decision != CheckpointDecision::Continue {
                let finish = if decision == CheckpointDecision::Cancel {
                    TaskFinish::Cancelled
                } else {
                    TaskFinish::Yielded
                };
                self.finish(identity, &finish)?;
                return Ok(SpeechRunOutcome::Suspended {
                    transcript_id: track.transcript_id,
                    decision,
                });
            }
            let output = adapter.transcribe_window(input, &path, window, &control)?;
            match output {
                WindowOutput::NoAudio => {
                    self.store.commit_speech_no_audio(
                        identity,
                        &track.transcript_id,
                        window.number,
                        self.clock.now_ms(),
                    )?;
                    break;
                }
                WindowOutput::Segments {
                    segments,
                    engine_result,
                } => {
                    let verified = core_cues(window, segments)?;
                    let spec = SpeechWindowSpec {
                        number: window.number,
                        decode_start_ms: window.decode.start_ms,
                        decode_end_ms: window.decode.end_ms,
                        core_start_ms: window.core.start_ms,
                        core_end_ms: window.core.end_ms,
                    };
                    self.store.commit_speech_window(
                        identity,
                        &track.transcript_id,
                        &spec,
                        &SpeechWindowResult {
                            segments: verified,
                            engine_result,
                        },
                        self.clock.now_ms(),
                    )?;
                    completed += 1;
                    self.wake.wake();
                }
            }
        }
        self.finish_transcription_run(identity, track.transcript_id, windows.len())
    }

    fn finish_transcription_run(
        &self,
        identity: &TaskFence,
        transcript_id: String,
        window_count: usize,
    ) -> TaskResult<SpeechRunOutcome> {
        let gate = self.lifecycle()?;
        let (decision, skipped) = self.store.finish_speech_run(
            identity,
            &transcript_id,
            &Checkpoint {
                version: 1,
                position: json!({
                    "transcript_id":transcript_id, "next_window":window_count,
                    "completed_windows":window_count, "total_windows":window_count,
                }),
            },
            *gate,
            self.clock.now_ms(),
        )?;
        drop(gate);
        self.wake.wake();
        Ok(match decision {
            CheckpointDecision::Continue => SpeechRunOutcome::Complete {
                transcript_id,
                skipped,
            },
            _ => SpeechRunOutcome::Suspended {
                transcript_id,
                decision,
            },
        })
    }

    pub fn run_rules(
        &self,
        identity: &TaskFence,
        input: &RulesInput,
        adapter: &dyn RulesPort,
    ) -> TaskResult<Vec<RuleCandidate>> {
        self.store.validate_worker(identity, self.clock.now_ms())?;
        if self.store.task(&identity.task_id)?.kind != TaskKind::Rules {
            return Err(fault(ErrorCode::InvalidInput, "expected a rules task"));
        }
        let candidates = adapter.evaluate(input)?;
        let decision = self.checkpoint(
            identity,
            &Checkpoint {
                version: 1,
                position: serde_json::to_value(&candidates)?,
            },
        )?;
        let finish = match decision {
            CheckpointDecision::Continue => TaskFinish::Succeeded,
            CheckpointDecision::Cancel => TaskFinish::Cancelled,
            CheckpointDecision::Yield | CheckpointDecision::Drain => TaskFinish::Yielded,
        };
        self.finish(identity, &finish)?;
        if decision != CheckpointDecision::Continue {
            return Err(fault(
                ErrorCode::Cancelled,
                "rules result was not submitted",
            ));
        }
        Ok(candidates)
    }
}

fn core_cues(
    window: &AsrWindow,
    segments: Vec<TranscriptSegment>,
) -> TaskResult<Vec<serde_json::Value>> {
    let mut cues = Vec::new();
    let mut identifiers = std::collections::BTreeSet::new();
    for mut segment in segments {
        if segment.segment_id.trim().is_empty()
            || !identifiers.insert(segment.segment_id.clone())
            || segment.time.start_ms < window.decode.start_ms
            || segment.time.end_ms > window.decode.end_ms
            || segment.time.start_ms >= segment.time.end_ms
        {
            return Err(fault(ErrorCode::VerificationFailed, "invalid ASR cue"));
        }
        let midpoint = segment.time.start_ms + (segment.time.end_ms - segment.time.start_ms) / 2;
        if midpoint >= window.core.start_ms && midpoint < window.core.end_ms {
            segment.segment_id = format!("{}:{}", window.number, segment.segment_id);
            cues.push(segment);
        }
    }
    cues.sort_by_key(|cue| (cue.time.start_ms, cue.time.end_ms));
    cues.into_iter()
        .map(|cue| Ok(serde_json::to_value(cue)?))
        .collect()
}
