//! Read-only failure notifications. Poll on the alert thread, never on the
//! recorder loop. Outbound text consists solely of fixed labels and counts.
use super::LiveclipInstance;
use liveclip_service::{
    EventCursor, EventRead, TaskEvent, TaskFilter, TaskKind, TaskService, TaskState,
};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const PAGE: u32 = 512;
const LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct JobWatch {
    since: Option<i64>,
    cursor: Option<EventCursor>,
    stamp: Option<(SystemTime, u64)>,
    batch: Option<Batch>,
    reported: HashSet<Problem>,
}

// QuickCut commits the current batch in SQLite. In particular, rendering
// semi-finished clips is not a live_task. Never deserialize paths, prompts, names
// or task error messages into notification data.
#[derive(Deserialize)]
struct Batch {
    id: String,
    #[serde(default)]
    subtitles_only: bool,
    #[serde(default)]
    filter_only: bool,
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    key: String,
    step: String,
    media_id: Option<String>,
    #[serde(default)]
    source: Source,
    #[serde(default)]
    spans: Vec<IgnoredAny>,
    #[serde(default)]
    prepared: Prepared,
    #[serde(rename = "error", default, deserialize_with = "cancelled")]
    cancelled: bool,
}

// QuickCut maps cancelled tasks to a generic failed step. Keep only the
// cancellation flag; never keep the original message or include it in a notice.
fn cancelled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Option::<String>::deserialize(d)?
        .is_some_and(|s| s.starts_with("剪辑任务已取消") || s.starts_with("任务已暂停")))
}

#[derive(Default, Deserialize)]
struct Source {
    task_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Prepared {
    speech_id: Option<String>,
    rules_id: Option<String>,
    rules_only: bool,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Problem {
    Import,
    Speech,
    Select,
    Export,
    Cut,
    Fallback,
}

impl Problem {
    fn label(self) -> &'static str {
        match self {
            Self::Import => "导入失败",
            Self::Speech => "转录失败",
            Self::Select => "选段失败",
            Self::Export => "导出失败",
            Self::Cut => "剪辑失败",
            Self::Fallback => "AI 补选未完成，已按规则筛选",
        }
    }
}

impl Batch {
    fn owned(&self, ids: &mut HashSet<String>) {
        for item in &self.items {
            for id in [
                &item.prepared.speech_id,
                &item.prepared.rules_id,
                &item.source.task_id,
            ]
            .into_iter()
            .flatten()
            {
                ids.remove(id);
            }
        }
    }

    fn failures(&self) -> impl Iterator<Item = (&str, Problem)> {
        self.items.iter().flat_map(|i| {
            let failure = (i.step == "failed" && !i.cancelled).then(|| {
                if i.media_id.is_none() {
                    Problem::Import
                } else if !i.spans.is_empty() {
                    Problem::Export
                } else if self.filter_only || i.prepared.rules_id.is_some() {
                    Problem::Select
                } else if self.subtitles_only || i.prepared.speech_id.is_some() {
                    Problem::Speech
                } else {
                    Problem::Cut
                }
            });
            [failure, i.prepared.rules_only.then_some(Problem::Fallback)]
                .into_iter()
                .flatten()
                .map(|p| (i.key.as_str(), p))
        })
    }
}

fn metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    (!meta.is_symlink()).then_some(meta)
}

pub(super) fn progress_summary(root: &Path) -> String {
    let Some((batch, _)) = read_batch(root, None) else {
        return "暂无可读取的剪辑批次。".into();
    };
    let mut done = 0;
    let mut failed = 0;
    for i in &batch.items {
        match i.step.as_str() {
            "failed" => failed += 1,
            "done" | "filtered" | "empty" => done += 1,
            _ => {}
        }
    }
    format!(
        "最近剪辑批次共 {} 条 · 已处理 {} · 失败 {} · 未完成 {}。",
        batch.items.len(),
        done,
        failed,
        batch.items.len() - done - failed
    )
}
fn read_batch(root: &Path, seen: Option<(SystemTime, u64)>) -> Option<(Batch, (SystemTime, u64))> {
    let dir = root.join("quick-cut");
    if !metadata(&dir)?.is_dir() {
        return None;
    }
    if let Some(db) = metadata(&dir.join("batches.sqlite3"))
        && db.is_file()
    {
        let (bytes, time) = crate::quick_cut::journal::snapshot(&dir, LIMIT)?;
        let stamp = (time, bytes.len() as u64);
        if Some(stamp) == seen {
            return None;
        }
        let b: Batch = serde_json::from_slice(&bytes).ok()?;
        return (b.items.len() <= 100).then_some((b, stamp));
    }
    let path = dir.join("current.json");
    let meta = metadata(&path)?;
    let stamp = (meta.modified().ok()?, meta.len());
    if !meta.is_file() || meta.len() > LIMIT || Some(stamp) == seen {
        return None;
    }
    // std::fs::File shares deletion on Windows, allowing the next atomic save.
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != stamp.1 {
        return None;
    }
    let batch: Batch = serde_json::from_slice(&bytes).ok()?;
    (batch.items.len() <= 100).then_some((batch, stamp))
}

fn failed_ids(events: &[TaskEvent], since: i64) -> HashSet<String> {
    let mut failed = HashSet::new();
    for e in events.iter().filter(|e| e.ts > since) {
        if e.kind == "task_state" && e.payload["state"] == "failed" {
            failed.insert(e.job_id.clone());
        } else if matches!(e.kind.as_str(), "task_state" | "task_retry" | "started") {
            failed.remove(&e.job_id);
        }
    }
    failed
}

fn summary(issues: &[Problem], batch: bool) -> Option<String> {
    let mut parts = Vec::new();
    for kind in [
        Problem::Import,
        Problem::Speech,
        Problem::Select,
        Problem::Export,
        Problem::Cut,
        Problem::Fallback,
    ] {
        let count = issues.iter().filter(|&&k| k == kind).count();
        if count > 0 {
            parts.push(format!("{}条{}", count, kind.label()));
        }
    }
    let page = if batch {
        "录像与项目"
    } else {
        "导出与任务"
    };
    (!parts.is_empty()).then(|| format!("{}。请在「{}」查看。", parts.join("、"), page))
}

impl JobWatch {
    fn observe(&mut self, next: Batch, fresh: bool) -> Option<String> {
        let previous = self.batch.as_ref();
        // Re-screening changes batch IDs, but carries forward existing failed
        // items with unchanged keys. A retry clears the failure before re-entry.
        let old: HashSet<_> = previous.into_iter().flat_map(Batch::failures).collect();
        let current: Vec<_> = next.failures().collect();
        if previous.is_none_or(|p| p.id != next.id) {
            self.reported.clear();
        }
        self.reported
            .retain(|p| current.iter().any(|(_, k)| k == p));
        let new: Vec<_> = current
            .iter()
            .filter(|pair| !old.contains(*pair) && !self.reported.contains(&pair.1))
            .map(|pair| pair.1)
            .collect();
        if fresh {
            self.reported.extend(new.iter().copied());
        }
        self.batch = Some(next);
        if fresh { summary(&new, true) } else { None }
    }

    pub(super) fn poll(&mut self, host: &LiveclipInstance, since_ms: i64) -> Vec<String> {
        if self.since != Some(since_ms) {
            *self = Self {
                since: Some(since_ms),
                ..Self::default()
            };
        }
        let mut messages = Vec::new();
        let service = host.service();
        // Request a watermark first, without a snapshot of recording data or
        // outstanding task checkpoints. A short lookback covers startup races.
        let mut cursor = self.cursor.clone().unwrap_or(EventCursor {
            database_generation: String::new(),
            sequence: 0,
        });
        let mut ids = HashSet::new();
        let mut next = None;
        for _ in 0..2 {
            match service.events(&cursor, PAGE) {
                Ok(EventRead::Rebuild(h)) => {
                    cursor = EventCursor {
                        database_generation: h.database_generation,
                        sequence: if self.cursor.is_none() {
                            h.floor
                                .max(h.high_watermark.saturating_sub(u64::from(PAGE)))
                        } else {
                            h.high_watermark
                        },
                    };
                    self.cursor = Some(cursor.clone());
                }
                Ok(EventRead::Page(page)) => {
                    ids = failed_ids(&page.events, since_ms);
                    next = Some(page.next_cursor);
                    break;
                }
                Err(_) => break,
            }
        }
        // A failed speech attempt may be replaced by an automatic retry before
        // the next poll. Only the final batch item is actionable.
        if let Some(batch) = &self.batch {
            batch.owned(&mut ids);
        }
        let history = host.directories().history_path();
        if let Some(root) = history.parent().and_then(Path::parent)
            && let Some((batch, stamp)) = read_batch(root, self.stamp)
        {
            self.stamp = Some(stamp);
            batch.owned(&mut ids);
            let fresh = stamp
                .0
                .duration_since(UNIX_EPOCH)
                .is_ok_and(|age| age.as_millis() > since_ms.max(0) as u128);
            messages.extend(self.observe(batch, fresh));
        }
        // Only query the sanitized task list when new failures exist. Confirm
        // current state, so quick retries, pauses and cancellations stay quiet.
        let mut problems = Vec::new();
        let mut after = None;
        let filter = TaskFilter {
            state: Some(TaskState::Failed),
            kind: None,
            limit: PAGE,
        };
        while !ids.is_empty() {
            let Ok(page) = service.tasks(&filter, after.as_deref()) else {
                return messages; // keep cursor for transient read failures
            };
            for row in page.items {
                if !ids.remove(&row.task_id) || row.cancel_requested {
                    continue;
                }
                problems.push(match row.kind {
                    TaskKind::Import => Problem::Import,
                    TaskKind::Transcribe => Problem::Speech,
                    TaskKind::Rules => Problem::Select,
                    TaskKind::Export => Problem::Export,
                    _ => continue,
                });
            }
            after = page.next_after;
            if after.is_none() {
                break;
            }
        }
        if let Some(next) = next {
            self.cursor = Some(next);
        }
        messages.extend(summary(&problems, false));
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn batch(id: &str, items: Value) -> Batch {
        serde_json::from_value(json!({"id":id,"items":items})).unwrap()
    }

    #[test]
    fn ignore_prior_failures_and_carryover_across_filter_changes() {
        let mut watch = JobWatch::default();
        let row = json!({"key":"hidden","step":"failed","media_id":"private","name":"secret.mp4",
            "error":"D:\\private\\video.mp4\ninternal token","prepared":{"speech_id":"job"}});
        assert!(watch.observe(batch("old", json!([row])), false).is_none());
        assert!(watch.observe(batch("next", json!([row])), true).is_none());
        let mut next = row.clone();
        next["key"] = json!("second");
        let msg = watch
            .observe(batch("next", json!([row, next])), true)
            .unwrap();
        assert_eq!(msg, "1条转录失败。请在「录像与项目」查看。");
        assert!(
            watch
                .observe(batch("next", json!([row, next])), true)
                .is_none()
        );
        assert!(
            watch
                .observe(
                    batch("next", json!([{"key":"second","step":"speech"}])),
                    true
                )
                .is_none()
        );
        assert!(watch.observe(batch("next", json!([next])), true).is_some());
    }

    #[test]
    fn group_same_batch_and_distinguish_soft_ai_fallback_from_render_failure() {
        let mut watch = JobWatch::default();
        let rows: Vec<_> = (0..100)
            .map(|n| {
                json!({"key":n.to_string(),"step":"filtered",
            "media_id":"m","prepared":{"rules_only":true,"rules_id":"r"}})
            })
            .collect();
        let first = watch.observe(batch("a", json!(rows)), true).unwrap();
        assert!(first.contains("100条AI 补选未完成"));
        assert!(!first.contains("失败"));
        let mut rendering = rows.clone();
        for row in &mut rendering {
            row["step"] = json!("failed");
            row["spans"] = json!([{"start_ms":0, "end_ms":60000}]);
        }
        let second = watch.observe(batch("a", json!(rendering)), true).unwrap();
        assert_eq!(second, "100条导出失败。请在「录像与项目」查看。");
        assert!(second.chars().count() <= 80);
    }

    #[test]
    fn only_new_terminal_failures_and_never_repeat_child_jobs() {
        let event = |id: &str, ts, kind: &str| TaskEvent {
            job_id: id.into(),
            ts,
            kind: kind.into(),
            sequence: 1,
            payload: json!({"state":"failed"}),
        };
        let events = [
            event("old", 10, "task_state"),
            event("retried", 11, "task_state"),
            event("retried", 12, "task_retry"),
            event("asr", 13, "task_state"),
            event("standalone", 14, "task_state"),
            event("standalone", 15, "task_state"),
        ];
        let mut ids = failed_ids(&events, 10);
        let quick = batch(
            "batch",
            json!([{"key":"i","step":"speech","prepared":{"speech_id":"asr"}}]),
        );
        quick.owned(&mut ids);
        assert_eq!(ids, HashSet::from([String::from("standalone")]));
        let cancelled = batch(
            "batch",
            json!([{"key":"j","step":"failed","error":"剪辑任务已取消。"}]),
        );
        assert!(JobWatch::default().observe(cancelled, true).is_none());
    }
}
