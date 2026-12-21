use super::{api_text, hard_recovery, picker_recovery, read_recovery, stages};
use aixkom_contracts::public_reason;
use regex::RegexSet;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Default)]
pub struct Evidence<'a> {
    pub message: &'a str,
    pub reported: &'a str,
    pub kind: &'a str,
    pub category: &'a str,
    pub connection_error: bool,
    pub outcome_unknown: bool,
}
#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum WriteState {
    #[default]
    None,
    Unknown,
    Confirmed,
}
static CONDITIONS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
    r"无权限|没有.{0,12}权限|未授权访问|权限不足|无权访问|暂无.{0,12}权限",
    r"(?:广告账户|广告主|当前店铺|所选店铺).{0,20}(?:不一致|不符|改变|变更|不同|切换)|同一广告账户",
    r"任务结束后|另一项任务|另一份工具箱|正在核对|正在读取",r"尚未加载|正在加载|加载中|尚未就绪",
    r"请选择.{0,6}(?:目标)?店铺|选择店铺后",r"请选择.{0,8}广告账户|选择广告账户|选择目标广告账户",
    r"未能验证|无法验证|尚未验证|未能核实|无法核实|无法判断|未返回商家业务页面",
    r"(?:重新|需要|等待|尚未|未完成|完成(?:官方|专用)?|请先|请在.{0,10}完成)(?:登录|登陆)|(?:登录|登陆|会话)(?:已|已经)?(?:失效|过期)|请先在工具箱完成.{0,8}专用登录|请先登录|请先在专用窗口完成官方登录|验证码",
    r"被用户|被接管|已切换、关闭|已取消|尚未读取",r"完整|分页|未读全|截断|不完整|缺少完整|条数|尚未核实",
    r"(?i)网络|连接中断|连接超时|timed out",r"控件|缺少|按钮|未找到|选择器|搜索框|未提供|未能识别|未识别|无法识别|不可用|未能定位",
]).unwrap()
});
fn session(code: &str, shop: bool) -> Option<String> {
    let label = if shop { "抖店" } else { "千川" };
    let place = if shop {
        "目标店铺的商品管理"
    } else {
        "目标广告账户的乘方商品页"
    };
    Some(match code {
        "login_required" => format!("在工具箱的{label}专用窗口完成官方登录，再验证{place}。"),
        "login_verification" => {
            format!("请核对专用窗口是否已进入{place}，页面加载后再点登录验证。")
        }
        "shop_selection" => "在抖店专用窗口选择要读取的店铺，进入商品管理后再验证。".into(),
        "account_selection" => {
            "在千川专用窗口选择目标广告账户，进入「乘方 → 商品」后再验证。".into()
        }
        "permission_required" => if shop {
            "请切换到有该店铺商品管理权限的账号，再读取在售商品。"
        } else {
            "请确认当前千川账号有目标广告账户的操作权限，再继续。"
        }
        .into(),
        "page_loading" => format!("请稍候，待{place}加载完成后再验证。"),
        "account_mismatch" => if shop {
            "请在抖店专用窗口确认所选店铺，再重新读取。"
        } else {
            "请在千川专用窗口切换到本次使用的广告账户，再验证。"
        }
        .into(),
        "session_busy" => "等待当前专用窗口任务结束后，再继续这一步。".into(),
        _ => return None,
    })
}
/// Can describe previously recorded write outcomes without constructing or sending any write.
pub fn diagnostic(e: &Evidence<'_>, stage: &str, p: &Value, state: WriteState) -> Value {
    let state = if state == WriteState::None && e.outcome_unknown {
        WriteState::Unknown
    } else {
        state
    };
    let shop = match e.kind {
        "catalog" | "shop" => true,
        "qianchuan" => false,
        _ => {
            stage == "catalog"
                || stage == "background" && matches!(p["kind"].as_str(), Some("shop" | "catalog"))
        }
    };
    let read = matches!(
        stage,
        "catalog" | "accounts" | "lookup" | "product_view" | "background" | "import" | "naming"
    );
    let retry_read = if read {
        "retry_read"
    } else {
        "check_workbench"
    };
    let flags = CONDITIONS.matches(e.message);
    let reported = if e.reported.len() <= 64
        && e.reported
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase())
        && e.reported
            .bytes()
            .all(|c| c == b'_' || c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        e.reported
    } else {
        ""
    };
    let mut session_code = if shop && reported == "account_selection" {
        "shop_selection"
    } else {
        reported
    };
    if session(session_code, shop).is_none() {
        session_code = if flags.matched(0) {
            "permission_required"
        } else if flags.matched(1) {
            "account_mismatch"
        } else if stage == "background" && flags.matched(2) {
            "session_busy"
        } else if stage == "background" && flags.matched(3) {
            "page_loading"
        } else if stage == "background" && flags.matched(4) {
            "shop_selection"
        } else if !shop && stage == "background" && flags.matched(5) {
            "account_selection"
        } else if stage == "background" && flags.matched(6) {
            "login_verification"
        } else if flags.matched(7) {
            "login_required"
        } else {
            ""
        }
    }
    let session_recovery = session(session_code, shop);
    let (code, action, retry, recovery) = if state != WriteState::None {
        let (code, recovery) = match stage {
            "pause" => (
                "pause_unconfirmed",
                "在工具箱刷新暂停回执，核对这条计划的实际投放状态。",
            ),
            "roi" => (
                "roi_unconfirmed",
                "核对这条计划当前 ROI 和官方操作日志，再刷新回执。",
            ),
            "repair" => (
                "save_unconfirmed",
                "核对原计划中的目标抖音号和素材，再读取保存回执。",
            ),
            _ => (
                "receipt_unconfirmed",
                "在工具箱选择「核对回执」，按当前广告账户、商品和计划 ID 回读。",
            ),
        };
        (code, "reconcile", false, recovery)
    } else if matches!(
        e.category,
        "auth" | "permission" | "forbidden" | "rate_limit" | "quota" | "invalid_input" | "service"
    ) {
        let retry = matches!(e.category, "service" | "rate_limit");
        (
            e.category,
            if retry { retry_read } else { "check_workbench" },
            retry,
            api_text(e.category).1,
        )
    } else if let Some(r) = hard_recovery(reported) {
        (reported, "check_workbench", false, r)
    } else if let Some(r) = read_recovery(reported) {
        (
            reported,
            if stage == "draft" {
                "resume_batch"
            } else {
                retry_read
            },
            true,
            r,
        )
    } else if matches!(stage, "accounts" | "draft")
        && let Some(r) = picker_recovery(reported)
    {
        (
            reported,
            if stage == "draft" {
                "resume_batch"
            } else {
                "retry_read"
            },
            true,
            r,
        )
    } else if let Some(r) = session_recovery.as_deref() {
        (session_code, "check_workbench", true, r)
    } else if flags.matched(8) {
        (
            "interrupted",
            retry_read,
            true,
            "准备好后继续未完成的商品，已完成行会保留。",
        )
    } else if read && flags.matched(9) {
        (
            "incomplete_read",
            "retry_read",
            true,
            "核对当前账户、列表筛选和分页总数，重读这款商品。",
        )
    } else if e.connection_error || flags.matched(10) {
        (
            "connection",
            retry_read,
            true,
            "确认官方页面已加载，再继续当前步骤。",
        )
    } else if flags.matched(11) {
        let (action, r) = match stage {
            "catalog" | "lookup" | "product_view" => (
                "retry_read",
                "在工具箱重读当前范围。若页面仍缺少控件，可导入包含完整商品 ID 的商品表或计划明细。",
            ),
            "draft" | "publish" => (
                "resume_batch",
                "在工具箱查看这款商品的草稿，核对所选号和设置后重新预览。",
            ),
            _ if read => ("retry_read", "确认工具箱专用登录仍有效，重读未完成商品。"),
            _ => (
                "check_workbench",
                "在工具箱重新核对这条计划的当前状态和专用登录。",
            ),
        };
        ("official_control", action, true, r)
    } else if stage == "draft" {
        (
            "draft_unverified",
            "resume_batch",
            true,
            "核对这款的商品、抖音号、设置和草稿，再继续未发布商品。",
        )
    } else if matches!(stage, "naming" | "import") {
        (
            "invalid_input",
            "check_settings",
            true,
            "修正提示中的输入，再重新预览。",
        )
    } else if read {
        (
            "read_failed",
            "retry_read",
            true,
            "核对当前页面及账户后，重新读取。",
        )
    } else {
        (
            "needs_review",
            "check_workbench",
            true,
            "查看当前官方状态，核对设置后继续。",
        )
    };
    let ident = |k: &str| {
        p[k].as_str()
            .filter(|s| (6..=20).contains(&s.len()) && crate::valid_id(s))
            .unwrap_or("")
    };
    let reason = public_reason(e.message);
    json!({
        "code":code,
        "kind":if shop{"catalog"}else{"qianchuan"},
        "stage":stages(stage).unwrap_or("核对千川操作"),
        "product_id":ident("product_id"),
        "plan_id":ident("plan_id"),
        "reason":reason,
        "recovery":recovery,
        "retryable":retry,
        "next_action":action,
        "write_state":match state{WriteState::None=>"none",WriteState::Unknown=>"unknown",WriteState::Confirmed=>"confirmed"},
        "reported_code":reported,
        "evidence_level":if !reported.is_empty(){"structured"}else if reason!="当前步骤未取得可核实的结果。"{"recorded"}else{"unknown"},
    })
}
