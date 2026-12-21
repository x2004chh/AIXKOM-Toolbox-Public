#![forbid(unsafe_code)]

mod hls;
mod recovery;
mod staging;
mod verify;
mod writer;

pub use writer::{CaptureWriterSession, ManagedCaptureWriter};

pub use hls::{HlsReader, ReaderPlaylist};
pub use live_recorder::Disk;
pub use media_process::Tools;
pub use recovery::{
    CaptureRecovery, CaptureStagingGuard, recover_recording_jobs,
    recover_recording_jobs_batch_with_held_evidence, recover_recording_jobs_batch_with_origins,
    recover_recording_jobs_with_origins,
};

use hls::{Hls, ReadPath};
use liveclip_service::{
    BroadcastClaim, BroadcastIdentity, BroadcastQueue, CaptureExit, CaptureGapView, CapturePort,
    CaptureRequest, CaptureSink, CaptureTermination, Clock, ClosedSegment, ErrorCode,
    GapObservation, GapTimeBasis, LiveclipManagement, LiveclipService, ResolvedSource,
    SourceObservation, SourcePort, SourceQuery, StopMode, StructuredCapturePort, SubmissionReceipt,
    TaskError, TaskKind, TaskResult, TaskSubmission,
};
use sha2::{Digest, Sha256};
use staging::{Active, Piece, Staging};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Bind the observation and queue claim to the same room selected by the host.
pub fn observe_and_claim(
    source: &dyn SourcePort,
    queue: &dyn BroadcastQueue,
    query: &SourceQuery,
    room_id: &str,
    recording_task: TaskSubmission,
) -> TaskResult<Option<(SubmissionReceipt, ResolvedSource)>> {
    if recording_task.kind != TaskKind::Recording {
        return Err(error(
            ErrorCode::InvalidInput,
            "capture requires a recording task",
        ));
    }
    let SourceObservation::Live(resolved) = source.observe(query)? else {
        return Ok(None);
    };
    let id = broadcast_id(&resolved)?;
    let receipt = queue.claim_broadcast(&BroadcastClaim {
        room_id: room_id.to_owned(),
        identity: BroadcastIdentity::ProviderStable(id.to_owned()),
        recording_task,
    })?;
    Ok(Some((receipt, resolved)))
}

/// Read the prior publication result for L3-owned media IDs before replaying staged files.
pub trait CaptureHistory: Send + Sync {
    fn media_states(&self, recording_id: &str) -> TaskResult<BTreeMap<String, bool>>;

    fn open_gaps(&self, _recording_id: &str) -> TaskResult<Vec<CaptureGapView>> {
        Ok(Vec::new())
    }
}

impl CaptureHistory for LiveclipService {
    fn open_gaps(&self, recording_id: &str) -> TaskResult<Vec<CaptureGapView>> {
        Ok(self
            .recording_gaps(recording_id)?
            .into_iter()
            .filter(|gap| gap.end_ms.is_none() && gap.reason != "disk_low")
            .collect())
    }

    fn media_states(&self, recording_id: &str) -> TaskResult<BTreeMap<String, bool>> {
        let prefix = media_prefix(recording_id);
        let mut after = prefix.clone();
        let mut states = BTreeMap::new();
        loop {
            let page = self.media(256, Some(&after))?;
            if page.is_empty() {
                return Ok(states);
            }
            for media in page {
                if !media.media_id.starts_with(&prefix) {
                    return Ok(states);
                }
                after = media.media_id;
                if media.recording_id.as_deref() == Some(recording_id) {
                    states.insert(after.clone(), media.sealed);
                }
            }
        }
    }
}

/// Wait implementation paired with the injected clock for deterministic reconnect tests.
pub trait Wait: Send + Sync {
    fn sleep(&self, duration: Duration);
}

pub struct ThreadWait;

impl Wait for ThreadWait {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[derive(Clone)]
pub struct Limits {
    pub reserve_bytes: u64,
    pub rotation_bytes: u64,
    pub rotation_duration: Duration,
    pub playlist_interval: Duration,
    pub stall_after: Duration,
    pub max_reconnects: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            reserve_bytes: 512 * 1024 * 1024,
            rotation_bytes: 256 * 1024 * 1024,
            rotation_duration: Duration::from_secs(300),
            playlist_interval: Duration::from_secs(1),
            stall_after: Duration::from_secs(30),
            max_reconnects: 8,
        }
    }
}

/// One capture adapter for a claimed broadcast. The source query remains in memory.
pub struct Capture {
    pub storage_root: PathBuf,
    pub tools: Tools,
    pub source: Arc<dyn SourcePort>,
    pub query: SourceQuery,
    pub broadcast: BroadcastIdentity,
    pub history: Arc<dyn CaptureHistory>,
    pub disk: Arc<dyn Disk + Send + Sync>,
    pub clock: Arc<dyn Clock>,
    pub wait: Arc<dyn Wait>,
    pub limits: Limits,
}

/// Capture configured with the host's authorized reader.
pub struct CaptureWithReader {
    capture: Capture,
    reader: Arc<dyn HlsReader>,
}

impl CapturePort for Capture {
    fn run(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureExit> {
        legacy_exit(self.capture(request, source, sink, None))
    }
}

impl StructuredCapturePort for Capture {
    fn run_structured(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureTermination> {
        structured_exit(self.capture(request, source, sink, None))
    }
}

impl CapturePort for CaptureWithReader {
    fn run(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureExit> {
        legacy_exit(
            self.capture
                .capture(request, source, sink, Some(self.reader.as_ref())),
        )
    }
}

impl StructuredCapturePort for CaptureWithReader {
    fn run_structured(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureTermination> {
        structured_exit(
            self.capture
                .capture(request, source, sink, Some(self.reader.as_ref())),
        )
    }
}

impl CaptureWithReader {
    pub fn run_structured_with_writer(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
        writer: &mut dyn CaptureWriterSession,
    ) -> TaskResult<CaptureTermination> {
        structured_exit(self.capture.capture_with(
            request,
            source,
            sink,
            Some(self.reader.as_ref()),
            Some(writer),
            false,
        ))
    }

    pub fn run_confirmed_session_with_writer(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
        writer: &mut dyn CaptureWriterSession,
    ) -> TaskResult<CaptureTermination> {
        structured_exit(self.capture.capture_with(
            request,
            source,
            sink,
            Some(self.reader.as_ref()),
            Some(writer),
            true,
        ))
    }
}

fn legacy_exit(outcome: TaskResult<CaptureTermination>) -> TaskResult<CaptureExit> {
    match outcome? {
        CaptureTermination::SourceEnded => Ok(CaptureExit::NaturalEnd),
        CaptureTermination::Exited(exit) => Ok(exit),
        CaptureTermination::DiskLow | CaptureTermination::Interrupted { .. } => {
            Ok(CaptureExit::Interrupted)
        }
        CaptureTermination::DbNoSpace => {
            Err(error(ErrorCode::DbNoSpace, "capture database has no space"))
        }
    }
}

fn structured_exit(outcome: TaskResult<CaptureTermination>) -> TaskResult<CaptureTermination> {
    match outcome {
        Err(problem) => match problem.code {
            ErrorCode::DiskFull | ErrorCode::DiskLow => Ok(CaptureTermination::DiskLow),
            ErrorCode::DbNoSpace => Ok(CaptureTermination::DbNoSpace),
            ErrorCode::Interrupted
            | ErrorCode::SourceUnavailable
            | ErrorCode::SourceRateLimited
            | ErrorCode::SourceAuthorizationRequired => Ok(CaptureTermination::Interrupted {
                retry_at_ms: problem.retry_at_ms,
            }),
            _ => Err(problem),
        },
        outcome => outcome,
    }
}

impl Capture {
    pub fn with_reader(self, reader: Arc<dyn HlsReader>) -> CaptureWithReader {
        CaptureWithReader {
            capture: self,
            reader,
        }
    }

    pub fn run_structured_with_writer(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
        writer: &mut dyn CaptureWriterSession,
    ) -> TaskResult<CaptureTermination> {
        structured_exit(self.capture_with(request, source, sink, None, Some(writer), false))
    }

    fn capture(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
        reader: Option<&dyn HlsReader>,
    ) -> TaskResult<CaptureTermination> {
        self.capture_with(request, source, sink, reader, None, false)
    }

    fn capture_with(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
        reader: Option<&dyn HlsReader>,
        mut writer: Option<&mut dyn CaptureWriterSession>,
        confirmed: bool,
    ) -> TaskResult<CaptureTermination> {
        if self.limits.rotation_bytes == 0
            || self.limits.rotation_duration.as_millis() == 0
            || self.limits.playlist_interval.as_millis() == 0
            || self.limits.stall_after < self.limits.playlist_interval
        {
            return Err(error(ErrorCode::InvalidInput, "invalid capture limits"));
        }
        self.check_source(&source, reader.filter(|_| confirmed))?;
        let hls = match reader {
            Some(reader) => ReadPath::Authorized(reader),
            None => ReadPath::Loopback(Hls::new(&self.query.source_ref, broadcast_id(&source)?)?),
        };
        if let Some(writer) = writer.as_deref_mut() {
            sink.validate_capture_writer(writer.guard()?)?;
            writer.begin()?;
        }
        let stage = Staging::lock(&self.storage_root, request)?;
        let mut run = Run {
            capture: self,
            request,
            sink,
            stage: &stage,
            writer,
            active: None,
            next_media: request.next_segment,
            next_sequence: None,
            last_write: time_ms(self.clock.as_ref()),
            gaps: Vec::new(),
            confirmed,
        };
        let outcome = Self::drive_capture(&mut run, hls, source, reader);
        let closed = run.active.is_none();
        if let Some(writer) = run.writer.take()
            && closed
        {
            writer.complete()?;
        }
        outcome
    }

    fn drive_capture(
        run: &mut Run<'_, '_>,
        hls: ReadPath<'_>,
        mut source: ResolvedSource,
        reader: Option<&dyn HlsReader>,
    ) -> TaskResult<CaptureTermination> {
        if let Some(exit) = run.control()? {
            return Ok(exit);
        }
        if let Err(problem) = run.restore() {
            if matches!(problem.code, ErrorCode::DiskFull | ErrorCode::DiskLow) {
                return run.stop_disk_low();
            }
            return Err(problem);
        }
        let mut reconnects = 0;
        loop {
            let prior_sequence = run.next_sequence;
            let activity = run.record(&hls, &source);
            if run.next_sequence != prior_sequence {
                reconnects = 0;
            }
            match activity {
                Ok(exit) => return Ok(exit),
                Err(problem)
                    if (problem.retryable
                        && matches!(
                            problem.code,
                            ErrorCode::SourceUnavailable | ErrorCode::SourceRateLimited
                        ))
                        || (reader.is_some()
                            && problem.code == ErrorCode::SourceAuthorizationRequired) =>
                {
                    let gap = run.begin_gap("source_interrupted", false);
                    let closed = run.close();
                    gap?;
                    closed?;
                    source = match run.reconnect(reader, &mut reconnects, problem)? {
                        Reconnect::Source(source) => source,
                        Reconnect::End(exit) => return Ok(exit),
                    };
                }
                Err(problem)
                    if run.confirmed && problem.code == ErrorCode::InsufficientEvidence =>
                {
                    run.begin_gap("source_interrupted", false)?;
                    run.close()?;
                    run.finish_gaps(None)?;
                    return Ok(CaptureTermination::Interrupted { retry_at_ms: None });
                }
                Err(problem) => {
                    let closed = run.close();
                    let gaps = run.finish_gaps(None);
                    if problem.code != ErrorCode::DbNoSpace {
                        closed?;
                        gaps?;
                    }
                    return Err(problem);
                }
            }
        }
    }

    fn check_source(
        &self,
        source: &ResolvedSource,
        manual: Option<&dyn HlsReader>,
    ) -> TaskResult<()> {
        let valid = match manual {
            Some(reader) => matches!(&self.broadcast, BroadcastIdentity::ConfirmedSession(id)
                if !id.is_empty() && reader.confirmed_session_id() == Some(id.as_str()) && source.stable_broadcast_id.is_none()),
            None => {
                let stable = broadcast_id(source)?;
                matches!(&self.broadcast, BroadcastIdentity::ProviderStable(id) if id == stable)
            }
        };
        if !valid {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "capture broadcast identity changed",
            ));
        }
        Ok(())
    }
}

fn broadcast_id(source: &ResolvedSource) -> TaskResult<&str> {
    source
        .stable_broadcast_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            error(
                ErrorCode::InsufficientEvidence,
                "stable broadcast identity required",
            )
        })
}

struct Run<'a, 'w> {
    capture: &'a Capture,
    request: &'a CaptureRequest,
    sink: &'a dyn CaptureSink,
    stage: &'a Staging,
    writer: Option<&'w mut dyn CaptureWriterSession>,
    active: Option<Active>,
    next_media: u64,
    next_sequence: Option<u64>,
    confirmed: bool,
    last_write: u64,
    gaps: Vec<OpenGap>,
}

struct OpenGap {
    at: u64,
    reason: String,
    id: Option<String>,
}

enum Reconnect {
    Source(ResolvedSource),
    End(CaptureTermination),
}

impl Run<'_, '_> {
    fn now(&self) -> u64 {
        time_ms(self.capture.clock.as_ref())
    }

    fn restore(&mut self) -> TaskResult<()> {
        let known = self
            .capture
            .history
            .media_states(&self.request.recording_id)
            .map_err(db_error)?;
        if self.request.attempt > 1 {
            self.stage.recover_open(
                self.request.attempt,
                |piece| known.contains_key(&self.media_id(piece)),
                |bytes| {
                    self.sink.heartbeat().map_err(db_error)?;
                    if self.disk_low(bytes)? {
                        return Err(error(
                            ErrorCode::DiskFull,
                            "insufficient space to recover capture prefix",
                        ));
                    }
                    Ok(())
                },
            )?;
        }
        for (piece, staged) in self.stage.pieces()? {
            let registered = known.get(&self.media_id(piece));
            if staged && registered.is_none() {
                self.publish(piece, false)?;
            }
            if staged || registered == Some(&true) {
                self.next_sequence = self.next_sequence.max(piece.last.checked_add(1));
            }
        }
        if self.request.attempt > 1 {
            self.gaps = self
                .capture
                .history
                .open_gaps(&self.request.recording_id)
                .map_err(db_error)?
                .into_iter()
                .map(|gap| OpenGap {
                    at: gap.observed_at_ms,
                    reason: gap.reason,
                    id: Some(gap.gap_id),
                })
                .collect();
            self.begin_gap("previous_capture_interrupted", false)?;
        }
        Ok(())
    }

    fn record(
        &mut self,
        hls: &ReadPath<'_>,
        source: &ResolvedSource,
    ) -> TaskResult<CaptureTermination> {
        // A successful refresh grants another stall window, without closing the open gap.
        self.last_write = self.now();
        loop {
            if let Some(exit) = self.control()? {
                return Ok(exit);
            }
            let Some(playlist) = hls.playlist(source, self.capture.clock.as_ref())? else {
                return self.end_source();
            };
            for chunk in playlist.chunks {
                if self.next_sequence.is_some_and(|next| chunk.sequence < next) {
                    continue;
                }
                if let Some(exit) = self.control()? {
                    return Ok(exit);
                }
                if self.next_sequence.is_some_and(|next| chunk.sequence > next)
                    || chunk.discontinuity
                {
                    self.begin_gap("playlist_discontinuity", chunk.discontinuity)?;
                    self.close()?;
                }
                let bytes = hls.chunk(source, &chunk, self.capture.clock.as_ref())?;
                if let Some(exit) = self.control()? {
                    return Ok(exit);
                }
                if self.disk_low(bytes.len() as u64)? {
                    return self.stop_disk_low();
                }
                let limit_ms = self.capture.limits.rotation_duration.as_millis();
                if self.active.as_ref().is_some_and(|active| {
                    active.bytes + bytes.len() as u64 > self.capture.limits.rotation_bytes
                        || u128::from(active.duration_ms + chunk.duration_ms) > limit_ms
                }) {
                    self.close()?;
                    if let Some(exit) = self.control()? {
                        return Ok(exit);
                    }
                }
                let active = match &mut self.active {
                    Some(active) => active,
                    slot => slot.insert(Active::open(
                        self.stage,
                        self.request.attempt,
                        chunk.sequence,
                    )?),
                };
                if let Err(problem) = active.write(chunk.sequence, chunk.duration_ms, &bytes) {
                    // The failed append can include a torn tail. The journal still identifies the prior prefix.
                    self.active.take();
                    if problem.code == ErrorCode::DiskFull {
                        return self.stop_disk_low();
                    }
                    return Err(problem);
                }
                self.next_sequence = chunk.sequence.checked_add(1);
                self.last_write = self.now();
                self.sink.mark_write().map_err(db_error)?;
                self.finish_gaps(Some(self.last_write))?;
                let active = self.active.as_ref().expect("written capture group");
                if active.bytes >= self.capture.limits.rotation_bytes
                    || u128::from(active.duration_ms) >= limit_ms
                {
                    self.close()?;
                }
            }
            if playlist.ended {
                return self.end_source();
            }
            if u128::from(self.now().saturating_sub(self.last_write))
                >= self.capture.limits.stall_after.as_millis()
            {
                return Err(TaskError {
                    retryable: true,
                    ..error(ErrorCode::SourceUnavailable, "HLS stopped advancing")
                });
            }
            if let Some(exit) = self.wait_until(
                self.now()
                    .saturating_add(duration_ms(self.capture.limits.playlist_interval)),
            )? {
                return Ok(exit);
            }
        }
    }

    fn end_source(&mut self) -> TaskResult<CaptureTermination> {
        self.close()?;
        self.finish_gaps(None)?;
        Ok(CaptureTermination::SourceEnded)
    }

    fn reconnect(
        &mut self,
        reader: Option<&dyn HlsReader>,
        count: &mut u32,
        mut failure: TaskError,
    ) -> TaskResult<Reconnect> {
        loop {
            let now = self.now();
            let retry_at = failure
                .retry_at_ms
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(now)
                .min(now.saturating_add(300_000));
            let wait = (2000_u64 << (*count).min(5)).min(60_000);
            let deadline = now.saturating_add(wait).max(retry_at);
            if *count >= self.capture.limits.max_reconnects {
                self.finish_gaps(None)?;
                let retry_at_ms = matches!(
                    failure.code,
                    ErrorCode::SourceUnavailable | ErrorCode::SourceRateLimited
                )
                .then(|| i64::try_from(deadline).ok())
                .flatten();
                return Ok(Reconnect::End(CaptureTermination::Interrupted {
                    retry_at_ms: retry_at_ms.filter(|_| !self.confirmed),
                }));
            }
            if let Some(exit) = self.wait_until(deadline)? {
                return Ok(Reconnect::End(exit));
            }
            *count += 1;
            let refreshed = match reader {
                Some(reader) => reader
                    .refresh(&self.capture.query, &self.capture.broadcast)
                    .map_err(hls::reader_error),
                None => self
                    .capture
                    .source
                    .refresh(&self.capture.query, &self.capture.broadcast)
                    .map(Some),
            };
            match refreshed {
                Ok(None) => return self.end_source().map(Reconnect::End),
                Ok(Some(source)) => {
                    if let Err(problem) = self
                        .capture
                        .check_source(&source, reader.filter(|_| self.confirmed))
                    {
                        self.finish_gaps(None)?;
                        if self.confirmed {
                            return Ok(Reconnect::End(CaptureTermination::Interrupted {
                                retry_at_ms: None,
                            }));
                        }
                        return Err(problem);
                    }
                    return Ok(Reconnect::Source(source));
                }
                Err(problem) if problem.retryable => failure = problem,
                Err(_) if self.confirmed => {
                    self.finish_gaps(None)?;
                    return Ok(Reconnect::End(CaptureTermination::Interrupted {
                        retry_at_ms: None,
                    }));
                }
                Err(problem) => {
                    self.finish_gaps(None)?;
                    return Err(problem);
                }
            }
        }
    }

    fn wait_until(&mut self, deadline: u64) -> TaskResult<Option<CaptureTermination>> {
        loop {
            if let Some(exit) = self.control()? {
                return Ok(Some(exit));
            }
            let remaining = deadline.saturating_sub(self.now());
            if remaining == 0 {
                return Ok(None);
            }
            self.capture
                .wait
                .sleep(Duration::from_millis(remaining.min(250)));
        }
    }

    fn control(&mut self) -> TaskResult<Option<CaptureTermination>> {
        self.sink.heartbeat().map_err(db_error)?;
        if let Some(mode) = self.sink.stop_mode().map_err(db_error)? {
            self.close()?;
            self.finish_gaps(None)?;
            return Ok(Some(CaptureTermination::Exited(match mode {
                StopMode::Pause => CaptureExit::Paused,
                StopMode::SaveOnly | StopMode::SaveAndDispatch => CaptureExit::Stopped,
            })));
        }
        if self.disk_low(0)? {
            return self.stop_disk_low().map(Some);
        }
        Ok(None)
    }

    fn disk_low(&self, additional: u64) -> TaskResult<bool> {
        self.capture
            .disk
            .available(&self.stage.dir)
            .map(|free| free < self.capture.limits.reserve_bytes.saturating_add(additional))
            .map_err(storage)
    }

    fn stop_disk_low(&mut self) -> TaskResult<CaptureTermination> {
        let observed_at_ms = self.now();
        // Close and sync first. Failure to persist the diagnostic must not destroy staging.
        let closed = self.close();
        let prior_gap = self.finish_gaps(None);
        let diagnostic = self
            .observe_gap("disk_low", observed_at_ms, self.next_sequence, false)
            .and_then(|gap| self.complete_gap(&gap, None));
        closed?;
        prior_gap?;
        diagnostic?;
        Ok(CaptureTermination::DiskLow)
    }

    fn begin_gap(&mut self, reason: &str, discontinuity: bool) -> TaskResult<()> {
        if self.gaps.is_empty() {
            let gap = self.observe_gap(reason, self.now(), self.next_sequence, discontinuity)?;
            self.gaps.push(gap);
        }
        Ok(())
    }

    fn observe_gap(
        &self,
        reason: &str,
        at: u64,
        next_sequence: Option<u64>,
        discontinuity: bool,
    ) -> TaskResult<OpenGap> {
        let identity = &self.capture.query.room;
        let data = serde_json::to_vec(&(
            &self.request.recording_id,
            &identity.provider,
            &identity.room_key,
            &self.capture.broadcast,
            at,
            reason,
            next_sequence,
        ))
        .map_err(|_| error(ErrorCode::InvalidInput, "invalid capture gap key"))?;
        let key = format!("l3-{:x}", Sha256::digest(data));
        let observation = GapObservation {
            observed_at_ms: at,
            end_ms: None,
            time_basis: GapTimeBasis::UtcUnix,
            reason: reason.into(),
        };
        let boundary = liveclip_service::CaptureGapBoundary {
            first_segment_after: self
                .next_media
                .saturating_add(u64::from(self.active.is_some())),
            next_source_sequence: next_sequence,
            discontinuity,
        };
        let bound_key = format!(
            "{key}-{}-{}",
            self.request.attempt, boundary.first_segment_after
        );
        let bounded = self
            .sink
            .begin_gap_at_boundary(&bound_key, &observation, boundary);
        let id = match bounded.or_else(|failure| {
            if failure.code == ErrorCode::CapabilityUnavailable {
                self.sink.begin_gap(&key, &observation)
            } else {
                Err(failure)
            }
        }) {
            Ok(id) => Some(id),
            Err(failure) if failure.code == ErrorCode::CapabilityUnavailable => None,
            Err(failure) => return Err(db_error(failure)),
        };
        Ok(OpenGap {
            at,
            reason: reason.into(),
            id,
        })
    }

    fn complete_gap(&self, gap: &OpenGap, end_ms: Option<u64>) -> TaskResult<()> {
        let end_ms = end_ms.map(|end| end.max(gap.at));
        match (&gap.id, end_ms) {
            (Some(id), Some(end)) => self.sink.end_gap(id, end).map_err(db_error),
            (Some(_), None) => Ok(()),
            (None, _) => self
                .sink
                .report_gap(&GapObservation {
                    observed_at_ms: gap.at,
                    end_ms,
                    time_basis: GapTimeBasis::UtcUnix,
                    reason: gap.reason.clone(),
                })
                .map_err(db_error),
        }
    }

    fn finish_gaps(&mut self, end_ms: Option<u64>) -> TaskResult<()> {
        for gap in &self.gaps {
            self.complete_gap(gap, end_ms)?;
        }
        self.gaps.clear();
        Ok(())
    }

    fn close(&mut self) -> TaskResult<()> {
        if let Some(active) = self.active.take() {
            let piece = active.close(self.stage)?;
            self.publish(piece, true)?;
        }
        Ok(())
    }

    fn media_id(&self, piece: Piece) -> String {
        format!(
            "{}{}",
            media_prefix(&self.request.recording_id),
            piece.key()
        )
    }

    fn publish(&mut self, piece: Piece, fresh: bool) -> TaskResult<()> {
        let (staged, destination) = piece.names();
        let path = self.stage.dir.join(&staged);
        let id = self.media_id(piece);
        let heartbeat = || self.sink.heartbeat().map_err(db_error);
        let (media, origin, last_pts) = if let Some(writer) = self.writer.as_deref_mut() {
            verify::media_with_writer(&self.capture.tools, &path, id, &heartbeat, writer, fresh)?
        } else {
            verify::media(&self.capture.tools, &path, id, &heartbeat, fresh)?
        };
        let segment = ClosedSegment {
            segment: self.next_media,
            staged_relative_path: format!("{}/{}", self.stage.relative, staged),
            destination_relative_path: format!("{}/{}", self.stage.relative, destination),
            media,
        };
        let projected = match (fresh, origin, last_pts) {
            (true, Some(origin), Some(last_pts)) => {
                let writer = self
                    .writer
                    .as_deref()
                    .map(|writer| writer.guard())
                    .transpose()?;
                Some(self.sink.seal_segment_projected(
                    &segment,
                    origin,
                    liveclip_service::CapturePieceSource {
                        attempt: piece.attempt,
                        first_sequence: piece.first,
                        last_sequence: piece.last,
                        last_pts,
                    },
                    writer,
                ))
            }
            _ => None,
        };
        let sealed = if let Some(result) = projected.filter(|result| {
            !matches!(result, Err(error) if error.code == ErrorCode::CapabilityUnavailable)
        }) {
            result
        } else if let Some(writer) = self.writer.as_deref() {
            self.sink
                .seal_segment_guarded(&segment, origin, writer.guard()?)
        } else {
            verify::seal(self.sink, &segment, origin)
        };
        let receipt = sealed.map_err(|failure| {
            if failure.code == ErrorCode::DiskFull {
                error(
                    ErrorCode::Interrupted,
                    "capture publication ran out of space",
                )
            } else {
                failure
            }
        })?;
        if receipt.media_id != self.media_id(piece) {
            return Err(error(
                ErrorCode::VerificationFailed,
                "unexpected segment publication receipt",
            ));
        }
        let _ = std::fs::remove_file(self.stage.journal(piece));
        self.next_media = self
            .next_media
            .checked_add(1)
            .ok_or_else(|| error(ErrorCode::CounterExhausted, "segment counter exhausted"))?;
        Ok(())
    }
}

fn db_error(problem: TaskError) -> TaskError {
    if problem.code == ErrorCode::DiskFull {
        error(ErrorCode::DbNoSpace, "capture database has no space")
    } else {
        problem
    }
}

fn media_prefix(recording_id: &str) -> String {
    format!("{recording_id}-l3-")
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn time_ms(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.now_ms()).unwrap_or(0)
}

pub(crate) fn error(code: ErrorCode, message: &str) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable: false,
        retry_at_ms: None,
    }
}

pub(crate) fn storage(problem: io::Error) -> TaskError {
    if problem.kind() == io::ErrorKind::StorageFull {
        error(ErrorCode::DiskFull, "capture storage is full")
    } else {
        error(
            ErrorCode::StorageUnavailable,
            "capture storage operation failed",
        )
    }
}
