#![forbid(unsafe_code)]
use qc_text::*;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
pub fn state(text: &str) -> &'static str {
    match header(text).as_str() {
        "已暂停" | "暂停" | "系统暂停" | "disable" | "paused" | "systemdisable"
        | "quotadisable" => "paused",
        "已删除" | "删除" | "delete" | "deleted" | "statusdelete" => "deleted",
        "已终止" | "已完成" | "已结束" | "frozen" | "timedone" => "ended",
        "开启" | "已开启" | "投放中" | "推广中" | "投放中学习中" | "审核中" | "新建审核中"
        | "修改审核中" | "待投放" | "未开始" | "已创建" | "预算不足" | "deliveryok" | "audit"
        | "reaudit" | "enable" | "noschedule" | "offlinebalance" | "offlinebudget"
        | "timenoreach" | "create" => "current",
        _ => "unknown",
    }
}
pub fn compare(rows: &[[String; 4]], ambiguous: &[String]) -> (String, String) {
    if rows.is_empty() {
        return if ambiguous.is_empty() {
            (
                "absent".into(),
                "仅在这份关系表内未见该商品。范围取决于导出的账户、日期、状态和页数".into(),
            )
        } else {
            let mut reasons = ambiguous.to_vec();
            reasons.sort();
            (
                "review".into(),
                format!("表中含{}，无法确定该商品是否在其范围内", reasons.join("、")),
            )
        };
    }
    let mut plans = BTreeMap::new();
    for [plan, owner, state, mall] in rows {
        let (states, malls) = plans
            .entry((plan, owner))
            .or_insert_with(|| (BTreeSet::new(), BTreeSet::new()));
        states.insert(state.as_str());
        malls.insert(mall.as_str());
    }
    let mut matched = false;
    let mut notes = BTreeSet::new();
    for ((plan, _), (s, m)) in plans {
        if plan.is_empty() {
            notes.insert("有商品行缺少计划 ID");
            continue;
        }
        if s.contains("deleted") || s.contains("ended") {
            notes.insert(if s.iter().all(|k| matches!(*k, "deleted" | "ended")) {
                "有已删除或结束的历史计划"
            } else {
                "同一计划出现历史和其他状态"
            });
            continue;
        }
        if s.contains("unknown") || s.contains("current") && s.contains("paused") {
            notes.insert("计划状态未知或记录不一致");
            continue;
        }
        matched = true;
        if s.contains("paused") {
            notes.insert("有关联计划已暂停");
        }
        if s.contains("unreported") {
            notes.insert("未披露计划状态");
        }
        notes.insert(if m.contains("yes") {
            "表中标记可投商城"
        } else if m.len() == 1 && m.contains("no") {
            "表中标记不可投商城"
        } else {
            "商城资格待核对"
        });
    }
    let (status, prefix) = if matched {
        ("matched", "表内已关联。")
    } else {
        ("review", "请核对。")
    };
    (
        status.into(),
        format!(
            "{prefix}{}",
            notes.into_iter().collect::<Vec<_>>().join("，")
        ),
    )
}
