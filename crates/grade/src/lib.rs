#![forbid(unsafe_code)]

pub mod master;
mod pixels;
mod service;
mod session;
pub use aixkom_grade_core::normalize;
pub use service::GradeService;

use aixkom_grade_core::{reply, request};
use serde_json::{Value, json};
use std::{ffi::OsStr, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

pub struct Worker {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    seq: u64,
    deadline: Duration,
}

impl Worker {
    pub async fn open(
        exe: &Path,
        prefix: &[&OsStr],
        config: &Path,
        deadline: Duration,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(config).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.args(prefix)
            .args(["mcp", "--compact"])
            .current_dir(config)
            .env("LIGHTCRAFT_CONFIG_DIR", config)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x08004000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        let mut child = cmd.spawn().map_err(|e| format!("调色不可用：{e}"))?;
        let input = child.stdin.take().ok_or("调色引擎输入不可用。")?;
        let output = BufReader::new(child.stdout.take().ok_or("调色引擎输出不可用。")?).lines();
        let mut worker = Self {
            child,
            input,
            output,
            seq: 0,
            deadline,
        };
        let initialized = async {
            worker.call("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"AIXKOM","version":"1"}})).await?;
            worker
                .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                .await
        };
        let result = timeout(deadline.min(Duration::from_secs(30)), initialized)
            .await
            .unwrap_or_else(|_| Err("调色引擎响应超时。".into()));
        if let Err(e) = result {
            worker.close().await?;
            return Err(e);
        }
        Ok(worker)
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    async fn send(&mut self, value: Value) -> Result<(), String> {
        let mut bytes = value.to_string().into_bytes();
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| "调色引擎已退出，请重试。".into())
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.seq = self.seq.checked_add(1).ok_or("调色引擎序号溢出。")?;
        let id = self.seq;
        timeout(self.deadline, async {
            self.send(request(id, method, params)).await?;
            loop {
                let line = self
                    .output
                    .next_line()
                    .await
                    .ok()
                    .flatten()
                    .ok_or("调色引擎已退出，请重试。")?;
                if let Some(result) = reply(&line, id)? {
                    return Ok(result);
                }
            }
        })
        .await
        .map_err(|_| "调色引擎响应超时。")?
    }

    pub async fn tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let v = self
            .call("tools/call", json!({"name":name,"arguments":args}))
            .await?;
        if v["isError"].as_bool() == Some(true) {
            let detail = v["content"]
                .as_array()
                .and_then(|parts| parts.iter().find(|p| p["type"] == "text"))
                .and_then(|p| p["text"].as_str())
                .unwrap_or("");
            return Err(format!(
                "调色处理失败：{}",
                detail.chars().take(450).collect::<String>()
            ));
        }
        Ok(v)
    }

    pub async fn command(&mut self, name: &str, params: Value) -> Result<Value, String> {
        Ok(self
            .tool("command_run", json!({"id":name,"params":params}))
            .await?["structuredContent"]
            .clone())
    }

    pub async fn close(mut self) -> Result<(), String> {
        if self.child.try_wait().map_err(|e| e.to_string())?.is_none() {
            self.child.kill().await.map_err(|e| e.to_string())?;
        }
        self.child.wait().await.map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{ffi::OsString, path::PathBuf};
    use tempfile::TempDir;

    pub(super) struct Fake {
        pub(super) root: TempDir,
        pub(super) exe: PathBuf,
        pub(super) args: Vec<OsString>,
    }

    impl Fake {
        pub(super) fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let script = root.path().join("fake-cli.ps1");
            std::fs::write(&script, include_str!("../tests/fixtures/fake-cli.ps1")).unwrap();
            Self {
                root,
                exe: PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                    .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
                args: vec![
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-ExecutionPolicy".into(),
                    "Bypass".into(),
                    "-File".into(),
                    script.into_os_string(),
                ],
            }
        }

        async fn worker(&self) -> Worker {
            let args = self
                .args
                .iter()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>();
            Worker::open(&self.exe, &args, self.root.path(), Duration::from_secs(10))
                .await
                .unwrap()
        }
    }

    pub(super) fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn worker_reassembles_partial_lines_and_discards_unmatched_frames() {
        runtime().block_on(async {
            let fake = Fake::new();
            let mut worker = fake.worker().await;
            let split = worker.call("split", json!({})).await;
            let coalesced = worker.call("coalesced", json!({})).await;
            let sequence = worker.call("echo-id", json!({})).await;
            worker.close().await.unwrap();
            assert_eq!(split.unwrap(), "split");
            assert_eq!(coalesced.unwrap(), "current");
            assert_eq!(sequence.unwrap(), 4);
        });
    }

    #[test]
    fn malformed_reply_is_reported_and_worker_can_be_closed() {
        runtime().block_on(async {
            let fake = Fake::new();
            let mut worker = fake.worker().await;
            let result = worker.call("bad-format", json!({})).await;
            worker.close().await.unwrap();
            assert!(result.unwrap_err().contains("引擎已退出"));
        });
    }

    #[test]
    fn worker_deadline_and_eof_are_distinct_and_exited_child_is_reaped() {
        runtime().block_on(async {
            let fake = Fake::new();
            let mut worker = fake.worker().await;
            worker.deadline = Duration::from_millis(150);
            let deadline = worker.call("timeout", json!({})).await;
            worker.deadline = Duration::from_secs(10);
            let eof = worker.call("exit", json!({})).await;
            let status = timeout(Duration::from_secs(5), worker.child.wait()).await;
            worker.close().await.unwrap();
            assert!(deadline.unwrap_err().contains("超时"));
            assert!(eof.unwrap_err().contains("引擎已退出"));
            assert!(status.unwrap().unwrap().success());
        });
    }
}
