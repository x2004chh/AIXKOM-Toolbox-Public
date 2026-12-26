//! Explicit handoff between transcription, selection and export. The UI never
//! submits file paths, clip times or transcript contents during a handoff.
use super::*;
use liveclip_service::RulesReport;
use media_process::publication_child_name;
use std::{collections::BTreeMap, ffi::OsStr};

const STALE: &str = "批次已变化，请刷新后再操作。";
const INVALID: &str = "商品目录名无效，请使用不含路径符号的名称。";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rename {
    index: usize,
    from: String,
    to: String,
}

pub(super) fn batch_id() -> String {
    format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        &new_key()[..6]
    )
}

fn valid_part(s: &str) -> bool {
    !s.trim().is_empty()
        && !s.chars().any(char::is_control)
        && publication_child_name(OsStr::new(s)).is_ok()
}

fn clean(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut len = 0;
    for ch in raw.trim().chars() {
        len += ch.len_utf16();
        if len > 239 {
            break;
        }
        out.push(if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
            '_'
        } else {
            ch
        });
    }
    let name = out.trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return fallback.into();
    }
    if valid_part(name) {
        name.into()
    } else {
        format!("_{name}")
    }
}

fn stem(name: &str) -> String {
    clean(
        Path::new(name)
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or(""),
        "录像",
    )
}

fn distinct(base: String, used: &mut HashSet<String>) -> String {
    let mut value = base.clone();
    let mut i = 1;
    while !used.insert(value.to_uppercase()) {
        i += 1;
        value = format!("{base}（{i}）");
    }
    value
}

fn directories(labels: Vec<String>) -> Vec<String> {
    let mut used = HashSet::new();
    let mut known = BTreeMap::new();
    labels
        .into_iter()
        .map(|label| {
            let folder = clean(&label, "待确认商品");
            known
                .entry(label)
                .or_insert_with(|| distinct(folder, &mut used))
                .clone()
        })
        .collect()
}

pub(super) fn summary(products: &[String]) -> Vec<Value> {
    let mut counts = BTreeMap::new();
    for name in products {
        *counts.entry(name).or_insert(0usize) += 1;
    }
    counts
        .into_iter()
        .map(|(name, count)| json!({"name":name, "count":count}))
        .collect()
}

impl Item {
    pub(super) fn select_products(
        &mut self,
        host: &LiveclipInstance,
        report: RulesReport,
        grouped: bool,
        filter_only: bool,
    ) -> Result<(), String> {
        let mut spans: Vec<_> = report.candidates.iter().map(|c| c.time.clone()).collect();
        spans.sort_by_key(|t| (t.start_ms, t.end_ms));
        spans.dedup();
        if grouped && !spans.is_empty() {
            let tracks = prepare::poll_existing(|| host.service().transcripts(&report.media_id))?;
            let segments = tracks
                .iter()
                .find(|t| t.transcript_id == report.transcript_revision_id && t.state == "complete")
                .and_then(|t| t.segments.as_ref())
                .ok_or("字幕版本已变化，请重新筛选。")?;
            let rules = prepare::poll_existing(|| host.service().rule_versions(None))?;
            let rule = rules
                .iter()
                .find(|r| {
                    r.rule_version_id == report.rule_version_id && r.sha256 == report.rule_sha256
                })
                .ok_or("所选规则版本已变化，请重新筛选。")?;
            self.products = directories(products::classify(
                segments,
                &spans,
                &report.candidates,
                &rule.canonical_rules,
            ));
            if self.products.len() != spans.len() {
                return Err("商品分类与片段数量不符，请重新筛选。".into());
            }
        }
        self.spans = spans;
        self.step = if self.spans.is_empty() {
            Step::Empty
        } else if filter_only {
            Step::Filtered
        } else {
            Step::Render
        };
        Ok(())
    }
}

impl Batch {
    pub(super) fn filter(
        &mut self,
        id: String,
        name: String,
        ai: Option<AiOptions>,
    ) -> Result<(), String> {
        if !(self.subtitles_only || self.filter_only) || !self.complete() {
            return Err("请先完成本批转录。".into());
        }
        let mut ready = 0;
        for item in &mut self.items {
            if item.step == Step::Failed
                || item.prepared.transcript_id.is_none()
                || item.media_id.is_none()
            {
                item.step = Step::Failed;
                item.error
                    .get_or_insert_with(|| "缺少可用字幕，请重新转录。".into());
                continue;
            }
            // Freeze the exact completed transcript. A new key lets re-screening
            // change its rule version without reusing the previous rule task.
            item.key = new_key();
            item.prepared.speech_id = None;
            item.prepared.rules_id = None;
            item.prepared.rules_only = false;
            item.prepared.screening = None;
            item.prepared.picture_trims.clear();
            item.spans.clear();
            item.products.clear();
            item.saved = 0;
            item.error = None;
            item.step = Step::Rules;
            ready += 1;
        }
        if ready == 0 {
            return Err("没有转录成功的录像，请先重试失败项。".into());
        }
        self.id = batch_id();
        self.subtitles_only = false;
        self.filter_only = true;
        self.grouped = true;
        self.rule_version_id = id;
        self.rule_name = name;
        self.ai = ai;
        Ok(())
    }

    pub(super) fn export(&mut self, renames: Vec<Rename>) -> Result<(), String> {
        if !self.filter_only
            || !self.complete()
            || !self.items.iter().any(|i| i.step == Step::Filtered)
        {
            return Err("请先筛选出可导出的片段。".into());
        }
        if self
            .items
            .iter()
            .filter(|i| i.step == Step::Filtered)
            .flat_map(|i| &i.spans)
            .any(|s| !bounds::allowed(s))
        {
            return Err(bounds::REFILTER.into());
        }
        let mut edits = BTreeMap::new();
        for Rename { index, from, to } in renames {
            let target = to.trim();
            if !valid_part(target) || target.encode_utf16().count() > 239 {
                return Err(INVALID.into());
            }
            if !self
                .items
                .get(index)
                .is_some_and(|item| item.step == Step::Filtered && item.products.contains(&from))
                || edits.insert((index, from), target.to_owned()).is_some()
            {
                return Err(STALE.into());
            }
        }
        for (i, item) in self.items.iter_mut().enumerate() {
            if item.step != Step::Filtered {
                continue;
            }
            if item.spans.is_empty() || item.products.len() != item.spans.len() {
                return Err(STALE.into());
            }
            // Apply edits simultaneously, including swaps and intentional merges.
            let mut casing = BTreeMap::new();
            for product in &mut item.products {
                let proposed = edits.get(&(i, product.clone())).unwrap_or(product);
                *product = casing
                    .entry(proposed.to_uppercase())
                    .or_insert_with(|| proposed.clone())
                    .clone();
            }
            item.step = Step::Render;
        }
        self.filter_only = false;
        self.export_only = true;
        Ok(())
    }
}

impl Runner {
    pub(super) fn destination(&self, b: Option<&Batch>) -> PathBuf {
        match b {
            Some(batch) if !batch.grouped => self.output.join(&batch.id),
            Some(batch) if batch.subtitles_only => {
                self.output.with_file_name("转录字幕").join(&batch.id)
            }
            _ => self.output.clone(),
        }
    }

    pub(super) fn recording_dir(&self, b: &Batch, index: usize) -> Result<PathBuf, String> {
        let item = &b.items[index];
        if !b.grouped {
            return Ok(self.destination(Some(b)).join(format!(
                "{:02} {}",
                index + 1,
                safe_stem(&item.name)
            )));
        }
        if !valid_part(&item.folder_name) || item.products.len() != item.spans.len() {
            return Err("分类进度不完整，请重新筛选。".into());
        }
        Ok(self.output.join(&item.folder_name))
    }

    // Keep recording ownership under the app's private root. Different videos with
    // the same filename never share a folder, even across batches or restarts.
    pub(super) fn assign_folders(&self, b: &mut Batch) -> Result<(), String> {
        let data = self.root.join("quick-cut");
        fs::create_dir_all(&data).map_err(|_| SAVE_ERROR)?;
        let file = data.join("recording-folders.json");
        let mut map: BTreeMap<String, String> = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| "无法读取录像目录索引，已停下以免混放。")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err(SAVE_ERROR.into()),
        };
        let mut used = HashSet::new();
        for name in map.values() {
            if !valid_part(name) || !used.insert(name.to_uppercase()) {
                return Err("录像目录索引异常，已停下以免混放。".into());
            }
        }
        for entry in fs::read_dir(&self.output).map_err(|_| SAVE_ERROR)? {
            used.insert(
                entry
                    .map_err(|_| SAVE_ERROR)?
                    .file_name()
                    .to_string_lossy()
                    .to_uppercase(),
            );
        }
        let before = map.len();
        for item in &mut b.items {
            let Some(media_id) = &item.media_id else {
                continue;
            };
            let key = format!("media/{media_id}");
            let name = map
                .entry(key)
                .or_insert_with(|| distinct(stem(&item.name), &mut used));
            if !item.folder_name.is_empty() && item.folder_name != *name {
                return Err("录像目录已变化，请重新筛选。".into());
            }
            item.folder_name = name.clone();
        }
        if map.len() != before {
            let mut temp = tempfile::NamedTempFile::new_in(&data).map_err(|_| SAVE_ERROR)?;
            serde_json::to_writer(temp.as_file_mut(), &map).map_err(|_| SAVE_ERROR)?;
            temp.as_file().sync_all().map_err(|_| SAVE_ERROR)?;
            temp.persist(&file).map_err(|_| SAVE_ERROR)?;
        }
        Ok(())
    }

    pub(super) fn rule_options(
        &self,
        host: &LiveclipInstance,
        id: &str,
        local_ai: Option<String>,
    ) -> Result<(String, Option<AiOptions>), String> {
        let rule = prepare::poll_existing(|| host.service().rule_versions(None))
            .map_err(|_| "读取规则包失败")?
            .into_iter()
            .find(|r| r.rule_version_id == id)
            .ok_or("请先选择切片规则包。")?;
        let ai = if let Some(id) = local_ai {
            let session = crate::liveclip_ai::session(&self.root)?;
            if !session.is_local() || id != session.id() {
                return Err("本机 AI 配置已更改，请重新选择。".into());
            }
            let opt = AiOptions {
                ai_mode: "supplement".into(),
                ai_config_id: id,
                ai_instructions: session.prompt().trim().into(),
                ai_remote_confirmed: false,
            };
            opt.validate()?;
            Some(opt)
        } else {
            None
        };
        Ok((format!("{} · v{}", rule.display_name, rule.version), ai))
    }

    pub(super) fn advance_batch(
        self: &Arc<Self>,
        host: Arc<LiveclipInstance>,
        expected: &str,
        change: impl FnOnce(&mut Batch) -> Result<(), String>,
    ) -> Result<Value, String> {
        let mut lock = self.batch.lock().unwrap();
        if self.active() || self.closing.load(Ordering::Acquire) {
            return Err("请等待当前步骤结束。".into());
        }
        let mut batch = lock
            .as_ref()
            .filter(|b| b.id == expected && b.complete())
            .ok_or(STALE)?
            .clone();
        change(&mut batch)?;
        self.launch(host, &mut lock, batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Batch {
        let mut item = Item::new(
            Source::Media {
                media_id: "test".into(),
            },
            Some("test".into()),
            "样例.男装.mp4".into(),
        );
        item.prepared.transcript_id = Some("pinned".into());
        item.prepared.speech_id = Some("speech".into());
        item.step = Step::Done;
        item.saved = 1;
        Batch {
            id: batch_id(),
            subtitles_only: true,
            filter_only: false,
            export_only: false,
            grouped: true,
            rule_name: String::new(),
            rule_version_id: String::new(),
            ai: None,
            items: vec![item],
        }
    }
    #[test]
    fn explicit_steps_pin_transcripts_and_require_review_before_render() {
        let mut b = fixture();
        assert!(b.export(vec![]).is_err());
        let old = b.id.clone();
        b.filter("v1".into(), "男装".into(), None).unwrap();
        assert_ne!(old, b.id);
        assert!(b.filter_only && !b.complete());
        assert!(b.items[0].prepared.speech_id.is_none());
        assert_eq!(b.items[0].prepared.transcript_id.as_deref(), Some("pinned"));
        assert!(b.export(vec![]).is_err());
        b.items[0].step = Step::Empty;
        assert!(b.complete() && b.export(vec![]).is_err());
        b.filter("v2".into(), "第二个规则".into(), None).unwrap();
        b.items[0].spans = vec![
            TimeSpan {
                start_ms: 0,
                end_ms: 40_000,
            },
            TimeSpan {
                start_ms: 50_000,
                end_ms: 90_000,
            },
        ];
        b.items[0].products = vec!["夹克".into(), "卫衣".into()];
        b.items[0].step = Step::Filtered;
        assert!(b.complete());
        for bad in ["../X", "A:B", "aux.txt", "  ", "x.", ".."] {
            assert!(
                b.export(vec![Rename {
                    index: 0,
                    from: "卫衣".into(),
                    to: bad.into()
                }])
                .is_err()
            );
        }
        b.export(vec![
            Rename {
                index: 0,
                from: "夹克".into(),
                to: "卫衣".into(),
            },
            Rename {
                index: 0,
                from: "卫衣".into(),
                to: "夹克".into(),
            },
        ])
        .unwrap();
        assert!(b.items[0].step == Step::Render && !b.filter_only && b.export_only);
        assert_eq!(b.items[0].products, ["卫衣", "夹克"]);
        assert!(b.export(vec![]).is_err());
    }

    #[test]
    fn stable_names_survive_restarts_and_existing_folders() {
        let root = tempfile::tempdir().unwrap();
        let r = Runner::new(root.path(), root.path());
        let mut b = fixture();
        b.filter("v1".into(), "男装".into(), None).unwrap();
        fs::create_dir_all(&r.output).unwrap();
        let mut item = b.items[0].clone();
        item.media_id = Some("another".into());
        b.items.push(item);
        r.assign_folders(&mut b).unwrap();
        assert_eq!(b.items[0].folder_name, "样例.男装");
        assert_eq!(b.items[1].folder_name, "样例.男装（2）");
        fs::create_dir_all(r.output.join("样例.男装")).unwrap();
        let next = Runner::new(root.path(), root.path());
        b.items.reverse();
        next.assign_folders(&mut b).unwrap();
        assert_eq!(b.items[0].folder_name, "样例.男装（2）");
        assert_eq!(b.items[1].folder_name, "样例.男装");
        assert_eq!(next.destination(Some(&b)), next.output);
        assert_eq!(stem("CON.mp4"), "_CON");
        assert_eq!(
            directories(vec!["衣:服".into(), "衣?服".into(), "衣:服".into()]),
            ["衣_服", "衣_服（2）", "衣_服"]
        );
    }

    #[test]
    #[ignore = "offline classification replay: read a JSON fixture from stdin, return only folder labels"]
    fn replay_labels() {
        let payload: Value = serde_json::from_reader(std::io::stdin().lock()).unwrap();
        let spans: Vec<TimeSpan> = serde_json::from_value(payload["spans"].clone()).unwrap();
        let candidates: Vec<liveclip_service::RuleCandidate> =
            serde_json::from_value(payload["candidates"].clone()).unwrap();
        let labels = directories(products::classify(
            &payload["segments"],
            &spans,
            &candidates,
            &payload["rules"],
        ));
        assert_eq!(labels.len(), spans.len());
        assert!(labels.iter().all(|x| valid_part(x)));
        println!("FOLDERS={}", json!(labels));
    }
}
