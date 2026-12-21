use super::{Context, Handler, internal, invalid, lock_error, reply, tasks::Task};
use aixkom_compression::catalog;
use aixkom_contracts::BridgeReply;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        LazyLock, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub(crate) const METHODS: &[(&str, Handler)] =
    &[("compression_estimate", estimate), ("update_rule", update)];
pub(crate) static CATALOG: RwLock<()> = RwLock::new(());
static REVISION: AtomicU64 = AtomicU64::new(0);
static ESTIMATE_CACHE: LazyLock<Mutex<super::export::cache::Cache>> =
    LazyLock::new(Default::default);
static ESTIMATE_LOCK: Mutex<()> = Mutex::new(());
#[cfg(test)]
static ESTIMATE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn path(context: &Context<'_>) -> Result<PathBuf, BridgeReply> {
    let root = &context.state.info.data_root;
    let verified = context
        .state
        .assets
        .guard
        .resolve(Some(root))
        .map_err(super::io_error)?;
    if &verified != root {
        return Err(invalid("规则目录已变化。"));
    }
    let path = root.join("platform_rules.json");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() || metadata.is_symlink() => {
            return Err(invalid("规则文件路径无效。"));
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(super::io_error(e)),
        _ => (),
    }
    Ok(path)
}
pub(super) fn listing(context: &Context<'_>) -> Result<Value, BridgeReply> {
    let _guard = CATALOG.read().unwrap_or_else(|error| error.into_inner());
    catalog::read(&path(context)?)
        .and_then(|data| catalog::listing(&data))
        .map(|rules| json!(rules))
        .map_err(|_| internal("无法读取平台规则。"))
}
fn update(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply(update_inner(context, args, None))
}
fn update_inner(
    context: &Context<'_>,
    args: &[Value],
    state: Option<&super::export::Export>,
) -> Result<Value, BridgeReply> {
    let number = |i: usize| {
        args.get(i)
            .and_then(|arg| {
                arg.as_i64()
                    .or_else(|| {
                        arg.as_f64()
                            .filter(|n| n.is_finite())
                            .map(|n| n.trunc() as i64)
                    })
                    .or_else(|| arg.as_bool().map(i64::from))
                    .or_else(|| arg.as_str()?.trim().parse().ok())
            })
            .unwrap_or(0)
    };
    (|| {
        let id = args.first().and_then(Value::as_str).unwrap_or_default();
        let (width, height, cap) = (number(1), number(2), number(3));
        if !(16..=16000).contains(&width)
            || !(16..=16000).contains(&height)
            || !(1..=102400).contains(&cap)
        {
            return Err(invalid("尺寸范围 16–16000 像素，体积范围 1–102400 KB。"));
        }
        let apply = || {
            // This lock orders file access and carries no in-memory catalog state.
            let _guard = CATALOG.write().unwrap_or_else(|error| error.into_inner());
            CATALOG.clear_poison();
            catalog::update(&path(context)?, id, width, height, cap)
                .map_err(|e| invalid(&e.to_string()))
        };
        const MESSAGE: &str = "请在批量任务结束后编辑规则。";
        if let Some(state) = state {
            state.while_idle_message(MESSAGE, apply)
        } else {
            super::export::job_state(context)?.while_idle_message(MESSAGE, apply)
        }
    })()
}
fn estimate(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    #[cfg(test)]
    let _test_guard = ESTIMATE_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    estimate_inner(context, args)
}

fn estimate_inner(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    let version = REVISION.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    let obsolete = || REVISION.load(Ordering::SeqCst) != version;
    reply((|| {
        let task = Task::begin(context, "compression_estimate")?;
        let result = (|| {
            let cfg = args[0]
                .as_object()
                .ok_or_else(|| invalid("压缩参数无效。"))?;
            let ids = cfg.get("item_ids").and_then(Value::as_array);
            let items = context
                .state
                .assets
                .index
                .lock()
                .map_err(lock_error)?
                .items
                .iter()
                .filter(|i| ids.is_none_or(|set| set.iter().any(|id| id == &i.id)))
                .cloned()
                .collect::<Vec<_>>();
            if items.is_empty() {
                return Err(invalid("请先勾选需要压缩的图片。"));
            }
            let selected_count = items.len();
            let mut largest = None;
            for item in items {
                let p = match context.state.assets.current_file(&item.path) {
                    Ok(p) => p,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(super::io_error(e)),
                };
                if let Ok(m) = p.metadata() {
                    let bytes =
                        super::grade::original_size_bytes(context.state, &p).unwrap_or(m.len());
                    if largest.as_ref().is_none_or(|(size, _, _)| bytes > *size) {
                        largest = Some((bytes, item, p));
                    }
                }
            }
            let Some((bytes, item, p)) = largest else {
                return Err(invalid("已选图片不存在，请重新导入。"));
            };
            let spec = super::export::compressor(context, &args[0])?;
            let settings = &spec.settings;
            let key_config = super::export::cache_config(&args[0], &spec, false);
            let percent = settings["target_percent"].as_f64().unwrap_or(50.);
            let kind = settings["compression_target"].as_str().unwrap_or("rules");
            let _guard = CATALOG.read().unwrap_or_else(|error| error.into_inner());
            let rules = path(context)?;
            let root = &context.state.info.data_root;
            let watermark_stat = if settings["watermark_mode"] != "without"
                && settings["watermark"]["kind"].as_str().unwrap_or("图片水印") == "图片水印"
            {
                settings["watermark"]["image_path"]
                    .as_str()
                    .map(|p| super::export::cache::stamp(std::path::Path::new(p)))
                    .transpose()?
            } else {
                None
            };
            let key = super::export::cache::key(json!([
                p,
                bytes,
                super::export::cache::stamp(&p)?[1],
                key_config,
                super::export::cache::stamp(&rules)?[1],
                watermark_stat
            ]));
            if let Some(cached) = ESTIMATE_CACHE.lock().map_err(lock_error)?.get(root, &key) {
                return Ok(cached);
            }
            let _estimate = ESTIMATE_LOCK.lock().map_err(lock_error)?;
            if obsolete() {
                return Ok(json!({"cancelled":true}));
            }
            let keys = if settings["output_mode"] == "compression" {
                json!([])
            } else {
                cfg.get("rule_keys").cloned().unwrap_or(json!([]))
            };
            let mut request = json!({"operation":"estimate","items":[{"path":p,"sku":item.sku,"original_size_bytes":bytes}],"rule_keys":keys,"settings":settings});
            if rules.is_file() {
                request["rules_path"] = json!(rules);
            }
            let job = match serde_json::from_value(request) {
                Ok(v) => v,
                Err(_) => return Err(invalid("压缩参数无效。")),
            };
            let mut results = Vec::new();
            let mut error = None;
            spec.run(job, &|| task.cancelled() || obsolete(), &mut |mut event| {
                if event["type"] == "error" {
                    error = Some(event["error"].clone())
                }
                if event["type"] == "result" {
                    if let Some(map) = event.as_object_mut() {
                        map.remove("type");
                        map.remove("path");
                    }
                    results.push(event);
                }
            });
            task.check()?;
            if obsolete() {
                return Ok(json!({"cancelled":true}));
            }
            if let Some(e) = error {
                return Err(invalid(e.as_str().unwrap_or("压缩参数无效。")));
            }
            if results.is_empty() {
                return Err(invalid("未取得实际编码结果，请检查图片和输出规格。"));
            }
            let original = bytes as f64 / 1024.;
            let target = match kind {
                "percent" => json!(original * percent / 100.),
                "kb" => json!(
                    settings
                        .get("target_kb")
                        .and_then(Value::as_f64)
                        .unwrap_or(3000.)
                ),
                _ => Value::Null,
            };
            let response = json!({"source":{"id":item.id,"name":item.name,"path":p,"size_kb":original},"name":item.name,"original_kb":original,"target_kb":target,"percent":percent,"compression_target":kind,"results":results,"selected_count":selected_count});
            ESTIMATE_CACHE
                .lock()
                .map_err(lock_error)?
                .insert(root, key, response.clone(), false);
            if obsolete() {
                return Ok(json!({"cancelled":true}));
            }
            Ok(response)
        })();
        task.finish(result)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests::{isolated_state, synthetic_asset, write_test_png};
    use aixkom_contracts::EventSource;
    use std::{
        fs,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn estimate_key_matches_legacy_omission_types_and_snapshot_presence() {
        let _test = ESTIMATE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let state = isolated_state(dir.path());
        let path = state.info.data_root.join("cache-keys.png");
        write_test_png(&path);
        add_asset(&state, &path, "keys");
        let context = Context {
            state: &state,
            window: None,
        };
        let base = json!({"output_mode":"compression","watermark_mode":"without"});
        let mut dimensions = base.clone();
        dimensions["width"] = json!(0);
        dimensions["height"] = json!(0);
        let mut string = base.clone();
        string["target_percent"] = json!("50");
        let mut number = base.clone();
        number["target_percent"] = json!(50);
        for (cfg, expected) in [(&base, 1), (&dimensions, 2), (&string, 3), (&number, 3)] {
            let wire =
                serde_json::to_value(estimate_inner(&context, std::slice::from_ref(cfg))).unwrap();
            assert_eq!(wire["ok"], true, "{wire}");
            assert_eq!(
                ESTIMATE_CACHE
                    .lock()
                    .unwrap()
                    .keys(&state.info.data_root)
                    .len(),
                expected
            );
        }
        let keys = ESTIMATE_CACHE.lock().unwrap().keys(&state.info.data_root);
        let key: Value = serde_json::from_str(&keys[0]).unwrap();
        assert!(key[3].get("width").is_none());
        assert!(key[3].get("height").is_none());
        assert!(key[3].get("target_kb").is_none());
        assert!(key[3]["watermark"].get("_asset_snapshot").is_none());
        assert_eq!(key[3]["target_percent"], 50);
        ESTIMATE_CACHE.lock().unwrap().clear(&state.info.data_root);
    }

    #[test]
    fn estimates_support_both_watermark_paths_and_cache_owned_replies() {
        let _test = ESTIMATE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let path = state.info.data_root.join("estimate.png");
        write_test_png(&path);
        add_asset(&state, &path, "estimate");
        let context = Context {
            state: &state,
            window: None,
        };
        for mode in ["without", "with", "both"] {
            let cfg = json!({"output_mode":"compression","watermark_mode":mode,"compression_target":"kb","target_kb":3000});
            let first =
                serde_json::to_value(estimate_inner(&context, std::slice::from_ref(&cfg))).unwrap();
            assert_eq!(first["ok"], true, "{first}");
            let mut cached =
                serde_json::to_value(estimate_inner(&context, std::slice::from_ref(&cfg))).unwrap();
            assert_eq!(first, cached);
            assert_eq!(
                first["data"]["results"].as_array().unwrap().len(),
                if mode == "both" { 2 } else { 1 }
            );
            cached["data"]["name"] = json!("mutated consumer");
            assert_eq!(
                first,
                serde_json::to_value(estimate_inner(&context, &[cfg])).unwrap()
            );
        }
    }

    #[test]
    fn rule_edit_validates_range_before_rejecting_missing_export_state() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let context = Context {
            state: &state,
            window: None,
        };
        for (w, h, k) in [
            (15, 16, 1),
            (16001, 16, 1),
            (16, 15, 1),
            (16, 16, 0),
            (16, 16, 102401),
        ] {
            let wire = serde_json::to_value(update(
                &context,
                &[json!("x"), json!(w), json!(h), json!(k)],
            ))
            .unwrap();
            assert_eq!(
                wire["error"],
                "尺寸范围 16–16000 像素，体积范围 1–102400 KB。"
            );
        }
        let wire = serde_json::to_value(update(
            &context,
            &[json!("x"), json!(16), json!(16), json!(1)],
        ))
        .unwrap();
        assert_eq!(wire["error"], "无法取得批量任务状态。");
        assert!(!path(&context).unwrap().exists());
    }

    #[test]
    fn concurrent_estimates_only_deliver_the_newest_revision() {
        let (old, _) = overlapping_estimates(40, 60);
        assert_eq!(old["data"], json!({"cancelled":true}));
    }

    #[test]
    fn obsolete_estimate_returns_cached_reply_for_same_key() {
        // source/desktop.py:1643-1645 returns the cached reply before checking the revision.
        let (old, latest) = overlapping_estimates(60, 60);
        assert_eq!(old, latest);
    }

    fn overlapping_estimates(old_percent: u32, latest_percent: u32) -> (Value, Value) {
        let _test = ESTIMATE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        // Independent index locks let the latest request finish first. Both states
        // address the same file and cache namespace, as in the original race.
        let old_state = isolated_state(root.path());
        let latest_state = isolated_state(root.path());
        let path = old_state.info.data_root.join("fixture.png");
        write_test_png(&path);
        add_asset(&old_state, &path, "sample");
        add_asset(&latest_state, &path, "sample");
        let index = old_state.assets.index.lock().unwrap();
        let invoke = |state: &crate::ShellState, percent| {
            let context = Context {
                state,
                window: None,
            };
            serde_json::to_value(estimate_inner(
                &context,
                &[json!({"output_mode":"compression","watermark_mode":"without","target_percent":percent})],
            ))
            .unwrap()
        };
        thread::scope(|scope| {
            let old = scope.spawn(|| invoke(&old_state, old_percent));
            let end = Instant::now() + Duration::from_secs(10);
            let started = loop {
                let snapshot = old_state.events.snapshot(Some(0)).unwrap();
                if snapshot.events.iter().any(|event| event.kind == "started") {
                    break true;
                }
                if Instant::now() >= end {
                    break false;
                }
                thread::yield_now();
            };
            // Release even on timeout so the scoped thread can finish.
            let latest = invoke(&latest_state, latest_percent);
            drop(index);
            assert!(started);
            let old = old.join().unwrap();
            assert_eq!(latest["ok"], true, "{latest}");
            assert_eq!(latest["data"]["source"]["id"], "sample");
            assert_eq!(latest["data"]["results"][0]["estimated"], true);
            assert_eq!(old["ok"], true, "{old}");
            (old, latest)
        })
    }

    #[test]
    fn catalog_recovers_after_failed_update_and_poisoned_writer() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let context = Context {
            state: &state,
            window: None,
        };
        let path = path(&context).unwrap();
        let args = [json!("shop|Main|square"), json!(48), json!(64), json!(100)];
        let export = super::super::export::Export::load(root.path());
        fs::write(&path, "42").unwrap();
        let error =
            serde_json::to_value(reply(update_inner(&context, &args, Some(&export)))).unwrap();
        assert_eq!(error["ok"], false);
        assert_eq!(error["code"], "invalid_args");
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("平台规则格式无效")
        );
        assert!(listing(&context).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "42");

        let writer = thread::spawn(|| {
            let _guard = CATALOG.write().unwrap();
            panic!("simulate a panicking catalog writer");
        });
        assert!(writer.join().is_err());

        let valid = json!({"platforms":[{"code":"shop","name":"Shop","rules":[
            {"image_type":"Main","folder_name":"square","width":32,"height":32}
        ]}]});
        fs::write(&path, valid.to_string()).unwrap();
        assert_eq!(listing(&context).unwrap()[0]["width"], 32);
        let updated =
            serde_json::to_value(reply(update_inner(&context, &args, Some(&export)))).unwrap();
        assert_eq!(updated["ok"], true, "{updated}");
        assert_eq!(listing(&context).unwrap()[0]["width"], 48);
        assert_eq!(
            catalog::read(&path).unwrap()["platforms"][0]["rules"][0]["ratio"],
            "48:64"
        );
        assert_eq!(
            catalog::read(&path.with_extension("backup.json")).unwrap(),
            valid
        );
        assert!(!CATALOG.is_poisoned());
    }

    fn add_grade_copy(state: &crate::ShellState, id: &str, baseline: Option<u64>) -> PathBuf {
        let folder = state.info.data_root.join("修图副本").join(id);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("copy.png");
        write_test_png(&path);
        let mut metadata = json!({"editor_copy":true,"grade_copy":true,"source_id":"origin"});
        if let Some(baseline) = baseline {
            metadata["original_size_bytes"] = json!(baseline);
        }
        fs::write(folder.join("grade.json"), metadata.to_string()).unwrap();
        add_asset(state, &path, id);
        path
    }

    fn add_asset(state: &crate::ShellState, path: &Path, id: &str) {
        state
            .assets
            .index
            .lock()
            .unwrap()
            .items
            .push(synthetic_asset(path, id));
    }

    fn percent_estimate(state: &crate::ShellState, ids: &[&str]) -> Value {
        let context = Context {
            state,
            window: None,
        };
        let request = aixkom_contracts::BridgeRequest {
            method: "compression_estimate".into(),
            args: vec![json!({
                "item_ids":ids,"output_mode":"compression","watermark_mode":"without",
                "compression_target":"percent","target_percent":50,
            })],
            request_id: "estimate-percent".into(),
        };
        let result = serde_json::to_value(state.registry.dispatch(&context, &request)).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        result["data"].clone()
    }

    #[test]
    fn estimate_without_grade_baseline_uses_copy_file_length() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let copy = add_grade_copy(&state, "copy", None);
        let bytes = fs::metadata(copy).unwrap().len();
        let data = percent_estimate(&state, &["copy"]);
        assert_eq!(data["source"]["size_kb"], bytes as f64 / 1024.);
        assert_eq!(data["original_kb"], bytes as f64 / 1024.);
        assert_eq!(data["results"][0]["limit_kb"], (bytes / 2) as f64 / 1024.);
    }

    #[test]
    fn estimate_selects_largest_baseline_even_when_copy_is_smaller() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let copy = add_grade_copy(&state, "copy", Some(2048));
        let plain = state.info.data_root.join("plain.png");
        let mut bytes = fs::read(&copy).unwrap();
        bytes.resize(1024, 0);
        fs::write(&plain, bytes).unwrap();
        add_asset(&state, &plain, "plain");
        assert!(fs::metadata(copy).unwrap().len() < fs::metadata(&plain).unwrap().len());

        let data = percent_estimate(&state, &["plain", "copy"]);
        assert_eq!(data["selected_count"], 2);
        assert_eq!(data["source"]["id"], "copy");
        assert_eq!(data["source"]["size_kb"], 2.);
        assert_eq!(data["original_kb"], 2.);
        assert_eq!(data["target_kb"], 1.);
        assert_eq!(data["results"][0]["limit_kb"], 1.);

        let data = percent_estimate(&state, &["plain"]);
        assert_eq!(data["source"]["id"], "plain");
        assert_eq!(data["original_kb"], 1.);
        assert_eq!(data["results"][0]["limit_kb"], 0.5);
    }
}
