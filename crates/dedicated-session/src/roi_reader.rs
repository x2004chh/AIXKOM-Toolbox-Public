//! Dedicated ROI DOM operations and typed durable ticket boundary.
use super::{
    plan_reader::{View, array, err, regex, text},
    *,
};
use chrono::{NaiveDate, NaiveDateTime};
pub const HOUR: f64 = 3600.0;
pub const LOG_HEADERS: [&str; 6] = [
    "操作时间",
    "操作类型",
    "操作内容",
    "操作人",
    "操作来源",
    "操作IP",
];
/// R8d/R15c must implement each operation atomically in Store, never preferences.
pub trait RoiTickets: Send + Sync {
    type Claim: Send;
    fn local_changes(&self, account: &str, plan: &str) -> Result<(f64, f64)>;
    fn create_preview(&self, account: &str, plan: &str, old: &str, target: &str) -> Result<String>;
    fn ticket(&self, ticket: &Value) -> Result<Ticket>;
    /// Re-read ticket, enforce one-hour lock and reserve submitting before page I/O.
    fn claim(&self, ticket: &str, fresh: &Value) -> Result<ClaimResult<Self::Claim>>;
    /// Compare reservation stamp before changing locks; unknown retains reservation.
    fn finish(&self, reservation: Self::Claim, state: &str, message: &str) -> Result<()>;
}
pub struct Ticket {
    pub token: String,
    pub account: String,
    pub plan: String,
    pub old: String,
    pub target: String,
    pub state: String,
    pub message: String,
}
pub enum ClaimResult<C> {
    Existing(Ticket),
    Skipped(Ticket),
    Claimed(C),
}
pub fn roi(value: &Value) -> Result<String> {
    let raw = if let Some(s) = value.as_str() {
        s.to_owned()
    } else {
        value.to_string()
    };
    let raw = raw.replace('_', "");
    let s = raw.trim();
    let s = s.strip_prefix('+').unwrap_or(s);
    let cap = regex(r"^([0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE]([+-]?[0-9]+))?$")
        .captures(s)
        .ok_or_else(|| err("综合营销 ROI 须为正数，最多保留两位小数。"))?;
    let mantissa = &cap[1];
    let exponent = cap
        .get(2)
        .map(|m| m.as_str().parse::<i32>())
        .transpose()
        .map_err(|_| err("综合营销 ROI 须为正数，最多保留两位小数。"))?
        .unwrap_or(0);
    let fraction = mantissa.split('.').nth(1).unwrap_or_default().len() as i32;
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Err(err("综合营销 ROI 须为正数，最多保留两位小数。"));
    }
    let shift = i64::from(exponent) - i64::from(fraction) + 2;
    let cents = if shift >= 0 {
        if digits.len() as i64 + shift > 28 {
            return Err(err("综合营销 ROI 须为正数，最多保留两位小数。"));
        }
        format!("{}{}", digits, "0".repeat(shift as usize))
    } else {
        let cut = (-shift) as usize;
        if cut >= digits.len() || !digits[digits.len() - cut..].bytes().all(|b| b == b'0') {
            return Err(err("综合营销 ROI 须为正数，最多保留两位小数。"));
        }
        digits[..digits.len() - cut].to_owned()
    };
    let padded = format!("{:0>3}", cents);
    Ok(format!(
        "{}.{}",
        padded[..padded.len() - 2]
            .parse::<u128>()
            .unwrap_or_default(),
        &padded[padded.len() - 2..]
    ))
}
fn timestamp(s: &str) -> Result<f64> {
    let s = s.replace('/', "-");
    let dt = NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S")
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(&s, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        })
        .ok_or_else(|| err("Invalid isoformat string"))?;
    Ok(dt.and_utc().timestamp() as f64 - 8.0 * HOUR)
}
fn event(entry: &Value) -> Result<(f64, &'static str, String)> {
    let (when, kind, content) = if entry.is_object() {
        (
            timestamp(text(&entry["time"]))?,
            text(&entry["type"]),
            text(&entry["content"]).to_owned(),
        )
    } else {
        let s = text(entry);
        let m = regex(r"^20[0-9]{2}[-/][0-9]{2}[-/][0-9]{2}\s+[0-9]{2}:[0-9]{2}:[0-9]{2}")
            .find(s)
            .ok_or_else(|| err("一条操作记录缺少完整时间。"))?;
        (timestamp(m.as_str())?, "", s[m.end()..].into())
    };
    if kind == "新建" {
        return Ok((when, "ignored", content));
    }
    let transition = "(?:→|->|改为|改至|调整为|调整至|修改后|调整后|变更后|更新后|新值)";
    let event=if regex(r"(?i)(操作|修改|更新|提交)\s*(?:(?:综合营销)?ROI\s*)?(失败|未成功)|已驳回").is_match(&content){if regex(transition).is_match(&content){"unknown"}else{"ignored"}}
    else if regex(r"(?i)ROI|投产比|投入产出比").is_match(&content){
        if regex("待生效|未生效|待审核|待确认|待执行|预计|拟调整").is_match(&content){"unknown"}else{
            let same=regex(r"(?i)(?:综合营销\s*ROI\s*目标|(?:目标\s*)?ROI)\s*[:：]?\s*([0-9]+(?:\.[0-9]+)?)\s*(?:→|->)\s*([0-9]+(?:\.[0-9]+)?)").captures(&content).is_some_and(|c|roi(&json!(&c[1])).ok()==roi(&json!(&c[2])).ok());
            if same{if regex(r"(?i)ROI|投产比|投入产出比").find_iter(&content).count()>1{"unknown"}else{"ignored"}}else if (["修改","编辑","调整"].contains(&kind)||regex("修改|变更|调整|更新|设置|编辑").is_match(&content))&&(regex(transition).is_match(&content)||regex("(操作|修改|更新|调整|变更|设置)成功|已生效").is_match(&content)){"roi"}else{"unknown"}
        }
    }else if regex(r"^\s*(?:(暂停|开启|恢复|删除)计划|修改(日预算|计划名称)|调整(日预算|预算)|添加素材|移除素材)\s*$").is_match(&content){"ignored"}else{"unknown"};
    Ok((when, event, content))
}
pub fn check_log(snapshot: &Value, plan: &str, now: f64) -> Result<(f64, bool)> {
    if snapshot["plan_id"] != plan {
        return Err(err("当前日志与所选计划 ID 不一致。"));
    }
    let account = text(&snapshot["account_id"]);
    if account.is_empty()
        || account.len() > 20
        || account.starts_with('0')
        || !account.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(err("请输入完整数字计划 ID。"));
    }
    let captured = snapshot["captured_at"].as_f64().unwrap_or(0.0);
    if !(0.0..60.0).contains(&(now - captured)) {
        return Err(err("未取得当前计划最新的日志快照。"));
    }
    let mut latest = 0.0_f64;
    let mut unclear = false;
    for entry in array(&snapshot["entries"]) {
        let (stamp, kind, _) = event(entry)?;
        if stamp > now + 1.0 {
            return Err(err("平台日志时间与当前时间不一致。"));
        }
        if kind == "roi" {
            latest = latest.max(stamp);
        } else if stamp > now - HOUR && kind == "unknown" {
            unclear = true;
        }
    }
    Ok((
        latest,
        snapshot["complete"] == true
            && snapshot["all_operations"] == true
            && snapshot["start"].as_f64().unwrap_or(f64::INFINITY) <= now - HOUR
            && snapshot["end"].as_f64().unwrap_or(0.0) >= captured.floor()
            && !unclear,
    ))
}
pub fn confirms(entry: &Value, since: f64, old: &str, target: &str) -> Result<bool> {
    let (when, kind, content) = event(entry)?;
    if kind != "roi" || when < since.floor() {
        return Ok(false);
    }
    for c in regex(r"(?i)综合营销\s*ROI\s*目标\s*[:：]?\s*([0-9]+(?:\.[0-9]+)?)\s*(?:→|->)\s*([0-9]+(?:\.[0-9]+)?)").captures_iter(&content) {
        let end = c.get(0).unwrap().end();
        if content[end..].chars().next().is_some_and(|ch| ch == '.' || ch.is_ascii_digit()) {
            continue;
        }
        if roi(&json!(&c[1]))? == old && roi(&json!(&c[2]))? == target {
            return Ok(true);
        }
    }
    Ok(false)
}
fn find(view: &View<'_, '_>, plan: &str) -> Result<()> {
    view.select()?;
    view.first(false)?;
    let mut seen = HashSet::new();
    loop {
        let p = view.stable(None)?;
        let ids = array(&p["rows"])
            .iter()
            .map(|r| text(&r["plan_id"]).to_owned())
            .collect::<Vec<_>>();
        if ids.iter().collect::<HashSet<_>>().len() != ids.len()
            || ids.iter().any(|s| seen.contains(s))
        {
            return Err(err("千川计划分页重复，请重新核对目标计划。"));
        }
        if ids.iter().any(|s| s == plan) {
            return Ok(());
        }
        if !qianchuan_domain::truthy(&p["next"]) {
            return Err(err("当前广告账户的计划列表未找到此完整计划 ID。"));
        }
        seen.extend(ids);
        view.call("next", Value::Null)?;
        view.stable(Some(&p["key"]))?;
    }
}
fn controls(view: &View<'_, '_>, plan: &str, op: &str, extra: Value) -> Result<Value> {
    let mut args = json!({"op":op,"plan":plan,"account":view.page.account});
    if let Some(o) = extra.as_object() {
        for (k, v) in o {
            args[k] = v.clone();
        }
    }
    let r = view.page.evaluate(include_str!("roi.js"), args)?;
    if let Some(message) = r["error"].as_str() {
        return Err(err(message));
    }
    Ok(r)
}
fn snapshot(view: &View<'_, '_>, plan: &str) -> Result<Value> {
    find(view, plan)?;
    view.call("open", json!({"plan":plan}))?;
    let raw = view.wait(4.0, true, || controls(view, plan, "sample", Value::Null))?;
    let rows = array(&raw["rows"]);
    let entries = rows
        .iter()
        .filter(|r| {
            array(r).len() == LOG_HEADERS.len()
                && regex(r"^20[0-9]{2}[-/][0-9]{2}[-/][0-9]{2}\s+[0-9]{2}:[0-9]{2}:[0-9]{2}$")
                    .is_match(text(&r[0]))
                && qianchuan_domain::truthy(&r[1])
                && qianchuan_domain::truthy(&r[2])
        })
        .map(|r| json!({"time":r[0],"type":r[1],"content":r[2]}))
        .collect::<Vec<_>>();
    let complete = raw["headers"] == json!(LOG_HEADERS)
        && (!entries.is_empty()
            && entries.len() == rows.len()
            && raw["totals"] == json!([rows.len()])
            || entries.is_empty()
                && (rows.is_empty()
                    || [
                        json!([["暂无数据"]]),
                        json!([["暂无记录"]]),
                        json!([["暂无操作记录"]]),
                    ]
                    .contains(&raw["rows"]))
                && raw["empty"] == true
                && [json!([]), json!([0])].contains(&raw["totals"]));
    let fields = &raw["fields"];
    let words = array(&raw["words"]);
    let idx = words.iter().position(|v| v == "当前周期：");
    let mut scope = idx.is_some_and(|i| {
        words.get(i + 1..i + 5)
            == Some([json!("~"), json!("操作内容"), json!("："), json!("操作人")].as_slice())
    }) && fields.as_object().is_some_and(|f| {
        f.len() == 3
            && ["请选择开始日期", "请选择结束日期", "请选择"]
                .iter()
                .all(|k| f.contains_key(*k))
    }) && fields["请选择"] == "";
    if scope {
        scope = words.iter().position(|v| v == "操作人").is_some_and(|i| {
            words.get(i + 1).is_none_or(|v| {
                [
                    "暂无数据",
                    "暂无记录",
                    "暂无操作记录",
                    "共 0 条记录",
                    LOG_HEADERS[0],
                ]
                .contains(&text(v))
                    || entries.first().is_some_and(|e| e["content"] == *v)
            })
        });
    }
    let (start, end) = match (
        timestamp(text(&fields["请选择开始日期"])),
        timestamp(text(&fields["请选择结束日期"])),
    ) {
        (Ok(s), Ok(e)) => (json!(s), json!(e + 86400.0 - 0.000001)),
        _ => (Value::Null, json!(0)),
    };
    Ok(
        json!({"account_id":view.page.account,"plan_id":plan,"current_roi":roi(&raw["current"])?,"entries":entries,"start":start,"end":end,"complete":complete,"all_operations":scope,"date_start":fields["请选择开始日期"],"date_end":fields["请选择结束日期"],"captured_at":view.page.session.clock.wall(),"editable":raw["editable"]}),
    )
}
#[derive(Debug)]
pub enum SubmissionError {
    NotSubmitted(Error),
    Unknown,
}
pub struct DedicatedRoi {
    pub session: Arc<Session>,
    pub expected: Option<String>,
}
impl DedicatedRoi {
    pub fn read(&self, plan: &str) -> Result<Value> {
        self.session
            .with_page(PLANS, self.expected.as_deref(), |page| {
                snapshot(&View::new(page, "计划视图", false)?, plan)
            })
    }
    pub fn submit(
        &self,
        account: &str,
        plan: &str,
        old: &str,
        target: &str,
    ) -> std::result::Result<(), SubmissionError> {
        if self
            .expected
            .as_deref()
            .is_some_and(|s| !s.is_empty() && s != account)
        {
            return Err(SubmissionError::NotSubmitted(err(
                "预览所属投放账户与当前选择不符，请重新核对计划。",
            )));
        }
        let mut attempted = false;
        let result = self.session.with_page(PLANS, Some(account), |page| {
            let view = View::new(page, "计划视图", false)?;
            let before = snapshot(&view, plan)?;
            let (latest, clear) = check_log(&before, plan, self.session.clock.wall())?;
            if !clear
                || latest > self.session.clock.wall() - HOUR
                || before["editable"] != true
                || before["current_roi"] != old
            {
                return Err(err("计划日志或 ROI 已改变，请重新预览。"));
            }
            view.call("close", json!({"plan":plan}))?;
            view.wait(5.0, true, || view.call("page", Value::Null))?;
            controls(&view, plan, "edit", Value::Null)?;
            let args = json!({"old":old,"target":target});
            view.wait(4.0, true, || controls(&view, plan, "ready", args.clone()))?;
            controls(&view, plan, "fill", args.clone())?;
            view.wait(4.0, true, || {
                controls(&view, plan, "can_save", args.clone())
            })?;
            attempted = true;
            controls(&view, plan, "save", args)?;
            let after = snapshot(&view, plan)?;
            let mut confirmed = false;
            for e in array(&after["entries"]) {
                confirmed |= confirms(
                    e,
                    before["captured_at"].as_f64().unwrap_or(0.0),
                    old,
                    target,
                )?;
            }
            if after["current_roi"] != target || !confirmed {
                return Err(err("计划未同时回显新 ROI 和本次修改日志。"));
            }
            Ok(())
        });
        result.map_err(|e| {
            if attempted {
                SubmissionError::Unknown
            } else {
                SubmissionError::NotSubmitted(e)
            }
        })
    }
}
