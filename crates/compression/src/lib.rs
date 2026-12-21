#![forbid(unsafe_code)]
pub mod catalog;
mod output;
mod render;

use aixkom_compression_core::{Catalog, Rule, compliant, target_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub const DEFAULT_RULES: &str = include_str!("../../../engine/rules/platform_rules.json");

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Item {
    pub path: PathBuf,
    original_size_bytes: Option<u64>,
    sku: String,
    output_group: String,
    relative_dir: String,
    fit_mode: String,
}
#[derive(Deserialize)]
#[serde(default)]
pub struct Setting {
    output_mode: String,
    output_layout: String,
    watermark_mode: String,
    compression_target: String,
    target_percent: f64,
    target_kb: u32,
    width: u32,
    height: u32,
    fit_mode: String,
    padding: String,
    unify_ratio: f64,
    anchor: String,
}
impl Default for Setting {
    fn default() -> Self {
        Self {
            output_mode: "platform".into(),
            output_layout: String::new(),
            watermark_mode: String::new(),
            compression_target: "rules".into(),
            target_percent: 100.,
            target_kb: 0,
            width: 0,
            height: 0,
            fit_mode: "auto".into(),
            padding: "auto".into(),
            unify_ratio: 0.,
            anchor: "center".into(),
        }
    }
}
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Request {
    operation: String,
    rules_path: PathBuf,
    output_dir: PathBuf,
    preview_path: PathBuf,
    cancel_file: PathBuf,
    items: Vec<Item>,
    rule_keys: Vec<String>,
    only_tasks: Option<Vec<Selection>>,
    settings: Setting,
    watermark: Value,
}
#[derive(Deserialize)]
struct Selection {
    source: PathBuf,
    rule_key: String,
    compression_only: bool,
    watermark_variant: Option<String>,
}

struct WorkRule {
    rule: Rule,
    raw: Value,
    platform: String,
    key: String,
}
impl WorkRule {
    fn text<'a>(&'a self, k: &str, default: &'a str) -> &'a str {
        self.raw[k].as_str().unwrap_or(default)
    }
    fn flag(&self, k: &str, default: bool) -> bool {
        self.raw[k].as_bool().unwrap_or(default)
    }
    fn ext(&self) -> &str {
        if self.text("output_format", "jpg") == "png" {
            "png"
        } else {
            "jpg"
        }
    }
}

fn rules(job: &Request) -> Result<Vec<WorkRule>, Error> {
    let text = if job.rules_path.as_os_str().is_empty() {
        DEFAULT_RULES.to_owned()
    } else {
        fs::read_to_string(&job.rules_path)?
    };
    let text = text.trim_start_matches('\u{feff}');
    // Product decision 2026-12-11: retain subject flags for round-trip compatibility; rendering ignores them.
    let catalog: Catalog = serde_json::from_str(text)?;
    let raw: Value = serde_json::from_str(text)?;
    let mut selected = Vec::new();
    let mut matched = std::collections::HashSet::new();
    for (i, p) in catalog.platforms.into_iter().enumerate() {
        let mut entries = Vec::new();
        for (j, rule) in p.rules.into_iter().enumerate() {
            let keys: Vec<_> = job
                .rule_keys
                .iter()
                .filter(|k| rule.matches(&p.code, k))
                .collect();
            if keys.is_empty() {
                continue;
            }
            matched.extend(keys);
            let raw = raw["platforms"][i]["rules"][j].clone();
            if raw["enabled"] == false {
                return Err("有选中的规格已停用，请重新选择。".into());
            }
            entries.push(WorkRule {
                key: rule.stable_key(&p.code),
                rule,
                raw,
                platform: p.name.clone(),
            })
        }
        entries.sort_by(|a, b| {
            (
                a.raw["sort_order"].as_i64().unwrap_or(0),
                &a.rule.folder_name,
                &a.rule.image_type,
            )
                .cmp(&(
                    b.raw["sort_order"].as_i64().unwrap_or(0),
                    &b.rule.folder_name,
                    &b.rule.image_type,
                ))
        });
        selected.extend(entries);
    }
    if job.rule_keys.iter().any(|k| !matched.contains(k)) {
        return Err("有选中的规格不存在，请重新选择。".into());
    }
    if selected.is_empty() {
        if job.settings.output_mode != "compression" {
            return Err("请至少选择一项平台规格。".into());
        }
        let raw = json!({"width":1,"height":1,"image_type":"压缩","folder_name":"压缩","max_file_kb":if job.settings.target_kb>0{job.settings.target_kb}else{3072},"naming_template":"{sku}_{index:02d}.{ext}"});
        selected.push(WorkRule {
            rule: serde_json::from_value(raw.clone())?,
            key: "custom|压缩|压缩".into(),
            raw,
            platform: "压缩图片".into(),
        })
    }
    Ok(selected)
}
pub fn failure(message: &str, emit: &mut dyn FnMut(Value)) -> i32 {
    emit(json!({"type":"error","error":message}));
    emit(json!({"type":"done","total":0,"success":0,"failed":1,"cancelled":false}));
    1
}

impl Request {
    fn validate(&mut self) -> Result<(), Error> {
        if self.operation.is_empty() {
            self.operation = "export".into();
        }
        if !matches!(self.operation.as_str(), "preview" | "estimate" | "export") {
            return Err("任务类型无效。".into());
        }
        if self.items.is_empty() {
            return Err("请添加商品图片。".into());
        }
        if self.items.len() > 10000 {
            return Err("单次最多处理 10000 张图片。".into());
        }
        if self.operation == "preview"
            && (self.items.len() != 1 || self.preview_path.as_os_str().is_empty())
        {
            return Err("预览需要一张图片及预览路径。".into());
        }
        if self.operation == "export" && self.output_dir.as_os_str().is_empty() {
            return Err("输出目录不能为空。".into());
        }
        let s = &self.settings;
        if !matches!(s.output_mode.as_str(), "platform" | "compression" | "both") {
            return Err("导出方式无效。".into());
        }
        if !matches!(s.compression_target.as_str(), "rules" | "kb" | "percent") {
            return Err("压缩目标无效。".into());
        }
        if !(1.0..=100.).contains(&s.target_percent) {
            return Err("体积百分比范围为 1–100。".into());
        }
        if s.width > 30000 || s.height > 30000 || !(0.0..=20.).contains(&s.unify_ratio) {
            return Err("尺寸或体积参数超出范围。".into());
        }
        if !matches!(s.output_layout.as_str(), "" | "commerce_v12") {
            return Err("输出目录结构无效。".into());
        }
        if !matches!(s.watermark_mode.as_str(), "" | "without")
            || (s.watermark_mode.is_empty() && self.watermark["enabled"] == true)
        {
            return Err("有水印版本尚待接入。".into());
        }
        if self.only_tasks.as_ref().is_some_and(|tasks| {
            tasks
                .iter()
                .any(|t| t.source.as_os_str().is_empty() || t.rule_key.trim().is_empty())
        }) {
            return Err("重试任务标识无效。".into());
        }
        if self.only_tasks.as_ref().is_some_and(|tasks| {
            tasks.iter().any(|t| {
                !matches!(
                    t.watermark_variant.as_deref(),
                    None | Some("" | "with" | "without")
                )
            })
        }) {
            return Err("重试水印版本无效。".into());
        }
        for item in &mut self.items {
            if item.path.as_os_str().is_empty() {
                return Err("输入图片路径不能为空。".into());
            }
            if Path::new(&item.relative_dir).is_absolute()
                || item.relative_dir.split(['/', '\\']).any(|p| p == "..")
            {
                return Err("相对目录无效。".into());
            }
            item.path = std::path::absolute(&item.path)?;
        }
        Ok(())
    }
}

type CanvasTransform<'a> = dyn Fn(&mut image::RgbaImage) -> Result<(), Error> + 'a;

pub fn execute(job: Request, cancel: &dyn Fn() -> bool, emit: &mut dyn FnMut(Value)) -> i32 {
    execute_inner(job, None, cancel, emit)
}

/// Apply a caller's prepared watermark to each completed canvas before encoding.
pub fn execute_with_watermark(
    job: Request,
    transform: &CanvasTransform<'_>,
    cancel: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(Value),
) -> i32 {
    execute_inner(job, Some(transform), cancel, emit)
}

fn execute_inner(
    mut job: Request,
    transform: Option<&CanvasTransform<'_>>,
    cancel: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(Value),
) -> i32 {
    let mut variants: &[_] = &["without"];
    if transform.is_some() {
        variants = match job.settings.watermark_mode.as_str() {
            "with" => &["with"],
            "both" if job.operation != "preview" => &["with", "without"],
            "both" => &["with"],
            "without" => &["without"],
            _ => return failure("请选择有水印、无水印或两种版本。", emit),
        };
        job.settings.watermark_mode = "without".into();
    }
    if let Err(e) = job.validate() {
        return failure(&e.to_string(), emit);
    }
    let mut rules = match rules(&job) {
        Ok(r) => r,
        Err(e) => return failure(&e.to_string(), emit),
    };
    if job.operation == "estimate" {
        let index = job
            .items
            .iter()
            .enumerate()
            .max_by_key(|(i, item)| {
                (
                    fs::metadata(&item.path).ok().map(|m| m.len()),
                    std::cmp::Reverse(*i),
                )
            })
            .map_or(0, |(i, _)| i);
        let item = job.items.remove(index);
        job.items = vec![item];
    }
    let cancelled =
        || cancel() || (!job.cancel_file.as_os_str().is_empty() && job.cancel_file.is_file());
    let mut descriptors = Vec::new();
    for (index, r) in rules.iter().enumerate() {
        let s = &job.settings;
        if s.output_mode != "compression" {
            descriptors.push((index, false));
        }
        if s.output_mode != "platform"
            && (s.target_kb > 0
                || s.compression_target == "percent"
                || r.rule.max_file_kb.is_some())
        {
            descriptors.push((index, true));
        }
    }
    if job.operation == "preview" {
        descriptors.truncate(1);
    }
    let mut work = Vec::new();
    for item in &job.items {
        for (&variant, &(index, copy)) in variants
            .iter()
            .flat_map(|v| descriptors.iter().map(move |d| (v, d)))
        {
            if job.only_tasks.as_ref().is_none_or(|tasks| {
                tasks.iter().any(|t| {
                    t.compression_only == copy
                        && t.rule_key == rules[index].key
                        && t.watermark_variant
                            .as_deref()
                            .is_none_or(|v| v.is_empty() || v == variant)
                        && std::path::absolute(&t.source).is_ok_and(|p| {
                            p.to_string_lossy().to_lowercase()
                                == item.path.to_string_lossy().to_lowercase()
                        })
                })
            }) {
                work.push((item, index, copy, variant));
            }
        }
    }
    let total = work.len();
    let mut success = 0;
    let mut failed = 0;
    emit(json!({"type":"started","total":total}));
    let mut stopped = false;
    for (item, i, copy, variant) in work {
        if cancelled() {
            stopped = true;
            break;
        }
        let r = &mut rules[i];
        let s = &job.settings;
        let mut evt = json!({"type":"result","source":item.path,"rule_key":r.key,"compression_only":copy,"watermark_variant":variant,"warnings":[],"compliant":false});
        let task = (|| -> Result<(), Error> {
            let img = render::load(&item.path)?;
            if r.key == "custom|压缩|压缩" {
                r.rule.width = img.width();
                r.rule.height = img.height();
            }
            let original = item
                .original_size_bytes
                .filter(|n| *n > 0)
                .unwrap_or(fs::metadata(&item.path)?.len());
            let limit = target_bytes(
                &s.compression_target,
                original,
                s.target_percent,
                s.target_kb,
                r.rule.max_file_kb,
                copy,
            );
            let geometry = render::Geometry {
                mode: if item.fit_mode.is_empty() {
                    &s.fit_mode
                } else {
                    &item.fit_mode
                },
            };
            let mut encoded = if variant == "with" {
                render::render_transformed(
                    &img, r, s, geometry, copy, limit, &cancelled, transform,
                )?
            } else {
                render::render(&img, r, s, geometry, copy, limit, &cancelled)?
            };
            if cancelled() {
                return Err("已取消".into());
            }
            if job.operation != "estimate" {
                let path = if variant == "with" {
                    output::commit_variant(&job, item, r, copy, &encoded, &cancelled, variant)?
                } else {
                    output::commit(&job, item, r, copy, &encoded, &cancelled)?
                };
                evt["path"] = json!(path);
            }
            let len = encoded.data.len() as u64;
            let minimum = (r.rule.min_source_width, r.rule.min_source_height);
            let ok = compliant(len, limit, encoded.size, encoded.expected, minimum, copy);
            if limit.is_some_and(|n| len > n) {
                encoded.warnings.push(
                    if r.ext() == "png" {
                        "PNG 压缩后仍超出目标大小限制"
                    } else {
                        "压缩后仍超出目标大小限制"
                    }
                    .into(),
                );
            }
            if !compliant(0, None, encoded.size, encoded.expected, minimum, copy) {
                encoded.warnings.push(format!(
                    "输出尺寸 {}×{} 未达到本次目标 {}×{} 或规则最小尺寸，需要复核。",
                    encoded.size.0, encoded.size.1, encoded.expected.0, encoded.expected.1
                ));
            }
            for (key, value) in [
                ("width", json!(encoded.size.0)),
                ("height", json!(encoded.size.1)),
                ("expected_width", json!(encoded.expected.0)),
                ("expected_height", json!(encoded.expected.1)),
                ("size_kb", json!(len as f64 / 1024.)),
                ("original_size_kb", json!(original as f64 / 1024.)),
                ("estimated", json!(job.operation == "estimate")),
                ("compliant", json!(ok)),
                ("warnings", json!(encoded.warnings)),
            ] {
                evt[key] = value;
            }
            if let Some(n) = limit {
                evt["limit_kb"] = json!(n as f64 / 1024.)
            }
            if s.compression_target == "percent" {
                evt["target_percent"] = json!(s.target_percent)
            }
            Ok(())
        })();
        match task {
            Ok(()) => success += 1,
            Err(_) if cancelled() => {
                stopped = true;
                break;
            }
            Err(e) => {
                evt["error"] = json!(e.to_string());
                failed += 1;
            }
        }
        emit(evt);
    }
    emit(
        json!({"type":"done","total":total,"success":success,"failed":failed,"cancelled":stopped}),
    );
    if stopped {
        3
    } else if failed > 0 {
        2
    } else {
        0
    }
}

#[cfg(test)]
mod watermark_tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use std::cell::Cell;

    fn fixture(root: &Path) -> Value {
        let input = root.join("synthetic.png");
        RgbaImage::from_pixel(60, 40, Rgba([20, 40, 60, 255]))
            .save(&input)
            .unwrap();
        json!({"items":[{"path":input,"sku":"合成商品"}],"output_dir":root.join("out"),
            "settings":{"output_mode":"compression","output_layout":"commerce_v12",
                "watermark_mode":"both","compression_target":"kb","target_kb":1024,"width":30,"height":20},
            "watermark":{"watermark_name":"测试标记"}})
    }

    #[test]
    fn watermark_runs_on_resized_canvas_and_plain_bytes_match() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = fixture(dir.path());
        let mut events = Vec::new();
        let visits = Cell::new(0);
        assert_eq!(
            execute_with_watermark(
                serde_json::from_value(request.clone()).unwrap(),
                &|pixels| {
                    assert_eq!(pixels.dimensions(), (30, 20));
                    visits.set(visits.get() + 1);
                    pixels
                        .pixels_mut()
                        .for_each(|p| *p = Rgba([255, 0, 0, 255]));
                    Ok(())
                },
                &|| false,
                &mut |e| events.push(e)
            ),
            0
        );
        assert_eq!(events[0]["total"], 2);
        assert_eq!(visits.get(), 1);
        assert_eq!(events[1]["watermark_variant"], "with");
        assert_eq!(events[2]["watermark_variant"], "without");
        let path = Path::new(events[1]["path"].as_str().unwrap());
        assert!(path.components().any(|p| p.as_os_str() == "有水印"));
        assert!(events[1]["compliant"] == true);
        assert!(image::open(path).unwrap().to_rgb8().get_pixel(10, 10).0[0] > 245);
        request["settings"]["watermark_mode"] = json!("without");
        request["output_dir"] = json!(dir.path().join("plain"));
        let mut plain = Vec::new();
        assert_eq!(
            execute(
                serde_json::from_value(request).unwrap(),
                &|| false,
                &mut |e| plain.push(e)
            ),
            0
        );
        assert_eq!(
            fs::read(events[2]["path"].as_str().unwrap()).unwrap(),
            fs::read(plain[1]["path"].as_str().unwrap()).unwrap()
        );
    }

    #[test]
    fn watermark_failure_is_selectively_retryable_and_does_not_publish() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = fixture(dir.path());
        let mut events = Vec::new();
        assert_eq!(
            execute_with_watermark(
                serde_json::from_value(request.clone()).unwrap(),
                &|_| Err("合成失败".into()),
                &|| false,
                &mut |e| events.push(e)
            ),
            2
        );
        assert_eq!(events[1]["error"], "合成失败");
        assert!(events[1].get("path").is_none());
        let retained = PathBuf::from(events[2]["path"].as_str().unwrap());
        let existing = fs::read(&retained).unwrap();
        request["only_tasks"] = json!([events[1]]);
        let mut retry = Vec::new();
        assert_eq!(
            execute_with_watermark(
                serde_json::from_value(request).unwrap(),
                &|_| Ok(()),
                &|| false,
                &mut |e| retry.push(e)
            ),
            0
        );
        assert_eq!(retry[0]["total"], 1);
        assert_eq!(retry[1]["watermark_variant"], "with");
        assert_eq!(fs::read(retained).unwrap(), existing);
    }

    #[test]
    fn cancel_after_watermark_leaves_no_export_file() {
        let dir = tempfile::tempdir().unwrap();
        let request = fixture(dir.path());
        let cancel = Cell::new(false);
        let mut events = Vec::new();
        assert_eq!(
            execute_with_watermark(
                serde_json::from_value(request).unwrap(),
                &|_| {
                    cancel.set(true);
                    Ok(())
                },
                &|| cancel.get(),
                &mut |e| events.push(e)
            ),
            3
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["cancelled"], true);
        assert!(!dir.path().join("out").exists());
    }
}
