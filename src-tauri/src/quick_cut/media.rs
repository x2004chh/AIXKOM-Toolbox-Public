use crate::liveclip_host::LiveclipInstance;
use liveclip_service::{ErrorCode, LocalMediaImportRow, TaskState};
use serde::Serialize;

/// Only public library fields cross the bridge. In particular, never send a
/// snapshot reference, local path, or worker's raw error back to the window.
#[derive(Debug, Serialize)]
pub(super) struct ImportRow {
    pub task_id: String,
    pub ordinal: u32,
    pub media_id: Option<String>,
    pub display_name: String,
    pub state: TaskState,
    pub error: Option<String>,
    pub created_at_ms: i64,
    pub duration_ms: Option<u64>,
    pub resolution: Option<String>,
    pub file_bytes: u64,
    pub minor: bool,
    pub removed: bool,
    pub removed_at: u64,
    pub revision: u64,
    pub can_retry: bool,
    pub can_retry_minor: bool,
}

pub(super) fn imports(host: &LiveclipInstance) -> Result<Vec<ImportRow>, String> {
    let history = crate::task_history::library_state(host)?;
    super::prepare::poll_existing(|| host.service().local_media_import_history())
        .map(|rows| {
            rows.into_iter()
                .map(|row| {
                    let removed = history.hidden(&row);
                    let stamp=history.removed_at(&row);
                    let mut item = ImportRow::from(row);
                    item.removed_at=stamp;
                    item.removed = removed;
                    item.minor = item.media_id.as_ref().is_some_and(|id| history.minor(id));
                    item
                })
                .collect()
        })
        .map_err(|_| "暂时无法读取导入记录，请稍后重试。".to_owned())
}

impl From<LocalMediaImportRow> for ImportRow {
    fn from(row: LocalMediaImportRow) -> Self {
        Self {
            minor: false,
            removed: false,
            removed_at: 0,
            revision: row.revision,
            can_retry: matches!(row.state, TaskState::Failed | TaskState::Paused)
                && !row.waiting_for_previous,
            can_retry_minor: crate::task_history::tolerable(&row),
            error: (row.state == TaskState::Failed).then(|| import_error(&row).to_owned()),
            task_id: row.task_id,
            ordinal: row.ordinal,
            media_id: row.media_id,
            display_name: row.display_name,
            state: row.state,
            created_at_ms: row.created_at_ms,
            duration_ms: row.duration_ms,
            resolution: row.video_size.map(|(w, h)| format!("{w}×{h}")),
            file_bytes: row.file_bytes,
        }
    }
}

fn import_error(row: &LocalMediaImportRow) -> &'static str {
    if row.waiting_for_previous {
        return "同批前一个文件导入失败，这个文件还未处理。请单独导入。";
    }
    if let Some(error) = &row.error
        && let Some(message) = crate::task_history::import_message(&error.message)
    {
        return message;
    }
    match row.error.as_ref().map(|error| error.code) {
        Some(ErrorCode::DiskLow | ErrorCode::DiskFull | ErrorCode::DbNoSpace) => {
            "磁盘空间不足，请腾出空间后重试。"
        }
        Some(ErrorCode::VerificationFailed) => {
            "录像未通过完整性检查，请检查原片能否完整播放，或重新导出为 MP4 后再导入。"
        }
        Some(ErrorCode::CapabilityUnavailable) => "缺少视频处理组件，请检查工具箱安装目录。",
        Some(ErrorCode::Interrupted | ErrorCode::ShuttingDown) => "导入中断，请重试。",
        _ => "未能完成导入，请检查录像和工作区是否可用。",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use liveclip_service::TaskError;

    #[test]
    fn import_history_does_not_expose_worker_details_or_blame_unprocessed_files() {
        let mut row = LocalMediaImportRow {
            task_id: "task".into(),
            reserved_media_id: "reserved".into(),
            revision: 1,
            ordinal: 1,
            media_id: None,
            display_name: "新录像.mp4".into(),
            state: TaskState::Failed,
            error: Some(TaskError {
                code: ErrorCode::VerificationFailed,
                message: "private-worker-output".into(),
                retryable: false,
                retry_at_ms: None,
            }),
            created_at_ms: 1,
            duration_ms: None,
            video_size: None,
            file_bytes: 100,
            waiting_for_previous: false,
        };
        let output = serde_json::to_value(ImportRow::from(row.clone())).unwrap();
        assert_eq!(output["state"], "failed");
        assert!(output["media_id"].is_null());
        assert!(output["resolution"].is_null());
        assert!(!output.to_string().contains("private-worker-output"));
        assert!(output["error"].as_str().unwrap().contains("完整性"));
        row.waiting_for_previous = true;
        let skipped = ImportRow::from(row.clone());
        assert!(skipped.error.unwrap().contains("还未处理"));
        row.waiting_for_previous = false;
        row.state = TaskState::Succeeded;
        row.video_size = Some((1088, 1920));
        assert_eq!(
            ImportRow::from(row).resolution.as_deref(),
            Some("1088×1920")
        );
    }
}
