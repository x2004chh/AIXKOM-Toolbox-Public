use qc_identifier::identifier;
use qc_offline::{compare, state};
pub use qc_sheets::{Cell, Sheet};
use qc_text::header;
use qc_types::{RuleResult, invalid, trim, truthy};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default)]
struct Columns {
    product: Vec<String>,
    plan: Vec<String>,
    status: Vec<String>,
    kind: Vec<String>,
    mall: Vec<String>,
    account: Vec<String>,
    name: Vec<String>,
}
impl Columns {
    fn detect(cells: &[Cell]) -> Result<Option<Self>, String> {
        let mut cols = Self::default();
        for c in cells {
            let target = match header(&c.text).as_str() {
                "商品id" | "商品编号" | "抖店商品id" | "抖音商品id" | "productid"
                | "推广商品id" | "投放商品id" | "商品id列表" | "商品ids" | "productids" => {
                    &mut cols.product
                }
                "计划id" | "广告计划id" | "投放计划id" | "推广计划id" | "营销计划id" | "投放id"
                | "adid" | "planid" => &mut cols.plan,
                "计划状态" | "投放状态" | "推广状态" | "操作状态" | "状态" | "optstatus"
                | "adstatus" | "status" => &mut cols.status,
                "营销目标" | "推广目标" | "投放目标" | "投放场景" | "计划类型" | "投放方式"
                | "marketinggoal" | "adlabscene" => &mut cols.kind,
                "可投商城" | "是否可投商城" | "商城投放" | "商城资格" | "isallowmall" => {
                    &mut cols.mall
                }
                "广告账户id" | "投放账户id" | "千川账户id" | "广告主id" | "advertiserid" => {
                    &mut cols.account
                }
                "计划名称" | "推广计划名称" | "投放计划名称" => &mut cols.name,
                _ => continue,
            };
            target.push(c.column.clone());
        }
        if cols.plan.is_empty() {
            return Ok(None);
        }
        if [cols.product.len(), cols.plan.len(), cols.account.len()]
            .into_iter()
            .any(|n| n > 1)
        {
            return invalid("关系表含有多列可能的商品、计划或账户 ID，请只保留各自对应的一列。");
        }
        Ok(Some(cols))
    }
}
fn empty(s: &str) -> bool {
    matches!(trim(s), "" | "-" | "—" | "--" | "/")
}
pub fn ids(raw: &str, kind: &str, label: &str, multiple: bool) -> Result<Vec<String>, String> {
    let s = trim(raw);
    if empty(s) {
        return Ok(Vec::new());
    }
    let tokens = if multiple && kind == "text" && s.starts_with('[') {
        let list = serde_json::from_str::<Vec<&serde_json::value::RawValue>>(s)
            .map_err(|_| format!("ValueError: {label}的商品 ID 列表格式无效。"))?;
        let mut tokens = Vec::new();
        for v in list {
            let literal = v.get();
            if literal.starts_with('"') {
                tokens.push(
                    serde_json::from_str::<String>(literal)
                        .map_err(|_| format!("ValueError: {label}的商品 ID 列表格式无效。"))?,
                );
            } else if literal
                .strip_prefix('-')
                .unwrap_or(literal)
                .bytes()
                .all(|b| b.is_ascii_digit())
            {
                tokens.push(literal.to_owned());
            } else {
                return invalid(&format!("{label}请使用完整数字商品 ID。"));
            }
        }
        tokens
    } else if multiple && kind == "text" && !s.starts_with('=') {
        let mut v = Vec::new();
        let mut start = 0;
        let mut separated = false;
        for (i, c) in s.char_indices() {
            if qc_types::whitespace(c) || "、,，;；|".contains(c) {
                if !separated {
                    v.push(s[start..i].to_owned());
                }
                start = i + c.len_utf8();
                separated = true;
            } else {
                separated = false;
            }
        }
        v.push(s[start..].to_owned());
        v
    } else {
        vec![s.to_owned()]
    };
    let mut values = Vec::new();
    for token in tokens {
        let id = identifier(&token, kind, label).map_err(|_| {
            format!("ValueError: {label}有无效 ID 或精度可能丢失，请保留原始完整数字文本。")
        })?;
        if !values.contains(&id) {
            values.push(id)
        }
    }
    Ok(values)
}
pub fn reconcile(filename: &str, sheets: &[Sheet], shop: &[Value]) -> RuleResult {
    reconcile_iter(filename, sheets.iter().map(Ok), shop)
}
pub fn reconcile_iter<'a>(
    filename: &str,
    sheets: impl IntoIterator<Item = Result<&'a Sheet, String>>,
    shop: &[Value],
) -> RuleResult {
    let mut products = Vec::new();
    let mut names = BTreeMap::new();
    for row in shop {
        let id = &row["id"];
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return invalid("店铺商品清单需要完整数字商品 ID。");
        }
        let as_text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let pid = identifier(&as_text(id), "text", "店铺商品清单")?;
        let owner = if truthy(&row["advertiser_id"]) {
            identifier(&as_text(&row["advertiser_id"]), "text", "店铺清单的账户 ID")?
        } else {
            String::new()
        };
        let key = (pid.clone(), owner);
        let name = if truthy(&row["name"]) {
            as_text(&row["name"])
        } else {
            pid
        };
        if names.insert(key.clone(), name).is_none() {
            products.push(key)
        }
    }
    if products.is_empty() {
        return invalid("请先载入在售商品清单。");
    }
    let mut matched = false;
    let mut evidence = BTreeMap::<String, BTreeSet<[String; 4]>>::new();
    let mut unassigned = BTreeSet::new();
    let mut owners = BTreeSet::new();
    for sheet in sheets {
        let sheet = sheet?;
        let mut columns = None;
        for row in sheet.iter() {
            let row = row?;
            if row.cells.iter().all(|c| trim(&c.text).is_empty()) {
                continue;
            }
            if let Some(c) = Columns::detect(&row.cells)? {
                matched |= !c.product.is_empty();
                columns = Some(c);
                continue;
            }
            let Some(c) = &columns else { continue };
            let get = |name: &str| row.cells.iter().find(|cell| cell.column == name);
            let first = |cols: &[String]| {
                cols.first()
                    .and_then(|k| get(k))
                    .map_or(("", "text"), |c| (c.text.as_str(), c.kind.as_str()))
            };
            let values = |cols: &[String]| {
                cols.iter()
                    .filter_map(|k| get(k))
                    .map(|c| trim(&c.text))
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            };
            let kind = values(&c.kind).join(" ");
            if kind.contains("直播") || kind.to_uppercase().contains("LIVE_PROM_GOODS") {
                continue;
            }
            let whole = kind.contains("全店") || values(&c.name).join(" ").contains("全店托管");
            if empty(first(&c.product).0) && empty(first(&c.plan).0) && !whole {
                continue;
            }
            let location = format!("{}第 {} 行", sheet.label, row.line);
            let read = |cols: &[String], label: &str, multiple: bool| {
                let (text, kind) = first(cols);
                ids(text, kind, &format!("{location}{label}"), multiple)
            };
            let pids = read(&c.product, "商品列", true)?;
            let plan = read(&c.plan, "计划列", false)?
                .into_iter()
                .next()
                .unwrap_or_default();
            let owner = read(&c.account, "账户列", false)?
                .into_iter()
                .next()
                .unwrap_or_default();
            if !owner.is_empty() {
                owners.insert(owner.clone());
            }
            let statuses: BTreeSet<_> = values(&c.status).into_iter().map(state).collect();
            let status = ["deleted", "ended", "paused"]
                .into_iter()
                .find(|s| statuses.contains(s))
                .unwrap_or_else(|| {
                    if statuses.is_empty() {
                        "unreported"
                    } else if statuses.len() == 1 {
                        statuses.first().unwrap()
                    } else {
                        "unknown"
                    }
                });
            if (pids.is_empty() || whole) && !matches!(status, "deleted" | "ended") {
                unassigned.insert((
                    owner.clone(),
                    if whole {
                        "全店托管"
                    } else {
                        "缺少商品 ID 的计划"
                    },
                ));
            }
            let flags: Vec<_> = values(&c.mall).into_iter().map(header).collect();
            let mall = if !flags.is_empty()
                && flags.iter().all(|s| {
                    matches!(
                        s.as_str(),
                        "是" | "支持" | "可投商城" | "可投" | "有" | "true" | "1"
                    )
                }) {
                "yes"
            } else if !flags.is_empty()
                && flags.iter().all(|s| {
                    matches!(
                        s.as_str(),
                        "否" | "不支持" | "不可投商城" | "不可投" | "无" | "false" | "0"
                    )
                })
            {
                "no"
            } else {
                "unknown"
            };
            for pid in pids {
                evidence.entry(pid).or_default().insert([
                    plan.clone(),
                    owner.clone(),
                    status.into(),
                    mall.into(),
                ]);
            }
        }
    }
    if !matched {
        return invalid("未找到同时含“商品ID”和“计划ID”的表头，请选择商品与计划的关系明细。");
    }
    let mut items = Vec::new();
    for key in products {
        let name = &names[&key];
        let (pid, owner) = key;
        let mut ambiguous: BTreeSet<_> = unassigned
            .iter()
            .filter(|(a, _)| owner.is_empty() || a.is_empty() || a == &owner)
            .map(|(_, reason)| reason.to_string())
            .collect();
        let mut rows = Vec::new();
        for row in evidence.get(&pid).into_iter().flatten() {
            if !owner.is_empty() && row[1].is_empty() {
                ambiguous.insert("账户未标明的关联记录".into());
            }
            if owner.is_empty() || row[1] == owner {
                rows.push(row.clone());
            }
        }
        let (status, mut reason) = compare(&rows, &ambiguous.into_iter().collect::<Vec<_>>());
        if owners.len() > 1 && owner.is_empty() {
            reason.push_str("。此表包含多个投放账户");
        }
        let plans: BTreeSet<_> = rows
            .iter()
            .map(|r| &r[0])
            .filter(|s| !s.is_empty())
            .collect();
        items.push(json!({"id":pid,"name":name,"status":status,"plan_ids":plans,"reason":reason}));
    }
    Ok(json!({"items":items,"total":items.len(),"filename":filename}))
}
