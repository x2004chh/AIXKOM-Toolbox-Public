use super::{Context, Handler, internal, invalid, lock_error, reply, tasks::Task, truthy};
use crate::ShellState;
use aixkom_assets::{Asset, folder_name};
use aixkom_contracts::{BridgeErrorCode, BridgeReply, BridgeRequest};
use aixkom_grade::{GradeService, master, normalize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, RwLock},
};

/// L11a: stable diagnostic reason when the bundled LightCraft CLI fails its release pin.
pub(crate) const LIGHTCRAFT_UNVERIFIED: &str = "lightcraft_cli_unverified";

/// Hashes `cli` once per process; a failure is not cached, so a repaired install can recover.
fn verify_cli(cli: &Path, expected: &str, verified: &OnceLock<()>) -> Result<(), BridgeReply> {
    if verified.get().is_some() {
        return Ok(());
    }
    if aixkom_self_test::verify_hash(cli, expected).unwrap_or(false) {
        let _ = verified.set(());
        Ok(())
    } else {
        Err(BridgeReply::failure(
            BridgeErrorCode::Internal,
            "调色组件校验失败，请重新解压完整的发行包。",
            Some(json!({"reason": LIGHTCRAFT_UNVERIFIED})),
        ))
    }
}
use tauri::{Manager, WebviewWindow};

pub(crate) const METHODS: &[(&str, Handler)] =
    &[("grade_preview", preview), ("grade_stage", stage)];

pub(crate) fn original_size_bytes(state: &ShellState, copy: &Path) -> Option<u64> {
    let folder = copy.parent()?;
    if folder.parent()? != state.info.data_root.join("修图副本") {
        return None;
    }
    let metadata = folder.join("grade.json");
    if state.assets.current_file(&metadata).ok()? != metadata {
        return None;
    }
    let data: Value = serde_json::from_slice(&fs::read(metadata).ok()?).ok()?;
    if data["editor_copy"] == true && data["grade_copy"] == true && data["source_id"].is_string() {
        data["original_size_bytes"]
            .as_u64()
            .filter(|&size| size > 0)
    } else {
        None
    }
}

pub(crate) struct Grade {
    service: GradeService,
    exports: Mutex<()>,
    metadata: RwLock<HashMap<PathBuf, Value>>,
    /// L11a: the bundled CLI that must match `LIGHTCRAFT_SHA256` before the first grading call;
    /// `None` in debug builds and when a test-doubles override replaces the CLI.
    pinned_cli: Option<PathBuf>,
    cli_verified: OnceLock<()>,
}

impl Grade {
    pub fn new(state: &ShellState) -> io::Result<Self> {
        let bundled = std::env::current_exe()?
            .with_file_name("runtime")
            .join("lightcraft/lightcraft-cli.exe");
        // L11a ruling 6: the in-repo `runtime/` fallback exists only in debug builds, and there is
        // no candidate outside this repository.
        #[cfg(debug_assertions)]
        let bundled = if bundled.is_file() {
            bundled
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .map(|repo| repo.join("runtime/lightcraft/lightcraft-cli.exe"))
                .filter(|candidate| candidate.is_file())
                .unwrap_or(bundled)
        };
        // A release build without test-doubles never reads the override.
        #[cfg(any(debug_assertions, feature = "test-doubles"))]
        let (exe, pinned_cli) = match std::env::var_os("AIXKOM_LIGHTCRAFT_CLI") {
            Some(path) => (PathBuf::from(path), None),
            None => (
                bundled.clone(),
                (!cfg!(debug_assertions)).then_some(bundled),
            ),
        };
        #[cfg(not(any(debug_assertions, feature = "test-doubles")))]
        let (exe, pinned_cli) = (bundled.clone(), Some(bundled));
        let dir = state.info.data_root.join("LightCraft");
        let service = GradeService::new(exe, dir.clone());
        #[cfg(feature = "test-doubles")]
        let (service, pinned_cli) = match (
            std::env::var_os("R07_FAKE_PYTHON"),
            std::env::var_os("R07_FAKE_SCRIPT"),
        ) {
            (Some(py), Some(script)) => (
                GradeService::new(py.into(), dir).with_script(script.into()),
                None,
            ),
            _ => (service, pinned_cli),
        };
        let mut metadata = HashMap::new();
        let root = state.info.data_root.join("修图副本");
        let items = state
            .assets
            .index
            .lock()
            .map_err(|_| io::Error::other("无法取得素材索引。"))?;
        for item in &items.items {
            if let Some(folder) = item.path.parent()
                && folder.parent() == Some(root.as_path())
            {
                let path = folder.join("grade.json");
                if state.assets.current_file(&path).ok().as_ref() == Some(&path)
                    && let Ok(bytes) = fs::read(path)
                    && let Ok(data) = serde_json::from_slice::<Value>(&bytes)
                    && data["editor_copy"] == true
                    && data["grade_copy"] == true
                    && data["source_id"].is_string()
                    && data["original_size_bytes"].is_u64()
                {
                    metadata.insert(item.path.clone(), data);
                }
            }
        }
        Ok(Self {
            service,
            exports: Mutex::new(()),
            metadata: RwLock::new(metadata),
            pinned_cli,
            cli_verified: OnceLock::new(),
        })
    }

    /// L11a: release builds check the bundled CLI against `LIGHTCRAFT_SHA256` before first use.
    fn ensure_cli(&self) -> Result<(), BridgeReply> {
        self.pinned_cli.as_deref().map_or(Ok(()), |cli| {
            verify_cli(cli, aixkom_self_test::LIGHTCRAFT_SHA256, &self.cli_verified)
        })
    }

    pub fn close(&self) {
        let _ = tauri::async_runtime::block_on(self.service.close());
    }

    fn enrich(&self, data: &mut Value) {
        if let Ok(map) = self.metadata.read() {
            let add = |item: &mut Value| {
                if let Some(meta) = item["path"].as_str().and_then(|p| map.get(Path::new(p))) {
                    for key in [
                        "editor_copy",
                        "grade_copy",
                        "source_id",
                        "original_size_bytes",
                    ] {
                        if item.get(key).is_none() {
                            item[key] = meta[key].clone();
                        }
                    }
                }
            };
            if let Some(rows) = data["items"].as_array_mut() {
                for row in rows {
                    add(row);
                }
            }
            if let Some(item) = data.get_mut("item") {
                add(item);
            }
        }
    }
}

pub(crate) async fn dispatch(window: WebviewWindow, request: BridgeRequest) -> BridgeReply {
    if !matches!(
        request.method.as_str(),
        "bootstrap"
            | "grade_stage"
            | "add_files"
            | "add_folder"
            | "import_paths"
            | "update_item_notes"
            | "clear_files"
            | "choose_output"
    ) {
        return super::dispatch(window, request).await;
    }
    let result = super::dispatch(window.clone(), request).await;
    if window
        .state::<Grade>()
        .metadata
        .read()
        .map_or(true, |m| m.is_empty())
    {
        return result;
    }
    if let Ok(mut wire) = serde_json::to_value(&result)
        && wire["ok"] == true
        && wire["data"]["items"].is_array()
        && wire.get("stale").is_none()
        && wire.get("query_seq").is_none()
    {
        window.state::<Grade>().enrich(&mut wire["data"]);
        return BridgeReply::success(wire["data"].take());
    }
    result
}

fn source(ctx: &Context<'_>, args: &[Value], prefix: &str) -> Result<Asset, BridgeReply> {
    let index = ctx.state.assets.index.lock().map_err(lock_error)?;
    let item = args[0]
        .as_str()
        .and_then(|id| index.find(id))
        .ok_or_else(|| invalid(&format!("{prefix}原图已移除或移动，请重新导入。")))?;
    if let Some(error) = &item.error {
        return Err(invalid(&format!("{prefix}{error}")));
    }
    ctx.state
        .assets
        .current_file(&item.path)
        .map_err(|_| invalid(&format!("{prefix}原图已移除或移动，请重新导入。")))?;
    Ok(item.clone())
}

fn protected(ctx: &Context<'_>, path: &Path) -> Result<(), BridgeReply> {
    let actual = if fs::symlink_metadata(path).is_ok() && !path.is_dir() {
        ctx.state.assets.current_file(path)
    } else {
        ctx.state.assets.guard.resolve(Some(path))
    };
    if actual.ok().as_deref() != Some(path) {
        return Err(invalid("调色数据目录无效。"));
    }
    Ok(())
}

fn preview(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let task = Task::begin(ctx, "grade_preview")?;
        let result = (|| {
            let item = source(ctx, args, "调色预览失败：")?;
            let grade = ctx
                .window
                .ok_or_else(|| internal("调色不可用。"))?
                .state::<Grade>();
            grade.ensure_cli()?;
            let hq = args.get(3).is_some_and(truthy);
            let dir = ctx.state.info.data_root.join("LightCraft").join(if hq {
                "export"
            } else {
                "preview"
            });
            protected(ctx, &dir)?;
            let url = tauri::async_runtime::block_on(grade.service.preview(
                &item.path,
                &args[1],
                args.get(2).unwrap_or(&json!(768)),
                hq,
                || task.cancelled(),
            ))
            .map_err(|e| internal(&format!("调色预览失败：{e}")))?;
            task.check()?;
            url.map(|url| json!({"url":url})).ok_or_else(|| {
                BridgeReply::failure(
                    aixkom_contracts::BridgeErrorCode::Cancelled,
                    "已丢弃过期预览。",
                    None,
                )
            })
        })();
        task.finish(result)
    })())
}

fn stage(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let task = Task::begin(ctx, "grade_stage")?;
        let result = (|| {
            let grade = ctx
                .window
                .ok_or_else(|| internal("调色不可用。"))?
                .state::<Grade>();
            let _lock = grade.exports.lock().map_err(lock_error)?;
            grade.ensure_cli()?;
            task.check()?;
            let original = source(ctx, args, "生成调色母版失败：")?;
            let settings =
                normalize(&args[1]).map_err(|e| invalid(&format!("生成调色母版失败：{e}")))?;
            let key =
                master::key(&original.path, &original.id, &settings).map_err(super::io_error)?;
            let folder = ctx.state.info.data_root.join("修图副本").join(key);
            let name = folder_name(
                original
                    .path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default(),
                "商品图",
            );
            let path = folder.join(format!("{name}.png"));
            protected(ctx, &path)?;
            protected(ctx, &ctx.state.info.data_root.join("LightCraft/export"))?;
            let size = (original.width, original.height);
            if !master::valid_png(&path, size) {
                tauri::async_runtime::block_on(grade.service.export(
                    &original.path,
                    &settings,
                    &path,
                    || task.cancelled(),
                ))
                .map_err(|e| internal(&format!("生成调色母版失败：{e}")))?;
                if !master::valid_png(&path, size) {
                    return Err(internal("调色母版未保留原图尺寸。"));
                }
            }
            task.check()?;
            let baseline = grade
                .metadata
                .read()
                .map_err(lock_error)?
                .get(&original.path)
                .and_then(|m| m["original_size_bytes"].as_u64())
                .unwrap_or(fs::metadata(&original.path).map_err(super::io_error)?.len());
            let meta = json!({"editor_copy":true,"grade_copy":true,"source_id":original.id,"original_size_bytes":baseline});
            let metadata_path = folder.join("grade.json");
            protected(ctx, &metadata_path)?;
            master::save_metadata(&metadata_path, &meta).map_err(super::io_error)?;
            let mut registered = Value::Null;
            let mut list = ctx.state.assets.change(|index| {
                let origin = index
                    .find(&original.id)
                    .cloned()
                    .ok_or(io::ErrorKind::NotFound)?;
                index.import(
                    [path.clone()],
                    false,
                    |p| ctx.state.assets.current_file(p),
                    || task.cancelled(),
                )?;
                let row = index
                    .items
                    .iter_mut()
                    .find(|i| i.path == path)
                    .ok_or(io::ErrorKind::NotFound)?;
                row.origin = origin.origin;
                row.sku = if origin.sku.is_empty() {
                    origin
                        .path
                        .parent()
                        .and_then(Path::file_name)
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    origin.sku
                };
                row.category = origin.category;
                row.relative_dir = origin.relative_dir;
                registered = json!(row);
                if index.output.as_os_str().is_empty() {
                    index.output = PathBuf::from(
                        std::env::var_os("USERPROFILE").ok_or(io::ErrorKind::NotFound)?,
                    )
                    .join("Pictures/AIXKOM输出");
                }
                Ok(())
            })?;
            grade
                .metadata
                .write()
                .map_err(lock_error)?
                .insert(path, meta);
            list["item"] = registered;
            grade.enrich(&mut list);
            Ok(list)
        })();
        task.finish(result)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests::{isolated_state, synthetic_asset, write_test_png};

    fn meta() -> Value {
        json!({"editor_copy":true,"grade_copy":true,"source_id":"origin","original_size_bytes":123})
    }

    #[test]
    fn l11a_release_cli_pin_rejects_missing_or_wrong_binary_with_stable_reason() {
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("lightcraft-cli.exe");
        // SHA-256 of b"abc".
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let verified = OnceLock::new();
        let reason = |result: Result<(), BridgeReply>| {
            let reply = serde_json::to_value(result.unwrap_err()).unwrap();
            assert_eq!(reply["ok"], false, "{reply}");
            reply["diagnostic"]["reason"].clone()
        };
        assert_eq!(
            reason(verify_cli(&cli, expected, &verified)),
            LIGHTCRAFT_UNVERIFIED
        );
        fs::write(&cli, b"abd").unwrap();
        assert_eq!(
            reason(verify_cli(&cli, expected, &verified)),
            LIGHTCRAFT_UNVERIFIED
        );
        assert!(verified.get().is_none(), "a failure must not be cached");
        fs::write(&cli, b"abc").unwrap();
        assert!(verify_cli(&cli, expected, &verified).is_ok());
        assert!(verified.get().is_some());
    }

    #[test]
    fn l11a_debug_build_does_not_pin_the_cli() {
        let root = tempfile::tempdir().unwrap();
        let grade = Grade::new(&isolated_state(root.path())).unwrap();
        if cfg!(debug_assertions) {
            assert!(grade.pinned_cli.is_none());
            assert!(grade.ensure_cli().is_ok());
        }
    }

    #[test]
    fn enrichment_fills_only_missing_fields_and_leaves_unmatched_rows_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let grade = Grade::new(&isolated_state(root.path())).unwrap();
        let copy = root.path().join("copy.png");
        grade.metadata.write().unwrap().insert(copy.clone(), meta());
        let unchanged = json!({"path":root.path().join("other.png"),"name":"other"});
        let mut data = json!({"items":[
            {"path":copy,"editor_copy":false,"grade_copy":null,"source_id":"existing","original_size_bytes":1},
            {"path":copy},
            unchanged
        ],"item":{"path":copy,"source_id":"existing"}});
        let preserved = data["items"][0].clone();
        grade.enrich(&mut data);
        assert_eq!(data["items"][0], preserved);
        assert_eq!(
            data["items"][1],
            json!({
                "path":copy,"editor_copy":true,"grade_copy":true,"source_id":"origin","original_size_bytes":123,
            })
        );
        assert_eq!(data["items"][2], unchanged);
        assert_eq!(
            data["item"],
            json!({
                "path":copy,"editor_copy":true,"grade_copy":true,"source_id":"existing","original_size_bytes":123,
            })
        );
    }

    #[test]
    fn empty_or_poisoned_metadata_preserves_serialized_data() {
        let root = tempfile::tempdir().unwrap();
        let grade = Grade::new(&isolated_state(root.path())).unwrap();
        let mut data = json!({"items":[{"path":root.path().join("plain.png")}],"output":""});
        let wire = |data: &Value| serde_json::to_vec(&BridgeReply::success(data.clone())).unwrap();
        let original = wire(&data);
        grade.enrich(&mut data);
        assert_eq!(wire(&data), original);
        std::thread::scope(|scope| {
            let panic = scope.spawn(|| {
                let mut map = grade.metadata.write().unwrap();
                map.insert(root.path().join("plain.png"), meta());
                panic!("poison test metadata lock");
            });
            assert!(panic.join().is_err());
        });
        grade.enrich(&mut data);
        assert_eq!(wire(&data), original);
    }

    #[test]
    fn constructor_skips_corrupt_grade_metadata_but_keeps_valid_neighbor() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let stage = |id: &str, bytes: &[u8]| {
            let folder = state.info.data_root.join("修图副本").join(id);
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("copy.png");
            fs::write(&path, b"unused image fixture").unwrap();
            fs::write(folder.join("grade.json"), bytes).unwrap();
            state
                .assets
                .index
                .lock()
                .unwrap()
                .items
                .push(synthetic_asset(&path, id));
            path
        };
        let invalid = stage("broken", b"{bad json");
        let valid = stage("valid", meta().to_string().as_bytes());
        let grade = Grade::new(&state).unwrap();
        let map = grade.metadata.read().unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map.get(&valid), Some(&meta()));
        assert!(!map.contains_key(&invalid));
    }

    #[test]
    fn grade_copy_estimate_uses_original_byte_baseline() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated_state(root.path());
        let folder = state.info.data_root.join("修图副本").join("valid");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("copy.png");
        write_test_png(&path);
        fs::write(folder.join("grade.json"), meta().to_string()).unwrap();
        state
            .assets
            .index
            .lock()
            .unwrap()
            .items
            .push(synthetic_asset(&path, "copy"));
        let grade = Grade::new(&state).unwrap();
        assert_eq!(grade.metadata.read().unwrap().get(&path), Some(&meta()));
        let context = Context {
            state: &state,
            window: None,
        };
        let reply = serde_json::to_value(state.registry.dispatch(
            &context,
            &BridgeRequest {
                method: "compression_estimate".into(),
                args: vec![
                    json!({"output_mode":"compression","watermark_mode":"without",
                              "compression_target":"percent","target_percent":50}),
                ],
                request_id: "grade-baseline".into(),
            },
        ))
        .unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["data"]["original_kb"], 123.0 / 1024.0);
        assert_eq!(reply["data"]["results"][0]["limit_kb"], 61.0 / 1024.0);
    }
}
