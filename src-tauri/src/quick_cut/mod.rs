//! One private, resumable batch per workspace. No review decisions or final exports are created.
pub(crate) mod journal;
mod bounds;
mod media;
mod prepare;
pub(crate) mod products;
mod render;
mod subtitles;
#[cfg(test)]
mod trial;
mod workflow;

use crate::liveclip_host::LiveclipInstance;
use liveclip_service::{LiveclipManagement, TaskState, TimeSpan};
use prepare::{AiOptions, Preparation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn liveclip_quick_cut(
    window: WebviewWindow,
    request: Value,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("请从工具箱主窗口操作。".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::ShellState>();
        let runtime = crate::liveclip_entry::runtime(&state).ok_or("未加载录制模块")?;
        let host = runtime.enter(true).map_err(|_| "录制工作区暂不可用")?;
        let cmd = serde_json::from_value(request).map_err(|_| "剪辑请求无效，请重新选择录像。")?;
        runtime.quick.command(host, cmd)
    })
    .await
    .map_err(|_| "剪辑操作中断，请重试。")?
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List,
    History { offset: u32 },
    Start {
        sources: Vec<Source>,
        rule_version_id: String,
        local_ai: Option<String>,
        replace: Option<String>,
    },
    Subtitles {
        sources: Vec<Source>,
        replace: Option<String>,
    },
    Filter {
        batch_id: String,
        rule_version_id: String,
        local_ai: Option<String>,
    },
    Export {
        batch_id: String,
        #[serde(default)]
        renames: Vec<workflow::Rename>,
    },
    Pause,
    Resume,
    Retry,
    Folder {},
}
#[derive(Debug, Clone, Deserialize, Serialize, Hash, Eq, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
enum Source {
    Import { task_id: String, ordinal: u32 },
    Media { media_id: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Step {
    Waiting,
    Ready,
    Speech,
    Rules,
    Filtered,
    Render,
    Done,
    Empty,
    Failed,
}
impl Step {
    fn finished(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Empty | Self::Failed | Self::Filtered
        )
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    source: Source,
    media_id: Option<String>,
    name: String,
    key: String,
    step: Step,
    error: Option<String>,
    prepared: Preparation,
    spans: Vec<TimeSpan>,
    #[serde(default)]
    folder_name: String,
    #[serde(default)]
    products: Vec<String>,
    saved: usize,
}
impl Item {
    fn new(source: Source, media_id: Option<String>, name: String) -> Self {
        Self {
            source,
            step: if media_id.is_some() {
                Step::Ready
            } else {
                Step::Waiting
            },
            media_id,
            name,
            key: new_key(),
            error: None,
            prepared: Preparation::default(),
            spans: vec![],
            folder_name: String::new(),
            products: vec![],
            saved: 0,
        }
    }
    fn retry(&mut self) {
        if self.step != Step::Failed {
            return;
        }
        self.error = None;
        if !self.spans.is_empty() {
            self.step = Step::Render;
            return;
        }
        self.key = new_key();
        let pinned=self.prepared.transcript_id.take();
        self.prepared = Preparation{transcript_id:pinned,..Default::default()};
        self.step = if self.media_id.is_some() {
            Step::Ready
        } else {
            Step::Waiting
        };
    }
}
fn new_key() -> String {
    Uuid::new_v4().simple().to_string()
}
#[derive(Serialize, Deserialize, Clone)]
struct Batch {
    id: String,
    #[serde(default)]
    subtitles_only: bool,
    #[serde(default)]
    filter_only: bool,
    #[serde(default)]
    grouped: bool,
    #[serde(default)]
    export_only: bool,
    rule_version_id: String,
    rule_name: String,
    ai: Option<AiOptions>,
    items: Vec<Item>,
}
impl Batch {
    fn complete(&self) -> bool {
        self.items.iter().all(|i| i.step.finished())
    }
    fn view(&self) -> Value {
        let items = self
            .items
            .iter()
            .map(|i| {
                json!({"name":i.name,"step":i.step,"error":i.error,
            "folder_name":i.folder_name,"products":workflow::summary(&i.products),
            "saved":i.saved,"total":i.spans.len(),"windows":i.prepared.completed_windows,
            "backend":i.prepared.backend,"gaps":i.prepared.gaps,"retries":i.prepared.retries,
            "filled":i.prepared.filled,"review_times":i.prepared.review_times,
            "speech_state":i.prepared.speech_state,
            "rules_only":i.prepared.rules_only,
            "screening":i.prepared.screening,
            "picture_trims":i.prepared.picture_trims,
            "window_count":i.prepared.total_windows,"media_id":i.media_id})
            })
            .collect::<Vec<_>>();
        json!({"id":self.id,"rule_name":self.rule_name,"ai":self.ai.is_some(),"subtitles_only":self.subtitles_only,"filter_only":self.filter_only,"grouped":self.grouped,"export_only":self.export_only,"items":items,"complete":self.complete()})
    }
}

fn safe_stem(name: &str) -> String {
    let name = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("录像");
    let stem: String = name
        .chars()
        .take(50)
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_matches([' ', '.']);
    if stem.is_empty() {
        "录像".into()
    } else {
        stem.into()
    }
}

fn lookup(host: &LiveclipInstance, sources: Vec<Source>) -> Result<Vec<Item>, String> {
    if sources.is_empty() || sources.len() > 100 {
        return Err("请一次选择 1 到 100 条录像。".into());
    }
    let imports = media::imports(host)?;
    let mut ids = HashSet::new();
    let mut selected = HashSet::new();
    let mut items = vec![];
    let mut library = std::collections::HashMap::new();
    let mut cursor = None;
    if sources.iter().any(|s| matches!(s, Source::Media { .. })) {
        loop {
            let rows = host
                .service()
                .media(500, cursor.as_deref())
                .map_err(|_| "读取录像失败")?;
            let last = rows.len() < 500;
            let next = rows.last().map(|r| r.media_id.clone());
            library.extend(
                rows.into_iter()
                    .filter(|m| m.sealed)
                    .map(|m| (m.media_id, m.display_name)),
            );
            if last {
                break;
            }
            cursor = next;
        }
    }
    for source in sources {
        if !selected.insert(source.clone()) {
            continue;
        }
        let (media_id, name) = match &source {
            Source::Import { task_id, ordinal } => {
                let row = imports
                    .iter()
                    .find(|r| !r.removed && r.task_id == *task_id && r.ordinal == *ordinal)
                    .ok_or("未找到导入记录，请刷新后重选。")?;
                if matches!(
                    row.state,
                    TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::Stopping
                        | TaskState::Paused
                ) {
                    return Err("请选择已导入或正在导入的录像。".into());
                }
                (row.media_id.clone(), row.display_name.clone())
            }
            Source::Media { media_id } => {
                if !library.contains_key(media_id)
                    || imports
                        .iter()
                        .any(|r| r.removed && r.media_id.as_ref() == Some(media_id))
                {
                    return Err("录像尚未准备好，请刷新后重选。".into());
                }
                let name = imports
                    .iter()
                    .find(|r| r.media_id.as_ref() == Some(media_id))
                    .map(|r| r.display_name.clone())
                    .or_else(|| library.get(media_id).cloned().flatten())
                    .unwrap_or_else(|| format!("直播录像 {}", items.len() + 1));
                (Some(media_id.clone()), name)
            }
        };
        if let Some(id) = &media_id
            && !ids.insert(id.clone())
        {
            continue;
        }
        items.push(Item::new(source, media_id, name));
    }
    Ok(items)
}

pub(crate) struct Runner {
    root: PathBuf,
    output: PathBuf,
    batch: Mutex<Option<Batch>>,
    issue: Mutex<Option<String>>,
    running: AtomicBool,
    stop: AtomicBool,
    closing: AtomicBool,
}
const SAVE_ERROR: &str = "无法保存剪辑进度，请检查工作区剩余空间和写入权限。";
impl Runner {
    pub(crate) fn new(root: &Path, install: &Path) -> Arc<Self> {
        let output = install
            .parent()
            .filter(|p| p.ends_with("成品"))
            .and_then(Path::parent)
            .unwrap_or(root)
            .join("剪辑半成品");
        let (batch, issue) = match journal::load(&root.join("quick-cut")) {
            Ok(b) => (b, None),
            Err(_) => (
                None,
                Some("上次进度无法读取，已保留原数据。请先检查剪辑数据库。".into()),
            ),
        };
        Arc::new(Self {
            root: root.to_owned(),
            output,
            batch: Mutex::new(batch),
            issue: Mutex::new(issue),
            running: false.into(),
            stop: false.into(),
            closing: false.into(),
        })
    }
    pub(crate) fn active(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
    pub(crate) fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
    }
    fn paused(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire)
    }
    fn save(&self, b: &Batch) -> Result<(), String> {
        journal::save(&self.root.join("quick-cut"), b).map_err(|_| SAVE_ERROR.into())
    }
    pub(crate) fn overview(&self) -> Value {
        let batch = self.batch.lock().unwrap();
        let Some(b) = batch.as_ref() else {
            return json!({"label":"暂无剪辑批次"});
        };
        let done = b.items.iter().filter(|i| i.step.finished()).count();
        let failed = b.items.iter().filter(|i| i.step == Step::Failed).count();
        json!({"label":b.rule_name,"done":done,"total":b.items.len(),"failed":failed,
        "running":self.active(),"complete":b.complete(),"pausing":self.paused(),
        "name":b.items.iter().find(|i|!i.step.finished()).map(|i|&i.name)})
    }
    fn update(&self, b: &Batch) -> Result<(), String> {
        self.save(b)?;
        *self.batch.lock().unwrap() = Some(b.clone());
        Ok(())
    }
    fn command(
        self: &Arc<Self>,
        host: Arc<LiveclipInstance>,
        cmd: Request,
    ) -> Result<Value, String> {
        match cmd {
            Request::History { offset } => journal::page(&self.root.join("quick-cut"), offset)
                .map_err(|_| "无法读取剪辑历史，已保留原进度".to_string()),
            Request::List => {
                let imports = media::imports(&host)?;
                let rules: Vec<_> = prepare::poll_existing(|| host.service().rule_versions(None))
                    .map_err(|_| "读取规则包失败")?.into_iter()
                    .map(|r| json!({"id":r.rule_version_id,"name":r.display_name,"version":r.version,
                        "min_duration_ms":bounds::limits(&r.canonical_rules).0,
                        "max_duration_ms":bounds::limits(&r.canonical_rules).1,
                        "speech_cut":true,
                        "auto_local":liveclip_rules::preference_for_content(&r.sha256, &r.canonical_rules).is_some(),
                        "duration_preference":liveclip_rules::DurationPreference::speech()
                    })).collect();
                let cache = host.directories().import_cache();
                let free = media_process::PublicationParent::open(cache)
                    .and_then(|parent| parent.directory().and_then(|dir| dir.disk_space()))
                    .ok()
                    .map(|space| space.caller_available_bytes);
                let mut batch = self.batch.lock().unwrap().clone();
                if let Some(b) = batch.as_mut() {
                    for item in b.items.iter_mut().filter(|i| i.step == Step::Speech) {
                        item.prepared.refresh(&host);
                    }
                }
                let dir = self.destination(batch.as_ref());
                Ok(
                    json!({"imports":imports,"rules":rules,"running":self.active(),"pausing":self.active()&&self.paused(),
                    "issue":*self.issue.lock().unwrap(),"batch":batch.as_ref().map(Batch::view),
                    "folder":dir,"output":self.output,"workspace_free":free,"import_volume":cache.components().next().map(|d|d.as_os_str().to_string_lossy().to_string())}),
                )
            }
            Request::Pause => {
                self.stop.store(true, Ordering::Release);
                Ok(json!(true))
            }
            Request::Folder {} => {
                let batch = self.batch.lock().unwrap();
                let dir = self.destination(batch.as_ref());
                fs::create_dir_all(&dir).map_err(|_| "无法创建半成品目录")?;
                std::process::Command::new("explorer.exe")
                    .arg(&dir)
                    .spawn()
                    .map_err(|_| "无法打开半成品目录")?;
                Ok(json!(true))
            }
            Request::Subtitles { sources, replace } => {
                let b = Batch {
                    id: workflow::batch_id(),
                    subtitles_only: true,
                    filter_only: false,
                    export_only: false,
                    grouped: true,
                    rule_version_id: String::new(),
                    rule_name: "批量转录 · SRT".to_owned(),
                    ai: None,
                    items: lookup(&host, sources)?,
                };
                self.start(host, Some(b), false, replace)
            }
            Request::Filter {
                batch_id,
                rule_version_id,
                local_ai,
            } => {
                let (name, ai) = self.rule_options(&host, &rule_version_id, local_ai)?;
                self.advance_batch(host, &batch_id, |batch| {
                    batch.filter(rule_version_id, name, ai)
                })
            }
            Request::Export { batch_id, renames } => {
                self.advance_batch(host, &batch_id, |batch| batch.export(renames))
            }
            Request::Start {
                sources,
                rule_version_id,
                local_ai,
                replace,
            } => {
                let (rule_name, ai) = self.rule_options(&host, &rule_version_id, local_ai)?;
                let items = lookup(&host, sources)?;
                let b = Batch {
                    id: workflow::batch_id(),
                    rule_version_id,
                    subtitles_only: false,
                    filter_only: false,
                    export_only: false,
                    grouped: true,
                    rule_name,
                    ai,
                    items,
                };
                self.start(host, Some(b), false, replace)
            }
            Request::Resume => self.start(host, None, false, None),
            Request::Retry => self.start(host, None, true, None),
        }
    }

    fn start(
        self: &Arc<Self>,
        host: Arc<LiveclipInstance>,
        new: Option<Batch>,
        retry: bool,
        replace: Option<String>,
    ) -> Result<Value, String> {
        let mut batch = self.batch.lock().unwrap();
        if self.active() || self.closing.load(Ordering::Acquire) {
            return Err("已有批次正在剪辑或工具箱正在退出。".into());
        }
        let b = if let Some(b) = new {
            if replace
                .as_deref()
                .is_some_and(|id| batch.as_ref().is_none_or(|prev| prev.id != id))
            {
                return Err("上批进度已更新，请刷新后再选。".into());
            }
            if batch
                .as_ref()
                .is_some_and(|p| !p.complete() && replace.as_ref() != Some(&p.id))
            {
                return Err("还有未完成的批次，请先继续剪辑或确认换批。".into());
            }
            b
        } else {
            let mut b = batch.clone().ok_or("没有可继续的剪辑批次")?;
            if retry {
                for item in &mut b.items {
                    if b.export_only && item.spans.is_empty() {
                        continue;
                    }
                    item.retry()
                }
            }
            if b.complete() {
                return Err("本批已结束。".into());
            }
            b
        };
        self.launch(host, &mut batch, b)
    }

    // All stage changes are checked and committed under the same batch lock.
    fn launch(
        self: &Arc<Self>,
        host: Arc<LiveclipInstance>,
        batch: &mut Option<Batch>,
        mut b: Batch,
    ) -> Result<Value, String> {
        let dir = self.destination(Some(&b));
        fs::create_dir_all(&dir).map_err(|_| "请检查输出目录写入权限")?;
        if b.grouped && !b.subtitles_only {
            self.assign_folders(&mut b)?;
        }
        self.save(&b)?;
        *batch = Some(b.clone());
        *self.issue.lock().unwrap() = None;
        self.stop.store(false, Ordering::Release);
        self.running.store(true, Ordering::Release);
        let runner = self.clone();
        std::thread::Builder::new()
            .name("quick-cut".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runner.process(&host, &mut b)
                }))
                .unwrap_or_else(|_| Err("剪辑意外中断，可继续本批。".into()));
                if let Err(e) = result {
                    *runner.issue.lock().unwrap() = Some(e)
                }
                runner.running.store(false, Ordering::Release);
            })
            .map_err(|_| {
                self.running.store(false, Ordering::Release);
                "无法启动剪辑，请重试。"
            })?;
        Ok(json!(true))
    }

    // Keep the single ASR worker busy even during a long MP4 export. Never
    // queue AI ahead. Finished and paused tasks do not occupy the speech lane.
    fn prefetch(&self, host: &LiveclipInstance, b: &mut Batch, index: usize) -> Result<(), String> {
        if self.paused() || b.subtitles_only {
            return Ok(());
        }
        let later = &mut b.items[index + 1..];
        for entry in later.iter_mut().filter(|r| r.step == Step::Speech) {
            if matches!(
                entry.prepared.speech_state,
                Some(TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled)
            ) {
                continue;
            }
            entry.prepared.refresh(host);
            if matches!(
                entry.prepared.speech_state,
                None | Some(
                    TaskState::Queued
                        | TaskState::Running
                        | TaskState::Recovering
                        | TaskState::Stopping
                )
            ) {
                return Ok(());
            }
        }
        if let Some(next) = later
            .iter_mut()
            .find(|i| i.step == Step::Ready && i.prepared.transcript_id.is_none())
            && let Some(id) = next.media_id.as_deref()
            && next.prepared.prefetch(host, &next.key, id).unwrap_or(false)
        {
            next.step = Step::Speech;
            self.update(b)?;
        }
        Ok(())
    }

    fn process(&self, host: &LiveclipInstance, b: &mut Batch) -> Result<(), String> {
        while !b.complete() && !self.paused() {
            let Some(index) = b
                .items
                .iter()
                .position(|i| !i.step.finished() && i.step != Step::Waiting)
            else {
                let history = media::imports(host)?;
                if resolve_pending(&mut b.items, &history) {
                    self.update(b)?
                } else {
                    std::thread::sleep(Duration::from_secs(2))
                }
                continue;
            };
            if matches!(b.items[index].step, Step::Rules | Step::Render) {
                self.prefetch(host, b, index)?;
            }
            let id = b.items[index]
                .media_id
                .clone()
                .ok_or("录像未就绪，请重新选择。")?;
            if b.items[index].step == Step::Render {
                if b.subtitles_only || b.filter_only {
                    return Err("请先结束筛选，再导出半成品。".into());
                }
                if b.grouped && b.items[index].folder_name.is_empty() {
                    self.assign_folders(b)?;
                    self.update(b)?;
                }
                let dir = self.recording_dir(b, index)?;
                let mut at = std::time::Instant::now();
                let item = b.items[index].clone();
                let result = render::render(
                    host,
                    &id,
                    &item,
                    &dir,
                    &|| self.paused(),
                    &mut |n, adjustment| {
                        b.items[index].saved = n;
                        if let Some((clip, start)) = adjustment {
                            let item = &mut b.items[index];
                            let previous = std::mem::replace(&mut item.spans[clip].start_ms, start);
                            item.prepared.picture_trims.push((previous, start));
                            if let Some(stats) = &mut item.prepared.screening
                                && let Some((min, max)) =
                                    stats.target_min_ms.zip(stats.target_max_ms)
                            {
                                stats.preferred = Some(
                                    item.spans
                                        .iter()
                                        .filter(|s| (min..=max).contains(&(s.end_ms - s.start_ms)))
                                        .count(),
                                );
                            }
                            self.update(b)?;
                        }
                        if let Some(current) = self.batch.lock().unwrap().as_mut() {
                            current.items[index].saved = n
                        }
                        if at.elapsed() >= Duration::from_secs(3) {
                            self.prefetch(host, b, index)?;
                            self.save(b)?;
                            at = std::time::Instant::now();
                        }
                        Ok(())
                    },
                );
                let item = &mut b.items[index];
                match result {
                    Ok(paths) => {
                        item.saved = paths.len();
                        item.step = Step::Done;
                    }
                    Err(_) if self.paused() => {}
                    Err(e) => {
                        item.step = Step::Failed;
                        item.error = Some(e);
                    }
                }
                self.update(b)?;
                continue;
            }
            let output = self.destination(Some(b));
            let item = &mut b.items[index];
            let old = item.prepared.clone();
            match prepare::advance(
                host,
                &item.key,
                &id,
                (!b.subtitles_only).then_some(b.rule_version_id.as_str()),
                b.ai.as_ref(),
                &mut item.prepared,
            ) {
                Ok(None) => {
                    item.step = if item.prepared.rules_id.is_some() {
                        Step::Rules
                    } else {
                        Step::Speech
                    };
                    if item.prepared != old {
                        self.update(b)?
                    }
                    std::thread::sleep(Duration::from_millis(900));
                    continue;
                }
                Ok(Some(prepare::Ready::Subtitles(track))) => {
                    let result = subtitles::save(
                        &output,
                        index,
                        &item.name,
                        track.segments.as_ref().unwrap_or(&Value::Null),
                    );
                    match result {
                        Ok(()) => {
                            item.saved = 1;
                            item.step = Step::Done;
                        }
                        Err(e) => {
                            item.error = Some(e);
                            item.step = Step::Failed;
                        }
                    }
                }
                Ok(Some(prepare::Ready::Rules(report))) => {
                    if let Err(e) = item.select_products(host, report, b.grouped, b.filter_only) {
                        item.error = Some(e);
                        item.step = Step::Failed;
                    }
                }
                Err(_) if self.paused() => break,
                Err(e) => {
                    item.step = Step::Failed;
                    item.error = Some(e);
                }
            }
            self.update(b)?;
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 22
        && id.bytes().enumerate().all(|(i, c)| {
            if i == 8 || i == 15 {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
fn resolve_pending(items: &mut [Item], history: &[media::ImportRow]) -> bool {
    let mut changed = false;
    for item in items.iter_mut().filter(|i| i.step == Step::Waiting) {
        let Source::Import { task_id, ordinal } = &item.source else {
            continue;
        };
        let row = history
            .iter()
            .find(|r| r.task_id == *task_id && r.ordinal == *ordinal);
        if let Some(r) = row {
            if let Some(id) = &r.media_id {
                item.media_id = Some(id.clone());
                item.step = Step::Ready;
                changed = true;
                continue;
            }
            if matches!(
                r.state,
                TaskState::Running | TaskState::Queued | TaskState::Recovering
            ) {
                continue;
            }
        }
        item.step = Step::Failed;
        item.error = Some(
            row.and_then(|r| r.error.clone())
                .unwrap_or_else(|| "导入未完成，请在「导出与任务」检查录像。".into()),
        );
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_client_paths_or_parent_traversal() {
        assert!(
            serde_json::from_value::<Request>(json!({"action":"folder","path":"C:/"})).is_err()
        );
        assert!(!valid_id("../../external"));
        assert_eq!(safe_stem(".. / 名字:带?符号.mp4"), "名字_带_符号");
        assert!(valid_id("20261219-230001-abcdef"));
    }
    #[test]
    fn failed_screening_keeps_original_track(){
        let mut i=Item::new(Source::Import{task_id:"sample".into(),ordinal:0},None,"video".into());
        i.media_id=Some("m".into());
        i.prepared.transcript_id=Some("original".into());
        i.prepared.rules_id=Some("failed".into());
        i.step=Step::Failed;
        i.retry();
        assert_eq!(i.prepared.transcript_id.as_deref(),Some("original"));
        assert!(i.prepared.rules_id.is_none());
    }
    #[test]
    fn pending_tracks_exact_file_and_does_not_retry_finished_items() {
        let mut items: Vec<_> = (0..3)
            .map(|ordinal| {
                Item::new(
                    Source::Import {
                        task_id: "batch".into(),
                        ordinal,
                    },
                    None,
                    format!("{ordinal}"),
                )
            })
            .collect();
        let rows: Vec<_> = (0..3)
            .map(|ordinal| media::ImportRow {
                revision: 1,
                removed: false,
                removed_at: 0,
                can_retry: false,
                can_retry_minor: false,
                minor: false,
                task_id: "batch".into(),
                ordinal,
                media_id: (ordinal == 1).then(|| "verified".into()),
                display_name: "a".into(),
                state: [TaskState::Failed, TaskState::Succeeded, TaskState::Queued]
                    [ordinal as usize],
                error: None,
                created_at_ms: 0,
                duration_ms: None,
                resolution: None,
                file_bytes: 20,
            })
            .collect();
        assert!(resolve_pending(&mut items, &rows));
        assert!(
            items[0].step == Step::Failed
                && items[1].step == Step::Ready
                && items[2].step == Step::Waiting
        );
        items[1].step = Step::Done;
        for i in &mut items {
            i.retry()
        }
        assert!(items[0].step == Step::Waiting && items[1].step == Step::Done);
    }
    #[test]
    fn interrupted_render_restores_same_directory_and_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let r = Runner::new(dir.path(), dir.path());
        let mut i = Item::new(
            Source::Media {
                media_id: "m".into(),
            },
            Some("m".into()),
            "讲解.mp4".into(),
        );
        i.step = Step::Failed;
        i.spans.push(TimeSpan {
            start_ms: 4,
            end_ms: 2004,
        });
        let b = Batch {
            id: "20261219-230000-ab624f".into(),
            subtitles_only: false,
            filter_only: false,
            export_only: false,
            grouped: false,
            rule_version_id: "rules".into(),
            rule_name: "商品".into(),
            ai: None,
            items: vec![i],
        };
        r.save(&b).unwrap();
        let restored = Runner::new(dir.path(), dir.path());
        let mut b2 = restored.batch.lock().unwrap().clone().unwrap();
        b2.items[0].retry();
        assert_eq!(b2.id, b.id);
        assert_eq!(b2.items[0].key, b.items[0].key);
        assert!(b2.items[0].step == Step::Render);
    }
}
