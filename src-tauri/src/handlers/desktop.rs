use super::{Context, Handler, internal, invalid, io_error, lock_error, reply, tasks::Task};
use crate::{ShellState, VERSION};
use aixkom_contracts::{BridgeReply, MigrationStatus};
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use tauri::{
    DragDropEvent, Manager, WebviewWindow, Window, WindowEvent, Wry,
    plugin::{Builder, TauriPlugin},
};

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("bootstrap", bootstrap),
    ("choose_output", choose_output),
    ("open_output", open_output),
];

fn bootstrap(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        let bridge_features: Map<String, Value> = context
            .state
            .methods
            .iter()
            .map(|method| {
                (
                    method.name.clone(),
                    json!(method.status != MigrationStatus::NotMigrated),
                )
            })
            .collect();
        let module_capabilities = context
            .state
            .registry
            .modules
            .capabilities(&context.state.info.data_root);
        let index = context.state.assets.index.lock().map_err(lock_error)?;
        // 与原版 read_json(path, {}) 一致：规则文件损坏或不可读时返回空清单，不让启动失败。
        let rules = super::compression::listing(context).unwrap_or_else(|_| json!([]));
        Ok(json!({
            "items": index.items,
            "output": index.output,
            "rules": rules,
            "history": super::settings::history(&context.state.info.data_root),
            "preferences": super::settings::preferences(&context.state.info.data_root),
            "session": super::settings::session(&context.state.info.data_root),
            "version": VERSION,
            "watermarks": super::watermark::listing(context),
            "presets": super::settings::presets(&context.state.info.data_root),
            "bridge_features": bridge_features,
            "module_capabilities": module_capabilities,
        }))
    })())
}

fn choose_output(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        let window = context
            .window
            .ok_or_else(|| internal("无法取得桌面窗口。"))?;
        let task = Task::begin(context, "choose_output")?;
        let assets = &context.state.assets;
        let result = (|| {
            let chosen = tauri_plugin_aixkom_assets::pick_folder(window);
            task.check()?;
            if let Some(chosen) = chosen {
                let folder = assets.directory(&chosen).map_err(io_error)?;
                let updated = assets.change(|index| {
                    index.output = folder;
                    Ok(())
                })?;
                Ok(updated["output"].clone())
            } else {
                Ok(json!(assets.index.lock().map_err(lock_error)?.output))
            }
        })();
        task.finish(result)
    })())
}

fn open_output(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let assets = &context.state.assets;
        let output = assets.index.lock().map_err(lock_error)?.output.clone();
        let path = match args.first() {
            Some(Value::String(path)) if !path.is_empty() => Path::new(path),
            Some(value) if super::truthy(value) => return Err(invalid("输出文件夹不存在。")),
            _ => output.as_path(),
        };
        if output.as_os_str().is_empty()
            || aixkom_assets::path_key(path) != aixkom_assets::path_key(&output)
        {
            return Err(invalid("输出文件夹不存在。"));
        }
        let allowed = assets
            .directory(&output)
            .map_err(|_| invalid("输出文件夹不存在。"))?;
        if aixkom_assets::path_key(&allowed) != aixkom_assets::path_key(&output) {
            return Err(invalid("输出文件夹不存在。"));
        }
        tauri_plugin_aixkom_assets::open_folder(&allowed).map_err(io_error)?;
        Ok(Value::Null)
    })())
}

pub(super) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("aixkom-assets")
        .invoke_handler(tauri::generate_handler![
            asset_preview,
            copy_asset_path,
            reveal_asset
        ])
        .build()
}

#[tauri::command]
async fn asset_preview(window: WebviewWindow, id: String) -> Result<String, BridgeReply> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<ShellState>();
        let context = Context {
            state: &state,
            window: Some(&window),
        };
        let task = Task::begin(&context, "asset_preview")?;
        let assets = &state.assets;
        let result = (|| {
            let path = assets.selected_path(&id)?;
            let png = aixkom_assets::preview_png(&path).map_err(io_error)?;
            task.check()?;
            let index = assets.index.lock().map_err(lock_error)?;
            if index.find(&id).is_none() {
                return Err(invalid("请选择一张商品图片。"));
            }
            Ok(assets.media.publish_png(png))
        })();
        task.finish(result)
    })
    .await
    .map_err(|_| internal("无法生成图片预览。"))?
}

#[tauri::command]
fn copy_asset_path(window: WebviewWindow, id: String) -> Result<(), BridgeReply> {
    let state = window.state::<ShellState>();
    let path = state.assets.selected_path(&id)?;
    tauri_plugin_aixkom_assets::copy_path(&path).map_err(io_error)
}

#[tauri::command]
fn reveal_asset(window: WebviewWindow, id: String) -> Result<(), BridgeReply> {
    let state = window.state::<ShellState>();
    let path = state.assets.selected_path(&id)?;
    let parent = path.parent().ok_or_else(|| invalid("素材文件夹不存在。"))?;
    let parent = state.assets.directory(parent).map_err(io_error)?;
    tauri_plugin_aixkom_assets::open_folder(&parent).map_err(io_error)
}

pub(super) fn handle_drop(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    let WindowEvent::DragDrop(drag) = event else {
        return;
    };
    let active = match drag {
        DragDropEvent::Enter { .. } => true,
        DragDropEvent::Leave | DragDropEvent::Drop { .. } => false,
        _ => return,
    };
    if let Some(webview) = window.get_webview_window("main") {
        let _ = webview.eval(format!(
            "window.dispatchEvent(new CustomEvent('aixkom-drag-state', {{detail:{{active:{active}}}}}))"
        ));
        if let DragDropEvent::Drop { paths, .. } = drag {
            publish_drop(&webview, paths);
        }
    }
}

#[cfg(feature = "test-doubles")]
pub(crate) fn r05_test_drop(window: &WebviewWindow, paths: Value) -> BridgeReply {
    let Ok(paths) = serde_json::from_value::<Vec<PathBuf>>(paths) else {
        return invalid("Expected drag paths.");
    };
    if window.label() != "main" {
        return invalid("Expected the main window.");
    }
    publish_drop(window, &paths);
    BridgeReply::success(Value::Null)
}

fn publish_drop(webview: &WebviewWindow, paths: &[PathBuf]) {
    let mut seen = HashSet::new();
    let paths: Vec<_> = paths
        .iter()
        .filter(|path| path.is_absolute() && seen.insert(aixkom_assets::path_key(path)))
        .filter_map(|path| path.to_str())
        .collect();
    if paths.is_empty() {
        return;
    }
    let drop_id = webview.state::<crate::liveclip_drop::Drops>().issue(&paths);
    if let Ok(detail) = serde_json::to_string(&json!({"paths": paths,"drop_id":drop_id})) {
        webview.state::<ShellState>().assets.grant_drop(&paths);
        let _ = webview.eval(format!(
            "window.dispatchEvent(new CustomEvent('aixkom-files-dropped', {{detail:{detail}}}))"
        ));
    }
}
