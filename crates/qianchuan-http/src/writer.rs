//! Closed, single-attempt official writes. Creating also publishes the plan.
use crate::{
    Ctx,
    http::{Error, Reader},
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime};
#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const NET_ROI: &str = "AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI";
#[derive(Clone, Copy)]
pub(crate) enum WriteEndpoint {
    Create,
    Pause,
    Roi,
}
impl WriteEndpoint {
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Create => "overall_video/create",
            Self::Pause => "uni_promotion/ad/status/update",
            Self::Roi => "uni_promotion/ad/roi2_goal/update",
        }
    }
}
/// Contains only locally authored or scrubbed public messages, never raw transport errors.
pub struct WriteError {
    pub rejected: bool,
    pub message: String,
}
impl std::fmt::Debug for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteError")
            .field("rejected", &self.rejected)
            .finish_non_exhaustive()
    }
}
impl WriteError {
    pub(crate) fn rejected(message: &str) -> Self {
        Self {
            rejected: true,
            message: message.into(),
        }
    }
    pub(crate) fn unknown(message: &str) -> Self {
        Self {
            rejected: false,
            message: message.into(),
        }
    }
    pub(crate) fn platform(e: Error) -> Self {
        if e.business_code
            .is_some_and(|c| c.to_string().starts_with('4') || matches!(c, 61002 | 61003))
        {
            Self::rejected(&e.message)
        } else {
            Self::unknown("未取得平台写入回执，请先刷新计划核对结果。")
        }
    }
}
pub struct Writer {
    reader: Arc<Reader>,
    now: f64,
}
impl Ctx {
    pub fn writer(&self) -> Writer {
        Writer {
            reader: self.reader.clone(),
            now: self.action_now(),
        }
    }
}
pub(crate) fn numeric_id(value: &Value, label: &str) -> Result<i64, WriteError> {
    let s = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
        _ => return Err(WriteError::rejected(&format!("{label}必须是数字 ID。"))),
    };
    if s.is_empty() || s.len() > 19 || !s.bytes().all(|c| c.is_ascii_digit()) {
        return Err(WriteError::rejected(&format!(
            "{label}必须是有效的数字 ID。"
        )));
    }
    s.parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| WriteError::rejected(&format!("{label}超出平台 ID 范围。")))
}
// Normalized decimal coefficient/exponent without converting the coefficient to f64.
fn decimal(s: &str) -> Option<(String, i32)> {
    let s = s.trim();
    let s = s.strip_prefix('+').unwrap_or(s);
    let mut exp = s.split(['e', 'E']);
    let base = exp.next()?;
    let exponent = exp
        .next()
        .map(str::parse::<i32>)
        .transpose()
        .ok()?
        .unwrap_or(0);
    if exp.next().is_some() {
        return None;
    }
    let mut parts = base.split('.');
    let whole = parts.next()?;
    let fraction = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return None;
    }
    let raw = format!("{whole}{fraction}");
    if raw.is_empty() || !raw.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let digits = raw.trim_start_matches('0');
    let shortened = digits.trim_end_matches('0');
    if shortened.is_empty() {
        return None;
    }
    Some((
        shortened.into(),
        exponent
            .checked_sub(fraction.len() as i32)?
            .checked_add((digits.len() - shortened.len()) as i32)?,
    ))
}
pub(crate) fn number(value: &Value, label: &str, exact: bool) -> Result<f64, WriteError> {
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    let parsed = decimal(&text);
    let n = text.trim().parse::<f64>().ok();
    if let (Some((digits, exp)), Some(n)) = (parsed, n)
        && exp >= -2
        && (digits.len() as i64 + i64::from(exp) + 2) <= 28
        && n.is_finite()
        && n > 0.
        && (!exact || decimal(&n.to_string()) == Some((digits, exp)))
    {
        return Ok(n);
    }
    Err(WriteError::rejected(&format!(
        "{label}请输入正数，最多保留两位小数。"
    )))
}
pub(crate) fn schedule(settings: &Value, now: f64) -> Result<Value, WriteError> {
    let start = &settings["start_date"];
    let end = &settings["end_date"];
    if [start, end]
        .iter()
        .all(|v| v.is_null() || v.as_str() == Some(""))
    {
        return Ok(json!({"video_schedule_type":"SCHEDULE_FROM_NOW"}));
    }
    let parse = |v: &Value| {
        v.as_str().and_then(|s| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()
                .filter(|d| d.to_string() == s)
        })
    };
    let (Some(first), Some(last)) = (parse(start), parse(end)) else {
        return Err(WriteError::rejected(
            "请同时填写开始和结束日期，格式为 YYYY-MM-DD。",
        ));
    };
    let today = DateTime::from_timestamp(now.floor() as i64, 0)
        .unwrap()
        .with_timezone(&FixedOffset::east_opt(28800).unwrap())
        .date_naive();
    if first < today {
        return Err(WriteError::rejected("投放开始日期不能早于北京时间今天。"));
    }
    if last < first {
        return Err(WriteError::rejected("投放结束日期不能早于开始日期。"));
    }
    Ok(json!({"video_schedule_type":"SCHEDULE_START_END","start_time":start,"end_time":end}))
}
pub(crate) fn modified_at(plan: &Value) -> f64 {
    let v = &plan["modify_time"];
    if v == &Value::Bool(true) {
        return 1.;
    }
    if let Some(n) = v.as_f64().filter(|n| *n > 0. && *n < 1e11) {
        return n;
    }
    v.as_str().and_then(parse_time).unwrap_or(0.)
}
fn parse_time(s: &str) -> Option<f64> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.timestamp_millis() as f64 / 1000.)
        .or_else(|| {
            ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d"]
                .iter()
                .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
                .map(|t| t.and_utc().timestamp_millis() as f64 / 1000. - 28800.)
                .or_else(|| {
                    NaiveDate::parse_from_str(s, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .map(|t| t.and_utc().timestamp() as f64 - 28800.)
                })
        })
}
impl Writer {
    pub(crate) fn roi_last_changed(&self, plan: &Value, now: f64) -> Result<f64, Error> {
        let plan = numeric_id(plan, "计划").map_err(|e| Error {
            category: "invalid_input",
            ..Error::local(&e.message)
        })?;
        let end = DateTime::from_timestamp(now.floor() as i64, 0)
            .unwrap()
            .with_timezone(&FixedOffset::east_opt(28800).unwrap());
        let start = end - chrono::Duration::hours(1);
        let mut seen = std::collections::HashSet::new();
        let mut expected = None;
        let mut latest = 0f64;
        for page in 1.. {
            let data=self.reader.read(crate::http::Endpoint::Logs,&json!({"advertiser_id":self.reader.advertiser.parse::<i64>().unwrap(),"object_type":"AD","object_id":plan,"page_size":20,"start_time":start.format("%Y-%m-%d %H:%M:%S").to_string(),"end_time":end.format("%Y-%m-%d %H:%M:%S").to_string(),"page":page})).map_err(|_|Error::local("暂时无法取得该计划的操作日志。"))?;
            let meta = &data["page_info"];
            let rows = data["logs"]
                .as_array()
                .filter(|_| meta.is_object() && meta["page"] == page)
                .ok_or_else(|| Error::local("平台操作日志分页不完整。"))?;
            let (Some(count), Some(pages)) =
                (meta["total_number"].as_u64(), meta["total_page"].as_u64())
            else {
                return Err(Error::local("平台操作日志总数或页数不一致。"));
            };
            if pages != count.div_ceil(20) && !(count == 0 && pages == 1)
                || expected.is_some_and(|c| c != count)
            {
                return Err(Error::local("平台操作日志总数或页数不一致。"));
            }
            expected = Some(count);
            for (i, row) in rows.iter().enumerate() {
                let log = &row["log_id"];
                if !qianchuan_domain::truthy(log) && pages > 1 {
                    return Err(Error::local("跨页操作日志缺少日志 ID。"));
                }
                let key = if qianchuan_domain::truthy(log) {
                    format!("id:{log}")
                } else {
                    format!("row:{i}")
                };
                if !seen.insert(key) {
                    return Err(Error::local("平台操作日志翻页重复。"));
                }
                latest = latest.max(last_log(
                    row,
                    plan,
                    start.timestamp() as f64,
                    end.timestamp() as f64,
                    &Value::Null,
                )?);
            }
            if page as u64 >= pages {
                if seen.len() as u64 != count {
                    return Err(Error::local("平台操作日志未全部返回。"));
                }
                return Ok(latest);
            }
            if rows.is_empty() {
                return Err(Error::local("平台操作日志提前结束。"));
            }
        }
        unreachable!()
    }
    pub fn create(
        &self,
        product: &Value,
        accounts: &[Value],
        videos: &Value,
        settings: &Value,
        name: &str,
    ) -> Result<String, WriteError> {
        let product = numeric_id(product, "商品")?;
        if name.trim().is_empty() {
            return Err(WriteError::rejected("计划名称不能为空。"));
        }
        let Some(object) = settings.as_object() else {
            return Err(WriteError::rejected("请填写计划预算和 ROI。"));
        };
        let extra: Vec<_> = object
            .keys()
            .filter(|k| {
                !matches!(
                    k.as_str(),
                    "roi" | "budget" | "commission" | "aigc" | "start_date" | "end_date"
                )
            })
            .cloned()
            .collect();
        if !extra.is_empty() {
            return Err(WriteError::rejected(&format!(
                "当前创编暂不支持这些设置：{}",
                extra.join("、")
            )));
        }
        for (k, label) in [("commission", "含达人佣金出价"), ("aigc", "AIGC 动态创意")] {
            if settings.get(k).is_some_and(|v| !v.is_boolean()) {
                return Err(WriteError::rejected(&format!(
                    "{label}须明确选择开启或关闭。"
                )));
            }
        }
        let mut delivery = json!({"smart_bid_type":"SMART_BID_CUSTOM","deep_external_action":NET_ROI,"roi2_goal":number(&settings["roi"],"综合营销 ROI",true)?,"budget":number(&settings["budget"],"日预算",true)?,"no_aweme_id":false,"enable_aigc_creative":settings.get("aigc").unwrap_or(&Value::Bool(false)),"overall_cost_items":{"alliance_commision_switch":settings.get("commission").unwrap_or(&Value::Bool(false)),"star_task_material_switch":false}});
        delivery
            .as_object_mut()
            .unwrap()
            .extend(schedule(settings, self.now)?.as_object().unwrap().clone());
        if accounts.is_empty() {
            return Err(WriteError::rejected("请先选择此商品可投的抖音号。"));
        }
        let mut selected = Vec::new();
        for a in accounts {
            let a = numeric_id(a, "抖音号")?;
            if !selected.contains(&a) {
                selected.push(a);
            }
        }
        if selected.len() > 30 {
            return Err(WriteError::rejected("每个商品最多可选 30 个抖音号。"));
        }
        let materials = videos.as_object().ok_or_else(|| {
            WriteError::rejected("请按抖音号提供主页作品 ID，暂无作品可传空列表。")
        })?;
        let mut by_owner = std::collections::HashMap::new();
        let mut owners = std::collections::HashMap::new();
        for (raw, rows) in materials {
            let owner = numeric_id(&json!(raw), "素材所属抖音号")?;
            if !selected.contains(&owner) || by_owner.contains_key(&owner) {
                return Err(WriteError::rejected("素材须对应本次选择的唯一抖音号。"));
            }
            let rows = rows
                .as_array()
                .ok_or_else(|| WriteError::rejected("主页视频须以作品 ID 列表传入。"))?;
            let mut items = Vec::new();
            for v in rows {
                let id = numeric_id(v, "主页作品")?;
                if let Some(previous) = owners.insert(id, owner) {
                    if previous != owner {
                        return Err(WriteError::rejected("同一主页作品不能挂到不同抖音号。"));
                    }
                    continue;
                }
                items.push(json!({"aweme_item_id":id}));
            }
            by_owner.insert(owner, items);
        }
        let creatives: Vec<_> = selected
            .into_iter()
            .map(|a| {
                let mut row = json!({"product_id":product,"aweme_uid":a});
                if let Some(items) = by_owner.get(&a).filter(|a| !a.is_empty()) {
                    row["video_material"] = json!(items);
                }
                row
            })
            .collect();
        let data=self.reader.write_once(WriteEndpoint::Create,json!({"name":name.trim(),"marketing_goal":"VIDEO_PROM_GOODS","product_ids":[product],"delivery_setting":delivery,"multi_product_creative_list":creatives}))?;
        numeric_id(&data["ad_id"], "新建计划")
            .map(|n| n.to_string())
            .map_err(|_| WriteError::unknown("创建回执缺少有效计划 ID，请先按商品和名称核对。"))
    }
    fn row(&self, ep: WriteEndpoint, body: Value, plan: i64) -> Result<Value, WriteError> {
        let data = self.reader.write_once(ep, body)?;
        let rows: Vec<_> = data["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                r.is_object()
                    && (r["ad_id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| r["ad_id"].to_string())
                        == plan.to_string())
            })
            .collect();
        if rows.len() == 1 {
            Ok(rows[0].clone())
        } else {
            Err(WriteError::unknown(
                "回执未能唯一匹配所选计划，请刷新计划核对。",
            ))
        }
    }
    pub fn pause(&self, plan: &Value) -> Result<(), WriteError> {
        let id = numeric_id(plan, "计划")?;
        let row = self.row(
            WriteEndpoint::Pause,
            json!({"ad_ids":[id],"opt_status":"DISABLE"}),
            id,
        )?;
        match row["flag"] {
            Value::Bool(true) => Ok(()),
            Value::Bool(false) => Err(WriteError::rejected(
                row["error"]["error_message"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("平台未接受暂停操作。"),
            )),
            _ => Err(WriteError::unknown(
                "平台暂未明确返回暂停结果，请刷新核对。",
            )),
        }
    }
    pub fn update_roi(&self, plan: &Value, target: &Value) -> Result<(), WriteError> {
        let id = numeric_id(plan, "计划")?;
        let row=self.row(WriteEndpoint::Roi,json!({"update_roi2_infos":[{"ad_id":id,"roi2_goal":number(target,"综合营销 ROI",true)?,"deep_external_action":NET_ROI}]}),id)?;
        match row["status"].as_str() {
            Some("SUCCESS") => Ok(()),
            Some("FAILED") => Err(WriteError::rejected(
                row["error_message"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("平台未接受本次 ROI 调整。"),
            )),
            _ => Err(WriteError::unknown(
                "平台暂未明确返回 ROI 调整结果，请刷新核对。",
            )),
        }
    }
}
fn last_log(row: &Value, plan: i64, start: f64, end: f64, inherited: &Value) -> Result<f64, Error> {
    if !row.is_object() {
        return Err(Error::local("平台操作日志格式不完整。"));
    }
    if !row["object_id"].is_null()
        && row["object_type"] == "AD"
        && row["object_id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| row["object_id"].to_string())
            != plan.to_string()
    {
        return Err(Error::local("平台返回了其他计划的操作日志。"));
    }
    let raw = if qianchuan_domain::truthy(&row["create_time"]) {
        &row["create_time"]
    } else {
        inherited
    };
    let title = row["content_title"].as_str().unwrap_or("").trim();
    let empty = Vec::new();
    let details = if qianchuan_domain::truthy(&row["content_log"]) {
        row["content_log"]
            .as_array()
            .ok_or_else(|| Error::local("平台操作日志的操作内容不完整。"))?
    } else {
        &empty
    };
    let children = if qianchuan_domain::truthy(&row["sub_logs"]) {
        row["sub_logs"]
            .as_array()
            .ok_or_else(|| Error::local("平台操作日志的操作内容不完整。"))?
    } else {
        &empty
    };
    let text = format!(
        "{} {}",
        title,
        details
            .iter()
            .map(|v| v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string()))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let non_bid=regex::Regex::new(r"^(?:(?:修改|调整|更新|设置)(?:计划)?(?:日预算|预算|名称)|(?:开启|暂停|启用|恢复|关闭)(?:投放)?计划|计划(?:开启|暂停))$").unwrap();
    let bid = regex::Regex::new(r"(?i)roi|投产|回报率|出价").unwrap();
    let mut stamp = 0.;
    if !non_bid.is_match(title) || bid.is_match(&text) {
        let text = raw
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| raw.to_string());
        stamp = if matches!(text.len(), 10 | 13) && text.bytes().all(|b| b.is_ascii_digit()) {
            text.parse::<f64>()
                .ok()
                .map(|n| n / if text.len() == 13 { 1000. } else { 1. })
        } else {
            parse_time(&text)
        }
        .ok_or_else(|| Error::local("平台操作日志的时间格式无法核实。"))?;
        if stamp > end {
            return Err(Error::local("平台操作日志超出查询结束时间。"));
        }
        if stamp < start {
            stamp = 0.;
        }
    }
    for child in children {
        stamp = stamp.max(last_log(child, plan, start, end, raw)?);
    }
    Ok(stamp)
}
