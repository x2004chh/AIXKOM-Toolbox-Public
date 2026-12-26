// Import only local, precomputed summaries for the exact account, once under the app lease.
pub(super) fn seed(d: &mut Db, root: &Path) -> R<()> {
    for name in ["style-review-100", "style-review-extra"] {
        seed_file(d, root, name)?;
    }
    Ok(())
}

fn seed_file(d: &mut Db, root: &Path, name: &str) -> R<()> {
    let file = root.join(format!("{name}.json"));
    if !file.is_file() || file.metadata()?.len() > 512 * 1024 {
        return Ok(());
    }
    let Ok(tones) = serde_json::from_slice::<Vec<Tone>>(&fs::read(&file)?) else {
        return Ok(());
    };
    let mut updated = false;
    for tone in tones {
        if !valid_handle(&tone.handle)
            || tone.samples < 2
            || tone.samples > 100
            || tone.copy.is_empty()
            || tone.groups.len() > 100
        {
            continue;
        }
        if let Some(a) = d.accounts.iter_mut().find(|a| a.handle == tone.handle) {
            if a.tone.copy.is_empty()
                && a.tone.topics.is_empty()
                && a.tone.cart.is_empty()
                && a.tone.handle.is_empty()
            {
                a.tone = tone;
                updated = true;
            }
        }
    }
    if updated {
        d.save_at(root)?
    }
    let _ = fs::rename(&file, root.join(format!("{name}.applied.json")));
    Ok(())
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Group {
    merchant: String,
    shop: String,
    sku: String,
    count: usize,
    carts: usize,
    copy: String,
    topics: String,
    cart: String,
}
impl Tone {
    pub(super) fn for_video(&self, account: &Account, r: &Row, d: &Db) -> Value {
        let mut base = self.reference(account, r.linked());
        if base.is_null() || !self.by_sku {
            return base;
        }
        let Some(shop) = d.checks.get(&r.shop) else {
            return base;
        };
        let sku = if r.linked() {
            r.product(d).map(|g| g.sku.as_str()).unwrap_or("")
        } else {
            r.sku.as_str()
        };
        if sku.is_empty() || shop.merchant_id.is_empty() {
            return base;
        }
        if let Some(g) = self.groups.iter().find(|g| {
            g.merchant == shop.merchant_id && g.sku == sku && g.count >= 3 && !g.copy.is_empty()
        }) {
            base["同货号写法"] =
                json!({"文案":g.copy,"话题":g.topics,"短标题":if r.linked(){&g.cart}else{""}});
        }
        base
    }
}

fn digest(input: Value) -> R<Value> {
    for attempt in 0..2 {
        let mut data = input.clone();
        if attempt != 0 {
            data["格式提醒"] = json!(
                "上次格式错误。内容不要带引号、示例或换行，严格输出 copy topics cart 三项 JSON 字符串。"
            );
        }
        match model("style", data) {
            Ok(value) if !text(&value, "copy").is_empty() => return Ok(value),
            Err(err) if attempt == 1 => return Err(err),
            _ => (),
        }
    }
    Err("风格摘要格式有误，请重试".into())
}

fn infer(samples: &[Value]) -> R<Value> {
    if cfg!(feature = "test-doubles") {
        return Ok(
            json!({"copy":"离线示例，短句开场","topics":"穿搭场景在前","cart":"品类词收尾"}),
        );
    }
    let mut parts = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        let mut end = (start + 25).min(samples.len());
        while end > start + 1
            && serde_json::to_string(&samples[start..end])?.chars().count() > 10000
        {
            end -= 1;
        }
        let result = digest(json!({"已发布样本":&samples[start..end]}))?;
        if text(&result, "copy").is_empty() {
            return Err("本机模型未返回有效摘要，请重试".into());
        }
        parts.push(result);
        start = end;
    }
    if parts.len() == 1 {
        return Ok(parts.remove(0));
    }
    digest(json!({"分批摘要":parts}))
}

fn link_index(d: &Db) -> std::collections::BTreeMap<(String, String), (String, String)> {
    let mut index = std::collections::BTreeMap::new();
    for p in &d.catalog {
        let Some(shop) = d.checks.get(&p.shop) else {
            continue;
        };
        if shop.merchant_id.is_empty() || p.id.is_empty() || p.sku.trim().is_empty() {
            continue;
        }
        let key = (shop.merchant_id.clone(), p.id.clone());
        let value = (d.shops[p.shop].clone(), p.sku.clone());
        index
            .entry(key)
            .and_modify(|prev| {
                if *prev != value {
                    *prev = Default::default()
                }
            })
            .or_insert(value);
    }
    index
}
fn grouped(handle: &str, raw: &str, banned: &str, metadata: &Value, d: &Db) -> R<Tone> {
    let mut tone = summarize(handle, raw, banned)?;
    if metadata["handle"] != handle {
        return Ok(tone);
    }
    let Some(rows) = metadata["rows"].as_array() else {
        return Ok(tone);
    };
    let index = link_index(d);
    let mut sets = std::collections::BTreeMap::<(String, String, String), Vec<String>>::new();
    let mut seen = BTreeSet::new();
    tone.read = rows.len().min(100);
    for line in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let cap = line
            .split_once(['|', '｜', '\t'])
            .map(|s| s.0)
            .unwrap_or(line);
        if banned.split_whitespace().any(|w| line.contains(w))
            || !seen.insert(cap.split_whitespace().collect::<String>())
        {
            continue;
        }
        let mut hits = rows
            .iter()
            .take(100)
            .filter(|r| fmt_line(r).as_deref() == Some(line));
        let Some(row) = hits.next() else { continue };
        if hits.next().is_some() {
            continue;
        }
        if row["private"] == true {
            tone.private += 1;
        }
        let merchant = text(row, "merchant");
        let product = text(row, "product");
        if product.is_empty() || merchant.is_empty() {
            continue;
        }
        tone.links += 1;
        let Some((shop, sku)) = index.get(&(merchant.clone(), product)) else {
            continue;
        };
        if sku.is_empty() {
            continue;
        }
        sets.entry((merchant, shop.clone(), sku.clone()))
            .or_default()
            .push(line.into());
    }
    for ((merchant, shop, sku), lines) in sets {
        let count = lines.len();
        let carts = lines.iter().filter(|l| l.contains(" | ")).count();
        let mut g = Group {
            merchant,
            shop,
            sku,
            count,
            carts,
            ..Group::default()
        };
        if count >= 3 {
            if let Ok(s) = summarize(handle, &lines.join("\n"), banned) {
                g.copy = s.copy;
                g.topics = s.topics;
                if carts >= 2 {
                    g.cart = s.cart
                }
            }
        }
        tone.groups.push(g);
    }
    tone.groups.sort_by_key(|g| std::cmp::Reverse(g.count));
    tone.by_sku = true;
    Ok(tone)
}
fn fmt_line(row: &Value) -> Option<String> {
    let caption = text(row, "caption")
        .replace(['\t', '\n', '\r', '|', '｜'], " ")
        .trim()
        .to_owned();
    if caption.is_empty() || caption.starts_with(['#', '＃']) || caption.chars().count() > 400 {
        return None;
    }
    let cart = text(row, "cart");
    Some(
        if cart.is_empty()
            || cart.chars().count() > 10
            || cart.contains(['\t', '\n', '\r', '|', '｜'])
        {
            caption
        } else {
            format!("{caption} | {cart}")
        },
    )
}
