//! History is a view over the queue. Never remove jobs used by the scheduler,
//! media bindings, checkpoints, idempotency or project and export receipts.
use crate::liveclip_host::LiveclipInstance;
use liveclip_service::{
    LiveclipManagement, LocalMediaImportRow, RevisionRequest, TaskKind, TaskService, TaskState,
    TaskView,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

const READ: &str = "读取任务记录失败，请重新打开任务页。";
const WRITE: &str = "任务记录没有保存，请检查磁盘空间或写入权限。";
const STALE: &str = "任务状态已经变化，请刷新后重新选择。";
static FILE_LOCK: Mutex<()> = Mutex::new(());
// A single opt-in for the failing file, never the whole import or a future app session.
type Permission = (PathBuf, String, String);
static OPT_IN: LazyLock<Mutex<HashSet<Permission>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct History {
    removed: HashMap<String, u64>,
    when: HashMap<String, u64>,
    minor: HashMap<String, String>,
    // Published media live independently of the queue. Pending records are
    // revision-bound so that retrying never leaves the new attempt hidden.
    library: HashMap<String, HashMap<u32, Option<u64>>>,
}

fn read(path: &Path) -> Result<History, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| READ.to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(History::default()),
        Err(_) => Err(READ.into()),
    }
}
fn write(path: &Path, h: &History) -> Result<(), String> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(WRITE)?).map_err(|_| WRITE)?;
    let bytes = serde_json::to_vec(h).map_err(|_| WRITE)?;
    tmp.write_all(&bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| WRITE)?;
    tmp.persist(path).map_err(|_| WRITE)?;
    Ok(())
}

pub(crate) fn library_state(host: &LiveclipInstance) -> Result<History, String> {
    let _lock = FILE_LOCK.lock().map_err(|_| READ)?;
    read(&host.directories().history_path())
}

impl History {
    pub(crate) fn minor(&self, id: &str) -> bool {
        self.minor.contains_key(id)
    }
    pub(crate) fn removed_at(&self, row:&LocalMediaImportRow)->u64 {
        self.when.get(&format!("file:{}:{}",row.task_id,row.ordinal))
            .or_else(||self.when.get(&row.task_id)).copied().unwrap_or_default()
    }
    pub(crate) fn hidden(&self, row: &LocalMediaImportRow) -> bool {
        if !can_remove(row) {
            return false;
        }
        if row.media_id.is_none() && self.removed.get(&row.task_id) == Some(&row.revision) {
            return true;
        }
        let expected = row.media_id.is_none().then_some(row.revision);
        self.library
            .get(&row.task_id)
            .and_then(|m| m.get(&row.ordinal))
            == Some(&expected)
    }
}
fn can_remove(row: &LocalMediaImportRow) -> bool {
    matches!(
        row.state,
        TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled
    )
}
pub(crate) fn tolerable(row: &LocalMediaImportRow) -> bool {
    row.state == TaskState::Failed
        && row.media_id.is_none()
        && !row.waiting_for_previous
        && row
            .error
            .as_ref()
            .is_some_and(|e| retry_candidate(&e.message))
}
fn retry_candidate(message: &str) -> bool {
    matches!(
        message,
        "liveclip_local_import_invalid_media"
            | "liveclip_local_import_decode_warnings"
            | "liveclip_local_import_decode_error"
    )
}
pub(crate) fn allow_minor(host: &LiveclipInstance, task_id: &str, media_id: &str) -> bool {
    let key = (
        host.directories().history_path(),
        task_id.to_owned(),
        media_id.to_owned(),
    );
    OPT_IN
        .lock()
        .is_ok_and(|mut permissions| permissions.remove(&key))
}
pub(crate) fn mark_minor(
    host: &LiveclipInstance,
    task_id: &str,
    media_id: &str,
) -> Result<(), String> {
    let _lock = FILE_LOCK.lock().map_err(|_| WRITE)?;
    let path = host.directories().history_path();
    let mut h = read(&path)?;
    h.minor.insert(media_id.to_owned(), task_id.to_owned());
    write(&path, &h)
}

pub(crate) fn import_message(message: &str) -> Option<&'static str> {
    Some(match message {
        "liveclip_local_import_invalid_media" => {
            "旧版导入未通过。可用现有副本重新检查，或移除后拖入新文件。"
        }
        "liveclip_local_import_probe_error" => {
            "无法读取录像格式或时长。请检查文件是否已录完、能否正常打开。"
        }
        "liveclip_local_import_decode_error" => {
            "录像无法完整解码或时间轴异常。请检查原片，必要时重新导出 MP4。"
        }
        "liveclip_local_import_decode_warnings" => {
            "录像可解码到结尾，但有少量画面报错。可容错重试，剪辑后请检查画面。"
        }
        "liveclip_local_import_command_timeout" => "检查录像超时，可稍后重试。无需重新拖入。",
        _ => return None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    task_id: String,
    revision: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LibraryTarget {
    task_id: String,
    ordinal: u32,
    revision: u64,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List {},
    Remove { targets: Vec<Target> },
    Restore { targets: Vec<Target> },
    LibraryRemove { targets: Vec<LibraryTarget> },
    LibraryRestore { targets: Vec<LibraryTarget> },
    RetryMinor { task_id: String, revision: u64 },
}

fn ended(t: &TaskView) -> bool {
    matches!(
        t.state,
        TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled
    )
}
fn removed(h: &History, t: &TaskView) -> bool {
    ended(t) && h.removed.get(&t.task_id) == Some(&t.revision)
}
fn can_retry_minor(t: &TaskView) -> bool {
    t.kind == TaskKind::Import
        && t.state == TaskState::Failed
        && t.error
            .as_ref()
            .is_some_and(|e| retry_candidate(&e.message))
}
fn update(
    h: &mut History,
    tasks: &[TaskView],
    targets: &[Target],
    hide: bool,
) -> Result<usize, String> {
    let by_id: HashMap<_, _> = tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
    // The caller snapshots IDs and revisions before confirming "all". Anything that
    // finished later, restarted or belongs to a different workspace stays visible.
    if targets.is_empty()
        || targets.iter().any(|target| {
            by_id
                .get(target.task_id.as_str())
                .is_none_or(|t| t.revision != target.revision || !ended(t))
        })
    {
        return Err(STALE.into());
    }
    let mut n = 0;
    for target in targets {
        let t = by_id[target.task_id.as_str()];
        if removed(h, t) == hide {
            continue;
        }
        if hide {
            h.when.insert(t.task_id.clone(),crate::records::now());
            h.removed.insert(t.task_id.clone(), t.revision);
        } else {
            h.when.remove(&t.task_id);
            h.removed.remove(&t.task_id);
            if let Some(entries) = h.library.get_mut(&t.task_id) {
                entries.retain(|_, revision| revision.is_none());
            }
        }
        n += 1;
    }
    Ok(n)
}

fn update_library(
    h: &mut History,
    rows: &[LocalMediaImportRow],
    targets: &[LibraryTarget],
    hide: bool,
) -> Result<usize, String> {
    if targets.is_empty() {
        return Err(STALE.into());
    }
    let index: HashMap<_, _> = rows
        .iter()
        .map(|r| ((r.task_id.as_str(), r.ordinal), r))
        .collect();
    let mut changes = Vec::new();
    for t in targets {
        let r = index
            .get(&(t.task_id.as_str(), t.ordinal))
            .copied()
            .ok_or(STALE)?;
        if t.revision != r.revision || !can_remove(r) {
            return Err(STALE.into());
        }
        changes.push(r);
    }
    let mut count = 0;
    for row in changes {
        if h.hidden(row) == hide {
            continue;
        }
        let id = &row.task_id;
        let unpublished = row.media_id.is_none();
        let stamp=format!("file:{id}:{}",row.ordinal);
        if hide { h.when.insert(stamp,crate::records::now()); } else { h.when.remove(&stamp); }
        let entries = h.library.entry(id.clone()).or_default();
        if hide {
            entries.insert(row.ordinal, unpublished.then_some(row.revision));
            // An unprocessed multi-file task is hidden only if all its failed
            // files are hidden. Never hide a previously published sibling.
            if unpublished
                && rows.iter().filter(|r| &r.task_id == id).all(|r| {
                    r.media_id.is_none() && entries.get(&r.ordinal) == Some(&Some(row.revision))
                })
            {
                h.when.insert(id.clone(),crate::records::now());
                h.removed.insert(id.clone(), row.revision);
            }
        } else {
            if unpublished && h.removed.get(id) == Some(&row.revision) {
                h.when.remove(id);
                h.removed.remove(id);
                for other in rows
                    .iter()
                    .filter(|r| &r.task_id == id && r.media_id.is_none())
                {
                    entries.insert(other.ordinal, Some(other.revision));
                }
            }
            entries.remove(&row.ordinal);
            if entries.is_empty() {
                h.library.remove(id);
            }
        }
        count += 1;
    }
    Ok(count)
}

fn retry_minor(host: &LiveclipInstance, task_id: String, revision: u64) -> Result<Value, String> {
    let service = host.service();
    let task = service.task(&task_id).map_err(|_| STALE)?;
    if task.revision != revision || !can_retry_minor(&task) {
        return Err(STALE.into());
    }
    let pending = service
        .local_media_import_history()
        .map_err(|_| READ)?
        .into_iter()
        .find(|r| {
            r.task_id == task_id
                && r.state == TaskState::Failed
                && !r.waiting_for_previous
                && r.media_id.is_none()
        })
        .ok_or(STALE)?;
    let key = (
        host.directories().history_path(),
        task_id.clone(),
        pending.reserved_media_id,
    );
    let command = RevisionRequest {
        request_id: format!("minor-{}", Uuid::new_v4().simple()),
        expected_revision: revision,
    };
    let mut opts = OPT_IN.lock().map_err(|_| STALE)?;
    // The worker cannot claim permission until this exact revision has been queued.
    service.retry_task(&command, &task_id).map_err(|_| STALE)?;
    opts.insert(key);
    Ok(json!({"queued":true}))
}
fn command(host: &LiveclipInstance, req: Request) -> Result<Value, String> {
    if let Request::RetryMinor { task_id, revision } = req {
        return retry_minor(host, task_id, revision);
    }
    let _lock = FILE_LOCK.lock().map_err(|_| READ)?;
    let path = host.directories().history_path();
    let mut h = read(&path)?;
    let hide = matches!(req, Request::Remove { .. } | Request::LibraryRemove { .. });
    match req {
        Request::LibraryRemove { targets } | Request::LibraryRestore { targets } => {
            let rows = host
                .service()
                .local_media_import_history()
                .map_err(|_| READ)?;
            let changed = update_library(&mut h, &rows, &targets, hide)?;
            if changed > 0 {
                write(&path, &h)?;
            }
            Ok(json!({"changed":changed}))
        }
        Request::List {} => {
            let entries = host.service().task_history_rows().map_err(|_| READ)?;
            let flagged: HashSet<&str> = h.minor.values().map(String::as_str).collect();
            let mut items = Vec::with_capacity(entries.len());
            for entry in entries {
                let t = &entry.task;
                let mut item = serde_json::to_value(&entry).map_err(|_| READ)?;
                item["removed"] = json!(removed(&h, t));
                item["removed_at"] = json!(h.when.get(&t.task_id));
                item["minor"] =
                    json!(flagged.contains(t.task_id.as_str()) && t.state == TaskState::Succeeded);
                item["can_retry_minor"] = json!(can_retry_minor(t));
                if let Some(e) = &t.error
                    && let Some(description) = import_message(&e.message)
                {
                    item["description"] = json!(description);
                }
                items.push(item);
            }
            Ok(json!({"items":items}))
        }
        Request::Remove { targets } | Request::Restore { targets } => {
            let entries = host.service().task_history_rows().map_err(|_| READ)?;
            let tasks: Vec<_> = entries.into_iter().map(|row| row.task).collect();
            let n = update(&mut h, &tasks, &targets, hide)?;
            if n > 0 {
                write(&path, &h)?;
            }
            Ok(json!({"changed":n}))
        }
        Request::RetryMinor { .. } => unreachable!(),
    }
}

#[tauri::command]
pub(crate) async fn liveclip_task_history(
    window: WebviewWindow,
    request: Value,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("请在工具箱主窗口打开任务记录。".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::ShellState>();
        let runtime = crate::liveclip_entry::runtime(&state).ok_or(READ)?;
        let host = runtime.enter(true).map_err(|_| READ)?;
        command(
            &host,
            serde_json::from_value(request).map_err(|_| "任务操作参数无效。")?,
        )
    })
    .await
    .map_err(|_| "任务操作中断，请重试。")?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task(n: usize, state: TaskState) -> TaskView {
        TaskView {
            task_id: n.to_string(),
            kind: TaskKind::Import,
            revision: 3,
            state,
            retry_at_ms: None,
            cancel_requested: false,
            checkpoint: None,
            error: None,
        }
    }
    fn target(n: usize) -> Target {
        Target {
            task_id: n.to_string(),
            revision: 3,
        }
    }
    #[test]
    fn old_task_removal_preserves_published_media_and_syncs_unpublished_rows() {
        let mut h: History =
            serde_json::from_str(r#"{"removed":{"1":3,"2":3},"minor":{}}"#).unwrap();
        let mut rows: Vec<_> = (0..3)
            .map(|i| LocalMediaImportRow {
                task_id: if i < 2 { "1" } else { "2" }.into(),
                revision: 3,
                ordinal: i % 2,
                reserved_media_id: format!("r{i}"),
                media_id: (i == 2).then(|| "ready".into()),
                display_name: format!("录像{i}.mp4"),
                file_bytes: 50,
                duration_ms: None,
                video_size: None,
                created_at_ms: 1,
                state: if i == 2 {
                    TaskState::Succeeded
                } else {
                    TaskState::Failed
                },
                error: None,
                waiting_for_previous: false,
            })
            .collect();
        assert!(h.hidden(&rows[0]) && h.hidden(&rows[1]));
        assert!(!h.hidden(&rows[2]));
        let choose = |ordinal, revision| LibraryTarget {
            task_id: "1".into(),
            ordinal,
            revision,
        };
        assert!(update_library(&mut h, &rows, &[choose(0, 3), choose(1, 2)], false).is_err());
        assert!(h.hidden(&rows[0]));
        assert_eq!(update_library(&mut h, &rows, &[choose(0, 3)], false), Ok(1));
        assert!(!h.hidden(&rows[0]) && h.hidden(&rows[1]));
        assert!(!h.removed.contains_key("1"));
        assert_eq!(update_library(&mut h, &rows, &[choose(0, 3)], true), Ok(1));
        assert_eq!(h.removed.get("1"), Some(&3));
        rows[1].revision += 1;
        assert!(!h.hidden(&rows[1]));
    }
    #[test]
    fn rejects_mixed_active_or_stale_sets_before_changing_any_row() {
        for state in [
            TaskState::Running,
            TaskState::Recovering,
            TaskState::Paused,
            TaskState::Stopping,
            TaskState::Queued,
        ] {
            let rows = [task(1, TaskState::Failed), task(2, state)];
            let mut h = History::default();
            assert!(update(&mut h, &rows, &[target(1), target(2)], true).is_err());
            assert!(h.removed.is_empty());
        }
        let mut stale = target(1);
        stale.revision = 1;
        assert!(
            update(
                &mut History::default(),
                &[task(1, TaskState::Failed)],
                &[stale],
                true
            )
            .is_err()
        );
    }
    #[test]
    fn across_pages_reversible_and_new_attempt_reappears() {
        let mut rows: Vec<_> = (0..123).map(|i| task(i, TaskState::Succeeded)).collect();
        rows[5].state = TaskState::Failed;
        rows[9].state = TaskState::Cancelled;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        let mut h = History::default();
        h.minor.insert("file".into(), "old".into());
        let targets: Vec<_> = (0..122).map(target).collect();
        assert_eq!(update(&mut h, &rows, &targets, true).unwrap(), 122);
        write(&path, &h).unwrap();
        let mut h = read(&path).unwrap();
        assert_eq!(h.minor.len(), 1);
        assert!(removed(&h, &rows[5]));
        assert!(!removed(&h, &rows[122]));
        rows[5].revision += 1;
        assert!(!removed(&h, &rows[5]));
        assert_eq!(update(&mut h, &rows, &[target(9)], false).unwrap(), 1);
        assert!(!removed(&h, &rows[9]));
    }
}
