//! Offline-only authorization state-machine driver. No credential output.
#[cfg(not(feature = "test-doubles"))]
fn main() {
    panic!("r16_probe requires test-doubles");
}
#[cfg(feature = "test-doubles")]
fn main() {
    driver::run();
}
#[cfg(feature = "test-doubles")]
mod driver {
    use aixkom_qianchuan_http::{
        LatestRead,
        http::Error,
        oauth::{
            Secret,
            grant_store::GrantStore,
            runtime::{Clock, Opener, PreparedConnection, Runtime, Service},
            transport::Transport,
        },
    };
    use serde_json::{Value, json};
    use std::{
        io::{self, BufRead, Read, Write},
        net::TcpStream,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };
    #[derive(Default)]
    struct FakeService {
        current: Arc<Mutex<Option<(Secret, String)>>>,
    }
    impl Service for FakeService {
        fn prepare(&self, t: Secret, p: &Value) -> Result<PreparedConnection, Error> {
            let id = p["advertiser_id"].as_str().unwrap_or("").to_owned();
            let slot = self.current.clone();
            let data = json!({"advertiser_id":id,"compare_ids":[],"template":null,"shop_catalog_enabled":false});
            Ok(PreparedConnection {
                data,
                commit: Box::new(move || *slot.lock().unwrap() = Some((t, id))),
            })
        }
        fn disconnect_if_token(&self, t: &Secret) {
            let mut slot = self.current.lock().unwrap();
            if slot.as_ref().is_some_and(|(v, _)| v.matches(t)) {
                *slot = None;
            }
        }
        fn replace_token(&self, old: &Secret, new: &Secret) -> bool {
            let mut slot = self.current.lock().unwrap();
            if let Some((t, _)) = slot.as_mut().filter(|(t, _)| t.matches(old)) {
                *t = new.clone();
                true
            } else {
                false
            }
        }
    }
    #[derive(Default)]
    struct Capture(Mutex<String>);
    impl Opener for Capture {
        fn open(&self, url: &str) -> bool {
            *self.0.lock().unwrap() = url.into();
            true
        }
    }
    struct FakeClock(AtomicU64);
    impl Clock for FakeClock {
        fn now(&self) -> f64 {
            2000000000. + self.monotonic()
        }
        fn monotonic(&self) -> f64 {
            self.0.load(Ordering::Acquire) as f64
        }
    }
    pub fn run() {
        let stdin = io::stdin();
        let mut lines = stdin.lock().lines();
        let config: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        let store =
            GrantStore::new(std::path::Path::new(config["root"].as_str().unwrap())).unwrap();
        let callback = u16::try_from(config["callback_port"].as_u64().unwrap()).unwrap();
        let port = u16::try_from(config["api_port"].as_u64().unwrap()).unwrap();
        let opener = Arc::new(Capture::default());
        let clock = Arc::new(FakeClock(AtomicU64::new(0)));
        let service = Arc::new(FakeService::default());
        use aixkom_qianchuan_http::oauth::transport::TestFault;
        let transport = Transport::loopback(port).unwrap();
        let transport = match config["case"].as_str() {
            Some("cert_missing") => transport.with_fault(TestFault::MissingCertificate),
            Some("cert_config") => transport.with_fault(TestFault::Configuration),
            Some("cert_validation") => transport.with_fault(TestFault::Certificate),
            Some("network") => transport.with_fault(TestFault::Network),
            Some("cert_validation_refresh") => transport.with_fault(TestFault::RefreshCertificate),
            _ => transport,
        };
        let r = Runtime::testing(
            store.clone(),
            Arc::new(transport),
            service.clone(),
            opener.clone(),
            Arc::new(LatestRead::default()),
            clock.clone(),
            callback,
            600.,
        )
        .unwrap();
        for line in lines {
            let p: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let action = p["action"].as_str().unwrap();
            if action == "quit" {
                break;
            }
            let result = match action {
                "manual_connect" => {
                    match r.connect_manual(p.get("payload").unwrap_or(&Value::Null)) {
                        Ok(v) => json!({"ok":true,"data":v}),
                        Err(e) => json!({"ok":false,"error":e.message}),
                    }
                }
                "wait_refreshing" => {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let state = r.dispatch("status", &Value::Null).unwrap();
                        if state["refreshing"] == true {
                            break json!({"refreshing":true});
                        }
                        assert!(Instant::now() < deadline, "refresh deadline");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                "callback" => {
                    let url = url::Url::parse(&opener.0.lock().unwrap()).unwrap();
                    let state = url
                        .query_pairs()
                        .find(|(k, _)| k == "state")
                        .unwrap()
                        .1
                        .to_string();
                    let state = if p["wrong_state"] == true {
                        "wrong".into()
                    } else {
                        state
                    };
                    let mut params = url::form_urlencoded::Serializer::new(String::new());
                    params.append_pair("state", &state);
                    if let Some(e) = p["error"].as_str() {
                        params.append_pair("error", e);
                    } else {
                        params.append_pair("auth_code", "synthetic-code");
                    }
                    let mut stream = TcpStream::connect(("127.0.0.1", callback)).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    write!(stream,"GET /oauth/qianchuan/callback?{} HTTP/1.1\r\nHost: 127.0.0.1:{callback}\r\n\r\n",params.finish()).unwrap();
                    let mut text = String::new();
                    stream.read_to_string(&mut text).unwrap();
                    json!({"http_status":text.split_whitespace().nth(1).unwrap().parse::<u16>().unwrap()})
                }
                "advance" => {
                    clock
                        .0
                        .store(p["seconds"].as_u64().unwrap(), Ordering::Release);
                    r.tick();
                    json!({"advanced":true})
                }
                "store" => store.public_projection().unwrap(),
                "primary" => {
                    json!({"primary":service.current.lock().unwrap().as_ref().map(|(_,id)|id.clone()).unwrap_or_default()})
                }
                "settle" => {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let v = r.dispatch("status", &Value::Null).unwrap();
                        if !matches!(v["phase"].as_str(), Some("restoring" | "exchanging"))
                            && v["refreshing"] != true
                        {
                            break json!({"ok":true,"data":v});
                        }
                        assert!(Instant::now() < deadline, "settle deadline");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                _ => match r.dispatch(action, p.get("payload").unwrap_or(&Value::Null)) {
                    Ok(v) => json!({"ok":true,"data":v}),
                    Err(e) => json!({"ok":false,"error":e.message}),
                },
            };
            println!("{result}");
            io::stdout().flush().unwrap();
        }
        r.close();
    }
}
