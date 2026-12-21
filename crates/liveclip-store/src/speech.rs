use crate::{
    db::*,
    events::append_event,
    publication::require_offset_origin,
    queue::{checkpoint_task, finish_task, missing, validate_fence},
    *,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechWindowSpec {
    pub number: u64,
    pub decode_start_ms: u64,
    pub decode_end_ms: u64,
    pub core_start_ms: u64,
    pub core_end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechTrackInput {
    pub media_id: String,
    pub media_sha256: String,
    pub cache_key: String,
    pub parameters: Value,
    pub windows: Vec<SpeechWindowSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechTrackWork {
    pub transcript_id: String,
    pub managed_relative_path: Option<String>,
    pub readonly_ref: Option<String>,
    pub state: String,
    pub completed_windows: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechWindowResult {
    pub segments: Vec<Value>,
    pub engine_result: Value,
}

impl LiveclipStore {
    /// Read only evidence ranges for the active transcript. A real hole in
    /// the audio is handled separately from possible omissions in the text.
    pub fn speech_review_summary(&self, transcript: &str) -> TaskResult<(u64, Vec<(u64, u64)>)> {
        self.read(|db| {
            let mut stmt = db.prepare(
                "SELECT json_extract(result_json,'$.engine_result.coverage_review'),
                    json_extract(result_json,'$.engine_result.repeat_review')
                  FROM live_asr_window WHERE transcript_id=?1 ORDER BY window_no",
            )?;
            let rows = stmt.query_map([transcript], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            })?;
            let mut filled = 0;
            let mut check = Vec::new();
            for row in rows {
                let (coverage, repeat) = row?;
                for (payload, is_repeat) in [(coverage, false), (repeat, true)] {
                    let Some(raw) = payload else { continue };
                    for e in serde_json::from_str::<Vec<Value>>(&raw)? {
                        let Some((a, z)) = e["start_ms"]
                            .as_u64()
                            .zip(e["end_ms"].as_u64())
                            .filter(|(a, z)| a < z)
                        else {
                            continue;
                        };
                        let uncertain = e["uncertain"].as_u64().unwrap_or_default() > 0;
                        if e["kind"] == "missing" && e["accepted"] == true {
                            filled += 1
                        }
                        if (uncertain && (is_repeat || e["kind"] == "missing"))
                            || (e["kind"] == "compressed" && e["accepted"] == false)
                        {
                            check.push((a, z))
                        }
                    }
                }
            }
            check.sort_unstable();
            check.dedup();
            Ok((filled, check))
        })
    }

    /// ASR tracks have revision zero. Pick the last completed machine run rather
    /// than sorting random track identifiers. Edited and imported tracks remain
    /// the caller's first choice.
    pub fn latest_asr_version(&self, media: &str) -> TaskResult<Option<(String, u64)>> {
        self.read(|db| Ok(db.query_row(
            "SELECT transcript_id,coalesce(json_extract(input_json,'$.parameters.decode_spec_version'),0)
             FROM live_transcript WHERE media_id=?1 AND source='asr' AND state='complete'
             ORDER BY completed_order DESC,transcript_id DESC LIMIT 1",
            [media],|r|Ok((r.get(0)?,r.get(1)?))).optional()?))
    }

    /// Read a compatible checkpoint without altering or promoting an earlier
    /// transcript. The host must also compare the decoded audio fingerprint.
    pub fn compatible_speech_window(
        &self,
        expected: &SpeechTrackInput,
        number: u64,
    ) -> TaskResult<Option<SpeechWindowResult>> {
        require_hash(&expected.cache_key)?;
        require_hash(&expected.media_sha256)?;
        let Some(spec) = expected
            .windows
            .get(number as usize)
            .filter(|q| q.number == number)
        else {
            return Ok(None);
        };
        self.read(|db| {
            let pair = db
                .query_row(
                    "SELECT t.input_json,w.result_json FROM live_transcript t
                 JOIN live_asr_window w ON w.transcript_id=t.transcript_id
                 JOIN live_media m ON m.media_id=t.media_id
                 WHERE t.cache_key=?1 AND t.media_id=?2 AND t.source='asr'
                   AND t.media_offset_ms=0 AND t.state IN ('pending','complete')
                   AND m.content_sha256=?3 AND m.seal_state='sealed'
                   AND w.window_no=?4 AND w.decode_start_ms=?5 AND w.decode_end_ms=?6
                   AND w.core_start_ms=?7 AND w.core_end_ms=?8",
                    params![
                        &expected.cache_key,
                        &expected.media_id,
                        &expected.media_sha256,
                        number,
                        spec.decode_start_ms,
                        spec.decode_end_ms,
                        spec.core_start_ms,
                        spec.core_end_ms
                    ],
                    |r| {
                        Ok((
                            from_json::<SpeechTrackInput>(r, 0)?,
                            from_json::<SpeechWindowResult>(r, 1)?,
                        ))
                    },
                )
                .optional()?;
            Ok(pair.and_then(|(track, result)| (&track == expected).then_some(result)))
        })
    }

    /// Return only run metadata. Avoid loading all transcript text for UI progress.
    pub fn speech_window_status(&self, transcript: &str) -> TaskResult<(String, Vec<(u64, u64)>)> {
        self.read(|db| {
            let mut stmt = db.prepare("SELECT json_extract(result_json,'$.engine_result.backend'),json_extract(result_json,'$.engine_result.audio_gaps') FROM live_asr_window WHERE transcript_id=?1 ORDER BY window_no")?;
            let rows = stmt.query_map([transcript],|r|Ok((r.get::<_,Option<String>>(0)?, r.get::<_,Option<String>>(1)?)))?;
            let mut cuda = false;
            let mut cpu = false;
            let mut gaps=Vec::new();
            for row in rows {
                let (kind,holes)=row?;
                match kind.as_deref() { Some("Cuda")=>cuda=true, Some("Cpu")=>cpu=true,_=>() }
                if let Some(raw)=holes {
                    for gap in serde_json::from_str::<Vec<Value>>(&raw)? {
                        if let Some((a,b)) = gap["start_ms"].as_u64().zip(gap["end_ms"].as_u64()).filter(|(a,b)|a<b) {
                            gaps.push((a,b));
                        }
                    }
                }
            }
            gaps.sort_unstable();
            gaps.dedup();
            let kind=match (cuda,cpu) { (true,true)=>"mixed", (true,false)=>"cuda",(false,true)=>"cpu",_=>"" };
            Ok((kind.to_owned(),gaps))
        })
    }

    pub fn open_speech_track(
        &self,
        identity: &TaskFence,
        input: &SpeechTrackInput,
        now: i64,
    ) -> TaskResult<SpeechTrackWork> {
        self.open_speech_track_with_offset(identity, input, None, now)
            .map(|(track, _)| track)
    }

    /// Returns the pending no-audio window, if any, along with the cached work.
    pub fn open_speech_track_with_offset(
        &self,
        identity: &TaskFence,
        input: &SpeechTrackInput,
        media_offset_ms: Option<i64>,
        now: i64,
    ) -> TaskResult<(SpeechTrackWork, Option<u64>)> {
        require_hash(&input.cache_key)?;
        require_hash(&input.media_sha256)?;
        self.write(|tx|{
            validate_fence(tx,identity,now)?;
            require_transcription_job(tx,&identity.task_id)?;
            let (duration,path,readonly_ref):(u64,Option<String>,Option<String>)=tx.query_row(
                "SELECT duration_ms,managed_relative_path,external_readonly_ref FROM live_media
                 WHERE media_id=?1 AND content_sha256=?2 AND seal_state='sealed'",
                (&input.media_id,&input.media_sha256),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            ).optional()?.ok_or_else(||missing("verified speech media"))?;
            validate_windows(&input.windows,duration)?;
            require_offset_origin(tx, &input.media_id, media_offset_ms)?;
            let prior=tx.query_row("SELECT transcript_id,input_json,media_offset_ms FROM live_transcript WHERE cache_key=?1",
                [&input.cache_key],|r|Ok((r.get::<_,String>(0)?,from_json::<SpeechTrackInput>(r,1)?,r.get::<_,Option<i64>>(2)?))).optional()?;
            let id=if let Some((id,prior,prior_offset))=prior{
                if canonical_hash(&prior)?!=canonical_hash(input)? || prior_offset!=media_offset_ms {
                    return Err(failure(ErrorCode::RequestConflict,"speech cache key parameters differ"));
                }
                id
            }else{
                let id=random_id(tx)?;
                tx.execute("INSERT INTO live_transcript(transcript_id,media_id,kind,cache_key,revision,source,state,input_json,media_offset_ms)
                    VALUES(?1,?2,'raw',?3,0,'asr','pending',?4,?5)",
                    params![id,input.media_id,input.cache_key,json(input)?,media_offset_ms])?;
                append_event(tx,&identity.task_id,"speech_track",&json!({"transcript_id":id}),now)?;
                id
            };
            let (state,no_audio)=tx.query_row("SELECT state,no_audio_window FROM live_transcript WHERE transcript_id=?1",
                [&id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let mut stmt=tx.prepare("SELECT window_no FROM live_asr_window WHERE transcript_id=?1 ORDER BY window_no")?;
            let completed_windows=stmt.query_map([&id],|r|r.get(0))?.collect::<Result<Vec<_>,_>>()?;
            Ok((SpeechTrackWork{transcript_id:id,managed_relative_path:path,readonly_ref,state,completed_windows}, no_audio))
        })
    }

    pub fn commit_speech_window(
        &self,
        identity: &TaskFence,
        transcript_id: &str,
        window: &SpeechWindowSpec,
        result: &SpeechWindowResult,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx|{
            validate_fence(tx,identity,now)?;
            require_transcription_job(tx,&identity.task_id)?;
            let (state,input)=speech_state(tx,transcript_id)?;
            if !input.windows.contains(window){return Err(invalid("unknown ASR window"));}
            let prior=tx.query_row("SELECT result_json FROM live_asr_window WHERE transcript_id=?1 AND window_no=?2",
                params![transcript_id,window.number],|r|from_json::<SpeechWindowResult>(r,0)).optional()?;
            if let Some(prior)=prior{
                if canonical_hash(&prior)?!=canonical_hash(result)?{
                    return Err(failure(ErrorCode::RequestConflict,"ASR window was already committed"));
                }
                return Ok(());
            }
            if state!="pending"{return Err(invalid("raw transcript is finalized"));}
            tx.execute("INSERT INTO live_asr_window(transcript_id,window_no,decode_start_ms,decode_end_ms,
                core_start_ms,core_end_ms,result_json) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![transcript_id,window.number,window.decode_start_ms,window.decode_end_ms,
                    window.core_start_ms,window.core_end_ms,json(result)?])?;
            append_event(tx,&identity.task_id,"speech_window",&json!({"transcript_id":transcript_id,"window":window.number}),now)
        })
    }

    pub fn finish_speech_track(
        &self,
        identity: &TaskFence,
        transcript_id: &str,
        no_audio: bool,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            require_transcription_job(tx, &identity.task_id)?;
            finish_track(tx, identity, transcript_id, no_audio, now)
        })
    }

    /// Persists a no-audio result without finalizing the track before its terminal checkpoint.
    pub fn commit_speech_no_audio(
        &self,
        identity: &TaskFence,
        transcript_id: &str,
        window: u64,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            require_transcription_job(tx, &identity.task_id)?;
            let (state, input) = speech_state(tx, transcript_id)?;
            if state != "pending"
                || window != 0
                || input.windows.is_empty()
                || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_asr_window WHERE transcript_id=?1)",
                    [transcript_id],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(failure(
                    ErrorCode::VerificationFailed,
                    "inconsistent no-audio result",
                ));
            }
            tx.execute(
                "UPDATE live_transcript SET no_audio_window=?2 WHERE transcript_id=?1",
                params![transcript_id, window],
            )?;
            append_event(
                tx,
                &identity.task_id,
                "speech_window",
                &json!({"transcript_id":transcript_id,"window":window,"no_audio":true}),
                now,
            )
        })
    }

    /// The final checkpoint and completion share one transaction and one fence check boundary.
    pub fn finish_speech_run(
        &self,
        identity: &TaskFence,
        transcript_id: &str,
        checkpoint: &Checkpoint,
        draining: bool,
        now: i64,
    ) -> TaskResult<(CheckpointDecision, bool)> {
        self.write(|tx| {
            require_transcription_job(tx, &identity.task_id)?;
            let decision = checkpoint_task(tx, identity, checkpoint, draining, now)?;
            let (state, no_audio): (String, Option<u64>) = tx.query_row(
                "SELECT state,no_audio_window FROM live_transcript WHERE transcript_id=?1",
                [transcript_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let skipped = state == "skipped" || no_audio.is_some();
            let completion = match decision {
                CheckpointDecision::Continue => {
                    finish_track(tx, identity, transcript_id, skipped, now)?;
                    WorkCompletion::Succeeded
                }
                CheckpointDecision::Cancel => WorkCompletion::Cancelled,
                CheckpointDecision::Yield => WorkCompletion::Yielded,
                CheckpointDecision::Drain => WorkCompletion::Paused,
            };
            finish_task(tx, identity, completion, None, now)?;
            Ok((decision, skipped))
        })
    }
}

fn finish_track(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    transcript_id: &str,
    no_audio: bool,
    now: i64,
) -> TaskResult<()> {
    let (state, input) = speech_state(tx, transcript_id)?;
    if state != "pending" {
        return Ok(());
    }
    let mut stmt = tx.prepare(
        "SELECT result_json FROM live_asr_window WHERE transcript_id=?1 ORDER BY window_no",
    )?;
    let pieces = stmt
        .query_map([transcript_id], |r| from_json::<SpeechWindowResult>(r, 0))?
        .collect::<Result<Vec<_>, _>>()?;
    if (no_audio && !pieces.is_empty()) || (!no_audio && pieces.len() != input.windows.len()) {
        return Err(failure(
            ErrorCode::VerificationFailed,
            "incomplete or inconsistent ASR results",
        ));
    }
    let segments = pieces
        .into_iter()
        .flat_map(|piece| piece.segments)
        .collect::<Vec<_>>();
    let state = if no_audio { "skipped" } else { "complete" };
    tx.execute(
        "UPDATE live_transcript SET state=?2,segments_json=?3,
                 completed_order=(SELECT high_watermark+1 FROM live_event_clock WHERE singleton=1)
                 WHERE transcript_id=?1",
        params![transcript_id, state, json(&segments)?],
    )?;
    append_event(
        tx,
        &identity.task_id,
        "speech_finished",
        &json!({"transcript_id":transcript_id,"state":state}),
        now,
    )
}

fn require_transcription_job(db: &Connection, task_id: &str) -> TaskResult<()> {
    if crate::queue::task(db, task_id)?.kind != TaskKind::Transcribe {
        return Err(invalid("expected a transcribe task"));
    }
    Ok(())
}

fn speech_state(db: &Connection, id: &str) -> TaskResult<(String, SpeechTrackInput)> {
    db.query_row("SELECT state,input_json FROM live_transcript WHERE transcript_id=?1 AND kind='raw' AND source='asr'",
        [id],|r|Ok((r.get(0)?,from_json(r,1)?))).optional()?.ok_or_else(||missing("raw ASR transcript"))
}

fn validate_windows(windows: &[SpeechWindowSpec], duration: u64) -> TaskResult<()> {
    if windows.is_empty() {
        return Err(invalid("at least one ASR window is required"));
    }
    let mut covered = 0;
    for (number, window) in windows.iter().enumerate() {
        if window.number != number as u64
            || window.core_start_ms != covered
            || window.core_end_ms <= window.core_start_ms
            || window.decode_start_ms > window.core_start_ms
            || window.decode_end_ms < window.core_end_ms
            || window.decode_end_ms > duration
        {
            return Err(invalid(
                "ASR windows must cover the sealed media without overlapping cores",
            ));
        }
        covered = window.core_end_ms;
    }
    if covered != duration {
        return Err(invalid("ASR windows do not cover the media"));
    }
    Ok(())
}
