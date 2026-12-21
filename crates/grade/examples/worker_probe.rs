//! Local test driver for a synthetic MCP transcript or a single injected fault.
use aixkom_grade::Worker;
use serde_json::{Value, json};
use std::{ffi::OsStr, path::Path, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run())
}
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    let [_, mode, exe, root, data] = args.as_slice() else {
        return Err("usage: worker_probe fake|real EXE ROOT SCRIPT_OR_TRACE".into());
    };
    let fake = mode == "fake";
    let prefix: Vec<&OsStr> = if fake { vec![data.as_os_str()] } else { vec![] };
    let root = Path::new(root);
    let mut worker = Worker::open(
        Path::new(exe),
        &prefix,
        root,
        Duration::from_secs(if fake { 2 } else { 30 }),
    )
    .await?;
    if fake {
        let result = worker.call("probe", json!({})).await;
        println!(
            "{}",
            match result {
                Ok(v) => json!({"ok":v}),
                Err(e) => json!({"error":e}),
            }
        );
    } else {
        let rows: Vec<(String, String)> = serde_json::from_slice(&std::fs::read(data)?)?;
        let mut results = Vec::new();
        let mut photo = Value::Null;
        for (direction, line) in rows {
            if direction != "send" {
                continue;
            }
            let msg: Value = serde_json::from_str(&line)?;
            if msg["method"] != "tools/call" {
                continue;
            }
            let mut params = msg["params"].clone();
            match params["arguments"]["id"].as_str() {
                Some("library.import") => {
                    params["arguments"]["params"]["paths"] = json!([root.join("source.png")])
                }
                Some("library.select") => params["arguments"]["params"]["ids"] = json!([photo]),
                Some("app.export") => {
                    params["arguments"]["params"]["path"] = json!(root.join("master.png"))
                }
                _ => (),
            }
            let result = worker.call("tools/call", params).await?;
            if result["isError"] == true {
                return Err(result.to_string().into());
            }
            if let Some(id) = result["structuredContent"]["imported"].get(0) {
                photo = id.clone();
            }
            results.push(result);
        }
        std::fs::write(root.join("replies.json"), serde_json::to_vec(&results)?)?;
    }
    worker.close().await?;
    Ok(())
}
