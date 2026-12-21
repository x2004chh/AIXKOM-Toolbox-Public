use super::{
    Context, Handler, export, internal, invalid, io_error, lock_error, reply, tasks::Task,
};
use aixkom_contracts::BridgeReply;
use aixkom_watermark::{
    Asset, BatchMark, Selection, Settings, apply_watermark, available_asset_name, open_source,
    prepare_image, prepare_watermark, preview_png, render_layer, resolve_selection, thumbnail,
    validate_name,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::RgbaImage;
#[cfg(feature = "test-doubles")]
use rfd as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("add_watermark", add),
    ("rename_watermark", rename),
    ("choose_watermark", choose),
    ("watermark_preview_source", preview_source),
];

const BUILTIN: &str = "__builtin__";
const STAMP: &[u8] = include_bytes!("../../../source/assets/默认水印.png");
pub(crate) static EDIT_LIBRARY: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub(crate) struct ChosenMarks(Mutex<HashSet<PathBuf>>);

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) sha256: String,
}

impl Record {
    fn path(&self, root: &Path) -> PathBuf {
        if self.id == "builtin" {
            BUILTIN.into()
        } else {
            root.join("watermarks")
                .join(Path::new(&self.file).file_name().unwrap_or_default())
        }
    }
}

pub(crate) fn records(root: &Path) -> Vec<Record> {
    let mut list: Vec<Record> =
        export::read_json(&root.join("watermarks.json")).unwrap_or_default();
    if !list.iter().any(|row| row.id == "builtin") {
        list.insert(
            0,
            Record {
                id: "builtin".into(),
                name: "AIXKOM".into(),
                file: BUILTIN.into(),
                sha256: String::new(),
            },
        );
    }
    list
}

pub(super) fn listing(context: &Context<'_>) -> Value {
    let root = &context.state.info.data_root;
    if export::checked_dir(context, root).is_err() {
        return json!([]);
    }
    json!(
        records(root)
            .iter()
            .map(|record| {
                let path = record.path(root);
                let mut row = json!({"id":record.id,"name":record.name,"image_path":path});
                let settings = Settings {
                    image_path: path,
                    ..Settings::default()
                };
                let result =
                    prepare(context, &settings).and_then(|pixels| data_url(pixels, Some(256)));
                match result {
                    Ok(url) => row["thumbnail"] = json!(url),
                    Err(error) => row["error"] = json!(export::message(&error)),
                }
                row
            })
            .collect::<Vec<_>>()
    )
}

fn pick(window: &WebviewWindow, multi: bool) -> Vec<PathBuf> {
    #[cfg(feature = "test-doubles")]
    {
        let _ = multi;
        tauri_plugin_aixkom_assets::pick_images(window).unwrap_or_default()
    }
    #[cfg(not(feature = "test-doubles"))]
    {
        let dialog = rfd::FileDialog::new()
            .set_parent(window)
            .add_filter("水印图片", &["png", "webp", "jpg", "jpeg", "bmp"]);
        if multi {
            dialog.pick_files().unwrap_or_default()
        } else {
            dialog.pick_file().into_iter().collect()
        }
    }
}

fn choose(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        let window = context
            .window
            .ok_or_else(|| internal("无法取得桌面窗口。"))?;
        let task = Task::begin(context, "choose_watermark")?;
        let result = (|| {
            let file = pick(window, false).into_iter().next();
            task.check()?;
            let Some(file) = file else {
                return Ok(Value::Null);
            };
            let path = context.state.assets.authorize(&file).map_err(io_error)?;
            window
                .state::<ChosenMarks>()
                .0
                .lock()
                .map_err(lock_error)?
                .insert(path.clone());
            Ok(json!(path))
        })();
        task.finish(result)
    })())
}

fn add(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let window = context
            .window
            .ok_or_else(|| internal("无法取得桌面窗口。"))?;
        let task = Task::begin(context, "add_watermark")?;
        let result = (|| {
            let paths = pick(window, true);
            task.check()?;
            if paths.is_empty() {
                return Ok(json!({"cancelled":true,"watermarks":listing(context)}));
            }
            let mut prepared = Vec::with_capacity(paths.len());
            for file in paths {
                let path = context.state.assets.authorize(&file).map_err(io_error)?;
                prepare_file(&path)?;
                let data = fs::read(&path).map_err(io_error)?;
                prepared.push((path, format!("{:x}", Sha256::digest(&data)), data));
                task.check()?;
            }
            let _lock = EDIT_LIBRARY.lock().map_err(lock_error)?;
            let root = &context.state.info.data_root;
            export::checked_dir(context, root)?;
            let mut records = records(root);
            let directory = root.join("watermarks");
            export::checked_dir(context, &directory)?;
            fs::create_dir_all(&directory).map_err(io_error)?;
            let mut inserted = Vec::new();
            let result = (|| {
                let mut selected = String::new();
                let single = prepared.len() == 1;
                for (path, digest, data) in prepared {
                    if let Some(existing) = records.iter().find(|item| item.sha256 == digest) {
                        selected.clone_from(&existing.id);
                        continue;
                    }
                    let title = args.first().and_then(Value::as_str).unwrap_or_default();
                    let title = if single && !title.is_empty() {
                        title
                    } else {
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default()
                    };
                    let name = available_asset_name(title, records.iter().map(|item| &item.name))
                        .map_err(mark_error)?;
                    selected = Uuid::new_v4().simple().to_string();
                    let ext = path
                        .extension()
                        .and_then(|value| value.to_str())
                        .unwrap_or_default()
                        .to_lowercase();
                    let file = format!("{selected}.{ext}");
                    let target = directory.join(&file);
                    export::atomic_bytes(&target, &data, false).map_err(io_error)?;
                    inserted.push(target);
                    records.push(Record {
                        id: selected.clone(),
                        name,
                        file,
                        sha256: digest,
                    });
                }
                task.check()?;
                export::atomic_json(&root.join("watermarks.json"), &records).map_err(io_error)?;
                Ok(json!({"watermarks":listing(context),"selected_id":selected}))
            })();
            if result.is_err() {
                for path in inserted {
                    let _ = fs::remove_file(path);
                }
            }
            result
        })();
        task.finish(result)
    })())
}

fn rename(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let id = args[0].as_str().unwrap_or_default();
        let name = validate_name(args[1].as_str().unwrap_or_default()).map_err(mark_error)?;
        let _lock = EDIT_LIBRARY.lock().map_err(lock_error)?;
        let root = &context.state.info.data_root;
        export::checked_dir(context, root)?;
        let mut records = records(root);
        let index = records
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| invalid("水印素材不存在。"))?;
        if available_asset_name(
            name,
            records
                .iter()
                .filter(|row| row.id != id)
                .map(|row| &row.name),
        )
        .map_err(mark_error)?
            != name
        {
            return Err(invalid("已有同名水印，请换一个名称。"));
        }
        records[index].name = name.to_owned();
        export::atomic_json(&root.join("watermarks.json"), &records).map_err(io_error)?;
        Ok(json!({"watermarks":listing(context)}))
    })())
}

pub(super) fn mark_error(error: aixkom_watermark::Error) -> BridgeReply {
    invalid(&error.to_string())
}

pub(crate) fn prepare_file(path: &Path) -> Result<RgbaImage, BridgeReply> {
    prepare_watermark(
        &Settings {
            image_path: path.into(),
            ..Settings::default()
        },
        None,
    )
    .map_err(mark_error)
}

/// The Windows Fonts known folder. `None` when the system API fails: callers then take their
/// existing no-font path. There is no environment-variable or hard-coded fallback.
pub(crate) fn system_fonts_dir() -> Option<PathBuf> {
    crate::data_root::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Fonts)
}

fn prepare(context: &Context<'_>, settings: &Settings) -> Result<RgbaImage, BridgeReply> {
    if settings.kind == "文字水印" {
        if let Some(dir) = system_fonts_dir() {
            for name in [
                "msyh.ttc",
                "msyh.ttf",
                "simhei.ttf",
                "simsun.ttc",
                "arial.ttf",
            ] {
                if let Ok(font) = fs::read(dir.join(name)) {
                    match prepare_watermark(settings, Some(&font)) {
                        Err(aixkom_watermark::Error::Font) => continue,
                        result => return result.map_err(mark_error),
                    }
                }
            }
        }
        return prepare_watermark(settings, None).map_err(mark_error);
    }
    if settings.image_path == Path::new(BUILTIN) {
        let pixels = image::load_from_memory(STAMP)
            .map_err(|error| internal(&error.to_string()))?
            .into_rgba8();
        return prepare_image(pixels, settings).map_err(mark_error);
    }
    let path = &settings.image_path;
    let root = &context.state.info.data_root;
    let permitted = path.starts_with(root.join("watermarks"))
        || context
            .window
            .and_then(|window| window.try_state::<ChosenMarks>())
            .is_some_and(|chosen| chosen.0.lock().is_ok_and(|paths| paths.contains(path)));
    if !permitted {
        return Err(invalid("请通过文件对话框选择水印素材。"));
    }
    if context.state.assets.current_file(path).is_err() {
        return Err(invalid("水印图片不存在，请重新选择水印素材。"));
    }
    prepare_watermark(settings, None).map_err(mark_error)
}

pub(super) fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .or_else(|| value.as_bool().map(|v| f64::from(u8::from(v))))
}

fn settings(values: &Value) -> Result<Settings, BridgeReply> {
    let mut values = values.clone();
    for key in ["opacity", "margin", "angle", "jpeg_quality"] {
        if let Some(value) = values.get(key) {
            let n = numeric(value)
                .filter(|n| n.is_finite())
                .ok_or_else(|| invalid(&format!("{key} 超出允许范围。")))?;
            values[key] = json!(n as i32);
        }
    }
    for key in ["width_percent", "height_percent", "x_percent", "y_percent"] {
        if let Some(value) = values
            .get(key)
            .filter(|v| key != "height_percent" || !v.is_null())
        {
            let n = numeric(value).filter(|n| n.is_finite()).ok_or_else(|| {
                invalid(
                    if key.ends_with("percent") && matches!(key, "x_percent" | "y_percent") {
                        "水印坐标必须在 0–100% 之间。"
                    } else {
                        "水印宽高占比必须在 0.1–100% 之间。"
                    },
                )
            })?;
            values[key] = json!(n);
        }
    }
    let settings: Settings =
        serde_json::from_value(values).map_err(|_| invalid("水印参数无效。"))?;
    settings.validate().map_err(mark_error)?;
    Ok(settings)
}

fn catalog(context: &Context<'_>) -> Result<Vec<Asset>, BridgeReply> {
    let root = &context.state.info.data_root;
    export::checked_dir(context, root)?;
    Ok(records(root)
        .into_iter()
        .map(|row| Asset {
            path: row.path(root),
            id: row.id,
            name: row.name,
        })
        .collect())
}

pub(super) fn resolve_asset(values: &Value, assets: &[Asset]) -> Result<Value, BridgeReply> {
    let mut values = values.clone();
    if !values.is_object() {
        return Err(invalid("水印参数无效。"));
    }
    let explicit_name = values["watermark_name"].as_str().filter(|s| !s.is_empty());
    if values["kind"] == "文字水印" {
        values["watermark_name"] = json!(
            explicit_name
                .map(str::trim)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let text = values["text"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("AIXKOM");
                    format!("文字水印_{}", text.chars().take(40).collect::<String>())
                        .trim()
                        .to_owned()
                })
        );
    } else if let Some(id) = values["watermark_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            (values["image_path"].as_str().unwrap_or(BUILTIN) == BUILTIN).then_some("builtin")
        })
    {
        let found = assets
            .iter()
            .find(|asset| asset.id == id)
            .ok_or_else(|| invalid("选中的水印素材不存在，请重新选择。"))?;
        values["image_path"] = json!(found.path);
        values["watermark_name"] = json!(found.name);
    } else if explicit_name.is_none() {
        values["watermark_name"] = json!(
            Path::new(values["image_path"].as_str().unwrap_or_default())
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
        );
    }
    Ok(values)
}

pub(super) fn resolved(context: &Context<'_>, values: &Value) -> Result<Value, BridgeReply> {
    resolve_asset(values, &catalog(context)?)
}

#[derive(Clone)]
pub(super) struct Prepared {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) settings: Settings,
    pub(super) image: Arc<RgbaImage>,
}

fn freeze(context: &Context<'_>, mark: BatchMark) -> Result<Prepared, BridgeReply> {
    let pixels = prepare(context, &mark.settings)?;
    Ok(Prepared {
        id: mark.id,
        name: mark.name,
        settings: mark.settings,
        image: Arc::new(pixels),
    })
}

fn single(context: &Context<'_>, values: &Value) -> Result<Prepared, BridgeReply> {
    let settings = settings(values)?;
    let id = if settings.kind == "文字水印" {
        "text".into()
    } else if let Some(id) = values["watermark_id"].as_str().filter(|id| !id.is_empty()) {
        id.to_owned()
    } else if settings.image_path == Path::new(BUILTIN) {
        "builtin".into()
    } else {
        let digest = format!(
            "{:x}",
            Sha256::digest(aixkom_assets::path_key(&settings.image_path).as_bytes())
        );
        format!("external:{}", &digest[..16])
    };
    freeze(
        context,
        BatchMark {
            id,
            name: values["watermark_name"].as_str().unwrap_or_default().into(),
            settings,
        },
    )
}

pub(super) fn compressor_mark(
    context: &Context<'_>,
    values: &Value,
) -> Result<Prepared, BridgeReply> {
    single(context, values)
}

pub(super) fn batch(context: &Context<'_>, values: &Value) -> Result<Vec<Prepared>, BridgeReply> {
    let assets = catalog(context)?;
    let marks = if let Some(configs) = values.get("watermark_configs") {
        let configs = configs
            .as_array()
            .ok_or_else(|| invalid("多水印参数必须是列表。"))?;
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for config in configs {
            let id = config["watermark_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("每套水印参数都必须选择素材库中的水印。"))?;
            if !seen.insert(id) {
                return Err(invalid("同一个水印只能选择一次，请合并该水印的参数。"));
            }
        }
        for config in configs {
            entries.push((
                config["watermark_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                settings(config)?,
            ));
        }
        resolve_selection(Selection::Independent(&entries), &assets)
    } else if let Some(ids) = values.get("watermark_ids") {
        let ids: Vec<String> = serde_json::from_value(ids.clone())
            .ok()
            .filter(|ids: &Vec<String>| !ids.iter().any(String::is_empty))
            .ok_or_else(|| invalid("水印选择必须是素材 ID 列表。"))?;
        if ids.is_empty() {
            return Err(invalid("请至少选择一个水印。"));
        }
        let settings = settings(values)?;
        resolve_selection(
            Selection::Shared {
                ids: &ids,
                settings: &settings,
            },
            &assets,
        )
    } else {
        return Ok(vec![single(context, &resolve_asset(values, &assets)?)?]);
    }
    .map_err(mark_error)?;
    marks
        .into_iter()
        .map(|mark| freeze(context, mark))
        .collect()
}

pub(super) fn data_url(pixels: RgbaImage, max: Option<u32>) -> Result<String, BridgeReply> {
    let pixels = match max {
        Some(max) => thumbnail(pixels, max),
        None => pixels,
    };
    Ok(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(preview_png(&pixels, None).map_err(mark_error)?)
    ))
}

fn preview_source(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let mark = single(context, &resolved(context, &args[0])?)?;
        let aspect = f64::from(mark.image.width()) / f64::from(mark.image.height());
        Ok(
            json!({"source_url":data_url((*mark.image).clone(), Some(1024))?, "source_aspect":aspect}),
        )
    })())
}

pub(super) fn preview(
    context: &Context<'_>,
    path: &Path,
    width: u32,
    height: u32,
    config: &Value,
) -> Result<Value, BridgeReply> {
    let mark = single(context, &resolved(context, config)?)?;
    let source = open_source(path, Some(1600)).map_err(mark_error)?.pixels;
    let (w, h) = source.dimensions();
    let (w, h) = (f64::from(w), f64::from(h));
    let aspect = f64::from(mark.image.width()) / f64::from(mark.image.height());
    let mut image = source.clone();
    let layout = apply_watermark(&mut image, &mark.image, &mark.settings).map_err(mark_error)?;
    let mut result = json!({"url":data_url(image, Some(1400))?,"width":width,"height":height,"source_aspect":aspect});
    if !mark.settings.tiled {
        let layer =
            render_layer(source.dimensions(), &mark.image, &mark.settings).map_err(mark_error)?;
        let x = layout.mark.x as f64;
        let y = layout.mark.y as f64;
        let width = f64::from(layout.mark.width);
        let height = f64::from(layout.mark.height);
        result["mark"] = json!({
            "left":x/w,"top":y/h,"width":width/w,"height":height/h,
            "center_x":(x+width/2.)/w,"center_y":(y+height/2.)/h,
            "raw_width":f64::from(layout.unrotated_width)/w,"raw_height":f64::from(layout.unrotated_height)/h,
            "source_aspect":aspect,"source_url":data_url((*mark.image).clone(), None)?,
            "url":data_url(layer.pixels, Some(1400))?,
        });
        result["base_url"] = json!(data_url(source, Some(1400))?);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_corrupt_library_restore_builtin() {
        let dir = tempfile::tempdir().unwrap();
        for input in ["", "{ invalid", "{}", "[{}]"] {
            fs::write(dir.path().join("watermarks.json"), input).unwrap();
            let rows = records(dir.path());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, "builtin");
            assert_eq!(rows[0].path(dir.path()), Path::new(BUILTIN));
        }
    }

    /// L11c-1: the fonts folder comes from SHGetKnownFolderPath(FOLDERID_Fonts), so WINDIR
    /// cannot redirect it. The variable is changed or removed only in child processes that
    /// re-run this test, so the parent and parallel tests keep their environment.
    #[test]
    fn system_fonts_dir_ignores_windir() {
        const CHILD: &str = "AIXKOM_L11C1_FONTS_CHILD";
        const NAME: &str = "handlers::watermark::tests::system_fonts_dir_ignores_windir";
        let found = system_fonts_dir().expect("Fonts known folder");
        if std::env::var_os(CHILD).is_some() {
            println!("L11C1_FONTS_DIR={}", found.display());
            return;
        }
        assert!(found.is_dir(), "{}", found.display());
        assert!(found.ends_with("Fonts"), "{}", found.display());
        let decoy = std::env::temp_dir().join("l11c1-decoy-windir");
        let cases = [
            Some(decoy.into_os_string()),
            Some(r"Z:\no-such-windows".into()),
            None,
        ];
        for windir in cases {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([NAME, "--exact", "--nocapture", "--test-threads", "1"])
                .env(CHILD, "1");
            match &windir {
                Some(value) => child.env("WINDIR", value),
                None => child.env_remove("WINDIR"),
            };
            let output = child.output().expect("child test runs");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "WINDIR={windir:?}: {stdout}");
            let reported = stdout
                .lines()
                .find_map(|line| Some(line.split_once("L11C1_FONTS_DIR=")?.1.trim_end()))
                .unwrap_or_else(|| panic!("child did not report a folder: {stdout}"));
            assert_eq!(Path::new(reported), found, "WINDIR={windir:?}");
        }
    }

    #[test]
    fn validates_legacy_setting_messages_and_coercion() {
        for (config, expected) in [
            (json!({"opacity":"101"}), "opacity 超出允许范围。"),
            (
                json!({"width_percent":"nan"}),
                "水印宽高占比必须在 0.1–100% 之间。",
            ),
            (json!({"x_percent":-1}), "水印坐标必须在 0–100% 之间。"),
            (json!({"position":"invalid"}), "水印位置无效。"),
        ] {
            assert_eq!(export::message(&settings(&config).unwrap_err()), expected);
        }
        let normalized =
            settings(&json!({"opacity":"80","width_percent":"30.5","height_percent":null}))
                .unwrap();
        assert_eq!(normalized.opacity, 80);
        assert_eq!(normalized.width_percent, 30.5);
    }
}
