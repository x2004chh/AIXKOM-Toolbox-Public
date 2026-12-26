//! Only the reviewed summary is persisted. Example text stays in the preference dialog.
use super::*;
use std::sync::Mutex;

include!("style_groups.rs");
static READING: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Tone {
    handle: String,
    enabled: bool,
    copy: String,
    topics: String,
    cart: String,
    samples: usize,
    carts: usize,
    learned: String,
    read: usize,
    private: usize,
    links: usize,
    groups: Vec<Group>,
    by_sku: bool,
}
impl Tone {
    pub(super) fn reference(&self, account: &Account, linked: bool) -> Value {
        if !self.enabled || self.handle != account.handle || !valid_handle(&self.handle) {
            return Value::Null;
        }
        json!({"文案写法":self.copy,"话题结构":self.topics,"短标题写法":if linked{self.cart.as_str()}else{""}})
    }
    pub(super) fn from_form(v: &Value, handle: &str) -> R<Self> {
        let mut t = Self {
            enabled: text(v, "toneEnabled") == "1",
            handle: handle.into(),
            copy: text(v, "toneCopy"),
            topics: text(v, "toneTopics"),
            cart: text(v, "toneCart"),
            samples: number(v, "toneSamples")?,
            carts: number(v, "toneCarts")?,
            learned: text(v, "toneDate"),
            by_sku: text(v, "toneMode") == "1",
            ..Default::default()
        };
        if let Ok(extra) = serde_json::from_str::<Tone>(&text(v, "toneMeta")) {
            if extra.handle == handle && extra.samples == t.samples && extra.groups.len() <= 100 {
                t.groups = extra.groups;
                t.private = extra.private;
                t.read = extra.read;
                t.links = extra.links;
            }
        }
        if t.copy.is_empty() && t.topics.is_empty() && t.cart.is_empty() {
            if t.enabled {
                return Err("请先提炼或填写参考风格".into());
            }
            return Ok(Self::default());
        }
        if [&t.copy, &t.topics, &t.cart]
            .iter()
            .any(|s| s.chars().count() > 300)
            || t.samples > 100
            || t.carts > t.samples
            || t.learned.len() > 24
        {
            return Err("请检查风格内容，每项最多 300 字".into());
        }
        if t.samples == 0 {
            t.learned.clear()
        }
        Ok(t)
    }
}

fn parse_samples(raw: &str, banned: &str) -> R<Vec<Value>> {
    if raw.len() > 180000 {
        return Err("样本太长，请保留 100 条以内".into());
    }
    let mut seen = BTreeSet::new();
    let mut rows = vec![];
    for line in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let (caption, cart) = line.split_once(['|', '｜', '\t']).unwrap_or((line, ""));
        let (copy, topics) = caption.split_once(['#', '＃']).unwrap_or((caption, ""));
        let copy = copy.trim();
        let cart = cart.trim();
        if copy.is_empty()
            || copy.chars().count() > 400
            || cart.chars().count() > 10
            || cart.contains(['|', '｜', '\t'])
        {
            return Err("每行填写一条文案，可附 #话题。用 | 分隔小黄车标题，最多 10 字".into());
        }
        if banned.split_whitespace().any(|w| line.contains(w))
            || !seen.insert(caption.split_whitespace().collect::<String>())
        {
            continue;
        }
        rows.push(json!({"文案":copy,"话题":tags(topics),"小黄车短标题":cart}));
        if rows.len() > 100 {
            return Err("每次最多提炼 100 条不同文案".into());
        }
    }
    if rows.len() < 2 {
        return Err("去重和过滤禁词后至少需要 2 条不同的文案，可粘贴补充".into());
    }
    Ok(rows)
}

fn summarize(handle: &str, raw: &str, banned: &str) -> R<Tone> {
    let samples = parse_samples(raw, banned)?;
    let mut lengths: Vec<_> = samples
        .iter()
        .map(|v| {
            text(v, "文案")
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
        })
        .collect();
    lengths.sort_unstable();
    let median = lengths[(lengths.len() - 1) / 2];
    let carts = samples.iter().filter(|s| s["小黄车短标题"] != "").count();
    let topics = samples.iter().any(|s| s["话题"] != "");
    let out = infer(&samples)?;
    let mut common = std::collections::BTreeMap::new();
    for sample in &samples {
        for tag in text(sample, "话题").split_whitespace() {
            *common.entry(tag.to_owned()).or_insert(0usize) += 1;
        }
    }
    let frequent = common
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .filter(|(_, count)| *count >= 3 && *count * 2 > samples.len());
    let tone = Tone {
        handle: handle.into(),
        enabled: true,
        copy: match text(&out, "copy") {
            s if s.is_empty() => s,
            s => format!("参考长度约{median}字。{s}"),
        },
        topics: if topics {
            let mut value = text(&out, "topics");
            if let Some((tag, count)) = frequent
                && !value.is_empty()
                && tag.chars().count() <= 24
            {
                value = format!(
                    "常用{tag}（{count}/{}），相关时使用。{value}",
                    samples.len()
                )
            }
            value
        } else {
            String::new()
        },
        cart: if carts >= 2 {
            text(&out, "cart")
        } else {
            String::new()
        },
        samples: samples.len(),
        carts,
        learned: now().replace('T', " "),
        ..Default::default()
    };
    if tone.copy.is_empty()
        || (topics && tone.topics.is_empty())
        || (carts >= 2 && tone.cart.is_empty())
        || [&tone.copy, &tone.topics, &tone.cart]
            .iter()
            .any(|s| s.chars().count() > 300 || banned.split_whitespace().any(|w| s.contains(w)))
    {
        return Err("风格结果不完整、过长或含禁词，请调整样本后重新提炼".into());
    }
    Ok(tone)
}

fn examples(account: &Account, v: &Value) -> R<String> {
    if !valid_handle(&account.handle) || v["handle"] != account.handle {
        return Err("账号不一致，未使用样本".into());
    }
    let mut lines = vec![];
    for row in v["rows"]
        .as_array()
        .ok_or("未读取到已发布作品")?
        .iter()
        .take(100)
    {
        if let Some(line) = fmt_line(row) {
            lines.push(line)
        }
    }
    if lines.is_empty() {
        return Err("没有可用的已发布文案，可手动粘贴".into());
    }
    Ok(lines.join("\n"))
}

pub(super) fn request(module: &Publisher, v: &Value) -> Result<Value, String> {
    let _reading = READING
        .try_lock()
        .map_err(|_| "正在读取或提炼风格，请稍后重试")?;
    let (account, d) = {
        let guard = module.app.lock().map_err(|_| "工作台繁忙")?;
        let a = guard.as_ref().ok_or("请先进入发布工作台")?;
        if a.busy || a.modal != "pref" {
            return Err("请在发布工作台空闲时打开生成偏好".into());
        }
        let cfg = a.d.accounts.get(a.focus as usize).ok_or("未选择账号")?;
        if v["handle"] != cfg.handle || !valid_handle(&cfg.handle) {
            return Err("账号已切换，请重新打开生成偏好".into());
        }
        (
            cfg.clone(),
            Db {
                banned: a.d.banned.clone(),
                catalog: a.d.catalog.clone(),
                shops: a.d.shops.clone(),
                checks: a.d.checks.clone(),
                ..Default::default()
            },
        )
    };
    if v["action"] == "readhistory" {
        let result = if cfg!(feature = "test-doubles") {
            json!({"handle":account.handle,"rows":[{"caption":"今天试试短外套 #穿搭","cart":"短款外套"},{"caption":"通勤穿这件 #上身实拍","cart":""}]})
        } else {
            published(&account).map_err(|e| e.to_string())?
        };
        return examples(&account, &result)
            .map(|raw| json!({"raw":raw,"metadata":result}))
            .map_err(|e| e.to_string());
    }
    grouped(
        &account.handle,
        &text(v, "samples"),
        &d.banned,
        &v["metadata"],
        &d,
    )
    .map(|tone| json!(tone))
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caption_filtering_and_ownership() {
        let d = Db::default();
        assert!(
            examples(
                &d.accounts[0],
                &json!({"handle":d.accounts[1].handle,"rows":[]})
            )
            .is_err()
        );
        let raw = "甲 #穿搭 | 短款外套\n甲 #穿搭\n违规 #测试\n乙＃展示";
        let rows = parse_samples(raw, "违规").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["话题"], "#展示");
        assert!(parse_samples("甲\n乙|超过十个字的很长很长的标题", "").is_err());
        let tone = Tone {
            enabled: true,
            handle: d.accounts[0].handle.clone(),
            cart: "版型加品类".into(),
            ..Default::default()
        };
        assert!(tone.reference(&d.accounts[1], true).is_null());
        assert_eq!(tone.reference(&d.accounts[0], false)["短标题写法"], "");
        assert_eq!(
            tone.reference(&d.accounts[0], true)["短标题写法"],
            "版型加品类"
        );
    }
    #[cfg(feature = "test-doubles")]
    #[test]
    fn hundred_grouping_and_account_migration() {
        let tmp = tempfile::tempdir().unwrap();
        let mut d = Db::load_at(tmp.path()).unwrap();
        d.checks.entry(0).or_default().merchant_id = "123".into();
        d.checks.entry(1).or_default().merchant_id = "456".into();
        d.catalog.push(Product {
            id: "7000000000000000006".into(),
            shop: 0,
            sku: "001".into(),
            ..Default::default()
        });
        let rows=(0..100).map(|i|json!({"caption":format!("示例{i} #穿搭"),"cart":"短外套","product":"7000000000000000006","merchant":if i<10{"123"}else{"456"}})).collect::<Vec<_>>();
        let h = &d.accounts[0].handle;
        let v = json!({"handle":h,"rows":rows});
        let raw = examples(&d.accounts[0], &v).unwrap();
        let tone = grouped(h, &raw, "", &v, &d).unwrap();
        assert_eq!(
            (
                tone.samples,
                tone.links,
                tone.groups.len(),
                tone.groups[0].count
            ),
            (100, 100, 1, 10)
        );
        let mut r = Row {
            kind: 2,
            sku: "001".into(),
            ..Default::default()
        };
        assert!(!tone.for_video(&d.accounts[0], &r, &d)["同货号写法"].is_null());
        r.shop = 1;
        assert!(tone.for_video(&d.accounts[0], &r, &d)["同货号写法"].is_null());
        let path = tmp.path().join("style-review-100.json");
        fs::write(&path, serde_json::to_vec(&vec![tone]).unwrap()).unwrap();
        let mut clean = Db::load_at(tmp.path()).unwrap();
        seed(&mut clean, tmp.path()).unwrap();
        let saved = Db::load_at(tmp.path()).unwrap();
        assert_eq!(saved.accounts[0].tone.samples, 100);
        assert!(!saved.accounts[1].tone.enabled);
    }
    #[cfg(not(feature = "test-doubles"))]
    #[test]
    #[ignore = "requires explicit offline fixtures and local model"]
    fn prepare_tones() {
        let dir = PathBuf::from(std::env::var_os("AIX_STYLE_FIXTURE").unwrap());
        ROOT.set(PathBuf::from(
            std::env::var_os("AIX_STYLE_MODEL_ROOT").unwrap(),
        ))
        .unwrap();
        let d: Db = serde_json::from_slice(&fs::read(dir.join("lookup.json")).unwrap()).unwrap();
        for (i, a) in d.accounts.iter().enumerate() {
            let path = dir.join(format!("summary{i}.json"));
            let v: Value =
                serde_json::from_slice(&fs::read(dir.join(format!("sample{i}.json"))).unwrap())
                    .unwrap();
            let raw = examples(a, &v).unwrap();
            let t = grouped(&a.handle, &raw, &d.banned, &v, &d).unwrap();
            println!(
                "profile {} samples {} cart {} links {} grouped {} learned {}",
                i,
                t.samples,
                t.carts,
                t.links,
                t.groups.len(),
                t.groups.iter().filter(|g| !g.copy.is_empty()).count()
            );
            fs::write(path, serde_json::to_vec_pretty(&t).unwrap()).unwrap();
        }
    }
    #[cfg(not(feature = "test-doubles"))]
    #[test]
    #[ignore = "requires explicit local history fixture and configured local inference"]
    fn local_history_to_copy() {
        let path = PathBuf::from(std::env::var_os("AIX_STYLE_FIXTURE").unwrap());
        let root = PathBuf::from(std::env::var_os("AIX_STYLE_MODEL_ROOT").unwrap());
        ROOT.set(root).unwrap();
        let sample: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let mut d = Db::default();
        let raw = examples(&d.accounts[0], &sample).unwrap();
        let t = summarize(&d.accounts[0].handle, &raw, &d.banned).unwrap();
        println!("SUMMARY {}", json!(t));
        d.accounts[0].tone = t;
        d.catalog.push(Product {
            shop: 0,
            name: "直筒牛仔裤".into(),
            id: "123456".into(),
            sku: "K801".into(),
            ..Default::default()
        });
        let mut r = Row {
            kind: 1,
            processed: true,
            voice: "今天试穿这条直筒牛仔裤，裤腿不贴小腿，我配白色运动鞋，裤脚刚好盖住鞋面。"
                .into(),
            path: "K801_口播.mp4".into(),
            product: "123456".into(),
            sku: "K801".into(),
            ..Default::default()
        };
        write_copy(&mut r, &d).unwrap();
        assert!(r.cart.chars().count() <= 10 && !r.cart.is_empty() && !raw.contains(&r.title));
        println!("COPY {} {} | {}", r.title, r.tags, r.cart);
    }
    #[cfg(feature = "test-doubles")]
    #[test]
    fn no_cart_no_invented_style() {
        let t = summarize("shop", "甲\n乙", "").unwrap();
        assert!(t.cart.is_empty() && t.topics.is_empty() && t.carts == 0)
    }
}
