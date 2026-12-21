//! Hermetic fixture runner for migration/r04/compare.py.

use aixkom_watermark::{Asset, Entry};
use aixkom_watermark::{
    BatchMark, BatchSource, Error, Exported, Layout, Selection, Settings, apply_watermark,
    export_batch, export_one, open_source, prepare_text_at_size, prepare_watermark, preview_png,
    resolve_selection,
};
use image::RgbaImage;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    error::Error as StdError,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Deserialize)]
struct Mark {
    id: String,
    name: String,
    settings: Settings,
}

#[derive(Deserialize)]
struct Item {
    source: String,
    #[serde(default)]
    relative: String,
    folder: Option<String>,
    #[serde(default)]
    category: String,
}

impl Item {
    fn entry(&self, fixtures: &Path) -> Entry {
        Entry {
            path: fixtures.join(&self.source),
            relative_dir: self.relative.clone().into(),
        }
    }
}

#[derive(Deserialize)]
struct Case {
    id: String,
    #[serde(flatten)]
    item: Item,
    #[serde(default)]
    settings: Settings,
    repeat: Option<u32>,
    preview_max: Option<u32>,
    marks: Option<Vec<Mark>>,
    font_size: Option<u8>,
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn absolute_settings(mut settings: Settings, root: &Path) -> Settings {
    settings.image_path = root.join(&settings.image_path);
    settings
}

fn error_code(error: &Error) -> &'static str {
    match error {
        Error::Invalid("仅支持 JPG、PNG 和 WebP 静态图片。") => "unsupported",
        Error::Invalid("暂不支持动态图片，请使用静态图片。") => "animated",
        Error::Invalid("水印完全透明，请检查素材或关闭‘去除白底’。") => {
            "transparent"
        }
        Error::Invalid("水印图片不存在，请重新选择水印素材。") => "missing_mark",
        Error::Invalid("输入目录结构无效。") => "relative_dir",
        Error::Image(_) => "decode",
        Error::Io { .. } => "io",
        _ => "other",
    }
}

fn rect(layout: Layout) -> Value {
    let r = layout.mark;
    json!([r.x, r.y, r.width, r.height])
}

fn exported(id: String, save: aixkom_watermark::Result<Exported>, output: &Path) -> Value {
    match save {
        Ok(result) => json!({
            "id": id, "path": path_string(result.path.strip_prefix(output).expect("output contained in root")),
            "size": [result.width, result.height], "layout": rect(result.layout)
        }),
        Err(Error::Invalid(message @ "EXIF data is too long")) => {
            json!({"id": id, "error": "ValueError", "message": message})
        }
        Err(error) => json!({"id": id, "error": error_code(&error)}),
    }
}

fn cases(fixtures: &Path, output: &Path) -> Result<(), Box<dyn StdError>> {
    let cases: Vec<Case> = serde_json::from_slice(&fs::read(fixtures.join("cases.json"))?)?;
    let font = fs::read(fixtures.join("DejaVuSans.ttf"))?;
    let mut rows = Vec::new();
    for case in cases {
        let entry = case.item.entry(fixtures);
        let target = output.join(&case.id);
        if let Some(side) = case.preview_max {
            let source = open_source(&entry.path, Some(side))?;
            let image = &source.pixels;
            let path = target.join("缩略图.png");
            fs::create_dir_all(&target)?;
            fs::write(
                &path,
                preview_png(image, source.metadata.icc_profile.as_deref())?,
            )?;
            rows.push(json!({"id": case.id, "path": path_string(path.strip_prefix(output)?), "size": [image.width(), image.height()]}));
        } else if let Some(marks) = case.marks {
            let mut assets = Vec::new();
            let mut configs = Vec::new();
            for mark in marks {
                assets.push(Asset {
                    id: mark.id.clone(),
                    name: mark.name,
                    path: fixtures.join(&mark.settings.image_path),
                });
                configs.push((mark.id, mark.settings));
            }
            let settings: Vec<BatchMark> =
                resolve_selection(Selection::Independent(&configs), &assets)?;
            let items = [BatchSource {
                entry,
                import_folder_group: case.item.folder,
                category: case.item.category,
            }];
            for result in export_batch(&items, &settings, &target, Some(&font), None, || false)? {
                rows.push(exported(
                    format!("{}:{}", case.id, result.pair.watermark_id),
                    result.result,
                    output,
                ));
            }
        } else {
            let settings = absolute_settings(case.settings, fixtures);
            let prepared = match case.font_size {
                Some(size) => prepare_text_at_size(&settings, &font, size),
                None => prepare_watermark(&settings, Some(&font)),
            };
            let base = match prepared {
                Ok(base) => base,
                Err(error) => {
                    rows.push(json!({"id": case.id, "error": error_code(&error)}));
                    continue;
                }
            };
            let is_text = settings.kind == "文字水印";
            if is_text || settings.output_format == "统一为 JPG" {
                let source = open_source(&entry.path, None)?;
                let mut evidence = if is_text {
                    RgbaImage::new(source.pixels.width(), source.pixels.height())
                } else {
                    source.pixels
                };
                apply_watermark(&mut evidence, &base, &settings)?;
                fs::create_dir_all(&target)?;
                fs::write(
                    target.join("comparison-rgba.png"),
                    preview_png(&evidence, None)?,
                )?;
            }
            if case.repeat.is_some() {
                fs::create_dir_all(target.join(&entry.relative_dir))?;
                let name = format!(
                    "{}_水印.png",
                    entry.path.file_stem().unwrap().to_string_lossy()
                );
                fs::write(
                    target.join(&entry.relative_dir).join(name),
                    b"KEEP EXISTING",
                )?;
            }
            for n in 0..case.repeat.unwrap_or(1) {
                let id = if case.repeat.is_some() {
                    format!("{}:{}", case.id, n + 1)
                } else {
                    case.id.clone()
                };
                rows.push(exported(
                    id,
                    export_one(&entry, &target, &base, &settings),
                    output,
                ));
            }
            if case.repeat.is_some() {
                let name = format!(
                    "{}_水印.png",
                    entry.path.file_stem().unwrap().to_string_lossy()
                );
                let sentinel = fs::read(target.join(&entry.relative_dir).join(name))?;
                rows.push(json!({"id": format!("{}:existing", case.id), "preserved": sentinel == b"KEEP EXISTING"}));
            }
        }
    }
    println!("{}", serde_json::to_string(&rows)?);
    Ok(())
}

#[cfg(windows)]
fn peak_bytes() -> Option<usize> {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counts = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: The pseudo-handle refers to this process and counts is writable
    // with the stated byte size.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counts, counts.cb) };
    (ok != 0).then_some(counts.PeakWorkingSetSize)
}

#[cfg(not(windows))]
fn peak_bytes() -> Option<usize> {
    None
}

fn bench(fixtures: &Path, output: &Path) -> Result<(), Box<dyn StdError>> {
    let start = Instant::now();
    let settings = Settings {
        image_path: fixtures.join("logo.png"),
        width_percent: 26.7,
        opacity: 73,
        ..Settings::default()
    };
    let base: RgbaImage = prepare_watermark(&settings, None)?;
    for n in 0..100 {
        let entry = Entry {
            path: fixtures.join("benchmark").join(format!("样本{n:03}.png")),
            relative_dir: PathBuf::new(),
        };
        export_one(&entry, output, &base, &settings)?;
    }
    println!(
        "{}",
        json!({"count": 100, "seconds": start.elapsed().as_secs_f64(), "peak_bytes": peak_bytes()})
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn StdError>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: r04_compare <cases|bench> <fixture path> <output path>".into());
    }
    let fixtures = Path::new(&args[1]);
    let output = Path::new(&args[2]);
    match args[0].to_str() {
        Some("cases") => cases(fixtures, output),
        Some("bench") => bench(fixtures, output),
        _ => Err("unknown mode".into()),
    }
}
