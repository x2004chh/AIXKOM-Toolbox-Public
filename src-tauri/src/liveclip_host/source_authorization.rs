use super::{
    LiveclipInstance, fault,
    recording::{RecordingObservation, SourceAuthorization},
    scheduler::ClaimedWork,
    storage_error,
};
use liveclip_service::{
    ActiveSourceGrant, CaptureTermination, Clock, ErrorCode, LiveclipManagement, LiveclipService,
    LiveclipStore, RevisionRequest, RoomIdentity, SOURCE_AUTHORIZATION_PREFIX, SourceGrantChange,
    SourceGrantMode, SourceGrantRevision, SourceRevocationReason, SubmissionReceipt, TaskError,
    TaskResult,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
use uuid::Uuid;

const MAX_TICKETS: usize = 64;
const DEFAULT_BACKOFF_MS: i64 = 5000;
const MAX_PROVIDER_BACKOFF_MS: i64 = 3_600_000;

/// Native provider boundary. Only `verify_room` and `fetch_url` may perform I/O.
/// Never serialize arguments or provider errors across the bridge.
pub(crate) trait NativeSourceProvider: Send + Sync {
    fn verify_room(
        &self,
        room: &RoomIdentity,
        pasted_url: Option<&str>,
    ) -> TaskResult<RoomIdentity>;
    fn can_reacquire(&self, room: &RoomIdentity) -> bool;
    fn supports_stable_broadcast_id(&self) -> bool {
        false
    }
    fn fetch_url(&self, room: &RoomIdentity) -> TaskResult<String>;
}

pub(crate) enum NativeSourceGrant {
    Provider,
    SessionUrl(String),
}

impl NativeSourceGrant {
    fn mode(&self) -> SourceGrantMode {
        match self {
            Self::Provider => SourceGrantMode::Provider,
            Self::SessionUrl(_) => SourceGrantMode::SessionOnly,
        }
    }

    fn pasted_url(&self) -> Option<&str> {
        match self {
            Self::Provider => None,
            Self::SessionUrl(url) => Some(url),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SourceAuthorizationView {
    pub room_id: String,
    pub authorization_ref: Option<String>,
    pub revision: u64,
    pub state: SourceAuthorizationState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceAuthorizationState {
    Active,
    ReauthorizationRequired,
    Revoked,
}

#[derive(Serialize)]
pub(crate) struct ObservedRoom {
    pub state: &'static str,
    pub actual_quality: Option<String>,
    pub confirmation_required: bool,
    pub observation_ref: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct HostSourceCapability {
    pub provider: &'static str,
    pub requires_authorization: bool,
    pub confirmation_required: bool,
    pub supports_stable_broadcast_id: bool,
    pub state: &'static str,
    pub code: Option<&'static str>,
}

#[derive(Default)]
struct VolatileState {
    sessions: HashMap<String, (String, String)>,
    deferred: HashMap<String, (String, i64)>,
    observations: HashMap<String, RecordingObservation>,
    confirming: HashMap<String, (String, String)>,
    queued: HashMap<String, RecordingObservation>,
}

pub(crate) struct SourceAuthority {
    store: LiveclipStore,
    service: Arc<LiveclipService>,
    clock: Arc<dyn Clock>,
    provider: OnceLock<Arc<dyn NativeSourceProvider>>,
    state: Mutex<VolatileState>,
}

impl SourceAuthority {
    pub(super) fn new(
        store: LiveclipStore,
        service: Arc<LiveclipService>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            store,
            service,
            clock,
            provider: OnceLock::new(),
            state: Mutex::default(),
        }
    }

    /// The descriptor installs a native provider once. Startup does not retrieve any URL.
    pub(crate) fn install_provider(
        &self,
        provider: Arc<dyn NativeSourceProvider>,
    ) -> TaskResult<()> {
        self.provider.set(provider).map_err(|_| {
            fault(
                ErrorCode::RequestConflict,
                "liveclip_source_provider_already_installed",
                false,
            )
        })
    }

    pub(crate) fn grant(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        grant: NativeSourceGrant,
    ) -> TaskResult<SourceAuthorizationView> {
        let change = SourceGrantChange::Grant(grant.mode());
        self.change(command, room_id, change, Some(grant))
    }

    pub(crate) fn reauthorize(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        grant: NativeSourceGrant,
    ) -> TaskResult<SourceAuthorizationView> {
        let change = SourceGrantChange::Reauthorize(grant.mode());
        self.change(command, room_id, change, Some(grant))
    }

    pub(crate) fn revoke(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        reason: SourceRevocationReason,
    ) -> TaskResult<SourceAuthorizationView> {
        self.change(command, room_id, SourceGrantChange::Revoke(reason), None)
    }

    pub(crate) fn list(&self) -> TaskResult<Vec<SourceAuthorizationView>> {
        self.store
            .source_authorizations()?
            .iter()
            .map(|grant| self.view(grant))
            .collect()
    }

    /// Schedule these IDs through the monitor executor, one observation at a time.
    pub(crate) fn resumable_rooms(&self) -> TaskResult<Vec<String>> {
        let mut ids = Vec::new();
        if !self.supports_stable_broadcast_id() {
            return Ok(ids);
        }
        for grant in self.store.source_authorizations()? {
            if grant.mode != SourceGrantMode::Provider || !grant.enabled {
                continue;
            }
            match self.store.active_source_grant(&grant.reference) {
                Ok(active) if active.armed && self.ready(&active.grant)? => ids.push(grant.room_id),
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::SourceAuthorizationRequired => {}
                Err(error) => return Err(error),
            }
        }
        Ok(ids)
    }

    fn change(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        change: SourceGrantChange,
        grant: Option<NativeSourceGrant>,
    ) -> TaskResult<SourceAuthorizationView> {
        if !opaque_id(room_id) || !opaque_id(&command.request_id) {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_source_invalid_command",
                false,
            ));
        }
        if let Some(replayed) = self
            .store
            .source_authorization_replay(command, room_id, change)?
        {
            return self.view(&replayed);
        }
        let verified = if let Some(grant) = &grant {
            let room = self
                .service
                .rooms(false)?
                .into_iter()
                .find(|room| room.room_id == room_id)
                .ok_or_else(unavailable)?;
            let requested = RoomIdentity {
                provider: room.settings.provider,
                room_key: room.settings.room_key,
            };
            if !supported_room(&requested) {
                return Err(unavailable());
            }
            let provider = self.provider.get().ok_or_else(unavailable)?;
            if let Some(url) = grant.pasted_url() {
                checked_url(url)?;
            }
            let verified = provider
                .verify_room(&requested, grant.pasted_url())
                .map_err(|error| provider_error(error, self.clock.now_ms()))?;
            if verified != requested
                || (grant.mode() == SourceGrantMode::Provider && !provider.can_reacquire(&verified))
            {
                return Err(unavailable());
            }
            Some(verified)
        } else {
            None
        };
        let key = format!("{SOURCE_AUTHORIZATION_PREFIX}{}", Uuid::new_v4().simple());
        let mut state = self.state.lock().map_err(|_| state_error())?;
        let (record, applied) = self.service.change_source_authorization(
            command,
            room_id,
            change,
            &key,
            verified
                .as_ref()
                .map(|verified| (verified.provider.as_str(), verified.room_key.as_str())),
        )?;
        if applied {
            state.sessions.retain(|_, (id, _)| id != room_id);
            state.deferred.retain(|_, (id, _)| id != room_id);
            state
                .observations
                .retain(|_, item| item.room_id() != room_id);
            state.queued.retain(|_, item| item.room_id() != room_id);
            if let Some(NativeSourceGrant::SessionUrl(url)) = grant {
                state.sessions.insert(key, (room_id.to_owned(), url));
            }
        }
        drop(state);
        self.view(&record)
    }

    fn view(&self, grant: &SourceGrantRevision) -> TaskResult<SourceAuthorizationView> {
        let state = if !grant.enabled {
            SourceAuthorizationState::Revoked
        } else {
            match self.store.active_source_grant(&grant.reference) {
                Ok(active) if self.ready(&active.grant)? => SourceAuthorizationState::Active,
                Ok(_) => SourceAuthorizationState::ReauthorizationRequired,
                Err(error) if error.code == ErrorCode::SourceAuthorizationRequired => {
                    SourceAuthorizationState::Revoked
                }
                Err(error) => return Err(error),
            }
        };
        Ok(SourceAuthorizationView {
            room_id: grant.room_id.clone(),
            revision: grant.revision,
            authorization_ref: (state != SourceAuthorizationState::Revoked)
                .then(|| grant.reference.clone()),
            state,
        })
    }

    fn supports_stable_broadcast_id(&self) -> bool {
        self.provider
            .get()
            .is_some_and(|provider| provider.supports_stable_broadcast_id())
    }

    fn ready(&self, grant: &SourceGrantRevision) -> TaskResult<bool> {
        Ok(match grant.mode {
            SourceGrantMode::Provider => self.provider.get().is_some_and(|provider| {
                provider.can_reacquire(&RoomIdentity {
                    provider: grant.provider.clone(),
                    room_key: grant.room_key.clone(),
                })
            }),
            SourceGrantMode::SessionOnly => self
                .state
                .lock()
                .map_err(|_| state_error())?
                .sessions
                .contains_key(&grant.reference),
        })
    }

    fn active(&self, room: &RoomIdentity, key: &str) -> TaskResult<ActiveSourceGrant> {
        let active = self.store.active_source_grant(key)?;
        if active.grant.provider != room.provider
            || active.grant.room_key != room.room_key
            || !self.ready(&active.grant)?
        {
            return Err(unavailable());
        }
        Ok(active)
    }

    fn record_wait(&self, room: &RoomIdentity, key: &str, retry_at_ms: i64) -> TaskResult<()> {
        let record = self.active(room, key)?;
        self.state
            .lock()
            .map_err(|_| state_error())?
            .deferred
            .insert(key.to_owned(), (record.grant.room_id, retry_at_ms));
        Ok(())
    }
}

impl SourceAuthorization for SourceAuthority {
    fn validate_reference(&self, room: &RoomIdentity, key: &str) -> TaskResult<()> {
        self.active(room, key).map(|_| ())
    }

    fn authorized_url(&self, room: &RoomIdentity, key: &str) -> TaskResult<String> {
        let active = self.active(room, key)?;
        let result = match active.grant.mode {
            SourceGrantMode::SessionOnly => self
                .state
                .lock()
                .map_err(|_| state_error())?
                .sessions
                .get(key)
                .map(|(_, url)| url.clone())
                .ok_or_else(unavailable),
            SourceGrantMode::Provider => {
                let now = self.clock.now_ms();
                let defer = self
                    .state
                    .lock()
                    .map_err(|_| state_error())?
                    .deferred
                    .get(key)
                    .map(|(_, until)| *until);
                if let Some(until) = defer.filter(|until| *until > now) {
                    return Err(rate_limited(until));
                }
                self.provider
                    .get()
                    .ok_or_else(unavailable)?
                    .fetch_url(room)
                    .map_err(|error| provider_error(error, self.clock.now_ms()))
            }
        };
        // Never expose a provider result from a revision revoked during the request.
        self.validate_reference(room, key)?;
        match result {
            Ok(url) => {
                checked_url(&url)?;
                Ok(url)
            }
            Err(error) => {
                if error.code == ErrorCode::SourceRateLimited
                    && let Some(until) = error.retry_at_ms
                {
                    self.record_wait(room, key, until)?;
                }
                Err(error)
            }
        }
    }
}

impl LiveclipInstance {
    pub(crate) fn source_authorization(&self) -> &SourceAuthority {
        &self.source_authority
    }

    pub(crate) fn source_capabilities(&self) -> [HostSourceCapability; 1] {
        let installed = self.source_authority.provider.get().is_some();
        [HostSourceCapability {
            provider: "direct-hls",
            requires_authorization: true,
            confirmation_required: true,
            supports_stable_broadcast_id: self.source_authority.supports_stable_broadcast_id(),
            state: if installed {
                "available"
            } else {
                "unavailable"
            },
            code: (!installed).then_some("liveclip_source_provider_unavailable"),
        }]
    }

    /// Called on a blocking executor. A live result contains a one-use confirmation reference.
    pub(crate) fn observe_room(&self, room_id: &str) -> TaskResult<ObservedRoom> {
        let Some(observation) = self.observe_native_room(room_id, true)? else {
            return Ok(ObservedRoom {
                state: "offline",
                actual_quality: None,
                confirmation_required: false,
                observation_ref: None,
            });
        };
        self.remember_observation(observation)
    }

    pub(super) fn remember_observation(
        &self,
        observation: RecordingObservation,
    ) -> TaskResult<ObservedRoom> {
        let reference = Uuid::new_v4().simple().to_string();
        let actual_quality = observation
            .actual_quality()
            .filter(|height| liveclip_service::valid_capture_quality(height))
            .map(str::to_owned);
        let mut state = self
            .source_authority
            .state
            .lock()
            .map_err(|_| state_error())?;
        self.store
            .active_source_grant(observation.authorization_ref())?;
        let now = self.clock.now_ms();
        state
            .observations
            .retain(|_, item| !item.expired(now) && item.room_id() != observation.room_id());
        if state.observations.len() >= MAX_TICKETS {
            return Err(busy());
        }
        state.observations.insert(reference.clone(), observation);
        Ok(ObservedRoom {
            state: "live",
            actual_quality,
            confirmation_required: true,
            observation_ref: Some(reference),
        })
    }

    pub(crate) fn start_recording(
        &self,
        room_id: &str,
        request_id: &str,
        confirmed_observation: Option<&str>,
    ) -> TaskResult<SubmissionReceipt> {
        let key = confirmed_observation.ok_or_else(stale_observation)?;
        if !opaque_id(room_id) || !opaque_id(request_id) || !opaque_id(key) {
            return Err(stale_observation());
        }
        let mut state = self
            .source_authority
            .state
            .lock()
            .map_err(|_| state_error())?;
        if let Some((room, request)) = state.confirming.get(key) {
            return Err(
                if (room.as_str(), request.as_str()) == (room_id, request_id) {
                    busy()
                } else {
                    fault(
                        ErrorCode::RequestConflict,
                        "liveclip_source_confirmation_in_use",
                        false,
                    )
                },
            );
        }
        let Some(found) = state.observations.get(key) else {
            drop(state);
            return self
                .store
                .confirmed_session_receipt(
                    room_id,
                    request_id,
                    &confirmation_hash(room_id, request_id, key),
                )?
                .ok_or_else(stale_observation);
        };
        if found.room_id() != room_id || found.expired(self.clock.now_ms()) {
            return Err(stale_observation());
        }
        let observation = state
            .observations
            .remove(key)
            .ok_or_else(stale_observation)?;
        if !observation.is_manual() {
            return self.enqueue_authorized_observation(&mut state, observation, request_id);
        }
        let recording = self.recording()?;
        state
            .confirming
            .insert(key.to_owned(), (room_id.to_owned(), request_id.to_owned()));
        drop(state);
        self.confirm_manual_observation(recording, observation, key, request_id)
    }

    fn confirm_manual_observation(
        &self,
        recording: &super::recording::RecordingRuntime,
        mut observation: RecordingObservation,
        key: &str,
        request_id: &str,
    ) -> TaskResult<SubmissionReceipt> {
        let result = self
            .scheduler
            .try_reserve_source()
            .ok_or_else(busy)
            .and_then(|_slot| {
                recording.confirm_manual(&mut observation, self.source_authority.as_ref())
            });
        let mut state = self
            .source_authority
            .state
            .lock()
            .map_err(|_| state_error())?;
        state.confirming.remove(key);
        let now = self.clock.now_ms();
        let result = result.and_then(|()| {
            state.queued.retain(|_, item| !item.expired(now));
            if state.queued.len() >= MAX_TICKETS {
                return Err(busy());
            }
            let hash = confirmation_hash(observation.room_id(), request_id, key);
            recording.enqueue_manual(&mut observation, request_id, &hash)
        });
        match result {
            Ok(receipt) => {
                if receipt.created {
                    state.queued.insert(receipt.task_id.clone(), observation);
                }
                Ok(receipt)
            }
            Err(error) => {
                if (error.retryable || error.code == ErrorCode::StorageBusy)
                    && !observation.expired(now)
                    && !state
                        .observations
                        .values()
                        .any(|item| item.room_id() == observation.room_id())
                    && state.observations.len() < MAX_TICKETS
                    && self
                        .store
                        .active_source_grant(observation.authorization_ref())
                        .is_ok()
                {
                    state.observations.insert(key.to_owned(), observation);
                }
                Err(error)
            }
        }
    }

    /// Native monitor tick for an eligible armed grant. Re-observes rather than replaying tickets.
    pub(crate) fn poll_authorized_room(
        &self,
        room_id: &str,
        request_id: &str,
    ) -> TaskResult<Option<SubmissionReceipt>> {
        if !self.source_authority.supports_stable_broadcast_id() {
            return Ok(None);
        }
        let Some(observation) = self.observe_native_room(room_id, false)? else {
            return Ok(None);
        };
        let mut state = self
            .source_authority
            .state
            .lock()
            .map_err(|_| state_error())?;
        self.enqueue_authorized_observation(&mut state, observation, request_id)
            .map(Some)
    }

    pub(crate) fn run_authorized_capture(
        &self,
        work: ClaimedWork,
    ) -> TaskResult<CaptureTermination> {
        let observation = self
            .source_authority
            .state
            .lock()
            .map_err(|_| state_error())?
            .queued
            .remove(&work.task.lease.identity.task_id);
        self.recording()?
            .run(work, self.source_authority.clone(), observation)
    }

    fn observe_native_room(
        &self,
        room_id: &str,
        interactive: bool,
    ) -> TaskResult<Option<RecordingObservation>> {
        if !opaque_id(room_id) {
            return Err(unavailable());
        }
        let _slot = self.scheduler.try_reserve_source().ok_or_else(busy)?;
        self.recording()?
            .observe(room_id, self.source_authority.as_ref(), interactive)
    }

    fn enqueue_authorized_observation(
        &self,
        state: &mut VolatileState,
        observation: RecordingObservation,
        request_id: &str,
    ) -> TaskResult<SubmissionReceipt> {
        if !opaque_id(request_id) {
            return Err(stale_observation());
        }
        // Store checks the live authorization and room revision in the same transaction as
        // the claim. Do not hold a provider call under the observation map lock.
        let receipt = self.recording()?.enqueue(&observation, request_id)?;
        let now = self.clock.now_ms();
        state.queued.retain(|_, item| !item.expired(now));
        if receipt.created && state.queued.len() < MAX_TICKETS {
            state.queued.insert(receipt.task_id.clone(), observation);
        }
        Ok(receipt)
    }
}

fn confirmation_hash(room_id: &str, request_id: &str, key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"liveclip-confirmed-session-v1");
    for field in [room_id, request_id, key] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

fn opaque_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn supported_room(room: &RoomIdentity) -> bool {
    room.provider == "direct-hls"
        && (1..=256).contains(&room.room_key.len())
        && room
            .room_key
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn checked_url(url: &str) -> TaskResult<()> {
    let authority = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|body| body.split(['/', '?', '#']).next());
    if url.len() > 8192
        || !authority.is_some_and(|value| !value.is_empty() && !value.contains('@'))
        || url.contains('#')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(unavailable());
    }
    Ok(())
}

fn provider_error(error: TaskError, now: i64) -> TaskError {
    match error.code {
        ErrorCode::SourceRateLimited => rate_limited(
            error
                .retry_at_ms
                .filter(|until| *until > now)
                .unwrap_or_else(|| now.saturating_add(DEFAULT_BACKOFF_MS))
                .min(now.saturating_add(MAX_PROVIDER_BACKOFF_MS)),
        ),
        ErrorCode::SourceAuthorizationRequired => unavailable(),
        ErrorCode::SourceUnavailable
            if crate::liveclip_entry::probe_reason(&error.message).is_some() =>
        {
            error
        }
        _ => fault(
            ErrorCode::SourceUnavailable,
            "liveclip_native_source_unavailable",
            error.retryable,
        ),
    }
}

fn rate_limited(until: i64) -> TaskError {
    let mut error = fault(
        ErrorCode::SourceRateLimited,
        "liveclip_native_source_rate_limited",
        true,
    );
    error.retry_at_ms = Some(until);
    error
}

fn unavailable() -> TaskError {
    fault(
        ErrorCode::SourceAuthorizationRequired,
        "liveclip_source_authorization_unavailable",
        false,
    )
}

fn busy() -> TaskError {
    fault(
        ErrorCode::StorageBusy,
        "liveclip_source_executor_busy",
        true,
    )
}
fn stale_observation() -> TaskError {
    fault(
        ErrorCode::InsufficientEvidence,
        "liveclip_recording_observation_stale",
        false,
    )
}
fn state_error() -> TaskError {
    storage_error("liveclip_source_authorization_lock_failed")
}
