pub mod catalog;
pub mod dedicated;
use aixkom_contracts::{BridgeErrorCode as Code, BridgeReply};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
};
use url::Url;

pub struct Page {
    pub shop: String,
    pub url: String,
    pub total_names: Vec<String>,
    pub cell_names: Vec<String>,
    pub previous: bool,
    pub next: bool,
}
/// R15 owns the verified window, resets filters, and materializes virtual rows before each snapshot.
pub trait Workbench: Send + Sync {
    fn expected_shop(&self) -> Result<String, String>;
    fn first(&self) -> Result<Page, String>;
    fn next(&self) -> Result<Page, String>;
}
pub struct Ctx {
    window: Box<dyn Workbench>,
    read: Mutex<()>,
    sequence: Mutex<u64>,
}
impl Ctx {
    pub fn new(window: Box<dyn Workbench>) -> Self {
        Self {
            window,
            read: Mutex::new(()),
            sequence: Mutex::new(0),
        }
    }
}
static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^共\s*([0-9,]+)\s*件商品$").unwrap());
static ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:[.·]\s*)?(.+?)\s+ID\s*[:：]\s*([1-9][0-9]{5,19})(?:\s|$)").unwrap()
});
static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)(?:商品)?(?:货号|款号)\s*[:：]\s*").unwrap());
static END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s+(?:复制(?:商品)?(?:货号|款号)|现货预售混合|现货模式|预售模式|奖品商品|现货|预售|预览|复制链接)(?:\s|$)")
        .unwrap()
});

pub fn catalog_row(text: &str) -> Option<Value> {
    let m = ROW.captures(text)?;
    let mut item = json!({"id":&m[2],"name":m[1].trim()});
    let tail = text[m.get(0)?.end()..].trim();
    let labels: Vec<_> = LABEL.find_iter(tail).collect();
    let mut codes = HashSet::new();
    for (i, label) in labels.iter().enumerate() {
        let mut value =
            tail[label.end()..labels.get(i + 1).map_or(tail.len(), |m| m.start())].trim();
        if let Some(end) = END.find(value) {
            value = value[..end.start()].trim()
        } else if value.contains(char::is_whitespace) {
            continue;
        }
        if !matches!(
            value,
            "" | "-"
                | "—"
                | "--"
                | "/"
                | "无"
                | "暂无"
                | "未设置"
                | "未填写"
                | "无货号"
                | "无款号"
                | "复制货号"
                | "复制款号"
        ) && !value.contains("...")
            && !value.contains('…')
            && !value.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            codes.insert(value);
        }
    }
    if codes.len() == 1 {
        item["product_code"] = json!(codes.into_iter().next())
    } else if codes.len() > 1 {
        item["product_code_issue"] = json!("同一商品显示了不同货号，请核对。")
    }
    Some(item)
}
fn valid_url(s: &str) -> bool {
    let Ok(url) = Url::parse(s) else { return false };
    url.scheme() == "https"
        && url.authority() == "fxg.jinritemai.com"
        && url.path().trim_end_matches('/') == "/ffa/g/list"
        && {
            let mut singles = HashSet::new();
            url.query_pairs()
                .filter(|(_, v)| !v.is_empty())
                .all(|(k, v)| match k.as_ref() {
                    "pigeon_desk_act_id" => true,
                    "page" | "pageSize" | "page_size" => v.bytes().all(|b| b.is_ascii_digit()),
                    "sov_draft_status" | "sov_goodsType" => {
                        v == "0" && singles.insert(k.into_owned())
                    }
                    _ => false,
                })
        }
}
fn collect(window: &dyn Workbench) -> Result<Value, String> {
    let shop = window.expected_shop()?;
    let mut page = window.first()?;
    if page.previous {
        return Err("重置查询后未回到第一页。".into());
    }

    let mut expected = None;
    let mut ids = HashSet::new();
    let mut items = Vec::new();
    loop {
        if shop.is_empty() || shop != page.shop || !valid_url(&page.url) {
            return Err("工作台店铺、商品管理页面或筛选条件不符。".into());
        }
        let counts: HashSet<_> = page
            .total_names
            .iter()
            .filter_map(|s| COUNT.captures(s.trim()))
            .filter_map(|m| m[1].replace(',', "").parse::<usize>().ok())
            .collect();
        if counts.len() != 1 {
            return Err("无法唯一识别售卖商品总数。".into());
        }
        let total = *counts.iter().next().unwrap();
        if expected.replace(total).is_some_and(|n| n != total) {
            return Err("同步期间商品总数或分页顺序发生变化，请重新同步。".into());
        }
        let before = items.len();
        for item in page.cell_names.iter().filter_map(|s| catalog_row(s)) {
            if !ids.insert(item["id"].as_str().unwrap().to_owned()) {
                return Err("页面出现重复商品 ID，无法核对完整性。".into());
            }
            items.push(item)
        }
        if total == items.len() && !page.next {
            return Ok(
                json!({"items":items,"total":total,"source":"抖店工作台·售卖中","complete":true}),
            );
        }
        if !page.next || items.len() >= total || items.len() == before {
            return Err("实际读取数量与工作台显示的总数不一致。".into());
        }
        page = window.next()?;
    }
}
pub fn handle(method: &str, args: &[Value], ctx: &Ctx) -> BridgeReply {
    if method != "read_doudian_workbench" || !matches!(args, [] | [Value::Bool(_)] | [Value::Null])
    {
        return BridgeReply::failure(Code::InvalidArgs, "工作台读取参数无效。", None);
    }
    let seq = {
        let mut s = ctx.sequence.lock().unwrap();
        *s += 1;
        *s
    };
    let _read = ctx.read.lock().unwrap();
    if *ctx.sequence.lock().unwrap() != seq {
        return BridgeReply::failure(
            Code::Cancelled,
            "已发起更新的商品读取，本次结果已忽略。",
            Some(json!({"stale":true,"query_seq":seq})),
        );
    }
    let result = collect(ctx.window.as_ref());
    let current = ctx.sequence.lock().unwrap();
    if *current != seq {
        return BridgeReply::failure(
            Code::Cancelled,
            "已发起更新的商品读取，本次结果已忽略。",
            Some(json!({"stale":true,"query_seq":seq})),
        );
    }
    match result {
        Ok(mut value) => {
            value["query_seq"] = json!(seq);
            BridgeReply::success(value)
        }
        Err(msg) => BridgeReply::failure(Code::Internal, &msg, None),
    }
}
