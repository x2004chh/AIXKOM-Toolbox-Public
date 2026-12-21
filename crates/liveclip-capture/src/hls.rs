use crate::{error, time_ms};
use liveclip_service::{
    BroadcastIdentity, Clock, ErrorCode, ResolvedSource, SourceQuery, TaskError, TaskResult,
};
use reqwest::{StatusCode, Url, blocking::Client, header::RETRY_AFTER};
use std::io::Read;
use std::time::{Duration, UNIX_EPOCH};

const MAX_PLAYLIST: usize = 256 * 1024;
const MAX_CHUNK: usize = 32 * 1024 * 1024;

/// Background reader for one authorized capture. Apply URL policy and byte limits
/// before reading response bodies. Keep all source handles and URLs private.
pub trait HlsReader: Send + Sync {
    fn confirmed_session_id(&self) -> Option<&str> {
        None
    }

    /// None indicates a confirmed end without unread playlist chunks.
    fn read_playlist(
        &self,
        source: &ResolvedSource,
        max_bytes: usize,
    ) -> TaskResult<Option<ReaderPlaylist>>;

    fn read_chunk(
        &self,
        source: &ResolvedSource,
        chunk_url: &str,
        max_bytes: usize,
    ) -> TaskResult<Vec<u8>>;

    /// Refresh the same room and broadcast. None indicates a confirmed end.
    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<Option<ResolvedSource>>;
}

/// Bytes and the effective base URL of an authorized media playlist.
pub struct ReaderPlaylist {
    pub effective_url: String,
    pub bytes: Vec<u8>,
}

pub(crate) enum ReadPath<'a> {
    Loopback(Hls),
    Authorized(&'a dyn HlsReader),
}

impl ReadPath<'_> {
    pub fn playlist(
        &self,
        source: &ResolvedSource,
        clock: &dyn Clock,
    ) -> TaskResult<Option<Playlist>> {
        match self {
            Self::Loopback(hls) => hls.playlist(&source.opaque_handle, clock).map(Some),
            Self::Authorized(reader) => {
                let Some(playlist) = reader
                    .read_playlist(source, MAX_PLAYLIST)
                    .map_err(reader_error)?
                else {
                    return Ok(None);
                };
                let base = Url::parse(&playlist.effective_url).map_err(|_| unsafe_target())?;
                check_target(&base, &base)?;
                let parsed = parse_bytes(&base, &playlist.bytes, true)?;
                for chunk in &parsed.chunks {
                    check_target(&base, &chunk.url)?;
                }
                Ok(Some(parsed))
            }
        }
    }

    pub fn chunk(
        &self,
        source: &ResolvedSource,
        chunk: &Chunk,
        clock: &dyn Clock,
    ) -> TaskResult<Vec<u8>> {
        let bytes = match self {
            Self::Loopback(hls) => hls.fetch(&chunk.url, MAX_CHUNK, clock, false)?,
            Self::Authorized(reader) => reader
                .read_chunk(source, chunk.url.as_str(), MAX_CHUNK)
                .map_err(reader_error)?,
        };
        if bytes.len() > MAX_CHUNK {
            return Err(oversize());
        }
        if bytes.is_empty()
            || !bytes.len().is_multiple_of(188)
            || bytes
                .as_chunks::<188>()
                .0
                .iter()
                .any(|packet| packet[0] != 0x47)
        {
            return Err(retryable(
                ErrorCode::SourceUnavailable,
                "invalid MPEG-TS segment",
                None,
            ));
        }
        Ok(bytes)
    }
}

pub(crate) struct Hls {
    client: Client,
    origin: Url,
    broadcast_id: String,
}

pub(crate) struct Playlist {
    pub chunks: Vec<Chunk>,
    pub ended: bool,
}

pub(crate) struct Chunk {
    pub url: Url,
    pub sequence: u64,
    pub duration_ms: u64,
    pub discontinuity: bool,
}

impl Hls {
    pub fn new(entry: &str, broadcast_id: &str) -> TaskResult<Self> {
        let origin = Url::parse(entry).map_err(|_| unsafe_url())?;
        if origin.scheme() != "http"
            || origin.host_str() != Some("127.0.0.1")
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.fragment().is_some()
        {
            return Err(unsafe_url());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| error(ErrorCode::CapabilityUnavailable, "HLS client unavailable"))?;
        Ok(Self {
            client,
            origin,
            broadcast_id: broadcast_id.into(),
        })
    }

    pub fn playlist(&self, entry: &str, clock: &dyn Clock) -> TaskResult<Playlist> {
        let url = self.origin.join(entry).map_err(|_| unsafe_url())?;
        let bytes = self.fetch(&url, MAX_PLAYLIST, clock, true)?;
        parse_bytes(&url, &bytes, false)
    }

    fn fetch(
        &self,
        url: &Url,
        limit: usize,
        clock: &dyn Clock,
        playlist: bool,
    ) -> TaskResult<Vec<u8>> {
        if url.origin() != self.origin.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(unsafe_url());
        }
        let response = self
            .client
            .get(url.clone())
            .send()
            .map_err(|_| transport())?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(error(
                    ErrorCode::SourceAuthorizationRequired,
                    "HLS access rejected",
                ));
            }
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                let mut headers = response.headers().get_all(RETRY_AFTER).iter();
                let retry_at = headers
                    .next()
                    .filter(|_| headers.next().is_none())
                    .and_then(|header| header.to_str().ok())
                    .and_then(|value| retry_after(value, clock));
                return Err(retryable(
                    ErrorCode::SourceRateLimited,
                    "HLS origin unavailable",
                    retry_at,
                ));
            }
            status if status.is_redirection() => return Err(unsafe_url()),
            _ => return Err(transport()),
        }
        if playlist {
            let mut ids = response.headers().get_all("X-Live-Broadcast-Id").iter();
            if let Some(id) = ids.next()
                && (id.as_bytes() != self.broadcast_id.as_bytes() || ids.next().is_some())
            {
                return Err(error(
                    ErrorCode::InsufficientEvidence,
                    "HLS playlist broadcast identity changed",
                ));
            }
        }
        let mut body = Vec::new();
        response
            .take(limit as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| transport())?;
        if body.len() > limit {
            return Err(oversize());
        }
        Ok(body)
    }
}

fn parse_bytes(base: &Url, bytes: &[u8], allow_empty_end: bool) -> TaskResult<Playlist> {
    if bytes.len() > MAX_PLAYLIST {
        return Err(oversize());
    }
    parse(
        base,
        std::str::from_utf8(bytes).map_err(|_| invalid_playlist())?,
        allow_empty_end,
    )
}

fn check_target(base: &Url, target: &Url) -> TaskResult<()> {
    if !matches!(target.scheme(), "http" | "https")
        || target.host().is_none()
        || target.origin() != base.origin()
        || !target.username().is_empty()
        || target.password().is_some()
        || target.fragment().is_some()
        || target.port() == Some(0)
        || target.as_str().len() > 8192
    {
        return Err(unsafe_target());
    }
    Ok(())
}

fn unsafe_target() -> TaskError {
    error(ErrorCode::InvalidInput, "HLS target violates reader policy")
}

fn oversize() -> TaskError {
    error(
        ErrorCode::SourceUnavailable,
        "HLS response exceeds size limit",
    )
}

// The adapter's diagnostic can contain private transport details.
pub(crate) fn reader_error(problem: TaskError) -> TaskError {
    let (code, message, retryable) = match problem.code {
        ErrorCode::InvalidInput => return unsafe_target(),
        ErrorCode::SourceRateLimited => (problem.code, "HLS origin rate limited the request", true),
        ErrorCode::SourceAuthorizationRequired => {
            (problem.code, "HLS authorization requires refresh", false)
        }
        ErrorCode::InsufficientEvidence => (
            problem.code,
            "HLS broadcast identity unavailable",
            problem.retryable,
        ),
        ErrorCode::CapabilityUnavailable => (problem.code, "HLS reader unavailable", false),
        _ => (
            ErrorCode::SourceUnavailable,
            "HLS reader request failed",
            problem.retryable,
        ),
    };
    TaskError {
        code,
        message: message.into(),
        retryable,
        retry_at_ms: problem.retry_at_ms.filter(|_| retryable),
    }
}

fn parse(entry: &Url, text: &str, allow_empty_end: bool) -> TaskResult<Playlist> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    if lines.next() != Some("#EXTM3U") {
        return Err(invalid_playlist());
    }
    let mut chunks = Vec::new();
    let mut duration = None;
    let mut sequence = None;
    let mut discontinuity = false;
    let mut ended = false;
    for line in lines {
        if ended && (!line.starts_with('#') || line.starts_with("#EXT")) {
            return Err(invalid_playlist());
        }
        if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if sequence.is_some() || !chunks.is_empty() {
                return Err(invalid_playlist());
            }
            sequence = Some(value.parse::<u64>().map_err(|_| invalid_playlist())?);
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let (seconds, _) = value.split_once(',').ok_or_else(invalid_playlist)?;
            let millis = seconds
                .parse::<f64>()
                .ok()
                .map(|value| (value * 1000.0).round())
                .filter(|value| (1.0..=3_600_000.0).contains(value))
                .ok_or_else(invalid_playlist)? as u64;
            if duration.replace(millis).is_some() {
                return Err(invalid_playlist());
            }
        } else if line == "#EXT-X-DISCONTINUITY" {
            discontinuity = true;
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if line.starts_with("#EXT-X-KEY")
            || line.starts_with("#EXT-X-SESSION-KEY")
            || line.starts_with("#EXT-X-MAP")
            || line.starts_with("#EXT-X-BYTERANGE")
            || line.starts_with("#EXT-X-STREAM-INF")
            || line.starts_with("#EXT-X-SKIP")
            || line.starts_with("#EXT-X-DEFINE")
            || line.starts_with("#EXT-X-GAP")
        {
            return Err(error(
                ErrorCode::CapabilityUnavailable,
                "unsupported HLS playlist feature",
            ));
        } else if !line.starts_with('#') {
            let number = sequence.unwrap_or(0);
            sequence = Some(number.checked_add(1).ok_or_else(invalid_playlist)?);
            chunks.push(Chunk {
                url: entry.join(line).map_err(|_| unsafe_url())?,
                sequence: number,
                duration_ms: duration.take().ok_or_else(invalid_playlist)?,
                discontinuity: std::mem::take(&mut discontinuity),
            });
        }
    }
    if duration.is_some() || (ended && chunks.is_empty() && !allow_empty_end) {
        return Err(invalid_playlist());
    }
    Ok(Playlist { chunks, ended })
}

fn retry_after(value: &str, clock: &dyn Clock) -> Option<i64> {
    let now = time_ms(clock);
    let delta = value
        .parse::<u64>()
        .ok()
        .map(|seconds| seconds.saturating_mul(1000))
        .or_else(|| {
            let end = httpdate::parse_http_date(value)
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?;
            Some(u64::try_from(end.as_millis()).ok()?.saturating_sub(now))
        })?;
    i64::try_from(now.saturating_add(delta.min(300_000))).ok()
}

fn unsafe_url() -> TaskError {
    error(
        ErrorCode::InvalidInput,
        "HLS target is outside the approved loopback origin",
    )
}

fn invalid_playlist() -> TaskError {
    retryable(
        ErrorCode::SourceUnavailable,
        "invalid HLS media playlist",
        None,
    )
}

fn transport() -> TaskError {
    retryable(
        ErrorCode::SourceUnavailable,
        "HLS transport interrupted",
        None,
    )
}

fn retryable(code: ErrorCode, message: &str, retry_at_ms: Option<i64>) -> TaskError {
    TaskError {
        retryable: true,
        retry_at_ms,
        ..error(code, message)
    }
}
