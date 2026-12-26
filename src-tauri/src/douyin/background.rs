//! One per-user, per-workspace monitor owner. UI connections never own the writer.
use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::windows::process::CommandExt,
    time::Instant,
};
const LIMIT: usize = 16 * 1024 * 1024;
const ERR: &str = "后台监控暂时不可用，请刷新状态。未重复执行操作。";
const FLAG: &str = "--monitor-service";
static START: Mutex<()> = Mutex::new(());
pub(crate) fn enabled() -> bool {
    !cfg!(any(test, feature = "test-doubles"))
}
fn path(root: &Path) -> PathBuf {
    root.join("monitor-v1.dpapi")
}
fn owner(root: &Path) -> std::io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("monitor-owner.lock"))?;
    file.try_lock()?;
    Ok(file)
}
fn send<T: Serialize>(s: &mut TcpStream, data: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(data)?;
    if bytes.len() > LIMIT {
        return Err(std::io::Error::other("frame"));
    }
    s.write_all(&(bytes.len() as u32).to_le_bytes())?;
    s.write_all(&bytes)
}
fn read<T: serde::de::DeserializeOwned>(s: &mut TcpStream) -> std::io::Result<T> {
    let mut len = [0; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > LIMIT {
        return Err(std::io::Error::other("frame"));
    }
    let mut buf = vec![0; n];
    s.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}
fn connect(root: &Path) -> Option<TcpStream> {
    let data = fs::read(path(root)).ok()?;
    let (port, token): (u16, String) =
        serde_json::from_slice(&crate::liveclip_ai::protect(&data, true).ok()?).ok()?;
    let mut s = TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(500),
    )
    .ok()?;
    s.set_nodelay(true).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(3))).ok()?;
    // Authenticate the endpoint before sending any commands. Both nonces are single-session.
    let challenge = uuid::Uuid::new_v4().simple().to_string();
    send(&mut s, &challenge).ok()?;
    if read::<String>(&mut s).ok()? != proof(&token, &challenge, "server") {
        return None;
    }
    let nonce = read::<String>(&mut s).ok()?;
    send(&mut s, &proof(&token, &nonce, "client")).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(66))).ok()?;
    Some(s)
}
fn proof(token: &str, nonce: &str, role: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(format!("aix-monitor-v1/{role}/{nonce}/{token}"))
    )
}
fn open(root: &Path, launch: bool) -> Result<TcpStream, String> {
    let _guard = START.lock().map_err(|_| ERR)?;
    if let Some(s) = connect(root) {
        return Ok(s);
    }
    if !launch {
        return Err(ERR.into());
    }
    if let Ok(lock) = owner(root) {
        let exe = std::env::current_exe().map_err(|_| ERR)?;
        drop(lock);
        std::process::Command::new(exe)
            .arg(FLAG)
            .arg("--data-root")
            .arg(root.parent().ok_or(ERR)?)
            .creation_flags(0x08000000)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(16) {
        thread::sleep(Duration::from_millis(150));
        if let Some(s) = connect(root) {
            return Ok(s);
        }
    }
    Err(ERR.into())
}
pub(crate) fn call(data: &Path, request: Value) -> Reply {
    let mut s = open(&data.join("douyin-recorder"), true)?;
    send(&mut s, &("command", request)).map_err(|_| ERR)?;
    read(&mut s).map_err(|_| ERR)?
}
pub(crate) fn stop(data: &Path) -> bool {
    let root = data.join("douyin-recorder");
    let Ok(mut s) = open(&root, false) else {
        return owner(&root).is_ok();
    };
    send(&mut s, &("stop", Value::Null)).is_ok() && read::<Reply>(&mut s).is_ok_and(|r| r.is_ok())
}
pub(crate) fn status(root: &Path) -> Value {
    let Ok(mut s) = open(&root.join("douyin-recorder"), false) else {
        return Value::Null;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if send(&mut s, &("status", Value::Null)).is_err() {
        return Value::Null;
    }
    read::<Reply>(&mut s)
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}
fn serve(
    mut s: TcpStream,
    token: &str,
    rc: &Arc<Recorder>,
    host: &Arc<LiveclipInstance>,
) -> std::io::Result<()> {
    // On Windows accepted sockets inherit the listener's nonblocking mode.
    // The bounded request worker uses blocking read_exact with deadlines.
    s.set_nonblocking(false)?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(4)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let challenge = read::<String>(&mut s)?;
    if challenge.len() != 32 {
        return Ok(());
    }
    send(&mut s, &proof(token, &challenge, "server"))?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    send(&mut s, &nonce)?;
    if read::<String>(&mut s)? != proof(token, &nonce, "client") {
        return Ok(());
    }
    let (kind, request): (String, Value) = read(&mut s)?;
    if kind=="wx_publish" {return relay(&mut s,rc);}
    let answer = match kind.as_str() {
        "stop" => {
            rc.shutdown();
            while !rc.stopped() {
                thread::sleep(Duration::from_millis(100))
            }
            Ok(json!(true))
        }
        "status" => {
            let adapter = rc.engine.process_id();
            let armed = rc
                .bindings()
                .ok()
                .map(|m| m.values().filter(|r| r.armed).count());
            let snap = rc.snapshot();
            Ok(
                json!({"owner":std::process::id(),"adapter":adapter,"armed":armed,"ready":snap.ready,
 "age":snap.refreshed.map(|i|i.elapsed().as_secs()),"issue":snap.issue,
 "recording":snap.rows.iter().filter(|r|text(r,"status")=="recording").count()}),
            )
        }
        "command" => rc.command(host.clone(), request),
        _ => Err(ERR.into()),
    };
    send(&mut s, &answer)
}
pub(crate) fn run(root: &Path) -> std::io::Result<()> {
    let dir = root.join("douyin-recorder");
    let _lock = owner(&dir)?;
    let runtime = crate::liveclip_entry::Runtime::new(root)?;
    // Only the foreground runs the clip scheduler. No double-dispatch on reconnect.
    let host = runtime
        .enter(false)
        .map_err(|_| std::io::Error::other(ERR))?;
    let rc = runtime.douyin.clone();
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    server.set_nonblocking(true)?;
    let token = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let bytes = serde_json::to_vec(&(server.local_addr()?.port(), &token))?;
    let sealed =
        crate::liveclip_ai::protect(&bytes, false).map_err(|_| std::io::Error::other(ERR))?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    tmp.write_all(&sealed)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path(&dir))?;
    if rc.initialized() {
        rc.launch(host.clone());
    }
    crate::douyin_publish::stock::start(root,None);
    let workers = Arc::new(());
    while !rc.closing.load(Ordering::Acquire) {
        match server.accept() {
            Ok((s, _)) if Arc::strong_count(&workers) < 17 => {
                let (token, rc, host, ticket) =
                    (token.clone(), rc.clone(), host.clone(), workers.clone());
                thread::spawn(move || {
                    let _ticket = ticket;
                    let _ = serve(s, &token, &rc, &host);
                });
            }
            _ => thread::sleep(Duration::from_millis(60)),
        }
    }
    while !rc.stopped() || Arc::strong_count(&workers) > 1 {
        thread::sleep(Duration::from_millis(80))
    }
    Ok(())
}
#[test]
fn exclusive_monitor_owner_and_frames() {
    let d = tempfile::tempdir().unwrap();
    let lock = owner(d.path()).unwrap();
    assert!(owner(d.path()).is_err());
    drop(lock);
    assert!(owner(d.path()).is_ok());
    assert_ne!(
        proof("test", "nonce", "server"),
        proof("test", "nonce", "client")
    );
}

#[test]
#[ignore = "requires an isolated release copy with its own runtime and empty data"]
fn offline_service_reconnect() {
    let base = PathBuf::from(std::env::var_os("AIXKOM_TEST_SERVICE").unwrap());
    assert!(base.ends_with("check-service") && base.join("runtime/douyin/Aix.Recorder").is_dir());
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let exe = base.join("aixkom-toolbox-rustdev.exe");
    let start = || {
        std::process::Command::new(&exe)
            .arg(FLAG)
            .arg("--data-root")
            .arg(data)
            .current_dir(&base)
            .creation_flags(0x08000000)
            .spawn()
            .unwrap()
    };
    let mut child = start();
    let result = std::panic::catch_unwind(|| {
        let begin = Instant::now();
        let adapter = loop {
            let s = status(data);
            if s.is_null() && begin.elapsed() > Duration::from_secs(6) {
                eprintln!(
                    "endpoint {}, connected {}",
                    path(&data.join("douyin-recorder")).is_file(),
                    connect(&data.join("douyin-recorder")).is_some()
                );
            }
            if let Some(pid) = s["adapter"].as_u64()
                && s["ready"] == true
            {
                break pid;
            }
            assert!(begin.elapsed() < Duration::from_secs(45), "no adapter: {s}");
            thread::sleep(Duration::from_millis(350));
        };
        let mut duplicate = start();
        thread::sleep(Duration::from_secs(2));
        assert!(
            duplicate.try_wait().unwrap().is_some(),
            "duplicate process did not exit"
        );
        let host = crate::liveclip_entry::Runtime::new(data).unwrap();
        let _instance = host.enter(false).unwrap();
        let rounds = std::env::var("AIXKOM_SOAK_ROUNDS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(120)
            .clamp(30, 604800);
        for i in 0..rounds {
            let s = status(data);
            assert_eq!(s["owner"], child.id());
            assert_eq!(s["adapter"], adapter);
            assert_eq!(s["armed"], 0);
            assert!(s["age"].as_u64().unwrap() < 15, "stale heartbeat");
            if i % 5 == 0 {
                let mut client = open(&data.join("douyin-recorder"), false).unwrap();
                send(&mut client, &("command", json!({"action":"list"}))).unwrap();
                let r = read::<Reply>(&mut client).unwrap().unwrap();
                assert_eq!(r["rooms"], json!([]));
            }
            if i % 30 == 0 || i + 1 == rounds {
                println!("sample {i}: {s}")
            }
            thread::sleep(Duration::from_millis(950));
        }
    });
    let clean = stop(data);
    for _ in 0..80 {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(200))
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        panic!("isolated process hung")
    }
    result.unwrap();
    assert!(clean);
}

// Foreground pulls a single short-lived intent over the existing authenticated
// recorder connection. Never persist an IPC command or replay a lost reply.
struct Intent {
    id: uuid::Uuid,
    epoch:u64,
    created:std::time::Instant,
    body:Value,
    reply:std::sync::mpsc::Sender<Value>,
}
static WX:std::sync::Mutex<Option<Intent>>=std::sync::Mutex::new(None);
pub(super) fn wx_request(epoch:u64, body:Value)->Value{
    if cfg!(any(test,feature="test-doubles")) {return json!({"error":"测试环境禁止发布"})}
    let (reply,rx)=std::sync::mpsc::channel();
    let id=uuid::Uuid::new_v4();
    {
        let mut slot=WX.lock().unwrap_or_else(|e|e.into_inner());
        if slot.is_some(){return json!({"error":"正在处理上一条微信请求"})}
        *slot=Some(Intent{id,epoch,created:std::time::Instant::now(),body,reply});
    }
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_|{
        let mut slot=WX.lock().unwrap_or_else(|e|e.into_inner());
        if slot.as_ref().is_some_and(|q|q.id==id){
            slot.take();
            json!({"error":"工作台未响应，未提交。请打开电脑版工具箱再试。"})
        }else{json!({"error":"未收到工作台回执，请查「发布进度」，勿重复操作。"})}
    })
}
fn relay(s:&mut TcpStream,rc:&Arc<Recorder>)->std::io::Result<()>{
    let Some(q)=WX.lock().unwrap_or_else(|e|e.into_inner()).take() else{return send(s,&Value::Null)};
    let _guard=rc.wechat.control.lock().unwrap_or_else(|e|e.into_inner());
    if q.created.elapsed()>Duration::from_secs(5)||rc.closing.load(Ordering::Acquire)||!rc.wechat.authorized(q.epoch){
        let _=q.reply.send(json!({"error":"请求过期或微信连接已变化，未提交。"}));
        return send(s,&Value::Null)
    }
    send(s,&q.body)?;
    let _=q.reply.send(read::<Value>(s)?);
    Ok(())
}
pub(crate) fn pull_publish(root:&Path,run:impl FnOnce(Value)->Value){
    let Some(mut s)=connect(&root.join("douyin-recorder")) else{return};
    let _=s.set_read_timeout(Some(Duration::from_secs(5)));
    if send(&mut s,&("wx_publish",Value::Null)).is_err(){return}
    if let Ok(body)=read::<Value>(&mut s){
        if !body.is_null(){let _=send(&mut s,&run(body));}
    }
}
