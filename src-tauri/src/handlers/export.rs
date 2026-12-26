use super::{
    Context, Handler, internal, invalid, io_error, lock_error, reply, tasks::Task, truthy,
    watermark,
};
use crate::ShellState;
use aixkom_assets::Asset;
use aixkom_contracts::BridgeReply;
use aixkom_watermark::{Entry, Pair, apply_watermark, export_one, open_source, output_group};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tauri::Manager;
use uuid::Uuid;

pub(crate) mod cache;
use cache::Cache;
use std::sync::{LazyLock, atomic::AtomicU64};
static PREVIEW_CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
static PREVIEW_LOCK: Mutex<()> = Mutex::new(());
static PREVIEW_REVISION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn clear_preview_cache(root: &Path) {
    PREVIEW_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear(root);
}

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("preview", preview),
    ("start_export", start),
    ("progress", progress),
    ("stop_export", stop),
    ("retry_failed", retry),
];

pub(crate) const BUSY: &str = "已有批量任务正在执行，请等待或停止。";
const NO_IMAGES: &str = "请至少勾选一张图片。";
const LAST_JOB: &str = "last_job.json";
const HISTORY: &str = "history.json";

pub(crate) struct Export(Mutex<Batch>);

struct Batch {
    status: Value,
    last: Option<Job>,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Job {
    items: Vec<Asset>,
    output: PathBuf,
    work: Work,
}

#[derive(Clone)]
enum Work {
    Watermark(Vec<WatermarkPair>),
    Compressor(Box<Compressor>),
}

#[derive(Clone)]
struct WatermarkPair {
    asset: Asset,
    mark: watermark::Prepared,
}

#[derive(Clone)]
pub(crate) struct Compressor {
    pub(crate) settings: Value,
    key_watermark: Value,
    mark: Option<watermark::Prepared>,
}

impl Export {
    pub(crate) fn while_idle<T>(
        &self,
        f: impl FnOnce() -> Result<T, BridgeReply>,
    ) -> Result<T, BridgeReply> {
        self.while_idle_message(BUSY, f)
    }
    pub(crate) fn while_idle_message<T>(
        &self,
        message: &str,
        f: impl FnOnce() -> Result<T, BridgeReply>,
    ) -> Result<T, BridgeReply> {
        let batch = self.0.lock().map_err(lock_error)?;
        batch.check_idle(message)?;
        if batch.status["running"].as_bool() != Some(false) {
            return Err(invalid(message));
        }
        f()
    }
    pub(crate) fn load(root: &Path) -> Self {
        let mut status = read_json::<Value>(&root.join(LAST_JOB)).unwrap_or_default();
        if status["running"] == true
            && status["results"].is_array()
            && status["failures"].is_array()
        {
            status["running"] = json!(false);
            status["interrupted"] = json!(true);
            status["cancelled"] = json!(true);
            let _ = atomic_json(&root.join(LAST_JOB), &status);
        } else {
            status = initial_status();
        }
        Self(Mutex::new(Batch {
            status,
            last: None,
            cancel: Arc::default(),
        }))
    }
}

fn initial_status() -> Value {
    json!({"running":false, "total":0,"done":0,"success":0,"failures":[],"results":[],"cancelled":false})
}

impl Batch {
    fn check_idle(&self, message: &str) -> Result<(), BridgeReply> {
        if self.status["running"] == true {
            return Err(invalid(message));
        }
        Ok(())
    }

    fn snapshot(&self, summary: bool) -> Value {
        if !summary || self.status["running"] != true {
            return self.status.clone();
        }
        let mut status = self.status.as_object().cloned().unwrap_or_default();
        let failed = status
            .remove("failures")
            .and_then(|v| v.as_array().map(Vec::len))
            .unwrap_or_default();
        status.remove("results");
        status.insert("failed_count".into(), json!(failed));
        Value::Object(status)
    }

    fn record(&mut self, result: Value) {
        if truthy(&result["error"]) {
            if let Some(failures) = self.status["failures"].as_array_mut() {
                failures.push(result.clone());
            }
        } else {
            self.status["success"] = json!(count(&self.status, "success") + 1);
        }
        self.status["done"] = json!(count(&self.status, "done") + 1);
        if let Some(results) = self.status["results"].as_array_mut() {
            results.push(result);
        }
    }
}

fn count(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap_or_default()
}

pub(super) fn message(error: &BridgeReply) -> String {
    serde_json::to_value(error)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "处理失败".into())
}

fn regular_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || meta.file_attributes() & 0x400 != 0 => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "数据文件路径无效。",
        )),
        Ok(_) => Ok(()),
        Err(err) => Err(err),
    }
}

pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    regular_file(path).ok()?;
    serde_json::from_reader(fs::File::open(path).ok()?).ok()
}

pub(super) fn atomic_bytes(path: &Path, data: &[u8], replace: bool) -> io::Result<()> {
    if replace {
        match regular_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

pub(super) fn atomic_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    atomic_bytes(path, &serde_json::to_vec_pretty(value)?, true)
}

pub(super) fn checked_dir(context: &Context<'_>, dir: &Path) -> Result<(), BridgeReply> {
    let verified = context
        .state
        .assets
        .guard
        .resolve(Some(dir))
        .map_err(io_error)?;
    let requested = dir.components().collect::<PathBuf>();
    if aixkom_assets::path_key(&requested) != aixkom_assets::path_key(&verified) {
        return Err(invalid("文件夹位置已变化，请重新选择。"));
    }
    Ok(())
}

fn output_dir(context: &Context<'_>, value: &Value) -> Result<PathBuf, BridgeReply> {
    let path = output_argument(value)?;
    let expanded = path
        .strip_prefix("~/")
        .or_else(|_| path.strip_prefix(r"~\"))
        .ok()
        .and_then(|rest| {
            std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(rest))
        });
    context
        .state
        .assets
        .guard
        .resolve(Some(expanded.as_deref().unwrap_or(path)))
        .map_err(|error| invalid(&format!("输出文件夹无效：{error}")))
}

fn output_argument(value: &Value) -> Result<&Path, BridgeReply> {
    let path = value
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| invalid("请选择输出文件夹。"))?;
    Ok(Path::new(path))
}

pub(crate) fn job_state<'a>(
    context: &Context<'a>,
) -> Result<tauri::State<'a, Export>, BridgeReply> {
    context
        .window
        .and_then(|window| window.try_state::<Export>())
        .ok_or_else(|| internal("无法取得批量任务状态。"))
}

fn progress(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let Some(state) = context
            .window
            .and_then(|window| window.try_state::<Export>())
        else {
            return Ok(initial_status());
        };
        let batch = state.0.lock().map_err(lock_error)?;
        Ok(batch.snapshot(args.first().is_some_and(truthy)))
    })())
}

fn stop(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        if let Some(state) = context
            .window
            .and_then(|window| window.try_state::<Export>())
        {
            state
                .0
                .lock()
                .map_err(lock_error)?
                .cancel
                .store(true, Ordering::Release);
        }
        Ok(Value::Null)
    })())
}

fn as_config(value: &Value) -> Result<Value, BridgeReply> {
    if value.is_object() {
        Ok(value.clone())
    } else {
        Err(invalid("导出参数无效。"))
    }
}

fn selected_items(context: &Context<'_>, config: &Value) -> Result<Vec<Asset>, BridgeReply> {
    let ids = config
        .get("item_ids")
        .map(|ids| ids.as_array().ok_or_else(|| invalid(NO_IMAGES)))
        .transpose()?;
    let index = context.state.assets.index.lock().map_err(lock_error)?;
    let selected: Vec<Asset> = index
        .items
        .iter()
        .filter(|item| ids.is_none_or(|ids| ids.iter().any(|id| id == &item.id)))
        .cloned()
        .collect();
    if selected.is_empty() {
        return Err(invalid(NO_IMAGES));
    }
    Ok(selected)
}

fn pairs(items: &[Asset], marks: &[watermark::Prepared]) -> Vec<WatermarkPair> {
    items
        .iter()
        .flat_map(|asset| {
            marks.iter().map(move |mark| WatermarkPair {
                asset: asset.clone(),
                mark: mark.clone(),
            })
        })
        .collect()
}

impl WatermarkPair {
    fn key(&self) -> Pair {
        Pair {
            source: self.asset.path.clone(),
            watermark_id: self.mark.id.clone(),
        }
    }
}

fn rules_path(context: &Context<'_>) -> Result<Option<PathBuf>, BridgeReply> {
    let root = &context.state.info.data_root;
    checked_dir(context, root)?;
    let path = root.join("platform_rules.json");
    match regular_file(&path) {
        Ok(()) => Ok(Some(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e)),
    }
}

pub(crate) fn compressor(context: &Context<'_>, config: &Value) -> Result<Compressor, BridgeReply> {
    let mut settings = as_config(config)?;
    let opts = settings
        .as_object_mut()
        .ok_or_else(|| invalid("压缩参数无效。"))?;
    for (key, value) in [
        ("watermark_mode", json!("with")),
        ("compression_target", json!("rules")),
        ("target_percent", json!(50)),
        ("output_mode", json!("platform")),
    ] {
        opts.entry(key).or_insert(value);
    }
    settings["output_layout"] = json!("commerce_v12");
    let mode = settings["output_mode"].as_str().unwrap_or_default();
    if !matches!(mode, "platform" | "compression" | "both") {
        return Err(invalid("输出模式无效。"));
    }
    let keys = settings
        .get("rule_keys")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if mode != "compression" && keys.is_empty() {
        return Err(invalid("请至少选择一种输出规格。"));
    }
    let catalog = super::compression::listing(context)?;
    let known = catalog.as_array().map(Vec::as_slice).unwrap_or_default();
    if keys
        .iter()
        .any(|key| !known.iter().any(|rule| rule["key"] == *key))
    {
        return Err(invalid("规格已不存在，请重新选择。"));
    }
    let mode = settings["watermark_mode"].as_str().unwrap_or_default();
    if !matches!(mode, "with" | "without" | "both") {
        return Err(invalid("请选择有水印、无水印或两种版本。"));
    }
    let enabled = mode != "without";
    if !matches!(
        settings["compression_target"].as_str(),
        Some("rules" | "percent" | "kb")
    ) {
        return Err(invalid("压缩体积方式无效。"));
    }
    settings["target_percent"] = json!(number(
        &settings["target_percent"],
        50.,
        1. ..=100.,
        "目标体积百分比必须在 1–100% 之间。"
    )?);
    for key in ["width", "height"] {
        settings[key] = json!(number(
            &settings[key],
            0.,
            0. ..=16000.,
            "尺寸必须在 0 至 16000 像素之间。"
        )? as u32);
    }
    if settings.get("target_kb").is_some_and(truthy) {
        settings["target_kb"] = json!(number(
            &settings["target_kb"],
            3000.,
            1. ..=102400.,
            "目标文件体积必须在 1 至 102400 KB 之间。"
        )? as u32);
    } else {
        settings["target_kb"] = json!(0);
    }
    if let Some(value) = settings.get("unify_ratio") {
        settings["unify_ratio"] = json!(number(value, 0., 0. ..=20., "尺寸或体积参数超出范围。")?);
    }
    let mut supplied = config
        .get("watermark")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let root = &context.state.info.data_root;
    checked_dir(context, root)?;
    if !truthy(&supplied["_asset_snapshot"])
        && let Some(session) = read_json::<Value>(&root.join("session.json"))
        && let Some(mut previous) = session["session"]["watermark"].as_object().cloned()
        && let Some(provided) = supplied.as_object()
    {
        previous.extend(provided.clone());
        supplied = Value::Object(previous);
    }
    let mut values = watermark::resolved(context, &supplied)?;
    values["enabled"] = json!(enabled);
    let key_watermark = values.clone();
    values["_asset_snapshot"] = json!(true);
    let mark = if enabled {
        Some(watermark::compressor_mark(context, &values)?)
    } else {
        None
    };
    settings["watermark"] = values;
    Ok(Compressor {
        settings,
        key_watermark,
        mark,
    })
}

fn number(
    value: &Value,
    default: f64,
    bounds: std::ops::RangeInclusive<f64>,
    error: &str,
) -> Result<f64, BridgeReply> {
    let n = if value.is_null() || value == "" {
        Some(default)
    } else {
        watermark::numeric(value)
    };
    n.filter(|n| bounds.contains(n))
        .ok_or_else(|| invalid(error))
}

impl Compressor {
    fn request(
        &self,
        context: &Context<'_>,
        items: &[Asset],
        output: &Path,
        preview: bool,
    ) -> Result<aixkom_compression::Request, BridgeReply> {
        let items = items
            .iter()
            .map(|item| {
                // The input index came from the asset handler. Recheck the parent to
                // prevent following a directory replaced with a link after import.
                if let Some(parent) = item.path.parent() {
                    checked_dir(context, parent)?;
                }
                match context.state.assets.current_file(&item.path) {
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error(error)),
                }
                let mut value = json!(item);
                let sku = self.settings["sku"].as_str().unwrap_or_default().trim();
                value["sku"] = json!(if !sku.is_empty() {
                    sku
                } else if !item.sku.is_empty() {
                    &item.sku
                } else {
                    item.path
                        .parent()
                        .and_then(Path::file_name)
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                });
                // R7 preserves the pre-adjustment size in this companion file.
                if let Some(parent) = item.path.parent().filter(|dir| {
                    dir.parent() == Some(context.state.info.data_root.join("修图副本").as_path())
                }) && let Some(meta) = read_json::<Value>(&parent.join("grade.json"))
                    && meta["editor_copy"] == true
                    && meta["grade_copy"] == true
                    && meta["original_size_bytes"].is_u64()
                {
                    value["original_size_bytes"] = meta["original_size_bytes"].clone();
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>, BridgeReply>>()?;
        let mut req = json!({"items":items,"settings":self.settings,"output_dir":output,"watermark":self.settings["watermark"],
            "only_tasks":self.settings["only_tasks"], "rule_keys":if self.settings["output_mode"] == "compression" { json!([]) } else { self.settings["rule_keys"].clone() }});
        if let Some(path) = rules_path(context)? {
            req["rules_path"] = json!(path);
        }
        if preview {
            req["operation"] = json!("preview");
            req["preview_path"] = json!(output.join("preview.png"));
        }
        serde_json::from_value(req).map_err(|error| invalid(&format!("压缩参数无效：{error}")))
    }

    pub(crate) fn run(
        &self,
        request: aixkom_compression::Request,
        cancel: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(Value),
    ) {
        if let Some(mark) = &self.mark {
            aixkom_compression::execute_with_watermark(
                request,
                &|image| {
                    apply_watermark(image, &mark.image, &mark.settings)?;
                    Ok(())
                },
                cancel,
                emit,
            );
        } else {
            aixkom_compression::execute(request, cancel, emit);
        }
    }
}

fn preview(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let tool = args[1].as_str().unwrap_or_default();
        if !matches!(tool, "compressor" | "watermark") {
            return Err(invalid("此工具不支持图片预览。"));
        }
        let revision = PREVIEW_REVISION
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let task = Task::begin(context, "preview")?;
        let result = (|| {
            let id = args[0].as_str().unwrap_or_default();
            let item = context
                .state
                .assets
                .index
                .lock()
                .map_err(lock_error)?
                .find(id)
                .cloned()
                .ok_or_else(|| invalid("请选择一张商品图片。"))?;
            let config = &args[2];
            let path = context
                .state
                .assets
                .current_file(&item.path)
                .map_err(io_error)?;
            if truthy(&config["original"]) {
                let image = open_source(&path, Some(1400))
                    .map_err(watermark::mark_error)?
                    .pixels;
                let mut row = json!(item);
                row["url"] = json!(watermark::data_url(image, Some(1400))?);
                return Ok(row);
            }
            if tool == "watermark" {
                return watermark::preview(context, &path, item.width, item.height, config);
            }
            let spec = compressor(context, config)?;
            let root = &context.state.info.data_root;
            checked_dir(context, root)?;
            let key = cache::key(json!([
                path,
                cache::stamp(&path)?[1],
                cache_config(config, &spec, true),
                cache::stamp(&root.join("platform_rules.json"))?[1]
            ]));
            if let Some(cached) = PREVIEW_CACHE.lock().map_err(lock_error)?.get(root, &key) {
                return Ok(cached);
            }
            let _preview = PREVIEW_LOCK.lock().map_err(lock_error)?;
            if PREVIEW_REVISION.load(Ordering::SeqCst) != revision {
                return Ok(json!({"cancelled":true}));
            }
            let dir = tempfile::Builder::new()
                .prefix("preview-")
                .tempdir_in(root)
                .map_err(io_error)?;
            let req = spec.request(context, &[item], dir.path(), true)?;
            let mut event = None;
            spec.run(req, &|| task.cancelled(), &mut |e| {
                if e["type"] == "result" || e["type"] == "error" {
                    event = Some(e);
                }
            });
            if task.cancelled() {
                return Ok(json!({"cancelled":true}));
            }
            let mut row = event.ok_or_else(|| invalid("未取得图片预览。"))?;
            if let Some(error) = row["error"].as_str() {
                return Err(invalid(error));
            }
            let path = Path::new(
                row["path"]
                    .as_str()
                    .ok_or_else(|| invalid("未取得图片预览。"))?,
            );
            let image = open_source(path, Some(1400))
                .map_err(watermark::mark_error)?
                .pixels;
            row["url"] = json!(watermark::data_url(image, Some(1400))?);
            PREVIEW_CACHE
                .lock()
                .map_err(lock_error)?
                .insert(root, key, row.clone(), true);
            Ok(row)
        })();
        task.finish(result)
    })())
}

pub(crate) fn cache_config(config: &Value, spec: &Compressor, preview: bool) -> Value {
    // Python _validate_compressor validates numeric fields without normalizing
    // their JSON type or filling optional dimensions. Keep those distinctions
    // in the key, while rendering continues to use the existing typed settings.
    let mut key_config = config.clone();
    let fields = key_config
        .as_object_mut()
        .expect("compressor validated config");
    for (name, default) in [
        ("watermark_mode", json!("with")),
        ("compression_target", json!("rules")),
        ("target_percent", json!(50)),
    ] {
        fields.entry(name).or_insert(default);
    }
    key_config["output_layout"] = json!("commerce_v12");
    key_config["watermark"] = if preview {
        spec.settings["watermark"].clone()
    } else {
        spec.key_watermark.clone()
    };
    key_config
}

fn start(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let tool = args[0].as_str().unwrap_or_default();
        if !matches!(tool, "watermark" | "compressor") {
            return Err(invalid("未知工具。"));
        }
        let state = job_state(context)?;
        let mut batch = state.0.lock().map_err(lock_error)?;
        batch.check_idle(BUSY)?;
        let config = as_config(&args[1])?;
        let items = selected_items(context, &config)?;
        let work = if tool == "watermark" {
            Work::Watermark(pairs(&items, &watermark::batch(context, &config)?))
        } else {
            Work::Compressor(Box::new(compressor(context, &config)?))
        };
        let output = output_dir(context, &args[2])?;
        launch(
            context,
            &mut batch,
            Job {
                items,
                output,
                work,
            },
            tool,
            false,
        )
    })())
}

impl Job {
    fn total(&self) -> usize {
        match &self.work {
            Work::Watermark(pairs) => pairs.len(),
            Work::Compressor(_) => self.items.len(),
        }
    }

    fn retry(&self, failures: &[Value]) -> Option<Self> {
        let items: Vec<_> = self
            .items
            .iter()
            .filter(|item| {
                failures.iter().any(|row| {
                    row["source"]
                        .as_str()
                        .is_some_and(|path| Path::new(path) == item.path)
                })
            })
            .cloned()
            .collect();
        if items.is_empty() {
            return None;
        }
        let work = match &self.work {
            Work::Watermark(pairs) => {
                let failed: std::collections::HashSet<_> = failures
                    .iter()
                    .filter_map(|row| {
                        Some(Pair {
                            source: row["source"].as_str()?.into(),
                            watermark_id: row["watermark_id"].as_str()?.to_owned(),
                        })
                    })
                    .collect();
                let pairs: Vec<_> = pairs
                    .iter()
                    .filter(|pair| failed.contains(&pair.key()))
                    .cloned()
                    .collect();
                if pairs.is_empty() {
                    return None;
                }
                Work::Watermark(pairs)
            }
            Work::Compressor(spec) => {
                let mut spec = spec.clone();
                spec.settings["only_tasks"] = json!(failures.iter().filter(|row| {
                    truthy(&row["source"]) && truthy(&row["rule_key"])
                }).map(|row| json!({
                    "source":row["source"],"rule_key":row["rule_key"],
                    "compression_only":row["compression_only"],"watermark_variant":row["watermark_variant"],
                })).collect::<Vec<_>>());
                Work::Compressor(spec)
            }
        };
        Some(Self {
            items,
            work,
            output: self.output.clone(),
        })
    }
}

fn retry(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        let state = job_state(context)?;
        let mut batch = state.0.lock().map_err(lock_error)?;
        batch.check_idle("请等待当前任务结束。")?;
        let job = batch
            .last
            .as_ref()
            .ok_or_else(|| invalid("本次启动没有可重试的任务，请重新选择图片。"))?;
        let failures = batch.status["failures"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let job = job
            .retry(failures)
            .ok_or_else(|| invalid("没有可以重试的失败图片。"))?;
        let tool = match job.work {
            Work::Watermark(_) => "watermark",
            Work::Compressor(_) => "compressor",
        };
        launch(context, &mut batch, job, tool, true)
    })())
}

fn launch(
    context: &Context<'_>,
    batch: &mut Batch,
    job: Job,
    tool: &str,
    retry: bool,
) -> Result<Value, BridgeReply> {
    let window = context
        .window
        .ok_or_else(|| internal("无法取得桌面窗口。"))?;
    checked_dir(context, &job.output)?;
    fs::create_dir_all(&job.output).map_err(io_error)?;
    let root = &context.state.info.data_root;
    checked_dir(context, root)?;

    let status = json!({
        "id":Uuid::new_v4().simple().to_string(),
        "created_at":chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        "tool":tool,"running":true,"total":job.total(),"done":0,"success":0,
        "failures":[],"results":[],"cancelled":false,"output":job.output
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let (ready, registered) = mpsc::sync_channel(0);
    let (committed, begin) = mpsc::sync_channel(0);
    let worker = job.clone();
    let worker_cancel = Arc::clone(&cancel);
    let window = window.clone();
    std::thread::Builder::new()
        .name("aixkom-export".into())
        .spawn(move || {
            let state = window.state::<ShellState>();
            let context = Context {
                state: &state,
                window: Some(&window),
            };
            let task = match Task::begin(
                &context,
                if retry {
                    "retry_failed"
                } else {
                    "start_export"
                },
            ) {
                Ok(task) => task,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            if ready.send(Ok(())).is_err() || begin.recv().is_err() {
                return;
            }
            let cancelled = || task.cancelled() || worker_cancel.load(Ordering::Acquire);
            let result = run(&context, &window.state::<Export>(), &worker, &cancelled);
            let _ = task.finish(result);
        })
        .map_err(io_error)?;
    registered
        .recv()
        .map_err(|_| internal("无法启动批量任务。"))??;
    context.state.assets.change(|index| {
        index.output.clone_from(&job.output);
        if retry {
            for item in &job.items {
                if index.find(&item.id).is_none() {
                    index.items.push(item.clone());
                }
            }
        }
        Ok(())
    })?;
    atomic_json(&root.join(LAST_JOB), &status).map_err(io_error)?;
    batch.status = status;
    batch.last = Some(job);
    batch.cancel = cancel;
    committed
        .send(())
        .map_err(|_| internal("无法启动批量任务。"))?;
    Ok(Value::Null)
}

fn record(state: &Export, root: &Path, event: Value) -> Result<(), BridgeReply> {
    let mut batch = state.0.lock().map_err(lock_error)?;
    batch.record(event);
    atomic_json(&root.join(LAST_JOB), &batch.status).map_err(io_error)
}

fn run(
    context: &Context<'_>,
    state: &Export,
    job: &Job,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), BridgeReply> {
    let root = &context.state.info.data_root;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<(), BridgeReply> {
            checked_dir(context, root)?;
            checked_dir(context, &job.output)?;
            match &job.work {
                Work::Watermark(pairs) => {
                    for pair in pairs.iter().take_while(|_| !cancelled()) {
                        let result = export_pair(context, pair, &job.output);
                        record(state, root, result)?;
                    }
                }
                Work::Compressor(spec) => {
                    let request = spec.request(context, &job.items, &job.output, false)?;
                    let mut failure = None;
                    let abort = std::cell::Cell::new(false);
                    spec.run(request, &|| cancelled() || abort.get(), &mut |event| {
                        if failure.is_some() {
                            return;
                        }
                        let result = match event["type"].as_str() {
                            Some("result") => record(state, root, event),
                            Some("started") => {
                                state.0.lock().map_err(lock_error).map(|mut batch| {
                                    batch.status["total"] = event["total"].clone();
                                })
                            }
                            Some("error") => {
                                Err(invalid(event["error"].as_str().unwrap_or("处理失败")))
                            }
                            _ => Ok(()),
                        };
                        if let Err(error) = result {
                            abort.set(true);
                            failure = Some(error);
                        }
                    });
                    if let Some(error) = failure {
                        return Err(error);
                    }
                }
            }
            Ok(())
        },
    ))
    .unwrap_or_else(|_| Err(internal("图片批量任务异常中止。")));

    let mut batch = state.0.lock().map_err(lock_error)?;
    if let Err(error) = &outcome {
        batch.record(json!({"source":"","path":"","error":message(error),"compliant":false}));
    }
    batch.status["running"] = json!(false);
    batch.status["cancelled"] = json!(cancelled());
    batch.status["total"] = json!(count(&batch.status, "total").max(count(&batch.status, "done")));
    checked_dir(context, root)?;
    let last = atomic_json(&root.join(LAST_JOB), &batch.status);
    let history = write_history(root, &batch.status);
    last.and(history).map_err(io_error)?;
    if cancelled() {
        return Err(BridgeReply::failure(
            aixkom_contracts::BridgeErrorCode::Cancelled,
            "已停止批量任务。",
            None,
        ));
    }
    outcome
}

fn export_pair(context: &Context<'_>, pair: &WatermarkPair, output: &Path) -> Value {
    let item = &pair.asset;
    let item_record = json!(item);
    let group = output_group(
        &pair.mark.name,
        truthy(&item_record["import_root"])
            .then(|| item_record["import_folder_group"].as_str())
            .flatten(),
        &item.category,
    );
    let mut row = json!({
        "source":item.path,"watermark_id":pair.mark.id,"watermark_name":pair.mark.name,
        "category":item.category,"output_group":group,"import_root":item_record["import_root"],
        "import_folder":item_record["import_folder"],"import_folder_group":item_record["import_folder_group"],
    });
    let result = (|| {
        let group = output.join(group);
        checked_dir(context, &group.join(&item.relative_dir))?;
        let path = context
            .state
            .assets
            .current_file(&item.path)
            .map_err(io_error)?;
        let entry = Entry {
            path,
            relative_dir: item.relative_dir.clone(),
        };
        let rendered = export_one(&entry, &group, &pair.mark.image, &pair.mark.settings)
            .map_err(watermark::mark_error)?;
        let size = rendered.path.metadata().map_err(io_error)?.len();
        Ok::<_, BridgeReply>((
            rendered,
            (size as f64 / 1024. * 100.).round_ties_even() / 100.,
        ))
    })();
    match result {
        Ok((rendered, kb)) => {
            row["path"] = json!(rendered.path);
            row["width"] = json!(rendered.width);
            row["height"] = json!(rendered.height);
            row["size_kb"] = json!(kb);
            row["compliant"] = Value::Null;
            row["warnings"] = json!([]);
        }
        Err(error) => {
            row["path"] = json!(item.path);
            row["error"] = json!(message(&error));
            row["compliant"] = json!(false);
        }
    }
    row
}

fn write_history(root: &Path, status: &Value) -> io::Result<()> {
    let path = root.join(HISTORY);

    let mut row = json!({});
    for key in [
        "id",
        "tool",
        "created_at",
        "output",
        "total",
        "success",
        "cancelled",
    ] {
        row[key] = status[key].clone();
    }
    row["failed"] = json!(status["failures"].as_array().map_or(0, Vec::len));
    row["needs_review"] = json!(
        status["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| { r["compliant"] == false && !truthy(&r["error"]) })
            .count()
    );
    // Keep an independent recovery copy until both the immutable pages and head are durable.
    let pending=root.join("history.pending.json");
    let mut queue=read_history(&pending)?;
    queue.insert(0,row);
    let Ok(mut history)=read_history(&path) else{
        return atomic_json(&pending,&queue)
    };
    let mut known=std::collections::HashSet::new();
    queue.retain(|r|known.insert(history_key(r)));
    history.retain(|r|!known.contains(&history_key(r)));
    atomic_json(&pending,&queue)?;
    queue.append(&mut history);
    // Old pages are content-addressed. A failed head replacement can safely retry.
    if queue.len()>1000{
        let mut pages=read_history(&root.join("history.pages.json"))?;
        let mut new_pages=Vec::new();
        for chunk in queue[500..].chunks(500) {
            use sha2::{Digest,Sha256};
            let key=format!("{:x}",Sha256::digest(serde_json::to_vec(chunk)?));
            let file=root.join(format!("history-{key}.json"));
            if !file.try_exists()? {atomic_json(&file,&chunk)?;}
            if read_history(&file)?!=chunk {return Err(io::ErrorKind::InvalidData.into())}
            new_pages.push(json!(key));
        }
        pages.retain(|p|!new_pages.contains(p));
        new_pages.extend(pages);
        atomic_json(&root.join("history.pages.json"),&new_pages)?;
        queue.truncate(500);
    }
    atomic_json(&path,&queue)?;
    fs::remove_file(pending)
}
fn history_key(row:&Value)->String{
    if row["id"].is_null(){row.to_string()}else{row["id"].to_string()}
}
fn read_history(path:&Path)->io::Result<Vec<Value>> {
    match regular_file(path){
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(vec![]),
        Err(e)=>Err(e),
        Ok(())=>read_json(path).ok_or_else(||io::ErrorKind::InvalidData.into())
    }
}
pub(crate) fn history_issue(root:&Path)->bool{
    root.join("history.pending.json").exists()||read_history(&root.join(HISTORY)).is_err()
}
pub(crate) fn older_images(root:&Path,page:u64)->Result<Value,String>{
    let error="历史分页损坏，已保留原文件";
    let pages=read_history(&root.join("history.pages.json")).map_err(|_|error)?;
    let mut rows=Vec::new();
    if let Some(key)=pages.get(page as usize){
        let key=key.as_str().filter(|s|s.len()==64&&s.bytes().all(|c|c.is_ascii_hexdigit())).ok_or(error)?;
        let path=root.join(format!("history-{key}.json"));
        regular_file(&path).map_err(|_|error)?;
        rows=read_history(&path).map_err(|_|error)?;
        use sha2::{Digest,Sha256};
        if format!("{:x}",Sha256::digest(serde_json::to_vec(&rows).map_err(|_|error)?))!=key{return Err(error.into())}
    }
    Ok(json!({"rows":rows,"pages":pages.len()}))
}

#[cfg(test)]
mod tests;
