use super::{
    fault, ownership,
    ownership::WorkspaceWriters,
    scheduler::{CAPTURE_LEASE, ClaimedWork},
    storage_error,
};
use live_source::{HlsLiveProbe, HlsMediaPlaylist, HlsProbeIssue, HlsSource, ManualHlsReader};
use liveclip_capture::{
    Capture, CaptureWriterSession, Disk, HlsReader, Limits, ManagedCaptureWriter, ReaderPlaylist,
    ThreadWait, Tools,
};
use liveclip_service::{
    BroadcastClaim, BroadcastIdentity, CaptureTermination, Clock, ErrorCode, LiveclipManagement,
    LiveclipService, LiveclipStore, MonitorRoom, PreviousOwnerStatus, ResolvedSource, RoomIdentity,
    SameFileProof, SegmentIdentityPort, SegmentVolumeProbe, SourceGrantMode, SourceObservation,
    SourcePort, SourceQuery, SubmissionReceipt, TaskError, TaskKind, TaskResult, TaskSubmission,
    WriteScope, WriterGuard,
};
use media_process::{DirectoryGuard, FileGuard, StorageError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::Path,
    sync::{Arc, Mutex},
};

const OBSERVATION_MS: i64 = 30_000;

pub(crate) trait SourceAuthorization: Send + Sync {
    fn validate_reference(&self, room: &RoomIdentity, key: &str) -> TaskResult<()>;
    /// Resolve the native authorization key for this room. Retain signed URLs only in memory.
    fn authorized_url(&self, room: &RoomIdentity, key: &str) -> TaskResult<String>;
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RecordingInput {
    room: RoomIdentity,
    authorization_key: String,
    preferred_quality: Option<String>,
    room_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual: Option<ManualRecordingInput>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ManualRecordingInput {
    session_id: String,
    confirmation_hash: String,
}

impl RecordingInput {
    pub(super) fn from_room(room: &MonitorRoom) -> Self {
        Self {
            room: RoomIdentity {
                provider: room.settings.provider.clone(),
                room_key: room.settings.room_key.clone(),
            },
            authorization_key: room.settings.source_ref.clone(),
            preferred_quality: room.settings.media_settings["quality"]
                .as_str()
                .map(str::to_owned),
            room_revision: room.revision,
            manual: None,
        }
    }

    fn validate(&self) -> TaskResult<()> {
        // An authorization key is opaque. A URL (including a signed query) is never frozen.
        if self.authorization_key.is_empty()
            || self.authorization_key.len() > 256
            || !self
                .authorization_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(fault(
                ErrorCode::SourceAuthorizationRequired,
                "liveclip_authorization_key_required",
                false,
            ));
        }
        Ok(())
    }

    fn query(&self, authorization: &dyn SourceAuthorization) -> TaskResult<SourceQuery> {
        self.validate()?;
        Ok(SourceQuery {
            room: self.room.clone(),
            source_ref: authorization
                .authorized_url(&self.room, &self.authorization_key)
                .map_err(|mut error| {
                    error.message = "liveclip_source_authorization_unavailable".into();
                    error
                })?,
            preferred_quality: self.preferred_quality.clone(),
        })
    }
}

/// Native opaque observation. Only share the quality and an expiring UI token with the caller.
pub(crate) struct RecordingObservation {
    room_id: String,
    input: RecordingInput,
    source: ResolvedSource,
    query: SourceQuery,
    expires_ms: i64,
    manual: Option<Box<dyn SessionMediaReader>>,
    authorization_revision: Option<u64>,
}

impl RecordingObservation {
    #[cfg(test)]
    pub(super) fn fixture(room: &MonitorRoom, url: String, now: i64) -> Self {
        let input = RecordingInput::from_room(room);
        Self {
            room_id: room.room_id.clone(),
            query: SourceQuery {
                room: input.room.clone(),
                source_ref: url.clone(),
                preferred_quality: None,
            },
            input,
            source: ResolvedSource {
                opaque_handle: url,
                stable_broadcast_id: Some("fixture-live".into()),
                actual_quality: None,
            },
            expires_ms: now + OBSERVATION_MS,
            manual: None,
            authorization_revision: None,
        }
    }

    #[cfg(test)]
    pub(super) fn manual_fixture(
        room: &MonitorRoom,
        url: String,
        now: i64,
        reader: Box<dyn SessionMediaReader>,
    ) -> Self {
        let mut observation = Self::fixture(room, url, now);
        observation.source = reader.resolved();
        observation.manual = Some(reader);
        observation.authorization_revision = Some(1);
        observation
    }

    pub(super) fn is_manual(&self) -> bool {
        self.manual.is_some()
    }

    pub(super) fn room_id(&self) -> &str {
        &self.room_id
    }

    pub(super) fn authorization_ref(&self) -> &str {
        &self.input.authorization_key
    }

    pub(super) fn expired(&self, now: i64) -> bool {
        self.expires_ms <= now
    }

    pub(crate) fn actual_quality(&self) -> Option<&str> {
        self.source.actual_quality.as_deref()
    }
}

pub(crate) struct RecordingRuntime {
    store: LiveclipStore,
    service: Arc<LiveclipService>,
    clock: Arc<dyn Clock>,
    pub(super) source: Arc<HlsSource>,
    scopes: Arc<WorkspaceWriters>,
    tools: Tools,
}

impl RecordingRuntime {
    pub(super) fn new(
        store: LiveclipStore,
        service: Arc<LiveclipService>,
        clock: Arc<dyn Clock>,
        scopes: Arc<WorkspaceWriters>,
        tools: Tools,
    ) -> TaskResult<Self> {
        let source = Arc::new(HlsSource::new(clock.clone())?);
        Ok(Self::with_source(
            store, service, clock, scopes, tools, source,
        ))
    }

    pub(super) fn with_source(
        store: LiveclipStore,
        service: Arc<LiveclipService>,
        clock: Arc<dyn Clock>,
        scopes: Arc<WorkspaceWriters>,
        tools: Tools,
        source: Arc<HlsSource>,
    ) -> Self {
        Self {
            store,
            service,
            source,
            clock,
            scopes,
            tools,
        }
    }

    fn room(&self, id: &str) -> TaskResult<MonitorRoom> {
        self.service
            .rooms(false)?
            .into_iter()
            .find(|room| room.room_id == id)
            .ok_or_else(|| {
                fault(
                    ErrorCode::NotFound,
                    "liveclip_recording_room_missing",
                    false,
                )
            })
    }

    /// Call on the bounded source executor with the scheduler's source reservation held.
    pub(crate) fn observe(
        &self,
        room_id: &str,
        authorization: &dyn SourceAuthorization,
        interactive: bool,
    ) -> TaskResult<Option<RecordingObservation>> {
        let input = RecordingInput::from_room(&self.room(room_id)?);
        let active = self.store.active_source_grant(&input.authorization_key)?;
        let manual_allowed = active.grant.mode == SourceGrantMode::SessionOnly;
        if !interactive && (manual_allowed || !active.armed) {
            return Ok(None);
        }
        let query = input.query(authorization)?;
        let guard = || authorization.validate_reference(&input.room, &input.authorization_key);
        let (source, manual) = if interactive && manual_allowed {
            guard()?;
            let probe = self.source.probe_live_hls(&query);
            guard()?;
            match probe {
                Ok(HlsLiveProbe::ProviderStable(evidence)) => (evidence.into_source(), None),
                Ok(HlsLiveProbe::WithoutStableId(evidence)) => {
                    let mut reader = self.source.open_manual_reader(&query, &evidence)?;
                    reader.prime(digest_chunk, guard)?;
                    (
                        reader.resolved_source(),
                        Some(Box::new(reader) as Box<dyn SessionMediaReader>),
                    )
                }
                Err(failure)
                    if matches!(failure.issue, HlsProbeIssue::Offline | HlsProbeIssue::Ended) =>
                {
                    return Ok(None);
                }
                Err(failure) => return Err(failure.error),
            }
        } else {
            let observation = self.observe_query(&query);
            guard()?;
            let Some(source) = observation? else {
                return Ok(None);
            };
            (source, None)
        };
        Ok(Some(RecordingObservation {
            room_id: room_id.into(),
            input,
            source,
            query,
            expires_ms: self.clock.now_ms().saturating_add(OBSERVATION_MS),
            manual,
            authorization_revision: Some(active.grant.revision),
        }))
    }

    pub(crate) fn enqueue(
        &self,
        observed: &RecordingObservation,
        request_id: &str,
    ) -> TaskResult<SubmissionReceipt> {
        if observed.expires_ms <= self.clock.now_ms()
            || RecordingInput::from_room(&self.room(&observed.room_id)?) != observed.input
        {
            return Err(fault(
                ErrorCode::InsufficientEvidence,
                "liveclip_recording_observation_stale",
                true,
            ));
        }
        let broadcast = broadcast(&observed.source)?;
        let input = serde_json::to_value(&observed.input)
            .map_err(|_| storage_error("liveclip_recording_input_encode_failed"))?;
        self.service.claim_authorized_broadcast(
            &BroadcastClaim {
                room_id: observed.room_id.clone(),
                identity: BroadcastIdentity::ProviderStable(broadcast.into()),
                recording_task: TaskSubmission {
                    request_id: request_id.into(),
                    kind: TaskKind::Recording,
                    input_version: 1,
                    input,
                    max_attempts: 3,
                },
            },
            &observed.input.authorization_key,
            observed.input.room_revision,
        )
    }

    pub(super) fn confirm_manual(
        &self,
        observed: &mut RecordingObservation,
        authorization: &dyn SourceAuthorization,
    ) -> TaskResult<()> {
        self.check_observation(observed)?;
        let query = observed.input.query(authorization)?;
        let reader = observed.manual.as_mut().ok_or_else(stale)?;
        let deadline = observed.expires_ms;
        let result = reader.recheck(&query, &|| {
            if self.clock.now_ms() >= deadline {
                return Err(stale());
            }
            authorization
                .validate_reference(&observed.input.room, &observed.input.authorization_key)
        });
        result.map_err(|error| {
            if error.code == ErrorCode::InsufficientEvidence {
                stale()
            } else {
                error
            }
        })?;
        self.check_observation(observed)?;
        observed.query = query;
        Ok(())
    }

    fn check_observation(&self, observed: &RecordingObservation) -> TaskResult<()> {
        if observed.expired(self.clock.now_ms())
            || RecordingInput::from_room(&self.room(&observed.room_id)?) != observed.input
        {
            return Err(stale());
        }
        Ok(())
    }

    pub(super) fn enqueue_manual(
        &self,
        observed: &mut RecordingObservation,
        request_id: &str,
        confirmation_hash: &str,
    ) -> TaskResult<SubmissionReceipt> {
        self.check_observation(observed)?;
        let authorization_revision = observed.authorization_revision.ok_or_else(stale)?;
        if observed.manual.is_none() {
            return Err(stale());
        }
        let session_id = format!("manual-{}", uuid::Uuid::new_v4().simple());
        let mut input = observed.input.clone();
        input.manual = Some(ManualRecordingInput {
            session_id: session_id.clone(),
            confirmation_hash: confirmation_hash.into(),
        });
        let receipt = self.service.claim_authorized_confirmed_session(
            &BroadcastClaim {
                room_id: observed.room_id.clone(),
                identity: BroadcastIdentity::ConfirmedSession(session_id),
                recording_task: TaskSubmission {
                    request_id: request_id.into(),
                    kind: TaskKind::Recording,
                    input_version: 2,
                    max_attempts: 1,
                    input: serde_json::to_value(&input)
                        .map_err(|_| storage_error("liveclip_recording_input_encode_failed"))?,
                },
            },
            &input.authorization_key,
            authorization_revision,
            input.room_revision,
        )?;
        observed.input = input;
        if receipt.created {
            observed.expires_ms = self.clock.now_ms().saturating_add(OBSERVATION_MS);
        }
        Ok(receipt)
    }

    fn observe_query(&self, query: &SourceQuery) -> TaskResult<Option<ResolvedSource>> {
        if let Some(due) = self.source.next_poll_at_ms(query)?
            && due > self.clock.now_ms()
        {
            let mut error = fault(
                ErrorCode::SourceRateLimited,
                "liveclip_source_poll_deferred",
                true,
            );
            error.retry_at_ms = Some(due);
            return Err(error);
        }
        match self.source.observe(query)? {
            SourceObservation::Offline => Ok(None),
            SourceObservation::Live(source) => Ok(Some(source)),
        }
    }

    pub(crate) fn run(
        &self,
        work: ClaimedWork,
        authorization: Arc<dyn SourceAuthorization>,
        observation: Option<RecordingObservation>,
    ) -> TaskResult<CaptureTermination> {
        self.run_claimed(work, |input, recorded, owner, writer| {
            if let Some(manual) = &input.manual {
                let Some(mut observation) = observation.filter(|item| {
                    item.input == input
                        && item.room_id == recorded.room_id
                        && !item.expired(self.clock.now_ms())
                }) else {
                    writer.complete()?;
                    return Ok(CaptureTermination::Interrupted { retry_at_ms: None });
                };
                let Some(reader) = observation
                    .manual
                    .take()
                    .filter(|_| manual.session_id == recorded.broadcast_id)
                else {
                    writer.complete()?;
                    return Ok(CaptureTermination::Interrupted { retry_at_ms: None });
                };
                if authorization
                    .validate_reference(&input.room, &input.authorization_key)
                    .is_err()
                {
                    writer.complete()?;
                    return Ok(CaptureTermination::Interrupted { retry_at_ms: None });
                }
                let source = reader.resolved();
                self.service.record_actual_quality(
                    owner,
                    source
                        .actual_quality
                        .as_deref()
                        .filter(|height| liveclip_service::valid_capture_quality(height)),
                )?;
                let session_id = manual.session_id.clone();
                let reader = Arc::new(ManualAuthorizedReader {
                    authorization,
                    input,
                    session_id: session_id.clone(),
                    reader: Mutex::new(reader),
                });
                let capture = Capture {
                    storage_root: self.store.storage_directory().to_owned(),
                    tools: self.tools.clone(),
                    source: self.source.clone(),
                    query: observation.query,
                    broadcast: BroadcastIdentity::ConfirmedSession(session_id),
                    history: self.service.clone(),
                    disk: Arc::new(VolumeProbe),
                    clock: self.clock.clone(),
                    wait: Arc::new(ThreadWait),
                    limits: Limits::default(),
                }
                .with_reader(reader);
                return self.service.with_guarded_capture_sink(
                    owner,
                    CAPTURE_LEASE,
                    &VolumeProbe,
                    |request, sink| {
                        capture.run_confirmed_session_with_writer(request, source, sink, writer)
                    },
                );
            }
            let stream = match observation {
                Some(observation)
                    if observation.expires_ms > self.clock.now_ms()
                        && observation.room_id == recorded.room_id
                        && observation.input == input =>
                {
                    Ok((observation.query, observation.source))
                }
                _ => input.query(authorization.as_ref()).and_then(|query| {
                    let source = self.observe_query(&query)?.ok_or_else(|| {
                        fault(
                            ErrorCode::SourceUnavailable,
                            "liveclip_recording_source_offline",
                            true,
                        )
                    })?;
                    Ok((query, source))
                }),
            }
            .and_then(|(query, source)| {
                authorization.validate_reference(&input.room, &input.authorization_key)?;
                if broadcast(&source)? != recorded.broadcast_id {
                    return Err(fault(
                        ErrorCode::InsufficientEvidence,
                        "liveclip_recording_broadcast_changed",
                        false,
                    ));
                }
                let reader = self.source.open_reader(&query, &source)?;
                authorization.validate_reference(&input.room, &input.authorization_key)?;
                self.service.record_actual_quality(
                    owner,
                    source
                        .actual_quality
                        .as_deref()
                        .filter(|height| liveclip_service::valid_capture_quality(height)),
                )?;
                Ok((query, source, reader))
            });

            match stream {
                Ok((query, source, reader)) => {
                    let reader = Arc::new(AuthorizedReader {
                        service: self.service.clone(),
                        owner: owner.clone(),
                        input,
                        authorization,
                        state: Mutex::new(ReaderState {
                            reader,
                            handle: source_key(&source),
                            playlist: None,
                        }),
                    });
                    let capture = Capture {
                        storage_root: self.store.storage_directory().to_owned(),
                        tools: self.tools.clone(),
                        source: self.source.clone(),
                        query,
                        broadcast: BroadcastIdentity::ProviderStable(recorded.broadcast_id),
                        history: self.service.clone(),
                        disk: Arc::new(VolumeProbe),
                        clock: self.clock.clone(),
                        wait: Arc::new(ThreadWait),
                        limits: Limits::default(),
                    }
                    .with_reader(reader);
                    self.service.with_guarded_capture_sink(
                        owner,
                        CAPTURE_LEASE,
                        &VolumeProbe,
                        |request, sink| {
                            capture.run_structured_with_writer(request, source, sink, writer)
                        },
                    )
                }
                Err(error) => {
                    // No staging or media command has run. The empty Job is still proved and settled.
                    writer.complete()?;
                    Ok(CaptureTermination::Interrupted {
                        retry_at_ms: error.retry_at_ms,
                    })
                }
            }
        })
    }

    pub(super) fn run_claimed(
        &self,
        work: ClaimedWork,
        drive: impl FnOnce(
            RecordingInput,
            liveclip_service::RecordingView,
            &liveclip_service::TaskFence,
            &mut ManagedCaptureWriter<'_>,
        ) -> TaskResult<CaptureTermination>,
    ) -> TaskResult<CaptureTermination> {
        let ClaimedWork { task, mut slot } = work;
        let owner = task.lease.identity;
        if task.request.kind != TaskKind::Recording || !matches!(task.request.input_version, 1 | 2)
        {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_recording_claim_invalid",
                false,
            ));
        }
        let input: RecordingInput = serde_json::from_value(task.request.input).map_err(|_| {
            fault(
                ErrorCode::InvalidInput,
                "liveclip_recording_input_invalid",
                false,
            )
        })?;
        input.validate()?;
        if (task.request.input_version == 2) != input.manual.is_some() {
            return Err(stale());
        }
        let recorded = self.store.recording_work(&owner, self.clock.now_ms())?;
        let room_id = &recorded.view.room_id;
        let broadcast_id = &recorded.view.broadcast_id;
        let scope = WriteScope::Broadcast {
            room_id: room_id.clone(),
            broadcast_id: broadcast_id.clone(),
        };
        let _host_lock = self.scopes.lock(&scope)?;
        let recording_id = &recorded.view.recording_id;
        if recording_id.is_empty()
            || !recording_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || recorded.relative_dir != format!("recordings/{recording_id}")
        {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "liveclip_recording_path_unverified",
                false,
            ));
        }
        let staging = self
            .store
            .storage_directory()
            .join("recordings")
            .join(recording_id);
        let enroll = recorded.view.attempt == 1
            && fs::symlink_metadata(staging)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        let directory = self.scopes.scope(&scope, enroll)?;
        let mut guard = ownership::acquire(&directory)?;
        self.store.validate_worker(&owner, self.clock.now_ms())?;
        // Recovered recording leases only advance after L1 has reconciled the old intent.
        // Refuse any prepared intent still associated with the current lease.
        if !self.store.pending_intents(&owner)?.is_empty() {
            return Err(ownership::unverified());
        }
        let mut ledger = self.scopes.owner_file(&scope)?;
        let previous = ownership::previous(&mut ledger)?;
        if previous.as_ref().is_some_and(|prior| {
            prior.task_id != owner.task_id
                || ownership::status(&guard, prior) != PreviousOwnerStatus::Reclaimed
        }) {
            return Err(ownership::unverified());
        }
        let identity = ownership::writer_identity(&owner);
        ownership::register(&mut ledger, &identity)?;
        let session = guard
            .begin_writer_session(identity, previous.as_ref())
            .map_err(|_| {
                slot.retain_unverified();
                ownership::unverified()
            })?;
        let mut writer = ManagedCaptureWriter::new(session, scope, owner.clone())?;
        let outcome = if input.room_revision == recorded.config_version {
            drive(input, recorded.view, &owner, &mut writer)
        } else {
            // A concurrent room edit before L1 froze the route has invalidated this input.
            // Close the empty writer and use the current fence to persist the interruption.
            writer
                .complete()
                .map(|()| CaptureTermination::Interrupted { retry_at_ms: None })
        };
        if writer.receipt().is_none() {
            slot.retain_unverified();
            return Err(outcome.err().unwrap_or_else(ownership::unverified));
        }
        let terminal = outcome?;
        self.service
            .finish_capture_with_guard(&owner, terminal.clone(), writer.guard()?)?;
        Ok(terminal)
    }
}

fn broadcast(source: &ResolvedSource) -> TaskResult<&str> {
    source
        .stable_broadcast_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            fault(
                ErrorCode::InsufficientEvidence,
                "liveclip_recording_broadcast_unknown",
                false,
            )
        })
}

fn source_key(source: &ResolvedSource) -> (String, Option<String>) {
    (
        source.opaque_handle.clone(),
        source.stable_broadcast_id.clone(),
    )
}

struct AuthorizedReader {
    service: Arc<LiveclipService>,
    owner: liveclip_service::TaskFence,
    input: RecordingInput,
    authorization: Arc<dyn SourceAuthorization>,
    state: Mutex<ReaderState>,
}

struct ReaderState {
    reader: live_source::HlsReader,
    handle: (String, Option<String>),
    playlist: Option<HlsMediaPlaylist>,
}

impl HlsReader for AuthorizedReader {
    fn read_playlist(
        &self,
        source: &ResolvedSource,
        max_bytes: usize,
    ) -> TaskResult<Option<ReaderPlaylist>> {
        let mut state = self.state.lock().map_err(|_| reader_error())?;
        if state.handle != source_key(source) {
            return Err(reader_error());
        }
        state.playlist = None;
        let snapshot = authorized_read(
            self.authorization.as_ref(),
            &self.input.room,
            &self.input.authorization_key,
            || state.reader.read_playlist(max_bytes),
        )?;
        let output = ReaderPlaylist {
            effective_url: snapshot.effective_url().into(),
            bytes: snapshot.text().as_bytes().to_vec(),
        };
        state.playlist = Some(snapshot);
        Ok(Some(output))
    }

    fn read_chunk(
        &self,
        source: &ResolvedSource,
        chunk: &str,
        max_bytes: usize,
    ) -> TaskResult<Vec<u8>> {
        let mut state = self.state.lock().map_err(|_| reader_error())?;
        if state.handle != source_key(source) {
            return Err(reader_error());
        }
        let result = authorized_read(
            self.authorization.as_ref(),
            &self.input.room,
            &self.input.authorization_key,
            || {
                state
                    .playlist
                    .as_ref()
                    .ok_or_else(reader_error)?
                    .read_chunk(chunk, max_bytes)
            },
        );
        if result
            .as_ref()
            .is_err_and(|error| error.code == ErrorCode::SourceAuthorizationRequired)
        {
            state.playlist = None;
        }
        result
    }

    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<Option<ResolvedSource>> {
        let mut state = self.state.lock().map_err(|_| reader_error())?;
        if query.room != self.input.room
            || state
                .handle
                .1
                .as_ref()
                .is_none_or(|id| broadcast != &BroadcastIdentity::ProviderStable(id.clone()))
        {
            return Err(reader_error());
        }
        state.playlist = None;
        let fresh = self.input.query(self.authorization.as_ref())?;
        let refreshed = authorized_read(
            self.authorization.as_ref(),
            &self.input.room,
            &self.input.authorization_key,
            || state.reader.refresh(&fresh),
        )?;
        let Some((reader, source)) = refreshed else {
            return Ok(None);
        };
        if source.stable_broadcast_id != state.handle.1 {
            return Err(reader_error());
        }
        self.service.record_actual_quality(
            &self.owner,
            source
                .actual_quality
                .as_deref()
                .filter(|height| liveclip_service::valid_capture_quality(height)),
        )?;
        *state = ReaderState {
            reader,
            handle: source_key(&source),
            playlist: None,
        };
        Ok(Some(source))
    }
}

/// The second read is the hand-off boundary. Revocation committed while a read
/// was in flight drops the result before it can reach the capture writer.
pub(super) fn authorized_read<T>(
    authorization: &dyn SourceAuthorization,
    room: &RoomIdentity,
    reference: &str,
    read: impl FnOnce() -> TaskResult<T>,
) -> TaskResult<T> {
    authorization.validate_reference(room, reference)?;
    let result = read();
    authorization.validate_reference(room, reference)?;
    result
}

fn reader_error() -> liveclip_service::TaskError {
    fault(
        ErrorCode::InsufficientEvidence,
        "liveclip_source_reader_binding_unverified",
        false,
    )
}

/// The crate's compatibility fallback is for legacy callers. A production recovery
/// probe failure keeps the original intent and the held-proof requirement.
pub(super) struct RecordingRecovery(pub liveclip_capture::CaptureRecovery);

impl liveclip_service::CaptureRecoveryPort for RecordingRecovery {
    fn verify_staging(
        &self,
        request: &liveclip_service::CaptureRecoveryRequest,
    ) -> TaskResult<Vec<liveclip_service::VerifiedCaptureStaging>> {
        self.0.verify_staging(request)
    }

    fn verify_container_origin(
        &self,
        request: &liveclip_service::CaptureRecoveryRequest,
        intent: &liveclip_service::CaptureRecoveryIntent,
        expected: liveclip_service::ContainerOrigin,
    ) -> TaskResult<Option<liveclip_service::ContainerOrigin>> {
        self.0.verify_container_origin(request, intent, expected)
    }

    fn hold_intent_evidence(
        &self,
        request: &liveclip_service::CaptureRecoveryRequest,
        intent: &liveclip_service::CaptureRecoveryIntent,
        origin: Option<liveclip_service::ContainerOrigin>,
        writer: &dyn WriterGuard,
    ) -> TaskResult<Option<Box<dyn liveclip_service::HeldCaptureRecoveryEvidence>>> {
        self.0
            .hold_intent_evidence(request, intent, origin, writer)
            .map_err(|mut error| {
                if error.code == ErrorCode::CapabilityUnavailable {
                    error.code = ErrorCode::VerificationFailed;
                    error.message = "liveclip_recording_held_probe_unavailable".into();
                }
                error
            })
    }
}
pub(crate) struct VolumeProbe;

impl Disk for VolumeProbe {
    fn available(&self, path: &Path) -> io::Result<u64> {
        DirectoryGuard::open(path)
            .and_then(|dir| dir.disk_space())
            .map(|sample| sample.caller_available_bytes)
            .map_err(io::Error::other)
    }
}
impl SegmentVolumeProbe for VolumeProbe {
    fn available_bytes(&self, directory: &Path) -> Option<u64> {
        self.available(directory).ok()
    }
}

struct SameFile(FileGuard, FileGuard);
impl SameFileProof for SameFile {}

impl SegmentIdentityPort for VolumeProbe {
    fn prove_same_file(
        &self,
        _guard: &dyn WriterGuard,
        staging: &Path,
        destination: &Path,
    ) -> TaskResult<Option<Box<dyn SameFileProof>>> {
        let open = |path| {
            FileGuard::open(path).map_err(|error| match error {
                StorageError::Os { source, .. } if source.kind() == io::ErrorKind::NotFound => {
                    fault(
                        ErrorCode::NotFound,
                        "liveclip_recording_file_missing",
                        false,
                    )
                }
                _ => fault(
                    ErrorCode::VerificationFailed,
                    "liveclip_recording_identity_unverified",
                    false,
                ),
            })
        };
        let staging = open(staging)?;
        let destination = open(destination)?;
        Ok(staging
            .same_file(&destination)
            .then(|| Box::new(SameFile(staging, destination)) as Box<dyn SameFileProof>))
    }
}

fn stale() -> TaskError {
    fault(
        ErrorCode::InsufficientEvidence,
        "liveclip_recording_observation_stale",
        false,
    )
}

fn digest_chunk(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

struct ManualAuthorizedReader {
    authorization: Arc<dyn SourceAuthorization>,
    input: RecordingInput,
    session_id: String,
    reader: Mutex<Box<dyn SessionMediaReader>>,
}

impl ManualAuthorizedReader {
    fn guard(&self) -> TaskResult<()> {
        self.authorization
            .validate_reference(&self.input.room, &self.input.authorization_key)
    }
}

impl HlsReader for ManualAuthorizedReader {
    fn confirmed_session_id(&self) -> Option<&str> {
        Some(&self.session_id)
    }

    fn read_playlist(
        &self,
        source: &ResolvedSource,
        max_bytes: usize,
    ) -> TaskResult<Option<ReaderPlaylist>> {
        let mut reader = self.reader.lock().map_err(|_| reader_error())?;
        if source_key(source) != source_key(&reader.resolved()) {
            return Err(stale());
        }
        reader.playlist(max_bytes, &|| self.guard()).map(Some)
    }

    fn read_chunk(
        &self,
        source: &ResolvedSource,
        chunk: &str,
        max_bytes: usize,
    ) -> TaskResult<Vec<u8>> {
        let mut reader = self.reader.lock().map_err(|_| reader_error())?;
        if source_key(source) != source_key(&reader.resolved()) {
            return Err(stale());
        }
        reader.chunk(chunk, max_bytes, &|| self.guard())
    }

    fn refresh(
        &self,
        _query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<Option<ResolvedSource>> {
        if !matches!(broadcast, BroadcastIdentity::ConfirmedSession(id) if id == &self.session_id) {
            return Err(stale());
        }
        let query = self.input.query(self.authorization.as_ref())?;
        let mut reader = self.reader.lock().map_err(|_| reader_error())?;
        reader.recheck(&query, &|| self.guard())?;
        Ok(Some(reader.resolved()))
    }
}

/// Native media evidence and I/O boundary. Implementations keep their URLs and proof private.
pub(super) trait SessionMediaReader: Send {
    fn resolved(&self) -> ResolvedSource;
    fn recheck(
        &mut self,
        query: &SourceQuery,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<()>;
    fn playlist(
        &mut self,
        limit: usize,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<ReaderPlaylist>;
    fn chunk(
        &mut self,
        reference: &str,
        limit: usize,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<Vec<u8>>;
}

impl SessionMediaReader for ManualHlsReader {
    fn resolved(&self) -> ResolvedSource {
        self.resolved_source()
    }

    fn recheck(
        &mut self,
        query: &SourceQuery,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        self.revalidate(query, digest_chunk, guard)
    }

    fn playlist(
        &mut self,
        limit: usize,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<ReaderPlaylist> {
        self.read_playlist(limit, digest_chunk, guard)?;
        Ok(ReaderPlaylist {
            effective_url: self.resolved_source().opaque_handle,
            bytes: self.playlist_text().as_bytes().to_vec(),
        })
    }

    fn chunk(
        &mut self,
        reference: &str,
        limit: usize,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<Vec<u8>> {
        self.read_chunk(reference, limit, digest_chunk, guard)
    }
}
