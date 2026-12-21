//! Explanations of persisted evidence, never authorization or retry decisions.
use super::dedicated_workbench_batch::{array, text, truth};
use aixkom_dedicated_session::session::valid_id;
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use serde_json::{Value, json};
const PENDING: &[&str] = &["sending", "submitted", "unknown", "published_pause_pending"];
const READ: &[&str] = &[
    "browser_timeout",
    "navigation_timeout",
    "navigation_failed",
    "page_loading",
    "draft_read_unverified",
    "material_read_unverified",
    "author_picker_unverified",
    "product_search_unverified",
    "incomplete_read",
    "connection",
];
const EVENTS: &[&str] = &[
    "primary_dispatched",
    "conflict_detected",
    "conflict_confirmed",
    "conflict_cancelled",
    "confirmation_unverified",
    "receipt_timeout",
    "receipt_navigation",
    "receipt_multiple",
    "receipt_verified",
];
const GENERIC: &[&str] = &[
    "",
    "当前步骤未取得可核实的结果。",
    "未能完成本款草稿。",
    "未能核对官方草稿。",
    "官方页面状态待核对。",
    "请核对当前页面及账户后，重新读取。",
];
fn session(code: &str) -> Option<(&'static str, &'static str)> {
    Some(match code {
        "login_required" => (
            "官方登录已失效或需要完成登录。",
            "打开原账号的专用窗口完成登录，再继续未完成商品。",
        ),
        "login_verification" => (
            "工具尚未核实登录是否已进入商家业务页面。",
            "进入原广告账户的千川商品页，再点「重新核对状态」。",
        ),
        "account_mismatch" => (
            "当前广告账户与本批指定账户不一致。",
            "切回本批指定广告账户，核对身份后手动继续。",
        ),
        "account_selection" => (
            "尚未选定本批使用的广告账户。",
            "在千川选择本批指定的广告账户，再核对状态。",
        ),
        "shop_selection" => (
            "尚未核实目标店铺。",
            "在抖店选择原店铺并进入商品管理，再核对状态。",
        ),
        "permission_required" => (
            "当前账号没有该操作所需的权限。",
            "在官方后台核实目标广告账户及对应操作权限，权限可用后再继续。",
        ),
        "browser_closed" => (
            "专用浏览器已关闭，当前操作无法继续。",
            "重新打开专用窗口并核对原账户，再继续未完成商品。",
        ),
        "session_busy" => (
            "另一个任务或工具箱正在使用同一登录会话。",
            "等待该任务结束，或正常退出占用会话的旧窗口，再继续。",
        ),
        "picker_service_error" => (
            "官方选品服务返回错误，尚未取得可用结果。",
            "待官方选品服务恢复后，核对原账户并手动继续。",
        ),
        "material_scope_unverified" => (
            "读取素材期间，商品、抖音号或页面归属未能继续核实。",
            "核对当前商品、所选抖音号和素材面板，回到原商品后手动继续。",
        ),
        "draft_identity_mismatch" => (
            "草稿商品与本次要求的商品不一致。",
            "按完整商品 ID 返回本款草稿，重新核对后再继续。",
        ),
        _ => return None,
    })
}
fn read_cause(code: &str) -> &'static str {
    match code {
        "author_picker_unverified" => "所选抖音号名单或分页尚未读全。",
        "product_search_unverified" => "商品搜索结果、唯一商品行或勾选状态尚未核实。",
        "material_read_unverified" => "已定位本款和所选抖音号，但视频库仍在加载或尚未读到末尾。",
        "draft_read_unverified" => "草稿控件或回读字段尚未齐全。",
        "browser_timeout" => "专用浏览器没有在等待期限内返回结果。",
        "navigation_timeout" => "官方页面没有在等待期限内完成加载。",
        "navigation_failed" => "官方页面导航失败。",
        "page_loading" => "官方页面仍在加载或跳转。",
        "connection" => "页面读取遇到连接问题。",
        "incomplete_read" => "上一轮未能核实列表或分页的完整内容。",
        _ => "上一轮没有读全提交前需要核实的页面内容。",
    }
}
fn yes(v: &Value) -> bool {
    v == true || v.as_i64() == Some(1)
}
fn code(v: &Value) -> &str {
    let s = text(v);
    if !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        s
    } else {
        ""
    }
}
fn reason(v: &Value) -> String {
    aixkom_contracts::public_reason_with_fallback(&reason_input(v), "")
}
// qianchuan_errors.redact_text starts with str(value or ''). JSON containers
// retain Python repr punctuation, quotes and None/boolean spelling.
fn reason_input(v: &Value) -> String {
    if !truth(v) {
        return String::new();
    }
    if let Some(s) = v.as_str() {
        s.into()
    } else {
        python_repr(v)
    }
}
fn python_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let quote = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut result = String::from(quote);
            for c in s.chars() {
                match c {
                    '\\' => result.push_str("\\\\"),
                    '\n' => result.push_str("\\n"),
                    '\r' => result.push_str("\\r"),
                    '\t' => result.push_str("\\t"),
                    c if c == quote => {
                        result.push('\\');
                        result.push(c);
                    }
                    c if c.is_control() => {
                        let n = c as u32;
                        result.push_str(&if n <= 255 {
                            format!("\\x{n:02x}")
                        } else if n <= 65535 {
                            format!("\\u{n:04x}")
                        } else {
                            format!("\\U{n:08x}")
                        });
                    }
                    c => result.push(c),
                }
            }
            result.push(quote);
            result
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{}: {}", python_repr(&json!(k)), python_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
fn number_prefix<'a>(s: &'a str, prefix: &str, n: &str, suffix: &str) -> Option<&'a str> {
    s.strip_prefix(prefix)?
        .trim_start_matches(qianchuan_domain::whitespace)
        .strip_prefix(n)?
        .trim_start_matches(qianchuan_domain::whitespace)
        .strip_prefix(suffix)
}
fn original(mut s: &str) -> String {
    loop {
        let next = number_prefix(s, "自动重试已达", "3", "轮，本款已跳过。")
            .or_else(|| s.strip_prefix("当前页未读全，将自动重试。"))
            .or_else(|| number_prefix(s, "连续", "5", "款未能读取共用的千川页面，本批暂停。"))
            .or_else(|| s.strip_prefix("本批暂停。"))
            .or_else(|| s.strip_prefix("千川："))
            .or_else(|| s.strip_prefix("千川:"));
        if let Some(rest) = next {
            s = rest;
        } else {
            break;
        }
    }
    if GENERIC.contains(&s) {
        String::new()
    } else {
        s.into()
    }
}
// Literal alternatives with a bounded Unicode-character gap, matching the original regexes.
fn gap(s: &str, left: &str, right: &str, max: usize) -> bool {
    s.match_indices(left).any(|(at, _)| {
        let rest = &s[at + left.len()..];
        rest.match_indices(right)
            .any(|(end, _)| !rest[..end].contains('\n') && rest[..end].chars().count() <= max)
    })
}
fn contains_any(s: &str, values: &[&str]) -> bool {
    values.iter().any(|v| s.contains(v))
}
fn numbered(s: &str, prefix: &str, n: &str, suffix: &str) -> bool {
    s.match_indices(prefix)
        .any(|(at, _)| number_prefix(&s[at..], prefix, n, suffix).is_some())
}
fn legacy(s: &str) -> &'static str {
    if contains_any(
        s,
        &["投放即生效", "已开启托管授权", "没有已核实可用的所选号"],
    ) || ["未核实", "待核实"]
        .iter()
        .any(|r| gap(s, "授权状态", r, 12))
    {
        return "author_unverified";
    }
    if contains_any(
        s,
        &[
            "没有选中账号的投放授权",
            "要求申请新授权",
            "授权已过期",
            "授权已失效",
        ],
    ) || gap(s, "当前抖音号", "未授权", 10)
    {
        return "author_unavailable";
    }
    if ["开启", "关闭"].iter().any(|a| {
        ["开启", "关闭"].iter().any(|b| {
            gap(s, &format!("锁定为{a}"), &format!("要求{b}"), 12)
                || gap(s, &format!("锁定为{a}"), &format!("本次要求{b}"), 12)
        })
    }) || ["AIGC", "动态创意", "智能优惠券", "佣金"]
        .iter()
        .any(|r| gap(s, "不支持", r, 12))
    {
        return "setting_unsupported";
    }
    if contains_any(
        s,
        &["商品已下架", "商品为非卖品", "商品已删除", "本商品不可投放"],
    ) && !contains_any(s, &["是否", "未确认", "无法确认", "尚未确认"])
    {
        return "product_unavailable";
    }
    if s.contains("投放互斥") {
        return "delivery_conflict";
    }
    if contains_any(
        s,
        &["主页素材来源、筛选、分页或空态未核实", "主页素材未核实"],
    ) {
        return "material_unverified";
    }
    if s.contains("本次范围之外的作品")
        || numbered(s, "超过", "500", "条素材")
        || ["素材", "作品", "视频"].iter().any(|l| {
            ["范围之外", "不一致", "不符", "重复"]
                .iter()
                .any(|r| gap(s, l, r, 30))
                || s.match_indices(l).any(|(at, _)| {
                    let rest = &s[at + l.len()..];
                    rest.match_indices("超过").any(|(end, _)| {
                        rest[..end].chars().count() <= 30
                            && ["500", "上限"]
                                .iter()
                                .any(|r| gap(&rest[end..], "超过", r, 10))
                    })
                })
        })
    {
        return "material_mismatch";
    }
    if s.contains("当前页未读全，将自动重试")
        || numbered(s, "自动重试已达", "3", "轮")
        || numbered(s, "连续", "5", "款未能读取共用")
    {
        return "read_unverified";
    }
    if contains_any(
        s,
        &[
            "被用户",
            "用户暂停",
            "用户主动暂停",
            "已按你的要求暂停",
            "已按用户要求暂停",
            "手动暂停",
        ],
    ) {
        return "user_paused";
    }
    ""
}
fn out(
    category: &str,
    cause: &str,
    effect: &str,
    solution: &str,
    retry: &str,
    policy: &str,
    evidence: &str,
) -> Value {
    json!({"category":category,"cause":aixkom_contracts::public_reason(cause),"effect":aixkom_contracts::public_reason(effect),
        "solution":aixkom_contracts::public_reason(solution),"retry_kind":retry,"retry_policy":aixkom_contracts::public_reason(policy),"evidence_level":evidence})
}
fn matched<'a>(row: &'a Value, state: &'a Value) -> Option<(&'a Value, &'a Value)> {
    let attempt = &row["last_attempt"];
    let run = if truth(&row["attempt_run"]) {
        &row["attempt_run"]
    } else {
        &state["last_run"]
    };
    let item = if truth(&row["item_id"]) {
        &row["item_id"]
    } else {
        &row["name"]
    };
    if !item.is_string()
        || !truth(item)
        || !array(&run["item_ids"]).contains(item)
        || !attempt["run_id"].is_string()
        || !truth(&attempt["run_id"])
        || attempt["run_id"] != run["run_id"]
        || attempt.get("item_id").unwrap_or(item) != item
    {
        None
    } else {
        Some((attempt, run))
    }
}
fn events<'a>(row: &'a Value, state: &'a Value) -> Vec<&'a str> {
    let Some((attempt, _)) = matched(row, state) else {
        return vec![];
    };
    let codes: Vec<_> = array(&attempt["submission_events"])
        .iter()
        .map(|e| text(&e["code"]))
        .filter(|s| EVENTS.contains(s))
        .collect();
    let start = codes
        .iter()
        .rposition(|c| *c == "primary_dispatched")
        .unwrap_or(0);
    codes[start..].to_vec()
}
pub(super) fn row_guidance(row: &Value, supplied: Option<&Value>, state: &Value) -> Value {
    let detail = supplied.unwrap_or_else(|| {
        ["recorded_diagnostic", "last_diagnostic", "diagnostic"]
            .iter()
            .find_map(|k| row.get(k).filter(|v| truth(v)))
            .unwrap_or(&Value::Null)
    });
    let status = if truth(&row["status"]) {
        text(&row["status"])
    } else {
        text(&row["stage"])
    };
    let item = if truth(&row["item_id"]) {
        &row["item_id"]
    } else {
        &row["name"]
    };
    let reported = if !code(&detail["reported_code"]).is_empty() {
        code(&detail["reported_code"])
    } else {
        code(&row["error_code"])
    };
    let mut current = if !reported.is_empty() {
        reported.to_owned()
    } else {
        code(&detail["code"]).to_owned()
    };
    if current.is_empty() && truth(item) && item == &state["last_stop_item_id"] {
        current = code(&state["stop_code"]).into();
    }
    let why = [&row["raw_message"], &row["message"], &detail["reason"]]
        .into_iter()
        .map(reason)
        .find(|s| !GENERIC.contains(&s.as_str()))
        .unwrap_or_default();
    let mut original = original(&why);
    if original.is_empty() {
        original = self::original(&aixkom_contracts::public_reason_with_fallback(
            &reason_input(&detail["reason"]),
            "",
        ));
    }
    let merchant_pause = yes(&state["user_paused"])
        || state["stop_reason"] == "merchant_pause"
            && ["archived", "paused", "pause_requested"]
                .iter()
                .any(|k| yes(&state[k]));
    if current.is_empty() && !why.is_empty() {
        let inferred = diagnostic(
            &Evidence {
                message: &why,
                ..Default::default()
            },
            "draft",
            &Value::Null,
            WriteState::None,
        );
        let inferred = text(&inferred["code"]);
        if session(inferred).is_some() {
            current = inferred.into();
        }
    }
    let code = current.as_str();
    let evidence = if !reported.is_empty() || detail["evidence_level"] == "structured" {
        "structured"
    } else if !why.is_empty() {
        "recorded"
    } else {
        "unknown"
    };
    let plan = ["plan_id", "plan", "official_id"]
        .iter()
        .find_map(|k| row.get(k).filter(|v| truth(v)))
        .unwrap_or(&Value::Null);
    if ["published", "paused"].contains(&status) && plan.as_str().is_some_and(valid_id) {
        let paused = status == "paused";
        return out(
            if paused { "paused" } else { "published" },
            if paused {
                "计划已建立，并已核实暂停。"
            } else {
                "计划已建立，官方计划 ID 已核实。"
            },
            "本款已完成；不会再次创建。",
            if paused {
                "需要恢复投放时，在官方后台核对后操作。"
            } else {
                "无需处理，可查看计划投放结果。"
            },
            "none",
            "无需重试",
            "structured",
        );
    }
    let observed_events = events(row, state);
    if yes(&row["has_submission_evidence"])
        || PENDING.contains(&status)
        || ["published", "paused"].contains(&status)
        || truth(plan)
        || row.get("submitted").is_some_and(|v| !v.is_null())
        || yes(&row["has_receipt"])
        || ["unknown", "confirmed"].contains(&text(&detail["write_state"]))
    {
        let pause = status == "published_pause_pending" || code == "pause_unconfirmed";
        let mut cause = if pause {
            "计划已建立，但要求暂停后的官方状态尚未核实。"
        } else {
            "本款已有提交记录，尚未取得可核实的官方发布回执。"
        }
        .to_owned();
        let event = observed_events.last().copied().unwrap_or("");
        if !pause {
            if !event.is_empty() {
                cause = match event {
                    "primary_dispatched" => "已点击正式发布，尚未核实对应的官方计划 ID。",
                    "conflict_detected" => "官方出现投放互斥确认，最终发布结果尚未核实。",
                    "conflict_confirmed" => "已确认投放互斥，但尚未核实对应的官方计划 ID。",
                    "conflict_cancelled" => {
                        "本次曾取消互斥确认，但仍留有待核实提交记录，需要先核对官方结果。"
                    }
                    "confirmation_unverified" => {
                        "发布后的确认页面未能核实，尚未确认本款是否建立成功。"
                    }
                    "receipt_timeout" => "发布后等待官方回执超时，尚未核实对应的计划 ID。",
                    "receipt_navigation" => "发布后页面发生跳转，尚未核实对应的官方计划 ID。",
                    "receipt_multiple" => {
                        "发布后发现多个可能的计划 ID，尚未唯一确认本款对应的计划。"
                    }
                    _ => "已观察到发布回执，本款保存的结果仍需完成最终核实。",
                }
                .into();
                if ["receipt_timeout", "receipt_navigation", "receipt_multiple"].contains(&event)
                    && observed_events.contains(&"conflict_confirmed")
                {
                    cause = "已确认投放互斥。".to_owned() + &cause;
                }
            } else if contains_any(&original, &["唯一", "未匹配", "多条", "不一致"]) {
                cause = "本款已有提交记录，但回读未能唯一匹配到对应的官方计划。".into();
            }
        }
        if !original.is_empty() && !GENERIC.contains(&original.as_str()) && event.is_empty() {
            cause.push_str(" 相关记录：");
            cause.push_str(&original);
        }
        let recovery = session(code)
            .map(|(_, s)| format!("{s} 然后核对本款回执。"))
            .unwrap_or("点击「核对回执」，确认对应官方计划及其当前状态。".into());
        return out(
            if pause {
                "pause_pending"
            } else {
                "receipt_pending"
            },
            &cause,
            if pause {
                "已保留提交记录；不重复创建本商品计划，也不重复切换暂停开关。"
            } else {
                "已保留本款提交记录，并暂缓同商品再次发布。"
            },
            &recovery,
            "receipt_only",
            "仅核对回执，不重新提交",
            "structured",
        );
    }
    if yes(&row["blocked_by_receipt"]) {
        return out(
            "held_by_receipt",
            "同商品另一个任务的提交结果尚未核实。",
            "已暂缓本款，避免同一商品重复建立计划。",
            "先核对同商品已有提交的回执，再决定是否继续本款。",
            "receipt_only",
            "先核对已有回执，暂不重新提交",
            "structured",
        );
    }
    if yes(&row["merchant_excluded"]) || why.starts_with("本商品已加入排除清单") {
        return out(
            "excluded",
            "本商品在排除清单中。",
            "本次不会为它建立新计划。",
            "确需投放时，先在商品清单取消排除，再重新查漏。",
            "none",
            "取消排除后再处理",
            if yes(&row["merchant_excluded"]) {
                "structured"
            } else {
                "recorded"
            },
        );
    }
    let outcome = text(&row["product_outcome"]);
    let mut category = if ["product_unavailable", "product_no_match"].contains(&outcome) {
        outcome
    } else if [
        "product_unavailable",
        "product_no_match",
        "delivery_conflict",
    ]
    .contains(&status)
    {
        status
    } else {
        ""
    };
    if category.is_empty() {
        category = if READ.contains(&code) {
            "read_unverified"
        } else if session(code).is_some() {
            "session"
        } else if code == "author_grant_required" {
            "author_unavailable"
        } else if [
            "product_unavailable",
            "product_no_match",
            "delivery_conflict",
            "setting_unsupported",
            "material_mismatch",
        ]
        .contains(&code)
        {
            code
        } else {
            ""
        };
    }
    if category.is_empty() {
        category = legacy(&why);
    }
    if category == "delivery_conflict" {
        let choice = matched(row, state).and_then(|(a, r)| {
            a["accept_delivery_conflicts"]
                .as_bool()
                .filter(|v| r["accept_delivery_conflicts"].as_bool() == Some(*v))
        });
        let cancelled = observed_events
            .iter()
            .rev()
            .find(|e| ["conflict_confirmed", "conflict_cancelled"].contains(e))
            .is_some_and(|s| *s == "conflict_cancelled");
        let cause = match choice {
            Some(true) => if cancelled {
                "本次已记录允许处理投放互斥，但后续官方互斥确认实际被取消。"
            } else {
                "本次已记录允许处理投放互斥，但官方互斥确认尚未完成。"
            }
            .into(),
            Some(false) => "本次记录为不自动处理投放互斥，官方要求单独确认冲突。".into(),
            None => format!(
                "{}未保存当时的开关记录，不能确认当次选择。",
                if why.contains("取消") {
                    "历史记录显示互斥确认曾取消。"
                } else {
                    "历史记录显示官方要求确认投放互斥。"
                }
            ),
        };
        return out(
            category,
            &cause,
            "本款保留为互斥待处理，尚未确认发布。",
            "查看冲突计划和订单的影响，再按本批「互斥也直接发布」设置处理本款，或保留已有投放并跳过。",
            "manual_review",
            "互斥确认完成后仍需核对发布回执",
            if choice.is_some() {
                "structured"
            } else {
                "recorded"
            },
        );
    }
    if category == "session" {
        let (cause, solution) = session(code).unwrap();
        return out(
            category,
            &format!(
                "上次核对：{}",
                if original.is_empty() {
                    cause
                } else {
                    &original
                }
            ),
            "本款已保留，未自动继续操作。",
            solution,
            "manual_continue",
            "恢复原会话并核实后手动继续",
            evidence,
        );
    }
    if category == "read_unverified" {
        let activity = &state["activity"];
        let scheduled = status == "needs_draft"
            && !merchant_pause
            && truth(activity)
            && (yes(&row["auto_retry_scheduled"])
                || truth(item)
                    && item == &activity["item_id"]
                    && ["deferred", "retry_wait"].contains(&text(&activity["phase"]))
                || array(&activity["retry_item_ids"]).contains(item));
        let exhausted = yes(&row["auto_retry_exhausted"]) || why.starts_with("自动重试已达 3 轮");
        let shared = why.starts_with("连续 5 款未能读取共用的千川页面");
        let effect = if merchant_pause {
            if yes(&state["pause_requested"]) {
                "已收到暂停请求，正在收尾当前操作；本款读取未完成，已保留。"
            } else {
                "本批已按你的操作暂停，本款读取未完成，已保留等待恢复。"
            }
        } else if exhausted {
            "上次已完成 3 轮自动重试并跳过本款。"
        } else if shared {
            if truth(activity) {
                "上次因连续 5 款读取共用页面失败而暂停，当前运行会重新核对。"
            } else {
                "连续 5 款读取共用页面失败，整批已暂停。"
            }
        } else if scheduled {
            "已将本款保留在当前运行的有限重试队列中。"
        } else if state.get("activity").is_some() && !truth(activity) {
            "本款读取未完成，已保留待处理；当前没有运行中的自动重试。"
        } else {
            "本款读取未完成，已保留；现有记录不能证明正在自动重试。"
        };
        return out(
            category,
            &format!(
                "上次核对：{}",
                if original.is_empty() {
                    read_cause(code)
                } else {
                    &original
                }
            ),
            effect,
            if exhausted || status == "product_failed" {
                "待官方页面恢复后，选择「仅重试失败商品」重新处理本款。"
            } else {
                "恢复本批后，仅对本次确认范围内且尚未提交的商品继续读取；已提交款只核对回执。"
            },
            if merchant_pause {
                "manual_continue"
            } else if scheduled && !exhausted && !shared {
                "auto_limited"
            } else {
                "manual_retry"
            },
            if scheduled && !exhausted && !shared {
                "当前批次内有限重试，最多追加 3 轮"
            } else {
                "恢复或手动重试后再处理，不会无限重跑"
            },
            evidence,
        );
    }
    if ["product_unavailable", "product_no_match"].contains(&category) {
        let unavailable = category == "product_unavailable";
        return out(
            category,
            &format!(
                "上次核对：{}",
                if !original.is_empty() {
                    &original
                } else if unavailable {
                    "官方明确返回本商品不可投放。"
                } else {
                    "完整商品范围未找到该商品。"
                }
            ),
            "已跳过本款，没有继续创建计划。",
            if unavailable {
                "先在抖店恢复商品的可售、可投状态，再仅重试本款。"
            } else {
                "核对完整商品 ID、所属店铺和投放账户，确认商品存在后仅重试本款。"
            },
            "manual_after_fix",
            "商品条件修正后再重试",
            if why.is_empty() {
                "structured"
            } else {
                evidence
            },
        );
    }
    if category == "author_unavailable" {
        return out(
            category,
            &format!(
                "上次核对：{}",
                if original.is_empty() {
                    "所选抖音号缺少本款商品的有效投放授权。"
                } else {
                    &original
                }
            ),
            "本款已保留或跳过，未使用未确认的授权继续创建。",
            "在千川核实该抖音号对本商品的授权；授权有效后仅重试本款，或改选有授权的抖音号。",
            "manual_after_fix",
            "授权可用后再重试",
            evidence,
        );
    }
    if category == "author_unverified" {
        return out(
            category,
            "上次未能核实该抖音号的有效授权；“投放即生效/已开启托管授权”的文案本身不能证明未授权。",
            "本款已保留或跳过，未继续创建。",
            "用当前版本仅重试本款，重新核对该号自己的勾选框和授权状态。",
            "manual_retry",
            "重新核实授权状态，不自动申请新授权",
            "recorded",
        );
    }
    if category == "setting_unsupported" {
        return out(
            category,
            &format!(
                "上次核对：{}",
                if original.is_empty() {
                    "本批要求的设置与官方允许值不一致。"
                } else {
                    &original
                }
            ),
            "本款设置核对未通过，没有继续提交。",
            "将提示中的设置改为官方允许值，或选用支持所需设置的投放账号，再仅重试本款。",
            "manual_after_fix",
            "设置一致后再重试",
            evidence,
        );
    }
    if category == "material_mismatch" {
        return out(
            category,
            &format!(
                "上次核对：{}",
                if original.is_empty() {
                    "素材归属、选中内容或数量与本款要求不一致。"
                } else {
                    &original
                }
            ),
            "素材范围或数量校验未通过，本款没有继续提交。",
            "核对本商品、所选抖音号和已选作品，修正不属于本次范围的素材或超限数量，再仅重试本款。",
            "manual_after_fix",
            "素材范围和数量一致后再重试",
            evidence,
        );
    }
    if category == "material_unverified" {
        return out(
            category,
            "旧记录只说主页素材的来源、筛选、分页或空态未核实，没有记录具体是哪一项。",
            "本款素材核对未通过，已保留或跳过。",
            "用当前版本仅重读本款视频列表，取得具体原因后再处理。",
            "manual_review",
            "先重新核实本款，不能把未读全当作没有视频",
            "unknown",
        );
    }
    if category == "user_paused"
        || ["user_paused", "user_cancelled", "paused_by_user"].contains(&code)
        || ["ready", "needs_draft"].contains(&status) && category.is_empty() && merchant_pause
    {
        if yes(&state["pause_requested"]) {
            return out(
                "user_pausing",
                "本批已收到你的暂停请求。",
                "正在收尾当前操作，其余尚未处理商品不会继续发布。",
                "等待暂停完成；需要继续时恢复本批，已有提交记录先核对回执。",
                "manual_continue",
                "暂停完成后由你决定是否继续",
                "structured",
            );
        }
        return out(
            "user_paused",
            "本批已按你的操作暂停。",
            "已保留完成结果和未完成商品，当前不会继续创建。",
            "准备好后继续本批；有提交记录的款先核对回执。",
            "manual_continue",
            "由你继续后再处理",
            if !code.is_empty() || merchant_pause {
                "structured"
            } else {
                "recorded"
            },
        );
    }
    if status == "skipped"
        && ["所选抖音号都已在", "本次所选抖音号均无需"]
            .iter()
            .any(|p| why.starts_with(p))
    {
        return out(
            "already_covered",
            "上次核对时，所选抖音号已有计划覆盖。",
            "已跳过重复创建。",
            "需要更新现有计划时，进入原计划处理。",
            "none",
            "无需重复创建",
            "recorded",
        );
    }
    if status == "ready" && code.is_empty() {
        return out(
            "ready",
            "本款在待处理队列中。",
            "尚未开始本款发布。",
            "确认本批商品范围和设置后继续；进度会逐款更新。",
            "manual_continue",
            "按本批确认范围继续",
            "structured",
        );
    }
    out(
        "unknown",
        &format!(
            "现有记录不足以确定具体原因。{}",
            if original.is_empty() {
                String::new()
            } else {
                format!(" 上次只记录：{original}")
            }
        ),
        if status == "product_failed" {
            "本款已跳过，详细根因尚未保留。"
        } else {
            "本款仍待核对；不能据此确认已发布或可直接重试。"
        },
        "查看本款诊断详情；若旧记录仍无细节，在核对无提交记录后，仅重新检查本款。",
        "manual_review",
        "先核实原因，不自动重发",
        "unknown",
    )
}
