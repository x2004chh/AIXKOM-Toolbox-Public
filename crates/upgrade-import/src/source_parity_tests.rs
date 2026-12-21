#![cfg(windows)]
use super::*;
use crate::{fs, hex};
use std::{
    io::{BufRead, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn python(script: &str) -> Command {
    let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../source");
    for (name, expected) in [
        (
            "desktop_instance.py",
            "fb06e79421dd66ed6bff0d84484655b54ce3b30dced70f86faebf705410c98b2",
        ),
        (
            "portable_data.py",
            "7768c9cc46499474573d7550bb6da4e2b77d62e5c22cda7152ab31aeed261638",
        ),
    ] {
        let bytes = fs::read(original.join(name))
            .expect("original parity module missing in workspace source");
        assert_eq!(
            hex(&Sha256::digest(bytes)),
            expected,
            "original parity module SHA-256 mismatch: {name}"
        );
    }
    let mut command =
        Command::new(std::env::var_os("RUST_ANYTHING_PYTHON").expect("fixture Python required"));
    command
        .args(["-B", "-X", "utf8", "-u", "-c", script])
        .arg(original);
    command.creation_flags(0x08000000 | 0x4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    command
}
struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[test]
fn original_python_mutex_names_match_four_spellings_of_chinese_space_root() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("中文 空格 Root");
    std::fs::create_dir_all(root.join("child")).unwrap();
    let paths = [
        root.clone(),
        PathBuf::from(root.to_string_lossy().replace('\\', "/")),
        PathBuf::from(root.to_string_lossy().to_uppercase()),
        root.join("child").join(".."),
    ];
    let output = python("import sys,json; sys.path.insert(0,sys.argv[1]); import desktop_instance as original; print(json.dumps([original._key(p)+'.instance' for p in sys.argv[2:]]))").args(&paths).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), 4);
    for (root, expected) in paths.iter().zip(&expected) {
        assert_eq!(&mutex_name(root).unwrap(), expected);
    }
    assert!(expected.iter().all(|name| name == &expected[0]));
}

#[test]
fn original_python_instance_is_running_until_the_hidden_child_exits() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("中文 空格 Instance");
    std::fs::create_dir(&root).unwrap();
    let script = "import sys; sys.path.insert(0,sys.argv[1]); from desktop_instance import DesktopInstance\nwith DesktopInstance(sys.argv[2]) as instance:\n assert instance.acquire_or_activate(False)\n print('READY',flush=True)\n sys.stdin.readline()\n";
    let mut child = OwnedChild(
        python(script)
            .arg(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        let result = std::io::BufReader::new(stdout).read_line(&mut line);
        let _ = sender.send((result, line));
    });
    let (result, line) = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("Python instance readiness timeout");
    result.unwrap();
    assert_eq!(line.trim(), "READY");
    reader.join().unwrap();
    let name = mutex_name(&root).unwrap();
    assert!(running(&root, &name).unwrap());
    child.0.stdin.take().unwrap().write_all(b"exit\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "Python child exit timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!running(&root, &name).unwrap());
    assert!(child.0.try_wait().unwrap().is_some());
}

#[test]
fn unc_mutex_paths_are_rejected_lexically_without_network_access() {
    for path in [
        r"\\?\UNC\server\share\folder",
        r"\\server\share\folder",
        r"//server/share/folder",
    ] {
        assert!(local_mutex_path(Path::new(path)).is_err());
        // mutex_name performs this same rejection before canonicalize.
        assert!(matches!(
            mutex_name(Path::new(path)),
            Err(Error::Invalid(_))
        ));
    }
}

#[test]
fn source_data_root_lexical_validation_matches_original_python() {
    let cases = [
        "",
        "relative",
        "C:",
        "C:relative",
        "C:/",
        "C:/old/data",
        "C:\\old\\data",
        "c:/a/./b",
        "C:/a/../b",
        "C:/a:stream/b",
        "\\\\?\\C:\\old",
        "\\\\.\\C:\\old",
        "\\\\server\\share",
        "\\\\server\\share\\old",
        "//server/share/old",
        "///server/share/old",
        "/",
        "/old",
        "/old/./data",
        "/old/../data",
        "/old\\..\\data",
        "/a:b/data",
        "C:/a\0b",
        "//?/C:/old",
        "//./share/old",
        "//?/UNC/../share/old",
        "//?/UNC/server/share",
        "//?/UNC/server/share/old",
    ];
    let script = "import sys,json; sys.path.insert(0,sys.argv[1]); from portable_data import _absolute_path\ndef valid(s):\n p=_absolute_path(s)\n return p is not None and len(p.parts)>=2\nprint(json.dumps([valid(s) for s in json.load(sys.stdin)]))";
    let mut child = OwnedChild(
        python(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    child
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap())
        .unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let expected: Vec<bool> = serde_json::from_reader(stdout).unwrap();
    assert!(child.0.wait().unwrap().success());
    for (path, expected) in cases.iter().zip(expected) {
        assert_eq!(selection::absolute_source(path), expected, "{path:?}");
    }
}
