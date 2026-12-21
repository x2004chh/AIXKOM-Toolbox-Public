//! Read-only task history. A retry or cancellation has its own durable receipt,
//! but the displayed subject comes from the original task.
use crate::{LiveclipStore, TaskKind, TaskResult, TaskView, host_media::valid_display_name, queue};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskHistoryRow {
    pub task: TaskView,
    pub names: Vec<String>,
    pub created_at_ms: i64,
    pub title: String,
    /// Auxiliary retry/cancel receipt, not a second job.
    pub operation: bool,
    /// This attempt failed, but the same recording has a later usable result.
    pub completed_later: bool,
}

// The first eight columns use queue::task_row's layout. Do not read full
// checkpoints into history: they can include authorizations or entire transcripts.
// Use the exact approved revision for multi-source exports, not today's review.
const HISTORY: &str = r#"
WITH tasks AS NOT MATERIALIZED (
    SELECT *, CAST(json_extract(input_json,'$.operation') AS TEXT) AS op FROM live_task
)
SELECT t.task_id,t.kind,t.state,t.revision,t.retry_at_ms,t.cancel_requested,
       CASE WHEN t.kind='transcribe' AND t.op IS NULL
            AND json_type(t.checkpoint_json,'$.position.completed_windows')='integer'
            AND json_type(t.checkpoint_json,'$.position.total_windows')='integer'
            THEN json_object('version',1,'position',json_object(
                'completed_windows',json_extract(t.checkpoint_json,'$.position.completed_windows'),
                'total_windows',json_extract(t.checkpoint_json,'$.position.total_windows'))) END,
       t.error_json,t.created_at_ms,t.op,s.op,
       IFNULL(json_extract(s.input_json,'$.ai_mode') IN ('review','supplement','highlight'),0),
       legacy.task_id IS NOT NULL,
       ref.display_name,m.display_name,room.display_name,
       CASE WHEN s.op IN ('rule_version','project_create','project_rename')
            AND json_type(s.checkpoint_json,'$.position.display_name')='text'
            THEN json_extract(s.checkpoint_json,'$.position.display_name') END,
       CASE WHEN e.task_id IS NOT NULL THEN m.media_id END,
       CASE
       WHEN t.state!='failed' OR t.op IS NOT NULL THEN 0
       WHEN t.kind='transcribe' THEN EXISTS (
           SELECT 1 FROM live_task ok JOIN live_transcript tr
             ON tr.transcript_id=json_extract(ok.checkpoint_json,'$.position.transcript_id')
           WHERE ok.kind='transcribe' AND ok.state='succeeded' AND ok.created_at_ms>t.created_at_ms
             AND json_extract(ok.input_json,'$.operation') IS NULL
             AND tr.media_id=json_extract(t.input_json,'$.media_id')
             AND tr.media_id=json_extract(ok.input_json,'$.media_id')
             AND tr.state='complete' AND json_array_length(tr.segments_json)>0
       )
       WHEN t.kind='import' AND i.ordinal=0 THEN NOT EXISTS (
           SELECT 1 FROM live_local_media_import old
           LEFT JOIN live_media_reference original ON original.reference=old.reference
              AND original.consumed_task_id=old.task_id AND original.purpose='local_import'
           WHERE old.task_id=t.task_id AND NOT EXISTS (
              SELECT 1 FROM live_local_media_import newer
              JOIN live_task ok ON ok.task_id=newer.task_id
              JOIN live_media media ON media.media_id=newer.media_id
              WHERE ok.kind='import' AND ok.state='succeeded' AND ok.created_at_ms>t.created_at_ms
                AND newer.published=1 AND media.seal_state='sealed'
                AND media.file_bytes=original.file_bytes AND media.content_sha256=original.sha256
           )
       )
       ELSE 0 END
FROM tasks t
LEFT JOIN tasks s ON s.task_id=CASE WHEN t.op IN ('retry_task','cancel_task')
    THEN json_extract(t.input_json,'$.payload') ELSE t.task_id END
LEFT JOIN live_import_batch legacy ON legacy.task_id=s.task_id
LEFT JOIN live_local_media_import i ON i.task_id=s.task_id
LEFT JOIN live_media_reference ref ON ref.reference=i.reference
    AND ref.consumed_task_id=i.task_id AND ref.purpose='local_import'
LEFT JOIN live_export e ON e.task_id=s.task_id
LEFT JOIN live_review_event ev ON ev.review_id=e.review_id AND ev.revision=e.review_revision
LEFT JOIN json_each(ev.plan_json,'$.segments') seg
LEFT JOIN live_review review ON review.review_id=CASE
    WHEN s.op IN ('review_create','review_update') THEN json_extract(s.checkpoint_json,'$.position.review_id')
    ELSE e.review_id END
LEFT JOIN live_media m ON m.media_id=CASE
    WHEN i.task_id IS NOT NULL THEN i.media_id
    WHEN seg.type='object' THEN json_extract(seg.value,'$.media_id')
    WHEN review.review_id IS NOT NULL THEN review.media_id
    WHEN s.op IN ('srt_import','transcript_edit','media_rename','product_mark_added','product_mark_deleted')
        THEN json_extract(s.checkpoint_json,'$.position.media_id')
    WHEN s.op IN ('project_rebind','registered_project_rebind') THEN json_extract(s.input_json,'$.payload.media_id')
    ELSE json_extract(s.input_json,'$.media_id') END
LEFT JOIN live_recording rec ON rec.recording_id=m.recording_id
LEFT JOIN live_broadcast_queue b ON b.task_id=s.task_id
LEFT JOIN live_monitor room ON room.room_id=CASE
    WHEN s.op IN ('room_change','native_source_authorization','stop_recording')
        THEN json_extract(s.checkpoint_json,'$.position.room_id')
    ELSE COALESCE(b.room_id,rec.room_id,json_extract(s.input_json,'$.room_id')) END
ORDER BY t.created_at_ms DESC,t.task_id DESC,i.ordinal,seg.key
"#;

impl LiveclipStore {
    /// All tasks in one consistent read, independent of the paged queue cursor.
    pub fn task_history_rows(&self) -> TaskResult<Vec<TaskHistoryRow>> {
        self.read(|db| {
            let mut statement = db.prepare(HISTORY)?;
            let mut rows = statement.query([])?;
            let mut result: Vec<TaskHistoryRow> = Vec::new();
            let mut export_media = HashSet::new();
            while let Some(row) = rows.next()? {
                let task_id: String = row.get(0)?;
                if result
                    .last()
                    .is_none_or(|item| item.task.task_id != task_id)
                {
                    export_media.clear();
                    let mut task = queue::task_row(row)?;
                    if let Some(error) = &mut task.error
                        && !matches!(
                            error.message.as_str(),
                            "liveclip_local_import_invalid_media"
                                | "liveclip_local_import_decode_error"
                                | "liveclip_local_import_probe_error"
                                | "liveclip_local_import_decode_warnings"
                                | "liveclip_local_import_command_timeout"
                        )
                    {
                        error.message = "LiveClip task error".into();
                    }
                    let receipt: Option<String> = row.get(9)?;
                    let change: Option<String> = row.get(10)?;
                    let title = title(task.kind, change.as_deref(), row.get(11)?, row.get(12)?);
                    let prefix = match receipt.as_deref() {
                        Some("retry_task") => "重试",
                        Some("cancel_task") => "取消",
                        _ => "",
                    };
                    result.push(TaskHistoryRow {
                        task,
                        names: Vec::new(),
                        created_at_ms: row.get(8)?,
                        title: format!("{prefix}{title}"),
                        operation: !prefix.is_empty(),
                        completed_later: row.get(18)?,
                    });
                }
                // Repeated cuts of one video count once. Separate imports with
                // the same basename remain separate entries in selection order.
                if let Some(id) = row.get::<_, Option<String>>(17)?
                    && !export_media.insert(id)
                {
                    continue;
                }
                for column in 13..=16 {
                    if let Some(name) = row.get::<_, Option<String>>(column)?
                        && valid_display_name(&name)
                    {
                        result.last_mut().unwrap().names.push(name);
                        break;
                    }
                }
            }
            Ok(result)
        })
    }
}

fn title(kind: TaskKind, change: Option<&str>, ai: bool, legacy: bool) -> &'static str {
    match change {
        Some("room_change") => "更新直播间",
        Some("native_source_authorization") => "管理直播间授权",
        Some("stop_recording") => "停止录制",
        Some("project_create") => "创建项目",
        Some("project_rename") => "重命名项目",
        Some("project_rebind" | "registered_project_rebind") => "重新关联录像",
        Some("media_rename") => "重命名录像",
        Some("product_mark_added") => "添加商品标记",
        Some("product_mark_deleted") => "删除商品标记",
        Some("srt_import") => "导入字幕",
        Some("transcript_edit") => "编辑字幕",
        Some("rule_version") => "保存规则包",
        Some("review_create") => "创建审片草稿",
        Some("review_update") => "更新审片结果",
        _ => match kind {
            TaskKind::Import if legacy => "导入旧版资料",
            TaskKind::Import => "导入录像",
            TaskKind::Transcribe => "转写字幕",
            TaskKind::Rules if ai => "AI 选段",
            TaskKind::Rules => "规则选段",
            TaskKind::Monitor => "监控直播间",
            TaskKind::Recording => "录制直播",
            TaskKind::Export => "导出视频",
        },
    }
}
