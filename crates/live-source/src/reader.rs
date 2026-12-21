use crate::{Failure, HlsSource, Issue, hls, net};
use liveclip_service::{
    ResolvedSource, RoomIdentity, SourceObservation, SourceQuery, TaskError, TaskResult,
};
use reqwest::Url;
use std::{collections::HashSet, sync::Arc};

/// A reader bound to one authorized room and provider-stable broadcast.
/// Keep the reader and its snapshots in the host's background state.
pub struct HlsReader {
    source: Arc<HlsSource>,
    room: RoomIdentity,
    entry: Url,
    broadcast_id: String,
}

/// Media playlist and its read capability. Chunk requests are restricted to this snapshot.
pub struct HlsMediaPlaylist {
    source: Arc<HlsSource>,
    url: Url,
    text: String,
    chunks: HashSet<Url>,
    broadcast_id: String,
}

impl HlsSource {
    /// Open the selected leaf from an observation of this authorized query.
    /// The trusted caller must pair the observation and query from the same room.
    pub fn open_reader(
        self: &Arc<Self>,
        query: &SourceQuery,
        resolved: &ResolvedSource,
    ) -> TaskResult<HlsReader> {
        let (authorized, _) = self.validate(query)?;
        let entry = net::follow(&authorized, &resolved.opaque_handle, self.access)
            .map_err(|failure| failure.issue.error(None))?;
        let broadcast_id = resolved
            .stable_broadcast_id
            .clone()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| Issue::NoEvidence.error(None))?;
        Ok(HlsReader {
            source: self.clone(),
            room: query.room.clone(),
            entry,
            broadcast_id,
        })
    }
}

impl HlsReader {
    /// Read the leaf again. An ENDLIST snapshot can still contain unread tail chunks.
    pub fn read_playlist(&self, max_bytes: usize) -> TaskResult<HlsMediaPlaylist> {
        let result = self.playlist(max_bytes.min(net::MAX_BODY));
        result.map_err(|failure| read_error(&self.source, failure))
    }

    /// Re-probe with an authorized replacement query for the same room and origin.
    /// Returns None only for a confirmed end with no chunks in the final playlist.
    pub fn refresh(&self, query: &SourceQuery) -> TaskResult<Option<(Self, ResolvedSource)>> {
        if query.room != self.room {
            return Err(Issue::InvalidQuery.error(None));
        }
        let (authorized, _) = self.source.validate(query)?;
        if authorized.origin() != self.entry.origin() {
            return Err(Issue::UnsafeTarget.error(None));
        }
        let observation = self
            .source
            .observe_expected(query, Some(&self.broadcast_id), true)?;
        match observation {
            SourceObservation::Live(resolved) => {
                Ok(Some((self.source.open_reader(query, &resolved)?, resolved)))
            }
            SourceObservation::Offline => Ok(None),
        }
    }

    fn playlist(&self, limit: usize) -> Result<HlsMediaPlaylist, Failure> {
        let source = &self.source;
        let (url, response) =
            net::request(&source.client, self.entry.clone(), source.access, || {
                source.clock.now_ms()
            })?
            .ok_or(Issue::Transport)?;
        net::check_broadcast(response.headers(), &url, source.access, &self.broadcast_id)?;
        let text = String::from_utf8(net::read_body(response, limit)?)
            .map_err(|_| Issue::InvalidPlaylist)?;
        let chunks = match hls::parse(&text, &url, source.access)? {
            hls::Playlist::LiveMedia(chunks) | hls::Playlist::Ended(chunks) => chunks,
            hls::Playlist::Master(_) => return Err(Issue::InvalidPlaylist.into()),
        };
        Ok(HlsMediaPlaylist {
            source: source.clone(),
            url,
            text,
            chunks: chunks.into_iter().collect(),
            broadcast_id: self.broadcast_id.clone(),
        })
    }
}

impl HlsMediaPlaylist {
    /// Effective playlist URL after checked same-origin redirects. Contains private source data.
    pub fn effective_url(&self) -> &str {
        self.url.as_str()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Read a URI advertised by this snapshot, resolving relative URIs against its effective URL.
    pub fn read_chunk(&self, reference: &str, max_bytes: usize) -> TaskResult<Vec<u8>> {
        self.chunk(reference, max_bytes.min(net::MAX_CHUNK))
            .map_err(|failure| read_error(&self.source, failure))
    }

    fn chunk(&self, reference: &str, limit: usize) -> Result<Vec<u8>, Failure> {
        let source = &self.source;
        let url = net::follow(&self.url, reference, source.access)?;
        if !self.chunks.contains(&url) {
            return Err(Issue::UnsafeTarget.into());
        }
        let (url, response) =
            net::request(&source.client, url, source.access, || source.clock.now_ms())?
                .ok_or(Issue::Transport)?;
        net::check_broadcast(response.headers(), &url, source.access, &self.broadcast_id)?;
        net::read_body(response, limit).map_err(|failure| {
            if matches!(failure.issue, Issue::BodyLimit) {
                Issue::ChunkLimit.into()
            } else {
                failure
            }
        })
    }
}

fn read_error(source: &HlsSource, failure: Failure) -> TaskError {
    let retry_at = failure
        .retry_after_ms
        .map(|delay| source.clock.now_ms().saturating_add(delay));
    failure.issue.error(retry_at)
}

#[derive(Debug)]
pub enum HlsLiveProbe {
    ProviderStable(StableMediaEvidence),
    WithoutStableId(ManualMediaEvidence),
}

pub struct StableMediaEvidence(ResolvedSource);

impl std::fmt::Debug for StableMediaEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StableMediaEvidence")
    }
}

impl StableMediaEvidence {
    pub fn into_source(self) -> ResolvedSource {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HlsProbeIssue {
    Offline,
    Ended,
    EmptyMedia,
    InvalidQuery,
    InvalidPlaylist,
    UnsupportedPlaylist,
    BroadcastHeaderInvalid,
    BroadcastIdentityConflict,
    RedirectRejected,
    DnsLookupFailed,
    AddressRejected,
    AuthorizationRequired,
    RateLimited,
    Unavailable,
}

#[derive(Debug)]
pub struct HlsProbeFailure {
    pub issue: HlsProbeIssue,
    pub error: TaskError,
}

impl HlsProbeFailure {
    fn new(issue: Issue, at: Option<i64>) -> Self {
        let kind = match issue {
            Issue::Offline => HlsProbeIssue::Offline,
            Issue::Ended => HlsProbeIssue::Ended,
            Issue::EmptyMedia => HlsProbeIssue::EmptyMedia,
            Issue::InvalidQuery => HlsProbeIssue::InvalidQuery,
            Issue::InvalidPlaylist => HlsProbeIssue::InvalidPlaylist,
            Issue::UnsupportedPlaylist => HlsProbeIssue::UnsupportedPlaylist,
            Issue::HeaderInvalid => HlsProbeIssue::BroadcastHeaderInvalid,
            Issue::BroadcastConflict => HlsProbeIssue::BroadcastIdentityConflict,
            Issue::RedirectLimit | Issue::RedirectRejected | Issue::RedirectMalformed => {
                HlsProbeIssue::RedirectRejected
            }
            Issue::DnsLookup => HlsProbeIssue::DnsLookupFailed,
            Issue::UnsafeTarget | Issue::AddressRejected => HlsProbeIssue::AddressRejected,
            Issue::Authorization => HlsProbeIssue::AuthorizationRequired,
            Issue::Deferred | Issue::RateLimit => HlsProbeIssue::RateLimited,
            _ => HlsProbeIssue::Unavailable,
        };
        Self {
            issue: kind,
            error: issue.error(at),
        }
    }

    fn input(error: TaskError) -> Self {
        let issue = if error.code == liveclip_service::ErrorCode::SourceRateLimited {
            HlsProbeIssue::RateLimited
        } else {
            HlsProbeIssue::Unavailable
        };
        Self { issue, error }
    }
}

/// Private leaf and playlist evidence. Never serialize its contents.
pub struct ManualMediaEvidence {
    room: RoomIdentity,
    url: Url,
    text: String,
    quality: Option<String>,
    chunks: Vec<Url>,
}

impl std::fmt::Debug for ManualMediaEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ManualMediaEvidence")
    }
}

impl HlsSource {
    /// Explicit native probe. Missing broadcast evidence can qualify only on this path.
    pub fn probe_live_hls(&self, query: &SourceQuery) -> Result<HlsLiveProbe, HlsProbeFailure> {
        let (mut url, ceiling) = self
            .validate_target(query)
            .map_err(|failure| HlsProbeFailure::new(failure.issue, None))?;
        let origin = url.origin();
        let room = &query.room;
        self.start(&room.room_key, &origin)
            .map_err(HlsProbeFailure::input)?;
        let result = (|| {
            let mut stable_id = None;
            let mut height = None;
            for depth in 1..=hls::MAX_DEPTH {
                let net::PlaylistResponse::Playlist {
                    url: final_url,
                    text,
                    broadcast_id,
                } = net::fetch(&self.client, url, self.access, || self.clock.now_ms())?
                else {
                    return Err(if depth == 1 {
                        Issue::Offline
                    } else {
                        Issue::Transport
                    }
                    .into());
                };
                if depth == 1 {
                    stable_id = broadcast_id;
                } else if broadcast_id.is_some() && broadcast_id != stable_id {
                    return Err(Issue::BroadcastConflict.into());
                }
                match hls::parse(&text, &final_url, self.access)? {
                    hls::Playlist::Master(variants) => {
                        if depth == hls::MAX_DEPTH {
                            return Err(Issue::DepthLimit.into());
                        }
                        let selected = hls::select(variants, ceiling);
                        height = selected.height.or(height);
                        url = selected.url;
                    }
                    hls::Playlist::Ended(_) => return Err(Issue::Ended.into()),
                    hls::Playlist::LiveMedia(chunks) if chunks.is_empty() => {
                        return Err(Issue::EmptyMedia.into());
                    }
                    hls::Playlist::LiveMedia(chunks) => {
                        if stable_id.is_none()
                            && text.lines().map(str::trim).any(manual_unsupported_tag)
                        {
                            return Err(Issue::UnsupportedPlaylist.into());
                        }
                        let quality = height.map(|height| format!("{height}p"));
                        return Ok(match stable_id {
                            Some(id) => {
                                HlsLiveProbe::ProviderStable(StableMediaEvidence(ResolvedSource {
                                    opaque_handle: final_url.into(),
                                    stable_broadcast_id: Some(id),
                                    actual_quality: quality,
                                }))
                            }
                            None => HlsLiveProbe::WithoutStableId(ManualMediaEvidence {
                                room: room.clone(),
                                url: final_url,
                                text,
                                quality,
                                chunks,
                            }),
                        });
                    }
                }
            }
            unreachable!("finite HLS depth")
        })();
        let next = self
            .finish(
                &room.room_key,
                &origin,
                result.is_ok(),
                result.as_ref().err(),
            )
            .map_err(HlsProbeFailure::input)?;
        result.map_err(|failure| HlsProbeFailure::new(failure.issue, Some(next)))
    }

    pub fn open_manual_reader(
        self: &Arc<Self>,
        query: &SourceQuery,
        evidence: &ManualMediaEvidence,
    ) -> TaskResult<ManualHlsReader> {
        let (entry, _) = self.validate(query)?;
        if evidence.room != query.room || evidence.url.origin() != entry.origin() {
            return Err(continuity());
        }
        Ok(ManualHlsReader {
            source: self.clone(),
            room: query.room.clone(),
            leaf: evidence.url.clone(),
            quality: evidence.quality.clone(),
            window: ManualWindow::parse(&evidence.text, &evidence.chunks)?,
            text: evidence.text.clone(),
            anchor: None,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ManualChunk {
    sequence: u64,
    epoch: u64,
    url: Url,
}

struct ManualWindow {
    chunks: Vec<ManualChunk>,
}

impl ManualWindow {
    fn parse(text: &str, urls: &[Url]) -> TaskResult<Self> {
        let mut sequence = None;
        let mut epoch = 0_u64;
        let mut epoch_declared = false;
        let mut discontinuity = false;
        let mut chunks = Vec::with_capacity(urls.len());
        let mut seen = HashSet::with_capacity(urls.len());
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                if sequence.is_some() || !chunks.is_empty() {
                    return Err(continuity());
                }
                sequence = Some(value.parse::<u64>().map_err(|_| continuity())?);
            } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                if epoch_declared || discontinuity || !chunks.is_empty() {
                    return Err(continuity());
                }
                epoch = value.parse().map_err(|_| continuity())?;
                epoch_declared = true;
            } else if line == "#EXT-X-DISCONTINUITY" {
                epoch = epoch.checked_add(1).ok_or_else(continuity)?;
                discontinuity = true;
            } else if manual_unsupported_tag(line) {
                return Err(continuity());
            } else if !line.starts_with('#') {
                let number = sequence.ok_or_else(continuity)?;
                sequence = Some(number.checked_add(1).ok_or_else(continuity)?);
                let url = urls.get(chunks.len()).ok_or_else(continuity)?.clone();
                if !seen.insert(&urls[chunks.len()]) {
                    return Err(continuity());
                }
                chunks.push(ManualChunk {
                    sequence: number,
                    epoch,
                    url,
                });
            }
        }
        if chunks.is_empty() || chunks.len() != urls.len() {
            return Err(continuity());
        }
        Ok(Self { chunks })
    }

    fn first(&self) -> u64 {
        self.chunks[0].sequence
    }

    fn last(&self) -> &ManualChunk {
        self.chunks.last().expect("validated nonempty playlist")
    }
}

/// One native, single-session reader. Only URLs advertised by a checked snapshot can be read.
pub struct ManualHlsReader {
    source: Arc<HlsSource>,
    room: RoomIdentity,
    leaf: Url,
    quality: Option<String>,
    window: ManualWindow,
    text: String,
    anchor: Option<(ManualChunk, [u8; 32])>,
}

type Fingerprint = fn(&[u8]) -> [u8; 32];

impl ManualHlsReader {
    pub fn resolved_source(&self) -> ResolvedSource {
        ResolvedSource {
            opaque_handle: self.leaf.as_str().to_owned(),
            stable_broadcast_id: None,
            actual_quality: self.quality.clone(),
        }
    }

    pub fn playlist_text(&self) -> &str {
        &self.text
    }

    pub fn prime(
        &mut self,
        digest: Fingerprint,
        guard: impl Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        let chunk = self.window.last().clone();
        let bytes = self.fetch_chunk(&chunk, net::MAX_CHUNK, &guard)?;
        self.anchor = Some((chunk, digest(&bytes)));
        Ok(())
    }

    pub fn revalidate(
        &mut self,
        query: &SourceQuery,
        digest: Fingerprint,
        guard: impl Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        if query.room != self.room {
            return Err(continuity());
        }
        guard()?;
        let result = self.source.probe_live_hls(query);
        guard()?;
        let evidence = match result {
            Ok(HlsLiveProbe::WithoutStableId(evidence)) => evidence,
            Err(failure)
                if matches!(
                    failure.issue,
                    HlsProbeIssue::RateLimited
                        | HlsProbeIssue::Unavailable
                        | HlsProbeIssue::AuthorizationRequired
                        | HlsProbeIssue::DnsLookupFailed
                ) =>
            {
                return Err(failure.error);
            }
            _ => return Err(continuity()),
        };
        if evidence.url != self.leaf || evidence.quality != self.quality {
            return Err(continuity());
        }
        let window = ManualWindow::parse(&evidence.text, &evidence.chunks)?;
        self.accept(window, evidence.text, digest, &guard)
    }

    pub fn read_playlist(
        &mut self,
        max_bytes: usize,
        digest: Fingerprint,
        guard: impl Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        guard()?;
        let loaded = (|| -> Result<_, Failure> {
            let source = &self.source;
            let (url, response) =
                net::request(&source.client, self.leaf.clone(), source.access, || {
                    source.clock.now_ms()
                })?
                .ok_or(Issue::Transport)?;
            if url != self.leaf
                || net::has_trusted_broadcast_header(response.headers(), &url, source.access)
            {
                return Err(Issue::BroadcastConflict.into());
            }
            let text = String::from_utf8(net::read_body(response, max_bytes.min(net::MAX_BODY))?)
                .map_err(|_| Issue::InvalidPlaylist)?;
            let chunks = match hls::parse(&text, &url, source.access)? {
                hls::Playlist::LiveMedia(chunks) | hls::Playlist::Ended(chunks) => chunks,
                hls::Playlist::Master(_) => return Err(Issue::BroadcastConflict.into()),
            };
            Ok((text, chunks))
        })();
        guard()?;
        let (text, chunks) = loaded.map_err(|failure| {
            if matches!(
                failure.issue,
                Issue::BroadcastConflict | Issue::InvalidPlaylist
            ) {
                continuity()
            } else {
                read_error(&self.source, failure)
            }
        })?;
        let window = ManualWindow::parse(&text, &chunks)?;
        self.accept(window, text, digest, &guard)
    }

    fn accept(
        &mut self,
        window: ManualWindow,
        text: String,
        digest: Fingerprint,
        guard: &impl Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        let (anchor, fingerprint) = self.anchor.as_ref().ok_or_else(continuity)?;
        if window.chunks.len() < self.window.chunks.len()
            || window.first() < self.window.first()
            || window.last().sequence < self.window.last().sequence
            || !window.chunks.contains(anchor)
        {
            return Err(continuity());
        }
        for current in &window.chunks {
            if let Some(old) = current
                .sequence
                .checked_sub(self.window.first())
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.window.chunks.get(index))
                && old != current
            {
                return Err(continuity());
            }
        }
        let actual = self.fetch_chunk(anchor, net::MAX_CHUNK, guard)?;
        if &digest(&actual) != fingerprint {
            return Err(continuity());
        }
        self.window = window;
        self.text = text;
        Ok(())
    }

    pub fn read_chunk(
        &mut self,
        reference: &str,
        limit: usize,
        digest: Fingerprint,
        guard: impl Fn() -> TaskResult<()>,
    ) -> TaskResult<Vec<u8>> {
        let url = net::follow(&self.leaf, reference, self.source.access)
            .map_err(|failure| read_error(&self.source, failure))?;
        let chunk = self
            .window
            .chunks
            .iter()
            .find(|chunk| chunk.url == url)
            .ok_or_else(continuity)?
            .clone();
        let bytes = self.fetch_chunk(&chunk, limit.min(net::MAX_CHUNK), &guard)?;
        let fingerprint = digest(&bytes);
        if let Some((anchor, expected)) = &self.anchor
            && chunk == *anchor
            && fingerprint != *expected
        {
            return Err(continuity());
        }
        if self
            .anchor
            .as_ref()
            .is_none_or(|(anchor, _)| anchor.sequence <= chunk.sequence)
        {
            self.anchor = Some((chunk, fingerprint));
        }
        Ok(bytes)
    }

    fn fetch_chunk(
        &self,
        chunk: &ManualChunk,
        limit: usize,
        guard: &impl Fn() -> TaskResult<()>,
    ) -> TaskResult<Vec<u8>> {
        guard()?;
        let source = &self.source;
        let result = (|| -> Result<_, Failure> {
            let (url, response) =
                net::request(&source.client, chunk.url.clone(), source.access, || {
                    source.clock.now_ms()
                })?
                .ok_or(Issue::Transport)?;
            if net::has_trusted_broadcast_header(response.headers(), &url, source.access) {
                return Err(Issue::BroadcastConflict.into());
            }
            net::read_body(response, limit)
        })();
        guard()?;
        let bytes = result.map_err(|failure| {
            if matches!(failure.issue, Issue::BroadcastConflict) {
                continuity()
            } else {
                read_error(source, failure)
            }
        })?;
        if bytes.is_empty() {
            return Err(continuity());
        }
        Ok(bytes)
    }
}

fn continuity() -> TaskError {
    TaskError {
        code: liveclip_service::ErrorCode::InsufficientEvidence,
        message: "HLS confirmed session continuity unproven".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

fn manual_unsupported_tag(line: &str) -> bool {
    [
        "#EXT-X-KEY",
        "#EXT-X-SESSION-KEY",
        "#EXT-X-MAP",
        "#EXT-X-BYTERANGE",
        "#EXT-X-SKIP",
        "#EXT-X-DEFINE",
        "#EXT-X-GAP",
    ]
    .iter()
    .any(|tag| line.starts_with(tag))
}
