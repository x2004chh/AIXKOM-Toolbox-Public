//! Exact identity and pagination checks for a product/author homepage library.
use super::{
    plan_reader::{array, err, regex, text},
    *,
};
use std::collections::BTreeSet;
pub(crate) const CAP: usize = 500;
const VIDEO: &str = r"(?i)(?:视频|作品)\s*ID\s*[:：]\s*([1-9][0-9]{5,19})(?:\s|$|[，,；;])";
const PRODUCT_ID: &str = r"(?i)(?:挂车)?商品\s*ID\s*[:：]\s*([1-9][0-9]{5,19})(?:\s|$|[，,；;])";
const AUTHOR: &str = r"(?i)(?:抖音号(?:\s*ID)?|作者\s*ID)\s*[:：]\s*([^\s，,；;]+)";
fn labels(body: &str) -> String {
    body.lines()
        .filter(|line| {
            let mut rest = line.trim().to_owned();
            for pattern in [VIDEO, PRODUCT_ID, AUTHOR] {
                rest = regex(pattern).replace_all(&rest, "").into_owned();
            }
            rest.trim_matches([' ', '\t', ',', '，', ';', '；'])
                .is_empty()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn captures(body: &str, pattern: &str) -> BTreeSet<String> {
    regex(pattern)
        .captures_iter(body)
        .map(|c| c[1].to_owned())
        .collect()
}
pub(crate) fn ids_in(body: &str, links: &Value) -> BTreeSet<String> {
    let mut ids = captures(&labels(body), VIDEO);
    for link in array(links) {
        if let Ok(u) = Url::parse(text(link))
            && u.scheme() == "https"
            && [Some("www.douyin.com"), Some("douyin.com")].contains(&u.host_str())
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
            && let Some(c) = regex(r"^/video/([1-9][0-9]{5,19})/?$").captures(u.path())
        {
            ids.insert(c[1].into());
        }
    }
    ids
}
fn single(set: BTreeSet<String>, label: &str) -> Result<String> {
    if set.len() != 1 {
        Err(err(format!("素材行无法唯一核对{label}。")))
    } else {
        Ok(set.into_iter().next().unwrap())
    }
}
pub(crate) fn row_info(
    body: &str,
    links: &Value,
    product: &str,
    author: &str,
    bound_product: bool,
    bound_author: bool,
) -> Result<(String, bool)> {
    let videos = ids_in(body, links);
    let body = labels(body);
    let mut pids = captures(&body, PRODUCT_ID);
    if pids.is_empty() && bound_product {
        pids.insert(product.into());
    }
    let pid = single(pids, "商品 ID")?;
    let mut aids = captures(&body, AUTHOR);
    if aids.is_empty() && bound_author {
        aids.insert(author.into());
    }
    let aid = single(aids, "抖音号 ID")?;
    if aid != author {
        return Err(err("素材列表中的抖音号与请求不一致。"));
    }
    Ok((single(videos, "作品 ID")?, pid == product))
}
#[derive(Clone)]
pub(crate) struct Row {
    pub id: String,
    pub matches: bool,
    pub enabled: bool,
    pub selected: bool,
    pub raw: Value,
}
pub(crate) struct Page {
    pub value: Value,
    pub rows: Vec<Row>,
}
impl Page {
    pub fn ids(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.id.clone()).collect()
    }
}
pub(crate) trait Picker {
    fn sample(&mut self) -> Result<Page>;
    fn move_page(&mut self, direction: &str, prior: &[String]) -> Result<()>;
    fn choose(&mut self, id: &str, prior: &[String]) -> Result<()>;
}
pub(crate) fn read_all(
    picker: &mut impl Picker,
    expected: Option<&BTreeSet<String>>,
    choose: bool,
) -> Result<Vec<String>> {
    if choose && expected.is_none() {
        return Err(err("勾选前必须已经完整核对可选作品。"));
    }
    let mut seen = BTreeSet::new();
    let mut matching = BTreeSet::new();
    let mut pages = vec![];
    let mut page = picker.sample()?;
    if page.value["previous"] == true {
        return Err(err("请从素材列表第一页开始。"));
    }
    let total = page.value["total"].as_u64().unwrap_or(0) as usize;
    if total < 1 || choose && expected.is_some_and(|s| s.len() > CAP) {
        return Err(err("视频数量或账号素材上限不符。"));
    }
    loop {
        let here = page.ids();
        let set: BTreeSet<_> = here.iter().cloned().collect();
        if page.value["total"].as_u64() != Some(total as u64)
            || here.is_empty()
            || set.len() != here.len()
            || !seen.is_disjoint(&set)
            || seen.len() + here.len() > total
        {
            return Err(err("素材分页记录重复、缺失或总数发生变化。"));
        }
        seen.extend(set);
        pages.push(here.clone());
        for row in &page.rows {
            if row.selected && (!row.matches || !row.enabled) {
                return Err(err("选择器中已有本次范围之外的作品。"));
            }
            if !row.matches || !row.enabled {
                continue;
            }
            matching.insert(row.id.clone());
            if matching.len() > CAP {
                return Err(err("同一商品与抖音号匹配的作品超过平台 500 条上限。"));
            }
            if choose {
                if !expected.unwrap().contains(&row.id) {
                    return Err(err("素材库已变化，取消本次勾选。"));
                }
                if !row.selected {
                    picker.choose(&row.id, &here)?;
                }
            }
        }
        if seen.len() == total {
            if page.value["next"] == true {
                return Err(err("表尾总数与下一页状态不一致。"));
            }
            break;
        }
        if !truthy(&page.value["next"]) {
            return Err(err("缺少后续素材页或未能证明完整性。"));
        }
        picker.move_page("下一页", &here)?;
        page = picker.sample()?;
    }
    if expected.is_some_and(|e| *e != matching) {
        return Err(err("当前可选视频 ID 集合与之前核对的名单不同。"));
    }
    for prior in pages[..pages.len() - 1].iter().rev() {
        let current = picker.sample()?.ids();
        picker.move_page("上一页", &current)?;
        if picker.sample()?.ids() != *prior {
            return Err(err("回到第一页时素材顺序已变化。"));
        }
    }
    Ok(matching.into_iter().collect())
}
