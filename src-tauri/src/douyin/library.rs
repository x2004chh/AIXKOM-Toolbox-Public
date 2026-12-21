//! Bridge completed recorder files to the native scheduler. The caller serializes polls
//! on a blocking worker. Original files are never renamed, opened for writing or removed.
use crate::liveclip_host::LiveclipInstance;
use liveclip_service::{
    ErrorCode, LiveclipManagement, MediaReferencePurpose, RevisionRequest, TaskError, TaskKind,
    TaskResult, TaskService, TaskState, TaskSubmission,
};
use media_process::FileGuard;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Component, Path},
    time::UNIX_EPOCH,
};

const WRITE_ERROR: &str = "无法保存录像入库记录，原片已保留。请检查可用空间和目录权限。";
const READ_ERROR: &str = "无法读取录像入库记录，已暂停自动导入以防重复。";

type Journal = BTreeMap<String, Entry>;

#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    stamp: String,
    modified_ns: u64,
    title: String,
    transcribe: bool,
    // Keep the *same* registered reference across a crash between submit and acknowledgement.
    reference: String,
    import_id: Option<String>,
    media_id: Option<String>,
    project_id: Option<String>,
    speech_id: Option<String>,
    finished: bool,
    failure: Option<String>,
}

fn load(path: &Path) -> Result<Journal, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| READ_ERROR.to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::new()),
        Err(_) => Err(READ_ERROR.into()),
    }
}

fn save(path: &Path, journal: &Journal) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or(WRITE_ERROR)?)
        .map_err(|_| WRITE_ERROR)?;
    serde_json::to_writer(&mut temp, journal).map_err(|_| WRITE_ERROR)?;
    temp.as_file().sync_all().map_err(|_| WRITE_ERROR)?;
    temp.persist(path).map_err(|_| WRITE_ERROR)?;
    Ok(())
}

fn lock_room(path: &Path) -> Result<fs::File, String> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(|_| WRITE_ERROR)?;
    file.try_lock()
        .map_err(|_| "暂时无法锁定该直播间的入库记录，稍后重试。")?;
    Ok(file)
}

fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

fn eligible(videos: &Path, source: &Path) -> bool {
    // Python may return a DOS path for a verbatim drive path provided by Rust.
    fn plain(path: &Path) -> &Path {
        path.to_str()
            .and_then(|p| p.strip_prefix(r"\\?\"))
            .map(Path::new)
            .unwrap_or(path)
    }
    let videos = plain(videos);
    let source = plain(source);
    source.is_absolute()
        && source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        && source.strip_prefix(videos).is_ok_and(|relative| {
            relative.file_name().is_some()
                && relative.components().all(|part| {
                    matches!(part, Component::Normal(name)
                if !name.as_encoded_bytes().contains(&b':'))
                })
        })
}

fn title(name: &str, source: &Path) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let name = name.trim();
    let label = if !name.is_empty() && !stem.contains(name) {
        format!("{} · {stem}", name.chars().take(32).collect::<String>())
    } else {
        stem.into_owned()
    };
    label
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':'))
        .take(120)
        .collect()
}

fn error_message(error: &TaskError) -> &'static str {
    match error.code {
        ErrorCode::DiskLow | ErrorCode::DiskFull | ErrorCode::DbNoSpace => {
            "空间不足，录像原片已保留。请腾出空间后再导入。"
        }
        ErrorCode::StorageBusy | ErrorCode::ShuttingDown => "正在等待录像入库，原片已保留。",
        ErrorCode::RequestConflict => "录像入库记录冲突，已停止重复提交，原片已保留。",
        _ => "自动入库未完成，请查看任务记录。原片已保留。",
    }
}

fn advance(host: &LiveclipInstance, key: &str, entry: &mut Entry) -> TaskResult<()> {
    if entry.import_id.is_none() {
        let ticket = host.submit_local_import(&TaskSubmission {
            request_id: format!("dy-import-{key}"),
            kind: TaskKind::Import,
            input_version: 1,
            input: json!({"media_refs": [&entry.reference]}),
            max_attempts: 1,
        })?;
        entry.import_id = Some(ticket.task_id);
    }
    let service = host.service();
    if entry.media_id.is_none() {
        let Some(task) = entry.import_id.as_deref() else {
            return Ok(());
        };
        match service.task(task)?.state {
            TaskState::Succeeded => {
                entry.media_id = host
                    .local_import_progress(task)?
                    .media_ids
                    .into_iter()
                    .next();
                if entry.media_id.is_none() {
                    entry.failure = Some("未取得已入库的录像，请查看任务记录。原片已保留。".into());
                    return Ok(());
                }
            }
            TaskState::Failed | TaskState::Cancelled => {
                entry.failure = Some("录像导入失败或已取消，请查看任务记录。原片已保留。".into());
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
    let Some(media) = &entry.media_id else {
        return Ok(());
    };
    if entry.project_id.is_none() {
        let project = service.create_project(
            &RevisionRequest {
                request_id: format!("dy-project-{key}"),
                expected_revision: 0,
            },
            &entry.title,
            std::slice::from_ref(media),
        )?;
        entry.project_id = Some(project.project_id);
    }
    if !entry.transcribe {
        entry.finished = true;
        return Ok(());
    }
    if entry.speech_id.is_none() {
        let ticket = host.speech().submit(&TaskSubmission {
            request_id: format!("dy-speech-{key}"),
            kind: TaskKind::Transcribe,
            input_version: 1,
            input: json!({"media_id": media}),
            max_attempts: 1,
        })?;
        entry.speech_id = Some(ticket.task_id);
    }
    if let Some(task) = &entry.speech_id {
        match service.task(task)?.state {
            TaskState::Succeeded => entry.finished = true,
            TaskState::Failed | TaskState::Cancelled => {
                entry.failure = Some("录像已入库，转写失败或已取消。可从项目中重新转写。".into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn summary(journal: &Journal, issue: Option<&str>) -> Value {
    let ready = journal.values().filter(|e| e.project_id.is_some());
    let count = ready.clone().count();
    let latest = ready.max_by_key(|e| e.modified_ns);
    let newest = journal.values().max_by_key(|e| e.modified_ns);
    let failed = newest.and_then(|entry| entry.failure.as_deref());
    let (stage, message) = if let Some(text) = issue.or(failed) {
        ("failed", text)
    } else if journal
        .values()
        .any(|e| e.project_id.is_none() && e.failure.is_none())
    {
        ("importing", "正在校验录像并创建项目")
    } else if journal.values().any(|e| !e.finished && e.failure.is_none()) {
        ("transcribing", "录像已入库，正在排队或转写")
    } else if let Some(last) = latest {
        (
            "ready",
            if last.transcribe {
                "录像已入库，转写已完成"
            } else {
                "录像已入库"
            },
        )
    } else {
        ("idle", "")
    };
    json!({
        "count": count, "stage": stage, "message": message,
        "media_id": latest.and_then(|e| e.media_id.as_deref()),
        "project_id": latest.and_then(|e| e.project_id.as_deref()),
        "speech_task_id": latest.and_then(|e| e.speech_id.as_deref()),
    })
}

pub(super) fn sync(
    root: &Path,
    videos: &Path,
    host: &LiveclipInstance,
    room_id: &str,
    name: &str,
    transcribe: bool,
    files: &[Value],
) -> Result<Value, String> {
    let dir = root.join("library");
    fs::create_dir_all(&dir).map_err(|_| WRITE_ERROR)?;
    if dir.canonicalize().map_err(|_| READ_ERROR)?.parent()
        != Some(root.canonicalize().map_err(|_| READ_ERROR)?.as_path())
    {
        return Err(READ_ERROR.into());
    }
    let path = dir.join(format!("{}.json", digest(&[room_id.as_bytes()])));
    // The OS releases the lock on crash. This never waits on recorder control calls.
    let _lock = lock_room(&path)?;
    let mut journal = load(&path)?;
    let mut issue = None;
    // Resume the outstanding import before creating a new multi-gigabyte snapshot.
    let pending = journal
        .values()
        .any(|e| e.project_id.is_none() && e.failure.is_none());
    let candidates = if pending { &[][..] } else { files };
    // Fast path for historical files. Never fingerprint or copy them on every poll.
    let known: HashSet<_> = journal.values().map(|e| e.stamp.clone()).collect();
    for item in candidates {
        let Some(source) = item["path"].as_str().map(Path::new) else {
            continue;
        };
        if !eligible(videos, source) {
            continue;
        }
        let Some(size) = item["size"].as_u64().filter(|n| *n > 0) else {
            continue;
        };
        let stamp = digest(&[
            source.as_os_str().as_encoded_bytes(),
            &size.to_le_bytes(),
            &item["mtime"].as_u64().unwrap_or_default().to_le_bytes(),
        ]);
        if known.contains(&stamp) {
            continue;
        }
        // FileGuard pins every NTFS ancestor, rejects reparse points and excludes active writers.
        let Ok(guard) = FileGuard::open(source) else {
            issue = Some("录像被占用或无法读取，稍后自动重试。");
            continue;
        };
        let metadata = guard
            .file()
            .metadata()
            .map_err(|_| "读取录像信息失败，原片已保留。")?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| u64::try_from(d.as_nanos()).ok());
        let Some(modified_ns) = modified
            .filter(|t| metadata.len() == size && item["mtime"].as_u64().is_none_or(|ns| ns == *t))
        else {
            issue = Some("录像文件有变化，等待封片后重新检查。");
            continue;
        };
        // A same-volume rename must not create a second media item.
        let identity = guard.identity();
        let key = digest(&[
            room_id.as_bytes(),
            &identity.volume_serial_number.to_le_bytes(),
            &identity.file_id,
            &size.to_le_bytes(),
            &modified_ns.to_le_bytes(),
        ]);
        if let Some(existing) = journal.get_mut(&key) {
            existing.stamp = stamp;
            save(&path, &journal)?;
            continue;
        }
        let title = title(name, source);
        match host.register_media_reference(
            guard,
            MediaReferencePurpose::LocalImport,
            &format!("{title}.mp4"),
        ) {
            Ok(reference) => {
                journal.insert(
                    key,
                    Entry {
                        stamp,
                        modified_ns,
                        title,
                        transcribe,
                        reference,
                        ..Entry::default()
                    },
                );
                save(&path, &journal)?;
            }
            Err(error) => issue = Some(error_message(&error)),
        }
        break; // At most one potentially multi-gigabyte snapshot per poll.
    }
    let mut changed = false;
    for (key, entry) in &mut journal {
        if entry.finished || entry.failure.is_some() {
            continue;
        }
        let original = entry.clone();
        if let Err(error) = advance(host, key, entry) {
            let message = if entry.project_id.is_some() {
                "录像已入库，自动转写未完成。请在项目中查看转写任务。"
            } else if entry.media_id.is_some() {
                "录像已入库，创建项目失败。请在录像列表查看。"
            } else {
                error_message(&error)
            };
            if error.retryable {
                issue = Some(message);
            } else {
                entry.failure = Some(message.to_owned());
            }
        }
        changed |= original != *entry;
    }
    if changed {
        save(&path, &journal)?;
    }
    Ok(summary(&journal, issue))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mp4_descendants_are_eligible() {
        let videos = std::env::temp_dir().join("douyin-videos");
        assert!(eligible(&videos, &videos.join("直播/封片.MP4")));
        for path in ["../other.mp4", "unfinished.mp4.part", "movie:stream.mp4"] {
            assert!(!eligible(&videos, &videos.join(path)));
        }
        assert!(!eligible(
            &videos,
            &videos.with_file_name("douyin-videos2").join("other.mp4")
        ));
        #[cfg(windows)]
        assert!(eligible(
            Path::new(r"\\?\E:\videos"),
            Path::new(r"E:\videos\one.mp4")
        ));
    }

    #[test]
    fn project_is_available_before_speech_finishes() {
        let mut journal = Journal::new();
        assert_eq!(summary(&journal, None)["stage"], "idle");
        for (key, modified_ns) in [("z", 1), ("a", 2)] {
            journal.insert(
                key.to_owned(),
                Entry {
                    media_id: Some(format!("media-{key}")),
                    project_id: Some(format!("project-{key}")),
                    transcribe: true,
                    modified_ns,
                    finished: key == "z",
                    ..Entry::default()
                },
            );
        }
        let status = summary(&journal, None);
        assert_eq!(status["stage"], "transcribing");
        assert_eq!(status["count"], 2);
        assert_eq!(status["media_id"], "media-a");
        assert_eq!(status["project_id"], "project-a");
        journal.get_mut("a").unwrap().finished = true;
        assert_eq!(summary(&journal, None)["stage"], "ready");
    }

    #[test]
    fn concurrent_polls_cannot_submit_the_same_room_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("room.json");
        let held = lock_room(&path).unwrap();
        assert!(lock_room(&path).is_err());
        assert!(lock_room(&dir.path().join("other.json")).is_ok());
        drop(held);
        assert!(lock_room(&path).is_ok());
    }

    #[test]
    fn receipts_survive_restart_and_corruption_cannot_restart_imports() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("room.json");
        let mut journal = load(&file).unwrap();
        journal.insert(
            "a".into(),
            Entry {
                reference: "existing-ref".into(),
                modified_ns: 2,
                ..Default::default()
            },
        );
        save(&file, &journal).unwrap();
        let mut journal = load(&file).unwrap();
        assert_eq!(journal["a"].reference, "existing-ref");
        assert_eq!(summary(&journal, None)["stage"], "importing");
        journal.insert(
            "z".into(),
            Entry {
                media_id: Some("old-media".into()),
                project_id: Some("old-project".into()),
                modified_ns: 1,
                finished: true,
                ..Default::default()
            },
        );
        journal.get_mut("a").unwrap().failure = Some("导入失败".into());
        save(&file, &journal).unwrap();
        let status = summary(&load(&file).unwrap(), None);
        assert_eq!(status["count"], 1);
        assert_eq!(status["media_id"], "old-media");
        assert_eq!(status["project_id"], "old-project");
        assert_eq!(status["stage"], "failed");
        fs::write(&file, b"{").unwrap();
        assert!(load(&file).is_err());
    }
}
