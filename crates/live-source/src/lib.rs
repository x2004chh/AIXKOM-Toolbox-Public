#![forbid(unsafe_code)]

mod hls;
mod net;
mod reader;

pub use reader::{
    HlsLiveProbe, HlsMediaPlaylist, HlsProbeFailure, HlsProbeIssue, HlsReader, ManualHlsReader,
    ManualMediaEvidence,
};
#[cfg(test)]
mod tests;

use liveclip_service::{
    BroadcastIdentity, Clock, ErrorCode, ResolvedSource, SourceCapabilities, SourceObservation,
    SourcePort, SourceQuery, TaskError, TaskResult,
};
use reqwest::{Url, blocking::Client};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use url::Origin;

const PROVIDER: &str = "direct-hls";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    OfflineSimulation,
    PendingVerification,
    NotImplemented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceKind {
    pub provider: &'static str,
    pub requires_authorization: bool,
    pub quality: &'static str,
    pub verification: Verification,
}

pub fn source_kinds() -> impl Iterator<Item = SourceKind> {
    [
        SourceKind {
            provider: "loopback-hls",
            requires_authorization: false,
            quality: "fixture playlist resolution when declared",
            verification: Verification::OfflineSimulation,
        },
        SourceKind {
            provider: PROVIDER,
            requires_authorization: false,
            quality: "source playlist resolution when declared",
            verification: Verification::PendingVerification,
        },
    ]
    .into_iter()
    .chain(
        [
            "douyin",
            "bilibili",
            "kuaishou",
            "generic-web",
            "rednote",
            "weibo",
            "huya",
            "yy",
            "huajiao",
            "baidu",
            "taobao",
            "maoer",
            "bigo",
            "tiktok",
            "youtube",
            "twitch",
            "chzzk",
            "twitcasting",
            "picarto",
            "soop",
            "shopee",
            "other-platforms",
        ]
        .into_iter()
        .map(|provider| SourceKind {
            provider,
            requires_authorization: true,
            quality: "unavailable",
            verification: Verification::NotImplemented,
        }),
    )
}

/// A synchronous HLS source for the service's blocking workers. Share one instance across rooms.
/// A single-origin probe admits at most three playlists, each with at most two redirects.
pub struct HlsSource {
    access: net::Access,
    client: Client,
    clock: Arc<dyn Clock>,
    schedule: Mutex<Schedule>,
}

#[derive(Default)]
struct Schedule {
    rooms: HashMap<String, RoomPoll>,
    origins: HashMap<Origin, OriginPoll>,
}

#[derive(Default)]
struct RoomPoll {
    next_ms: Option<i64>,
    failures: u32,
    in_flight: bool,
}

#[derive(Default)]
struct OriginPoll {
    next_ms: Option<i64>,
    in_flight: bool,
}

impl HlsSource {
    pub fn new(clock: Arc<dyn Clock>) -> TaskResult<Self> {
        Self::with_access(clock, net::Access::Public)
    }

    /// Local integration fixture. Only the IPv4 endpoint 127.0.0.1 is allowed.
    #[cfg(any(test, feature = "loopback-fixture"))]
    pub fn loopback_fixture(clock: Arc<dyn Clock>) -> TaskResult<Self> {
        Self::with_access(clock, net::Access::Fixture)
    }

    fn with_access(clock: Arc<dyn Clock>, access: net::Access) -> TaskResult<Self> {
        Ok(Self {
            access,
            client: net::client().map_err(|_| Issue::Initialization.error(None))?,
            clock,
            schedule: Mutex::default(),
        })
    }

    /// Earliest eligible start for this room and origin, measured by the injected clock.
    pub fn next_poll_at_ms(&self, query: &SourceQuery) -> TaskResult<Option<i64>> {
        let (url, _) = self.validate(query)?;
        let schedule = self
            .schedule
            .lock()
            .map_err(|_| Issue::Initialization.error(None))?;
        let room = schedule
            .rooms
            .get(&query.room.room_key)
            .and_then(|room| room.next_ms);
        let origin = schedule
            .origins
            .get(&url.origin())
            .and_then(|origin| origin.next_ms);
        Ok(room.max(origin))
    }

    fn validate(&self, query: &SourceQuery) -> TaskResult<(Url, Option<u32>)> {
        self.validate_target(query)
            .map_err(|failure| failure.issue.error(None))
    }

    fn validate_target(&self, query: &SourceQuery) -> Result<(Url, Option<u32>), Failure> {
        // Let the fixture drive the host's real room identity without altering Public validation.
        #[cfg(any(test, feature = "loopback-fixture"))]
        let fixture_room =
            matches!(self.access, net::Access::Fixture) && query.room.provider == PROVIDER;
        #[cfg(not(any(test, feature = "loopback-fixture")))]
        let fixture_room = false;
        if query.room.provider != self.capabilities().provider && !fixture_room {
            return Err(Issue::Unsupported.into());
        }
        if query.room.room_key.trim().is_empty() || query.room.room_key.len() > 256 {
            return Err(Issue::InvalidQuery.into());
        }
        if query.source_ref.len() > 8192 {
            return Err(Issue::UnsafeTarget.into());
        }
        let url = Url::parse(&query.source_ref).map_err(|_| Issue::UnsafeTarget)?;
        net::endpoint(&url, self.access)?;
        let ceiling = match query.preferred_quality.as_deref() {
            None | Some("source" | "原画") => None,
            Some(label) => Some(
                label
                    .strip_suffix('p')
                    .unwrap_or(label)
                    .parse::<u32>()
                    .ok()
                    .filter(|&height| height > 0)
                    .ok_or(Issue::InvalidQuery)?,
            ),
        };
        Ok((url, ceiling))
    }

    fn start(&self, room_key: &str, origin_key: &Origin) -> TaskResult<()> {
        let now = self.clock.now_ms();
        let mut schedule = self
            .schedule
            .lock()
            .map_err(|_| Issue::Initialization.error(None))?;
        let room = schedule.rooms.get(room_key);
        let origin = schedule.origins.get(origin_key);
        let next = room
            .and_then(|room| room.next_ms)
            .max(origin.and_then(|origin| origin.next_ms));
        if room.is_some_and(|room| room.in_flight) || origin.is_some_and(|origin| origin.in_flight)
        {
            let next = next.max(Some(now.saturating_add(net::MIN_INTERVAL_MS)));
            return Err(Issue::Deferred.error(next));
        }
        if next.is_some_and(|next| now < next) {
            return Err(Issue::Deferred.error(next));
        }
        schedule
            .rooms
            .entry(room_key.to_owned())
            .or_default()
            .in_flight = true;
        schedule
            .origins
            .entry(origin_key.clone())
            .or_default()
            .in_flight = true;
        Ok(())
    }

    fn finish(
        &self,
        room_key: &str,
        origin_key: &Origin,
        live: bool,
        failure: Option<&Failure>,
    ) -> TaskResult<i64> {
        let now = self.clock.now_ms();
        let server_delay = failure
            .and_then(|failure| failure.retry_after_ms)
            .unwrap_or(0);
        let mut schedule = self
            .schedule
            .lock()
            .map_err(|_| Issue::Initialization.error(None))?;
        let room = schedule
            .rooms
            .get_mut(room_key)
            .expect("room acquired by start");
        let local_delay = if live {
            room.failures = 0;
            net::MIN_INTERVAL_MS
        } else {
            room.failures = room.failures.saturating_add(1);
            (1000_i64 << room.failures.min(6)).min(60_000)
        };
        room.in_flight = false;
        let room_next = now.saturating_add(local_delay.max(server_delay));
        room.next_ms = Some(room_next);
        let origin = schedule
            .origins
            .get_mut(origin_key)
            .expect("origin acquired by start");
        origin.in_flight = false;
        origin.next_ms = Some(now.saturating_add(net::MIN_INTERVAL_MS.max(server_delay)));
        Ok(room_next)
    }

    fn observe_expected(
        &self,
        query: &SourceQuery,
        expected_id: Option<&str>,
        read_final_playlist: bool,
    ) -> TaskResult<SourceObservation> {
        let (url, ceiling) = self.validate(query)?;
        let origin = url.origin();
        let key = &query.room.room_key;
        self.start(key, &origin)?;
        let result = self.probe(url, ceiling, expected_id, read_final_playlist);
        let next = self.finish(
            key,
            &origin,
            matches!(result, Ok(SourceObservation::Live(_))),
            result.as_ref().err(),
        )?;
        result.map_err(|failure| failure.issue.error(Some(next)))
    }

    fn probe(
        &self,
        mut url: Url,
        ceiling: Option<u32>,
        expected_id: Option<&str>,
        read_final_playlist: bool,
    ) -> Result<SourceObservation, Failure> {
        let mut selected_height = None;
        let mut stable_id = None;
        for depth in 1..=hls::MAX_DEPTH {
            let response = net::fetch(&self.client, url, self.access, || self.clock.now_ms())?;
            let net::PlaylistResponse::Playlist {
                url: final_url,
                text,
                broadcast_id,
            } = response
            else {
                return if depth == 1 && expected_id.is_none() {
                    Ok(SourceObservation::Offline)
                } else {
                    Err(Issue::Transport.into())
                };
            };

            if depth == 1 {
                stable_id = broadcast_id;
            } else if broadcast_id.is_some() && broadcast_id != stable_id {
                return Err(Issue::NoEvidence.into());
            }

            let playlist = hls::parse(&text, &final_url, self.access)?;
            match playlist {
                hls::Playlist::Ended(_) if expected_id.is_none() => {
                    return Ok(SourceObservation::Offline);
                }
                hls::Playlist::Ended(_) if !read_final_playlist => {
                    return Err(Issue::Transport.into());
                }
                hls::Playlist::LiveMedia(ref chunks) | hls::Playlist::Ended(ref chunks) => {
                    let id = stable_id.ok_or(Issue::NoEvidence)?;
                    if expected_id.is_some_and(|expected| id != expected) {
                        return Err(Issue::NoEvidence.into());
                    }
                    if chunks.is_empty() {
                        return if matches!(playlist, hls::Playlist::Ended(_)) {
                            Ok(SourceObservation::Offline)
                        } else {
                            Err(Issue::NoEvidence.into())
                        };
                    }
                    return Ok(SourceObservation::Live(ResolvedSource {
                        opaque_handle: final_url.into(),
                        stable_broadcast_id: Some(id),
                        actual_quality: selected_height.map(|height| format!("{height}p")),
                    }));
                }
                hls::Playlist::Master(variants) => {
                    if depth == hls::MAX_DEPTH {
                        return Err(Issue::DepthLimit.into());
                    }
                    let selected = hls::select(variants, ceiling);
                    selected_height = selected.height.or(selected_height);
                    url = selected.url;
                }
            }
        }
        unreachable!("the final playlist is resolved or rejected")
    }
}

impl SourcePort for HlsSource {
    fn capabilities(&self) -> SourceCapabilities {
        let provider = match self.access {
            net::Access::Public => PROVIDER,
            #[cfg(any(test, feature = "loopback-fixture"))]
            net::Access::Fixture => "loopback-hls",
        };
        SourceCapabilities {
            provider: provider.to_owned(),
            requires_authorization: false,
            supports_stable_broadcast_id: true,
        }
    }

    fn observe(&self, query: &SourceQuery) -> TaskResult<SourceObservation> {
        self.observe_expected(query, None, false)
    }

    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<ResolvedSource> {
        let BroadcastIdentity::ProviderStable(expected) = broadcast else {
            return Err(Issue::NoEvidence.error(None));
        };
        match self.observe_expected(query, Some(expected), false)? {
            SourceObservation::Live(source) => Ok(source),
            SourceObservation::Offline => Err(Issue::Transport.error(None)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Issue {
    Initialization,
    InvalidQuery,
    Unsupported,
    UnsafeTarget,
    RedirectLimit,
    DepthLimit,
    BodyLimit,
    ChunkLimit,
    InvalidPlaylist,
    Transport,
    Authorization,
    RateLimit,
    Deferred,
    NoEvidence,
    HeaderInvalid,
    BroadcastConflict,
    RedirectRejected,
    RedirectMalformed,
    DnsLookup,
    AddressRejected,
    Offline,
    Ended,
    EmptyMedia,
    UnsupportedPlaylist,
}

#[derive(Debug)]
struct Failure {
    issue: Issue,
    retry_after_ms: Option<i64>,
}

impl From<Issue> for Failure {
    fn from(issue: Issue) -> Self {
        Self {
            issue,
            retry_after_ms: None,
        }
    }
}

impl Issue {
    fn error(self, retry_at_ms: Option<i64>) -> TaskError {
        let (code, message, retryable) = match self {
            Self::Initialization => (
                ErrorCode::CapabilityUnavailable,
                "HLS source unavailable",
                false,
            ),
            Self::InvalidQuery => (ErrorCode::InvalidInput, "Invalid room or quality", false),
            Self::Unsupported | Self::UnsupportedPlaylist => (
                ErrorCode::CapabilityUnavailable,
                "Source provider unavailable",
                false,
            ),
            Self::UnsafeTarget | Self::RedirectRejected | Self::AddressRejected => (
                ErrorCode::InvalidInput,
                "HLS target violates source policy",
                false,
            ),
            Self::RedirectLimit => (
                ErrorCode::SourceUnavailable,
                "HLS redirect limit reached",
                false,
            ),
            Self::DepthLimit => (
                ErrorCode::SourceUnavailable,
                "HLS playlist depth limit reached",
                false,
            ),
            Self::BodyLimit => (
                ErrorCode::SourceUnavailable,
                "HLS playlist size limit reached",
                false,
            ),
            Self::ChunkLimit => (
                ErrorCode::SourceUnavailable,
                "HLS chunk size limit reached",
                false,
            ),
            Self::InvalidPlaylist | Self::RedirectMalformed => (
                ErrorCode::SourceUnavailable,
                "HLS playlist parse failed",
                true,
            ),
            Self::Transport | Self::DnsLookup | Self::Offline | Self::Ended => (
                ErrorCode::SourceUnavailable,
                "HLS request or stream unavailable",
                true,
            ),
            Self::Authorization => (
                ErrorCode::SourceAuthorizationRequired,
                "HLS access or session rejected",
                false,
            ),
            Self::RateLimit => (
                ErrorCode::SourceRateLimited,
                "HLS origin rate limited the request",
                true,
            ),
            Self::Deferred => (
                ErrorCode::SourceRateLimited,
                "HLS probe deferred by local scheduling",
                true,
            ),
            Self::NoEvidence | Self::HeaderInvalid | Self::BroadcastConflict | Self::EmptyMedia => {
                (
                    ErrorCode::InsufficientEvidence,
                    "HLS lacks matching broadcast or media evidence",
                    true,
                )
            }
        };
        TaskError {
            code,
            message: message.to_owned(),
            retryable,
            retry_at_ms: retry_at_ms.filter(|_| retryable),
        }
    }
}
