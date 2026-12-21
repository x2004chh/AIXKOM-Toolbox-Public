use super::{
    runtime::Runtime,
    transport::{CALLBACK_PATH, fields},
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

pub(super) struct Listener {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Listener {
    pub fn bind(runtime: Weak<Runtime>, port: u16, serial: u64) -> std::io::Result<Self> {
        let listener = exclusive_listener(port)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = std::thread::spawn(move || {
            let count = Arc::new(AtomicUsize::new(0));
            while !done.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if count.fetch_add(1, Ordering::AcqRel) >= 8 {
                            count.fetch_sub(1, Ordering::AcqRel);
                            continue;
                        }
                        let count = count.clone();
                        let weak = runtime.clone();
                        if let Some(owner) = runtime.upgrade() {
                            owner.spawn(move || {
                                serve(stream, weak, port, serial);
                                count.fetch_sub(1, Ordering::AcqRel);
                            });
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => break,
                }
            }
            drop(listener);
        });
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[cfg(windows)]
fn exclusive_listener(port: u16) -> std::io::Result<TcpListener> {
    use std::os::windows::io::{AsRawSocket, FromRawSocket, IntoRawSocket, OwnedSocket};
    use windows_sys::Win32::Networking::WinSock::*;
    // Winsock is process-wide: cleanup on an individual listener's drop can
    // invalidate sockets created by std/reqwest on other threads. Keep one
    // startup reference for process lifetime, just as std's socket runtime does.
    static STARTED: std::sync::OnceLock<Result<(), i32>> = std::sync::OnceLock::new();
    if let Err(error) = STARTED.get_or_init(|| {
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        match unsafe { WSAStartup(0x0202, &mut data) } {
            0 => Ok(()),
            error => Err(error),
        }
    }) {
        return Err(std::io::Error::from_raw_os_error(*error));
    }
    let raw = unsafe {
        WSASocketW(
            AF_INET as i32,
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if raw == INVALID_SOCKET {
        return Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }));
    }
    let socket = unsafe { OwnedSocket::from_raw_socket(raw as _) };
    let enabled = 1i32;
    let address = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes([127, 0, 0, 1]),
            },
        },
        sin_zero: [0; 8],
    };
    if unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&enabled as *const i32).cast(),
            std::mem::size_of::<i32>() as i32,
        )
    } == SOCKET_ERROR
        || unsafe {
            bind(
                socket.as_raw_socket() as usize,
                (&address as *const SOCKADDR_IN).cast(),
                std::mem::size_of::<SOCKADDR_IN>() as i32,
            )
        } == SOCKET_ERROR
        || unsafe { listen(socket.as_raw_socket() as usize, SOMAXCONN as i32) } == SOCKET_ERROR
    {
        return Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }));
    }
    Ok(unsafe { TcpListener::from_raw_socket(socket.into_raw_socket()) })
}
#[cfg(not(windows))]
fn exclusive_listener(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn serve(mut stream: TcpStream, runtime: Weak<Runtime>, port: u16, serial: u64) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut bytes = Vec::new();
    let mut byte = [0];
    while bytes.len() < 32768 {
        match stream.read(&mut byte) {
            Ok(1) => bytes.push(byte[0]),
            _ => return,
        };
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let (status, text, head) = parse(&bytes, port, |params| {
        runtime
            .upgrade()
            .map(|r| r.accept(serial, params))
            .unwrap_or((400, "本次请求未通过校验，请返回工具箱。"))
    });
    let body = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>千川授权</title><p>{text}</p></html>"
    );
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Not Implemented",
    };
    let headers = format!(
        "HTTP/1.0 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(headers.as_bytes());
    if !head {
        let _ = stream.write_all(body.as_bytes());
    }
}
fn parse(
    bytes: &[u8],
    port: u16,
    callback: impl FnOnce(std::collections::BTreeMap<String, String>) -> (u16, &'static str),
) -> (u16, &'static str, bool) {
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return (400, "本机回调未接收此请求。", false);
    };
    let mut lines = raw.split("\r\n");
    let line = lines.next().unwrap_or("");
    let parts = line.split_whitespace().collect::<Vec<_>>();
    if parts.len() != 3 || !raw.ends_with("\r\n\r\n") {
        return (400, "本机回调未接收此请求。", false);
    }
    let head = parts[0] == "HEAD";
    if parts[0] == "POST" {
        return (405, "请通过浏览器完成官方授权。", false);
    }
    if parts[0] != "GET" {
        return (501, "本机回调未接收此请求。", head);
    }
    let hosts = lines
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim())
        .collect::<Vec<_>>();
    if hosts != [format!("127.0.0.1:{port}")] || parts[1].len() > 8192 {
        return (400, "本机回调地址不符。", false);
    }
    let (path, query) = parts[1].split_once('?').unwrap_or((parts[1], ""));
    if path != CALLBACK_PATH || parts[1].contains('#') {
        return (404, "本机回调路径不符。", false);
    }
    let Ok(params) = fields(query) else {
        return (400, "回调参数无效，请返回工具箱查看进度。", false);
    };
    let (status, text) = callback(params);
    (status, text, false)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn windows_callback_listener_refuses_a_reuse_address_second_bind() {
        use std::os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket};
        use windows_sys::Win32::Networking::WinSock::*;
        let listener = exclusive_listener(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 17645);
        let raw = unsafe {
            WSASocketW(
                AF_INET as i32,
                SOCK_STREAM,
                IPPROTO_TCP,
                std::ptr::null(),
                0,
                WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        assert_ne!(raw, INVALID_SOCKET);
        let socket = unsafe { OwnedSocket::from_raw_socket(raw as _) };
        let yes = 1i32;
        assert_eq!(
            unsafe {
                setsockopt(
                    socket.as_raw_socket() as usize,
                    SOL_SOCKET,
                    SO_REUSEADDR,
                    (&yes as *const i32).cast(),
                    4,
                )
            },
            0
        );
        let address = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: port.to_be(),
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes([127, 0, 0, 1]),
                },
            },
            sin_zero: [0; 8],
        };
        assert_eq!(
            unsafe {
                bind(
                    socket.as_raw_socket() as usize,
                    (&address as *const SOCKADDR_IN).cast(),
                    std::mem::size_of::<SOCKADDR_IN>() as i32,
                )
            },
            SOCKET_ERROR
        );
    }
    #[test]
    fn callback_parser_checks_raw_path_single_host_and_methods() {
        for request in [
            "GET //oauth/qianchuan/callback HTTP/1.1\r\nHost: 127.0.0.1:20101\r\n\r\n",
            "GET /oauth/qianchuan/callback HTTP/1.1\r\nHost: bad\r\n\r\n",
            "GET /oauth/qianchuan/callback?x=1&x=2 HTTP/1.1\r\nHost: 127.0.0.1:20101\r\n\r\n",
        ] {
            assert_ne!(
                parse(request.as_bytes(), 20101, |_| panic!(
                    "invalid callback accepted"
                ))
                .0,
                200
            );
        }
        assert_eq!(
            parse(b"HEAD / HTTP/1.1\r\n\r\n", 20101, |_| panic!()).0,
            501
        );
    }
}
