use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    net::TcpStream,
    path::Path,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};
use tauri_plugin_aixkom_assets::liveclip_preview::{LiveClipPreview, PreviewTicket, VideoFormat};
use tempfile::tempdir;

const ORIGIN: &str = "http://tauri.localhost";

fn preview() -> io::Result<LiveClipPreview> {
    LiveClipPreview::bind(ORIGIN, Duration::from_secs(300))
}

fn request(
    service: &LiveClipPreview,
    target: &str,
    method: &str,
    host: &str,
    headers: &str,
) -> io::Result<Reply> {
    let mut stream = TcpStream::connect(service.address())?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\n{headers}\r\n"
    )?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes)?;
    let end = bytes
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .expect("HTTP headers");
    let head = std::str::from_utf8(&bytes[..end]).unwrap().to_owned();
    Ok(Reply {
        head,
        body: bytes.split_off(end + 4),
    })
}

struct Reply {
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn status(&self) -> u16 {
        self.head
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

fn get(
    service: &LiveClipPreview,
    ticket: &PreviewTicket,
    method: &str,
    headers: &str,
) -> io::Result<Reply> {
    let authority = service.address().to_string();
    let prefix = format!("http://{authority}");
    request(
        service,
        ticket.url().strip_prefix(&prefix).unwrap(),
        method,
        &authority,
        headers,
    )
}

fn publish(service: &LiveClipPreview, path: &Path, bytes: &[u8]) -> io::Result<PreviewTicket> {
    fs::write(path, bytes)?;
    service.publish(File::open(path)?, VideoFormat::Mp4)
}

#[test]
fn serves_get_head_ranges_and_if_range() -> io::Result<()> {
    let root = tempdir()?;
    let service = preview()?;
    assert!(service.address().ip().is_loopback() && service.address().is_ipv4());
    let ticket = publish(&service, &root.path().join("sealed.mp4"), b"0123456789")?;

    let reply = get(
        &service,
        &ticket,
        "GET",
        "Origin: http://tauri.localhost\r\n",
    )?;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.body, b"0123456789");
    assert_eq!(reply.header("Content-Type"), Some("video/mp4"));
    assert_eq!(reply.header("Content-Length"), Some("10"));
    assert_eq!(reply.header("Accept-Ranges"), Some("bytes"));
    assert_eq!(reply.header("Access-Control-Allow-Origin"), Some(ORIGIN));
    assert_eq!(reply.header("Cache-Control"), Some("private, no-store"));
    let etag = reply.header("ETag").unwrap();

    for (range, content_range, body) in [
        ("2-4", "bytes 2-4/10", "234"),
        ("8-", "bytes 8-9/10", "89"),
        ("-3", "bytes 7-9/10", "789"),
        ("8-999", "bytes 8-9/10", "89"),
        ("-99", "bytes 0-9/10", "0123456789"),
    ] {
        let reply = get(
            &service,
            &ticket,
            "GET",
            &format!("Range: bytes={range}\r\nIf-Range: {etag}\r\n"),
        )?;
        assert_eq!(reply.status(), 206);
        assert_eq!(reply.header("Content-Range"), Some(content_range));
        assert_eq!(
            reply
                .header("Content-Length")
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            body.len()
        );
        assert_eq!(reply.body, body.as_bytes());
    }
    let reply = get(
        &service,
        &ticket,
        "GET",
        "Range: bytes=2-4\r\nIf-Range: \"old\"\r\n",
    )?;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.body, b"0123456789");
    let reply = get(&service, &ticket, "HEAD", "Range: bytes=2-4\r\n")?;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.header("Content-Length"), Some("10"));
    assert_eq!(reply.header("Content-Range"), None);
    assert!(reply.body.is_empty());

    for range in [
        "bytes=0-2,4-5",
        "bytes=-0",
        "bytes=99-",
        "bytes=5-2",
        "items=0-1",
    ] {
        let reply = get(&service, &ticket, "GET", &format!("Range: {range}\r\n"))?;
        assert_eq!(reply.status(), 416);
        assert_eq!(reply.header("Content-Range"), Some("bytes */10"));
        assert!(reply.body.is_empty());
    }
    Ok(())
}

#[test]
fn rejects_untrusted_origin_host_and_invalid_targets() -> io::Result<()> {
    let root = tempdir()?;
    let service = preview()?;
    let ticket = publish(&service, &root.path().join("sealed.mp4"), b"data")?;
    let host = service.address().to_string();
    let prefix = format!("http://{host}");
    let path = ticket.url().strip_prefix(&prefix).unwrap();
    let cross = get(
        &service,
        &ticket,
        "GET",
        "Origin: https://example.invalid\r\n",
    )?;
    assert_eq!(cross.status(), 403);
    assert_eq!(cross.header("Access-Control-Allow-Origin"), None);
    assert_eq!(
        request(&service, path, "GET", "example.invalid", "")?.status(),
        400
    );
    assert_eq!(
        request(
            &service,
            "/liveclip/preview/../sealed.mp4",
            "GET",
            &host,
            ""
        )?
        .status(),
        404
    );
    assert_eq!(
        request(&service, &format!("{path}?file=hidden"), "GET", &host, "")?.status(),
        404
    );
    assert_eq!(get(&service, &ticket, "POST", "")?.status(), 405);
    assert_eq!(
        get(
            &service,
            &ticket,
            "GET",
            "Range: bytes=1-2\r\nRange: bytes=0-1\r\n"
        )?
        .status(),
        400
    );
    assert_eq!(
        get(&service, &ticket, "GET", "Content-Length: 1\r\n")?.status(),
        400
    );
    Ok(())
}

#[test]
fn reads_concurrent_ranges_of_one_large_handle_at_independent_offsets() -> io::Result<()> {
    const OFFSET: u64 = 1_u64 << 31;
    let root = tempdir()?;
    let service = preview()?;
    let path = root.path().join("large.mp4");
    drop(File::create(&path)?);
    let sparse = std::process::Command::new("fsutil.exe")
        .args(["sparse", "setflag"])
        .arg(&path)
        .output()?;
    assert!(sparse.status.success(), "{sparse:?}");
    let mut file = File::options().write(true).open(&path)?;
    file.set_len(OFFSET + 400_000)?;
    file.seek(SeekFrom::Start(OFFSET))?;
    for block in 1..=4 {
        file.write_all(&vec![block; 100_000])?;
    }
    drop(file);
    let ticket = service.publish(File::open(path)?, VideoFormat::Mp4)?;
    let start = Arc::new(Barrier::new(4));
    thread::scope(|scope| {
        for block in 1..=4 {
            let start = start.clone();
            let service = &service;
            let ticket = &ticket;
            scope.spawn(move || {
                start.wait();
                let begin = OFFSET + (u64::from(block) - 1) * 100_000;
                let reply = get(
                    service,
                    ticket,
                    "GET",
                    &format!("Range: bytes={begin}-{}\r\n", begin + 99_999),
                )
                .unwrap();
                assert_eq!(reply.status(), 206);
                assert_eq!(reply.body, vec![block; 100_000]);
            });
        }
    });
    Ok(())
}

#[test]
fn invalidated_handle_requires_new_authorization_and_ticket() -> io::Result<()> {
    let root = tempdir()?;
    let service = preview()?;
    let source = root.path().join("segment.ts");
    fs::write(&source, b"first segment")?;
    let ticket = service.publish(File::open(&source)?, VideoFormat::MpegTs)?;
    assert_eq!(
        get(&service, &ticket, "HEAD", "")?.header("Content-Type"),
        Some("video/mp2t")
    );

    File::options().write(true).open(&source)?.set_len(0)?;
    let short = get(&service, &ticket, "GET", "")?;
    assert_eq!(short.header("Content-Length"), Some("13"));
    assert!(short.body.is_empty());
    assert_eq!(get(&service, &ticket, "GET", "")?.status(), 404);

    let replacement = root.path().join("next.ts");
    fs::write(&replacement, b"next segment")?;
    let next = service.refresh(&ticket, || {
        Ok((File::open(&replacement)?, VideoFormat::MpegTs))
    })?;
    assert_ne!(next.url(), ticket.url());
    assert_eq!(
        get(&service, &next, "GET", "Range: bytes=0-3\r\n")?.body,
        b"next"
    );
    assert_eq!(get(&service, &ticket, "GET", "")?.status(), 404);
    let error = service.refresh(&next, || Err(io::ErrorKind::PermissionDenied.into()));
    assert!(matches!(error, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    assert_eq!(get(&service, &next, "GET", "")?.status(), 404);
    Ok(())
}

#[test]
fn caps_and_expires_tickets_and_closes_listener() -> io::Result<()> {
    let root = tempdir()?;
    let path = root.path().join("sealed.mp4");
    fs::write(&path, b"media")?;
    let service = preview()?;
    let mut tickets = Vec::new();
    for _ in 0..32 {
        tickets.push(service.publish(File::open(&path)?, VideoFormat::Mp4)?);
    }
    assert!(
        matches!(service.publish(File::open(&path)?, VideoFormat::Mp4),
                     Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    service.revoke(&tickets[0]);
    let _ = service.publish(File::open(&path)?, VideoFormat::Mp4)?;
    drop(service);

    let service = LiveClipPreview::bind(ORIGIN, Duration::from_millis(150))?;
    let ticket = service.publish(File::open(&path)?, VideoFormat::Mp4)?;
    let address = service.address();
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if get(&service, &ticket, "HEAD", "")?.status() == 404 {
            break;
        }
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(15));
    }
    drop(service);
    assert!(TcpStream::connect(address).is_err());
    Ok(())
}

#[test]
fn rejects_body_framing_and_out_of_integer_range() -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempdir()?;
    let server = preview()?;
    let path = root.path().join("video.mp4");
    fs::write(&path, b"abcd")?;
    let file = File::open(&path)?;
    let pin = File::options().read(true).share_mode(1).open(&path)?;
    let ticket = server.publish_guarded(file, VideoFormat::Mp4, pin)?;
    for headers in [
        "Content-Length: 1\r\n",
        "Transfer-Encoding: chunked\r\n",
        "Content-Length: 0\r\nContent-Length: 0\r\n",
    ] {
        assert_eq!(get(&server, &ticket, "GET", headers)?.status(), 400);
    }
    assert_eq!(
        get(
            &server,
            &ticket,
            "GET",
            "Range: bytes=18446744073709551616-\r\n"
        )?
        .status(),
        416,
    );
    let renamed = root.path().join("renamed.mp4");
    assert!(fs::rename(&path, &renamed).is_err());
    drop(server);
    fs::rename(path, renamed)?;
    Ok(())
}
