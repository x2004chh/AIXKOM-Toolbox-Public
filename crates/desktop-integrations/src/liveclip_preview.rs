use crate::media::byte_range;
use http::{HeaderName, HeaderValue, Method, StatusCode, header};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::windows::fs::MetadataExt,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_TICKETS: usize = 32;
const MAX_TRANSFERS: usize = 4;
const MAX_HEADERS: usize = 8192;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TICKET_LIFETIME: Duration = Duration::from_secs(300);
const REPARSE_POINT: u32 = 0x400;
const ROUTE: &str = "/liveclip/preview/";

#[derive(Clone, Copy)]
pub enum VideoFormat {
    Mp4,
    MpegTs,
}

impl VideoFormat {
    fn mime(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::MpegTs => "video/mp2t",
        }
    }
}

pub struct PreviewTicket {
    id: Uuid,
    url: String,
}

impl PreviewTicket {
    pub fn url(&self) -> &str {
        &self.url
    }
}

struct Asset {
    file: Mutex<File>,
    _guard: Box<dyn Send + Sync>,
    length: usize,
    format: VideoFormat,
    deadline: Instant,
    revoked: AtomicBool,
}

impl Asset {
    fn available(&self) -> bool {
        !self.revoked.load(Ordering::Acquire) && Instant::now() < self.deadline
    }
}

struct Server {
    origin: String,
    authority: String,
    lifetime: Duration,
    tickets: Mutex<BTreeMap<Uuid, Arc<Asset>>>,
    closing: AtomicBool,
}

impl Server {
    fn tickets(&self) -> MutexGuard<'_, BTreeMap<Uuid, Arc<Asset>>> {
        self.tickets
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn prune(&self) {
        self.tickets().retain(|_, asset| asset.available());
    }

    fn revoke(&self, id: Uuid) {
        if let Some(asset) = self.tickets().remove(&id) {
            asset.revoked.store(true, Ordering::Release);
        }
    }
}

pub struct LiveClipPreview {
    address: SocketAddr,
    state: Arc<Server>,
    listener: Option<JoinHandle<()>>,
}

impl LiveClipPreview {
    pub fn bind(origin: &str, lifetime: Duration) -> io::Result<Self> {
        let uri = origin
            .parse::<http::Uri>()
            .map_err(|_| invalid("invalid preview origin"))?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri.host().is_none()
            || uri
                .path_and_query()
                .is_some_and(|value| value.as_str() != "/")
            || origin.ends_with('/')
            || origin.contains('@')
        {
            return Err(invalid("expected an HTTP origin without a path"));
        }
        if lifetime.is_zero() || lifetime > MAX_TICKET_LIFETIME {
            return Err(invalid("invalid preview ticket lifetime"));
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let state = Arc::new(Server {
            authority: address.to_string(),
            origin: origin.to_owned(),
            lifetime,
            tickets: Mutex::new(BTreeMap::new()),
            closing: AtomicBool::new(false),
        });
        let server = state.clone();
        let listener = thread::Builder::new()
            .name("liveclip-preview".into())
            .spawn(move || {
                listen(listener, &server);
            })?;
        Ok(Self {
            address,
            state,
            listener: Some(listener),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The caller authorizes the sealed media and transfers an already opened read-only handle.
    pub fn publish(&self, file: File, format: VideoFormat) -> io::Result<PreviewTicket> {
        self.publish_guarded(file, format, ())
    }

    pub fn publish_guarded(
        &self,
        file: File,
        format: VideoFormat,
        guard: impl Send + Sync + 'static,
    ) -> io::Result<PreviewTicket> {
        let metadata = file.metadata()?;
        let length =
            usize::try_from(metadata.len()).map_err(|_| invalid("preview length overflow"))?;
        if !metadata.is_file() || metadata.file_attributes() & REPARSE_POINT != 0 || length == 0 {
            return Err(invalid("preview requires a nonempty ordinary file"));
        }
        let mut tickets = self.state.tickets();
        tickets.retain(|_, asset| asset.available());
        if tickets.len() >= MAX_TICKETS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "preview ticket limit",
            ));
        }
        let id = Uuid::new_v4();
        tickets.insert(
            id,
            Arc::new(Asset {
                file: Mutex::new(file),
                _guard: Box::new(guard),
                length,
                format,
                deadline: Instant::now() + self.state.lifetime,
                revoked: AtomicBool::new(false),
            }),
        );
        Ok(PreviewTicket {
            id,
            url: format!("http://{}{ROUTE}{}", self.address, id.simple()),
        })
    }

    /// The resolver rechecks the stable resource identity and authorization outside HTTP.
    pub fn refresh(
        &self,
        old: &PreviewTicket,
        resolve: impl FnOnce() -> io::Result<(File, VideoFormat)>,
    ) -> io::Result<PreviewTicket> {
        self.revoke(old);
        let (file, format) = resolve()?;
        self.publish(file, format)
    }

    pub fn revoke(&self, ticket: &PreviewTicket) {
        self.state.revoke(ticket.id);
    }
}

impl Drop for LiveClipPreview {
    fn drop(&mut self) {
        self.state.closing.store(true, Ordering::Release);
        self.state.tickets().clear();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn listen(listener: TcpListener, state: &Arc<Server>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let mut next_prune = Instant::now();
    while !state.closing.load(Ordering::Acquire) {
        let mut index = 0;
        while index < workers.len() {
            if workers[index].is_finished() {
                let _ = workers.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
        if Instant::now() >= next_prune {
            state.prune();
            next_prune = Instant::now() + Duration::from_secs(1);
        }
        match listener.accept() {
            Ok((socket, _)) if workers.len() < MAX_TRANSFERS => {
                let state = state.clone();
                if let Ok(worker) = thread::Builder::new().spawn(move || {
                    let _ = serve(socket, &state);
                }) {
                    workers.push(worker);
                }
            }
            Ok((socket, _)) => {
                if socket.set_nonblocking(true).is_ok() {
                    let _ = (&socket).write(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    drop(listener);
    for worker in workers {
        let _ = worker.join();
    }
}

struct Request {
    method: Method,
    target: String,
    headers: http::HeaderMap,
}

impl Request {
    fn parse(head: &str) -> Option<Self> {
        let mut lines = head.split("\r\n");
        let mut line = lines.next()?.split(' ');
        let method = Method::from_bytes(line.next()?.as_bytes()).ok()?;
        let target = line.next()?.to_owned();
        if line.next()? != "HTTP/1.1" || line.next().is_some() || !target.starts_with('/') {
            return None;
        }
        let mut headers = http::HeaderMap::new();
        for line in lines {
            let (name, value) = line.split_once(':')?;
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            let value = HeaderValue::from_str(value.trim_matches([' ', '\t'])).ok()?;
            if [
                header::HOST,
                header::ORIGIN,
                header::RANGE,
                header::IF_RANGE,
                header::CONTENT_LENGTH,
            ]
            .contains(&name)
                && headers.contains_key(&name)
            {
                return None;
            }
            headers.append(name, value);
        }
        if headers.contains_key(header::TRANSFER_ENCODING)
            || headers
                .get(header::CONTENT_LENGTH)
                .is_some_and(|value| value != "0")
        {
            return None;
        }
        Some(Self {
            method,
            target,
            headers,
        })
    }
}

fn read_request(socket: &mut TcpStream) -> io::Result<Option<Request>> {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0; 1024];
    while head.len() < MAX_HEADERS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        socket.set_read_timeout(Some(remaining))?;
        let read = socket.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        let start = head.len().saturating_sub(3);
        head.extend_from_slice(&chunk[..read]);
        if let Some(length) = head[start..]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
        {
            let end = start + length;
            if end + 4 != head.len() || head.len() > MAX_HEADERS {
                return Ok(None);
            }
            return Ok(std::str::from_utf8(&head[..end])
                .ok()
                .and_then(Request::parse));
        }
    }
    Ok(None)
}

fn respond(
    socket: &mut TcpStream,
    status: StatusCode,
    cors: Option<&str>,
    headers: &[(&str, &str)],
) -> io::Result<()> {
    write!(
        socket,
        "HTTP/1.1 {} {}\r\nConnection: close\r\nCache-Control: private, no-store\r\nX-Content-Type-Options: nosniff\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    )?;
    if let Some(origin) = cors {
        write!(
            socket,
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Expose-Headers: Accept-Ranges, Content-Range, ETag\r\nVary: Origin\r\n"
        )?;
    }
    for (name, value) in headers {
        write!(socket, "{name}: {value}\r\n")?;
    }
    socket.write_all(b"\r\n")
}

fn empty(socket: &mut TcpStream, status: StatusCode, cors: Option<&str>) -> io::Result<()> {
    respond(socket, status, cors, &[("Content-Length", "0")])
}

fn serve(mut socket: TcpStream, state: &Server) -> io::Result<()> {
    socket.set_write_timeout(Some(IO_TIMEOUT))?;
    let Some(request) = read_request(&mut socket)? else {
        return empty(&mut socket, StatusCode::BAD_REQUEST, None);
    };
    if request
        .headers
        .get(header::HOST)
        .is_none_or(|value| value != state.authority.as_str())
    {
        return empty(&mut socket, StatusCode::BAD_REQUEST, None);
    }
    let cors = match request.headers.get(header::ORIGIN) {
        Some(origin) if origin == state.origin.as_str() => Some(state.origin.as_str()),
        Some(_) => return empty(&mut socket, StatusCode::FORBIDDEN, None),
        None => None,
    };
    if request.method != Method::GET && request.method != Method::HEAD {
        return respond(
            &mut socket,
            StatusCode::METHOD_NOT_ALLOWED,
            cors,
            &[("Content-Length", "0"), ("Allow", "GET, HEAD")],
        );
    }
    let id = request
        .target
        .strip_prefix(ROUTE)
        .filter(|key| key.len() == 32)
        .and_then(|key| Uuid::try_parse(key).ok());
    let Some(id) = id else {
        return empty(&mut socket, StatusCode::NOT_FOUND, cors);
    };
    let asset = state.tickets().get(&id).cloned();
    let Some(asset) = asset.filter(|asset| asset.available()) else {
        state.revoke(id);
        return empty(&mut socket, StatusCode::NOT_FOUND, cors);
    };
    let etag = format!("\"{}\"", id.simple());
    let mut span = 0..asset.length;
    let mut status = StatusCode::OK;
    let mut headers = vec![
        ("Accept-Ranges", "bytes"),
        ("Content-Type", asset.format.mime()),
        ("ETag", etag.as_str()),
    ];
    let requested_range = request.headers.get(header::RANGE).filter(|_| {
        request.method == Method::GET
            && request
                .headers
                .get(header::IF_RANGE)
                .is_none_or(|value| value == etag.as_str())
    });
    let range_description;
    if let Some(raw) = requested_range {
        let Some(range) = raw
            .to_str()
            .ok()
            .and_then(|raw| byte_range(raw, asset.length))
        else {
            return respond(
                &mut socket,
                StatusCode::RANGE_NOT_SATISFIABLE,
                cors,
                &[
                    ("Content-Length", "0"),
                    ("Content-Range", &format!("bytes */{}", asset.length)),
                    ("Accept-Ranges", "bytes"),
                ],
            );
        };
        range_description = format!("bytes {}-{}/{}", range.start, range.end - 1, asset.length);
        headers.push(("Content-Range", &range_description));
        span = range;
        status = StatusCode::PARTIAL_CONTENT;
    }
    let length = span.len().to_string();
    headers.push(("Content-Length", &length));
    respond(&mut socket, status, cors, &headers)?;
    if request.method == Method::HEAD {
        return Ok(());
    }
    let deadline = Instant::now() + TRANSFER_TIMEOUT;
    let mut buffer = [0; 64 * 1024];
    let mut offset = span.start;
    while offset < span.end
        && asset.available()
        && !state.closing.load(Ordering::Acquire)
        && Instant::now() < deadline
    {
        let count = (span.end - offset).min(buffer.len());
        if let Err(error) = read_chunk(&asset, offset, &mut buffer[..count]) {
            state.revoke(id);
            return Err(error);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        socket.set_write_timeout(Some(remaining.min(IO_TIMEOUT)))?;
        socket.write_all(&buffer[..count])?;
        offset += count;
    }
    Ok(())
}

fn read_chunk(asset: &Asset, offset: usize, buffer: &mut [u8]) -> io::Result<()> {
    let mut file = asset
        .file
        .lock()
        .map_err(|_| io::Error::other("preview file lock poisoned"))?;
    file.seek(SeekFrom::Start(offset as u64))?;
    file.read_exact(buffer)
}
