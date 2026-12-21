//! Real R16b Ctx/Reader/Writer over loopback, compared with original Python service/Writer.
use super::*;
use aixkom_dedicated_session::session::{roi_reader::SubmissionError, roi_workflow::RoiPage};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
const NOW: f64 = 2e9;
struct TestClock;
impl Clock for TestClock {
    fn wall(&self) -> f64 {
        NOW
    }
    fn mono(&self) -> f64 {
        0.
    }
    fn sleep(&self, _: f64) {}
}
impl aixkom_qianchuan_http::actions::Clock for TestClock {
    fn now(&self) -> f64 {
        NOW
    }
}
struct Token;
impl aixkom_qianchuan_http::http::TokenProvider for Token {
    fn current(&self, _: &str) -> std::result::Result<String, String> {
        Ok("synthetic-cross-token".into())
    }
    fn invalidate(&self, _: &str, _: &str) {}
}
type Callback = Arc<dyn Fn() -> Value + Send + Sync>;
struct Page {
    mode: String,
    callback: Option<Callback>,
    replies: Arc<Mutex<Vec<Value>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}
impl RoiPage for Page {
    fn read(&self, _: &str) -> Result<Value> {
        Ok(
            json!({"account_id":"100001","plan_id":"100005","current_roi":"2.00","captured_at":NOW,"entries":[],"complete":true,"all_operations":true,"start":NOW-3600.,"end":NOW,"editable":true}),
        )
    }
    fn submit(
        &self,
        a: &str,
        p: &str,
        o: &str,
        t: &str,
    ) -> std::result::Result<(), SubmissionError> {
        self.calls.lock().unwrap().push(json!([a, p, o, t]));
        if let Some(cb) = &self.callback {
            let value = cb();
            self.replies
                .lock()
                .unwrap()
                .push(json!({"api_during_web":value}));
        }
        if self.mode == "web_not_submitted" {
            Err(SubmissionError::NotSubmitted(err(
                "synthetic pre-submit failure",
            )))
        } else {
            Err(SubmissionError::Unknown)
        }
    }
}
fn response(path: &str) -> Value {
    let page = json!({"page":1,"total_num":0,"total_number":0,"total_page":1});
    if path.contains("uni_promotion/list/") {
        let rows = if path.contains("OVERALL_PROJECT") && path.contains("SMART_BID_CUSTOM") {
            json!([{"ad_info":{"id":"100005","status":"ENABLE","name":"fixture-plan","smart_bid_type":"SMART_BID_CUSTOM","deep_external_action":"AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI","roi2_goal":2.0,"modify_time":NOW-7200.},"product_info":[{"product_id":100002}]}])
        } else {
            json!([])
        };
        let count = rows.as_array().unwrap().len();
        return json!({"ad_list":rows,"page_info":{"page":1,"total_num":count,"total_number":count,"total_page":1}});
    }
    if path.contains("uni_promotion/ad/detail/") {
        return json!({"ad_id":100005,"product_infos":[{"product_id":100002}],"aweme_id":100003,"delivery_setting":{"smart_bid_type":"SMART_BID_CUSTOM","deep_external_action":"AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI","roi2_goal":2.0,"budget":100.0},"modify_time":NOW-7200.,"status":"ENABLE"});
    }
    if path.contains("tools/log_search/") {
        return json!({"logs":[],"page_info":page});
    }
    if path.contains("aweme/authorized/get/") {
        return json!({"aweme_id_list":[],"page_info":page});
    }
    if path.contains("overall_aweme/list/") {
        return json!({"bind_aweme_user_infos":[],"pagination":page});
    }
    panic!("unexpected synthetic API path: {path}")
}
struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.expect("synthetic server failed");
        }
    }
}
impl Server {
    fn new(mode: String, on_write: Callback, writes: Arc<Mutex<Vec<Value>>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => serve(&mut stream, &mode, &on_write, &writes),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => panic!("synthetic listener: {e}"),
                }
            }
        });
        Self {
            port,
            stop,
            worker: Some(worker),
        }
    }
}
fn serve(stream: &mut TcpStream, mode: &str, on_write: &Callback, writes: &Mutex<Vec<Value>>) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    let split = loop {
        let n = stream.read(&mut buffer).unwrap();
        assert!(n > 0);
        raw.extend_from_slice(&buffer[..n]);
        if let Some(i) = raw.windows(4).position(|b| b == b"\r\n\r\n") {
            break i + 4;
        }
        assert!(raw.len() < 65536);
    };
    let header = String::from_utf8(raw[..split].to_vec()).unwrap();
    let line = header.lines().next().unwrap();
    let len = header
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while raw.len() < split + len {
        let n = stream.read(&mut buffer).unwrap();
        assert!(n > 0);
        raw.extend_from_slice(&buffer[..n]);
    }
    let data = if line.starts_with("POST ") {
        writes
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&raw[split..split + len]).unwrap());
        on_write();
        let status = match mode {
            "api_success" => "SUCCESS",
            "api_rejected" => "FAILED",
            _ => "PENDING",
        };
        json!({"results":[{"ad_id":100005,"status":status,"error_message":"synthetic rejection"}]})
    } else {
        response(line.split_whitespace().nth(1).unwrap())
    };
    let body = serde_json::to_vec(&json!({"code":0,"data":data})).unwrap();
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
}
fn canonical(v: &mut Value) {
    match v {
        Value::String(s) if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
            *s = "$ticket".into()
        }
        Value::Array(a) => {
            for v in a {
                canonical(v)
            }
        }
        Value::Object(o) => {
            for (k, v) in o {
                if k == "remaining_seconds" {
                    let n = v.as_f64().unwrap();
                    assert!(n.is_finite() && n >= 0. && n.fract() == 0.);
                    *v = json!(n as u64);
                } else {
                    canonical(v)
                }
            }
        }
        _ => {}
    }
}
#[test]
fn original_web_and_real_api_cross_claim_rejection_unknown_manual_and_tables() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../migration/r15c/cross-cases.json")).unwrap();
    for case in cases {
        let mode = case["name"].as_str().unwrap();
        let root = tempfile::Builder::new()
            .prefix("aixkom-r15c-cross-rust-")
            .tempdir()
            .unwrap();
        let store = Store::open(root.path()).unwrap();
        let t = |s: &str| SqlCell::Text(s.into());
        store
            .batch_transaction(|tx| {
                tx.replace_manual_roi(&aixkom_store::WorkbenchRoiRow {
                    plan: t("100005"),
                    changed: SqlCell::Real(100.),
                })?;
                tx.replace_api_roi(&aixkom_store::RoiRow {
                    account: t("100001"),
                    plan: t("100005"),
                    changed: SqlCell::Real(200.),
                    seen: SqlCell::Real(2.),
                })?;
                Ok(())
            })
            .unwrap();
        let replies = Arc::new(Mutex::new(Vec::<Value>::new()));
        let writes = Arc::new(Mutex::new(Vec::<Value>::new()));
        let web_calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let web_token = Arc::new(Mutex::new(String::new()));
        let tickets = StoreTickets {
            store: store.clone(),
            clock: Arc::new(TestClock),
        };
        let on_write: Callback = Arc::new({
            let store = store.clone();
            let replies = replies.clone();
            let calls = web_calls.clone();
            let token = web_token.clone();
            move || {
                let tickets = StoreTickets {
                    store: store.clone(),
                    clock: Arc::new(TestClock),
                };
                let page = Page {
                    mode: "unexpected".into(),
                    callback: None,
                    replies: replies.clone(),
                    calls: calls.clone(),
                };
                let clock = TestClock;
                let roi = WorkbenchRoi {
                    tickets: &tickets,
                    page: &page,
                    clock: &clock,
                    diagnostic: roi_diagnostic,
                };
                let token = token.lock().unwrap().clone();
                let value = roi.apply(&json!({"preview_id":token})).unwrap();
                replies
                    .lock()
                    .unwrap()
                    .push(json!({"web_during_api":value}));
                Value::Null
            }
        });
        let server = Server::new(mode.into(), on_write, writes.clone());
        let reader = aixkom_qianchuan_http::http::Reader::loopback(
            "100001",
            Arc::new(Token),
            server.port,
            Duration::from_secs(5),
        )
        .unwrap();
        let api = Arc::new(
            aixkom_qianchuan_http::Ctx::new(
                reader,
                Arc::new(store.clone()),
                "a".repeat(64),
                Arc::default(),
                vec![],
            )
            .unwrap()
            .with_action_clock(Arc::new(TestClock)),
        );
        let api_preview = api
            .action("roi_preview", &json!({"plan_ids":["100005"],"roi":3}))
            .unwrap();
        let api_token = api_preview["preview_id"].clone();
        let callback: Callback = Arc::new({
            let api = api.clone();
            let token = api_token.clone();
            move || {
                api.action("roi_apply", &json!({"preview_id":token}))
                    .unwrap()
            }
        });
        let page = Page {
            mode: mode.into(),
            callback: Some(callback),
            replies: replies.clone(),
            calls: web_calls.clone(),
        };
        let clock = TestClock;
        let web = WorkbenchRoi {
            tickets: &tickets,
            page: &page,
            clock: &clock,
            diagnostic: roi_diagnostic,
        };
        let web_preview = web
            .preview(&json!({"plan_id":"100005","roi":"3.00"}))
            .unwrap();
        *web_token.lock().unwrap() = web_preview["preview_id"].as_str().unwrap().into();
        replies.lock().unwrap().extend([
            json!({"api_preview":api_preview}),
            json!({"web_preview":web_preview}),
        ]);
        if mode.starts_with("api_") {
            let value = api
                .action("roi_apply", &json!({"preview_id":api_token}))
                .unwrap();
            replies.lock().unwrap().push(json!({"api_apply":value}));
        } else if mode.starts_with("web_") {
            let token = web_token.lock().unwrap().clone();
            let value = web.apply(&json!({"preview_id":token})).unwrap();
            replies.lock().unwrap().push(json!({"web_apply":value}));
        } else {
            let value = aixkom_qianchuan_http::actions::manual_roi(
                &store,
                &json!({"plan_id":"100005"}),
                true,
                NOW,
            )
            .unwrap();
            replies.lock().unwrap().push(json!({"manual":value}));
            let value = web
                .apply(&json!({"preview_id":*web_token.lock().unwrap()}))
                .unwrap();
            replies.lock().unwrap().push(json!({"web_apply":value}));
            let value = api
                .action("roi_apply", &json!({"preview_id":api_token}))
                .unwrap();
            replies.lock().unwrap().push(json!({"api_apply":value}));
        }
        let tables=store.read_snapshot(|db|{
            let m=db.manual_roi(Some("100005"))?.unwrap();let a=db.api_roi(RoiKey{account:Some("100001"),plan:Some("100005")})?.unwrap();let r=db.roi_ticket(Some(&web_token.lock().unwrap()))?.unwrap();
            let cell=|v:&SqlCell|match v {SqlCell::Text(s)=>json!(s),SqlCell::Real(n)=>json!(n),SqlCell::Integer(n)=>json!(n),_=>Value::Null};
            Ok(json!({"qc_workbench_roi":[{"plan":cell(&m.plan),"changed":cell(&m.changed)}],"qc_roi":[{"account":cell(&a.account),"plan":cell(&a.plan),"changed":cell(&a.changed),"seen":cell(&a.seen)}],"qc_workbench_roi_tickets":[{"ticket":cell(&r.ticket),"account":cell(&r.account),"plan":cell(&r.plan),"before_value":cell(&r.before_value),"target":cell(&r.target),"state":cell(&r.state),"message":cell(&r.message)}]}))
        }).unwrap();
        let mut actual = json!({"replies":*replies.lock().unwrap(),"tables":tables,"api_writes":*writes.lock().unwrap(),"web_submissions":*web_calls.lock().unwrap(),"notices":[]});
        canonical(&mut actual);
        assert_eq!(actual, case["expected"], "{mode}");
        drop(server);
    }
}
