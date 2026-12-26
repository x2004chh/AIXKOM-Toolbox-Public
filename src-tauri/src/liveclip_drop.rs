//! Only the main window's native drop event can issue a local import selection.
use crate::{ShellState, liveclip_entry, liveclip_host::LiveclipInstance};
use liveclip_service::{ErrorCode, TaskError, TaskKind, TaskSubmission};
use media_process::FileGuard;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

const MAX_FILES: usize = 100;
const EXPIRED: &str = "拖入的文件已处理或选择已过期，请重新拖入。";
struct DropBatch {
    id: String,
    expires: Instant,
    paths: Vec<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Drops(Mutex<VecDeque<DropBatch>>);

impl Drops {
    pub(crate) fn issue(&self, paths: &[&str]) -> String {
        let id = Uuid::new_v4().simple().to_string();
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        pending.retain(|batch| batch.expires > now);
        if pending.len() >= 16 {
            pending.pop_front();
        }
        pending.push_back(DropBatch {
            id: id.clone(),
            expires: now + Duration::from_secs(30),
            paths: paths
                .iter()
                .take(MAX_FILES + 1)
                .map(PathBuf::from)
                .collect(),
        });
        id
    }

    pub(crate) fn take(&self, id: &str) -> Result<Vec<PathBuf>, String> {
        let mut pending = self.0.lock().map_err(|_| EXPIRED)?;
        let now = Instant::now();
        pending.retain(|batch| batch.expires > now);
        let index = pending
            .iter()
            .position(|batch| batch.id == id)
            .ok_or(EXPIRED)?;
        let paths = pending.remove(index).ok_or(EXPIRED)?.paths;
        if paths.len() > MAX_FILES {
            return Err(format!("一次最多拖入 {MAX_FILES} 个文件，请分批导入。"));
        }
        Ok(paths)
    }
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ["mp4", "mov", "ts"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

fn failure(error: TaskError) -> &'static str {
    match error.code {
        ErrorCode::DiskLow | ErrorCode::DiskFull | ErrorCode::DbNoSpace => {
            "磁盘空间不足，请释放空间后重试。"
        }
        ErrorCode::StorageBusy => "正在导入其他录像，请稍后重试。",
        ErrorCode::ShuttingDown => "工具箱正在退出，未能导入。",
        _ => "导入失败，请检查文件和工作区权限。",
    }
}

fn enqueue(host: &LiveclipInstance, path: &Path, name: &str) -> Result<String, &'static str> {
    if !supported(path) {
        return Err("请拖入 MP4、MOV 或 TS 视频文件，不展开文件夹。");
    }
    let guard =
        FileGuard::open(path).map_err(|_| "无法打开本地视频，请检查文件是否被占用或仍在录制。")?;
    let reference = host
        .register_local_media_selection(guard, name)
        .map_err(failure)?;
    let ticket = host
        .submit_local_import(&TaskSubmission {
            request_id: format!("drop-{}", Uuid::new_v4().simple()),
            kind: TaskKind::Import,
            input_version: 1,
            input: json!({"media_refs":[reference]}),
            max_attempts: 1,
        })
        .map_err(failure)?;
    Ok(ticket.task_id)
}

#[tauri::command]
pub(crate) async fn liveclip_drop_media(
    window: WebviewWindow,
    request: Value,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("请从工具箱主窗口拖入录像。".into());
    }
    let paths = window
        .state::<Drops>()
        .take(request["drop_id"].as_str().ok_or(EXPIRED)?)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<ShellState>();
        let runtime = liveclip_entry::runtime(&state).ok_or("录制模块不可用。")?;
        let host = runtime.enter(true).map_err(|_| "录制工作区暂不可用。")?;
        host.resources()
            .media_tools()
            .map_err(|_| "缺少本地视频组件，请检查工具箱安装目录。")?;
        let mut imports = Vec::new();
        let mut skipped = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名素材");
            match enqueue(&host, &path, name) {
                Ok(id) => imports.push(json!({"task_id":id, "display_name":name})),
                Err(message) => skipped.push(json!({"display_name":name, "message":message})),
            }
        }
        Ok(json!({"imports":imports, "skipped":skipped}))
    })
    .await
    .map_err(|_| "拖放导入意外中断，请先核对任务列表。".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_token_only_claims_its_native_files_once() {
        let drops = Drops::default();
        let id = drops.issue(&["a.mp4", "b.ts"]);
        assert!(drops.take("forged").is_err());
        assert_eq!(
            drops.take(&id).unwrap(),
            vec![PathBuf::from("a.mp4"), PathBuf::from("b.ts")]
        );
        assert!(drops.take(&id).is_err());
        let expired = drops.issue(&["a.mp4"]);
        drops.0.lock().unwrap()[0].expires = Instant::now();
        assert!(drops.take(&expired).is_err());
        assert!(drops.take(&drops.issue(&["a.mp4"; MAX_FILES + 1])).is_err());
    }

    #[test]
    fn drop_types_match_the_native_container_verifier() {
        for name in ["a.Mp4", "b.mov", "d.TS"] {
            assert!(supported(Path::new(name)));
        }
        for name in [
            "folder",
            "a.mp4.exe",
            "x.png",
            "b.lnk",
            "a.m3u8",
            "c.mkv",
            "e.webm",
            "f.avi",
        ] {
            assert!(!supported(Path::new(name)));
        }
    }
}
