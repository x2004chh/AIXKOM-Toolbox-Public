//! Original ordered, single-decoded plan address proof. No general URL equivalence.
use serde_json::{Value, json};
use url::Url;
const KEYS: &str = "marGoal uniVideoTab overallPromViewTab smartBidType dataUpdateTime page pageSize sortType sortField searchOption searchValue costItemsOption adStatusFilterType costStatus customFilterType bpPage bpPageSize bpSortType adDetailTimeGranularity adDrawerTimeGranularity adDetailTab adDetailEffectDiagnosesCompetitive adDetailBreadcrumb adDetailCustomCreativePage adDetailCustomCreativePageSize adDetailCustomCreativeSortType adDetailCustomCreativeStatusFilterType adDrawerCustomCreativePage adDrawerCustomCreativePageSize adDrawerCustomCreativeSortType adDrawerCustomCreativeStatusFilterType adDrawerDetailTab adDrawerMaterialHavingCost adDrawerMaterialPage adDrawerMaterialPageSize adDrawerMaterialSearchData adDrawerMaterialSortField adDrawerMaterialSortType";
fn decode(s: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let h = char::from(bytes.next()?).to_digit(16)?;
            let l = char::from(bytes.next()?).to_digit(16)?;
            (h * 16 + l) as u8
        } else if b == b'+' {
            b' '
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}
fn ordered(s: &str) -> Option<Vec<(String, String)>> {
    s.split('&')
        .map(|p| {
            let (k, v) = p.split_once('=')?;
            if k.is_empty() {
                return None;
            }
            Some((decode(k)?, decode(v)?))
        })
        .collect()
}
pub fn plan(address: &str) -> Option<Value> {
    if address.chars().any(|c| c < ' ') {
        return None;
    }
    let u = Url::parse(address).ok()?;
    if u.scheme() != "https"
        || u.authority() != "qianchuan.jinritemai.com"
        || u.path() != "/overall-prom"
    {
        return None;
    }
    // Url normalizes default port/case; the original netloc check does not.
    if !address.starts_with("https://qianchuan.jinritemai.com/overall-prom") {
        return None;
    }
    let q = ordered(u.query().unwrap_or_default())?;
    let owners = q
        .iter()
        .filter(|(k, _)| k == "aavid")
        .map(|(_, v)| v.as_str())
        .collect::<Vec<_>>();
    if owners.len() != 1 || !crate::session::valid_id(owners[0]) {
        return None;
    }
    let f = if let Some(f) = u.fragment() {
        if f.is_empty() {
            return None;
        }
        let p = ordered(f.strip_prefix('?')?)?;
        if p.is_empty()
            || p.iter()
                .any(|(k, _)| !KEYS.split_whitespace().any(|key| key == k))
        {
            return None;
        }
        let tab = p
            .iter()
            .filter(|(k, _)| k == "overallPromViewTab")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>();
        if tab != ["plan"] && tab != ["product"] {
            return None;
        }
        p
    } else {
        vec![]
    };
    Some(json!([q, f]))
}
pub fn same(current: &str, target: &str) -> bool {
    current == target
        || plan(target).is_some_and(|p| plan(current) == Some(p))
        || target.starts_with("https://")
            && !target[8..].contains(['/', '?', '#'])
            && current == format!("{target}/")
}
pub fn probe(function: &str, args: &Value) -> bool {
    if ["list", "rowState", "planTab", "find", "edit"]
        .contains(&args["op"].as_str().unwrap_or_default())
    {
        return function == include_str!("editor_guard.js");
    }
    args["lookup"] == true
        && ["page", "filter", "filter_option", "detail"]
            .contains(&args["op"].as_str().unwrap_or_default())
        && function == include_str!("plans.js")
}
