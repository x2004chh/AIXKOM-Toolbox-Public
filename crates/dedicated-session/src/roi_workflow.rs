//! Original WorkbenchROI orchestration; page operations never hold a storage transaction.
use super::{
    plan_reader::{err, text},
    roi_reader::{self, ClaimResult, DedicatedRoi, RoiTickets, SubmissionError, Ticket},
    *,
};
use chrono::DateTime;
pub trait RoiPage {
    fn read(&self, plan: &str) -> Result<Value>;
    fn submit(
        &self,
        account: &str,
        plan: &str,
        old: &str,
        target: &str,
    ) -> std::result::Result<(), SubmissionError>;
}
impl RoiPage for DedicatedRoi {
    fn read(&self, plan: &str) -> Result<Value> {
        self.read(plan)
    }
    fn submit(
        &self,
        account: &str,
        plan: &str,
        old: &str,
        target: &str,
    ) -> std::result::Result<(), SubmissionError> {
        self.submit(account, plan, old, target)
    }
}
pub struct WorkbenchRoi<'a, T, P, D> {
    pub tickets: &'a T,
    pub page: &'a P,
    pub clock: &'a dyn Clock,
    pub diagnostic: D,
}
impl<T: RoiTickets, P: RoiPage, D: Fn(&str, &str, bool) -> Value> WorkbenchRoi<'_, T, P, D> {
    pub fn inspect(&self, plan: &str, target: &str) -> Value {
        let mut row = json!({"id":plan,"target":target,"old":null,"last_changed":0.0,"unlock_at":0.0,"action":"review","reason":"请核对计划日志"});
        let inspect = || -> Result<Value> {
            let evidence = self.page.read(plan)?;
            let now = self.clock.wall();
            let (latest, clear) = roi_reader::check_log(&evidence, plan, now)?;
            let account = text(&evidence["account_id"]);
            let (manual, recorded) = self.tickets.local_changes(account, plan)?;
            let last = latest.max(manual).max(recorded);
            let unlock = if last != 0.0 { last + 3600.0 } else { 0.0 };
            let old = if evidence["current_roi"].is_null() {
                Value::Null
            } else {
                json!(roi_reader::roi(&evidence["current_roi"])?)
            };
            let mut next = row.clone();
            for (k, v) in [
                ("account_id", json!(account)),
                ("old", old.clone()),
                ("last_changed", json!(last)),
                (
                    "unlock_at",
                    if last != 0.0 { json!(unlock) } else { json!(0) },
                ),
            ] {
                next[k] = v;
            }
            let (action, reason) = if old == target {
                ("skip", "目标值相同".into())
            } else if unlock > now {
                (
                    "skip",
                    format!(
                        "距上次改值不足 1 小时，还需 {} 分钟",
                        ((unlock - now) / 60.0).ceil() as i64
                    ),
                )
            } else if !clear {
                let reason = if qianchuan_domain::truthy(&evidence["date_start"])
                    && qianchuan_domain::truthy(&evidence["date_end"])
                    && (evidence["start"].as_f64().unwrap_or(f64::INFINITY) > now - 3600.0
                        || evidence["end"].as_f64().unwrap_or(0.0) < now.trunc())
                {
                    let date = |t: f64| {
                        DateTime::from_timestamp((t + 28800.0).floor() as i64, 0)
                            .unwrap()
                            .format("%Y-%m-%d")
                            .to_string()
                    };
                    format!(
                        "计划日志当前为 {} 至 {}。请在「计划视图」把日期选为 {} 至 {} 后重新预览。",
                        text(&evidence["date_start"]),
                        text(&evidence["date_end"]),
                        date(now - 3600.0),
                        date(now)
                    )
                } else {
                    "最近一小时的操作日志未读全、仍有筛选或有未识别的改值记录。".into()
                };
                ("review", reason)
            } else if old.is_null() {
                (
                    "review",
                    "已核对日志。尚未读取到该计划当前的综合营销 ROI 目标。".into(),
                )
            } else if !qianchuan_domain::truthy(&evidence["editable"]) {
                (
                    "review",
                    "已核对日志。当前界面缺少可核实的目标 ROI 编辑控件。".into(),
                )
            } else {
                ("change", "当前日志和本地记录均允许修改".into())
            };
            next["action"] = json!(action);
            next["reason"] = json!(reason);
            Ok(next)
        };
        match inspect() {
            Ok(next) => row = next,
            Err(e) => row["reason"] = json!(e.message),
        }
        if row["action"] == "review" {
            row["diagnostic"] = (self.diagnostic)(text(&row["reason"]), plan, false);
        }
        row
    }
    pub fn preview(&self, data: &Value) -> Result<Value> {
        let raw = &data["plan_id"];
        let plan = if let Some(s) = raw.as_str() {
            s.to_owned()
        } else if raw.is_i64() || raw.is_u64() {
            raw.to_string()
        } else {
            String::new()
        };
        if plan.is_empty()
            || plan.len() > 20
            || plan.starts_with('0')
            || !plan.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(err("请输入完整数字计划 ID。"));
        }
        let target = roi_reader::roi(&data["roi"])?;
        let row = self.inspect(&plan, &target);
        let token = if row["action"] == "change" {
            self.tickets.create_preview(
                text(&row["account_id"]),
                &plan,
                text(&row["old"]),
                &target,
            )?
        } else {
            String::new()
        };
        Ok(json!({"preview_id":token,"rows":[row]}))
    }
    fn receipt(&self, ticket: &Ticket) -> Value {
        let (state, message) = if ticket.state == "submitting" {
            (
                "unknown",
                "该次提交可能已送达，请核实平台回执，避免重复提交。",
            )
        } else {
            (ticket.state.as_str(), ticket.message.as_str())
        };
        let mut row = json!({"id":ticket.plan,"status":state,"message":message});
        if state == "unknown" {
            row["diagnostic"] = (self.diagnostic)(message, &ticket.plan, true);
        }
        json!({"rows":[row]})
    }
    pub fn apply(&self, data: &Value) -> Result<Value> {
        let mut ticket = self.tickets.ticket(&data["preview_id"])?;
        if ticket.state != "preview" {
            return Ok(self.receipt(&ticket));
        }
        let fresh = self.inspect(&ticket.plan, &ticket.target);
        let claim = match self.tickets.claim(&ticket.token, &fresh)? {
            ClaimResult::Existing(t) | ClaimResult::Skipped(t) => return Ok(self.receipt(&t)),
            ClaimResult::Claimed(claim) => claim,
        };
        let (state, message) =
            match self
                .page
                .submit(&ticket.account, &ticket.plan, &ticket.old, &ticket.target)
            {
                Ok(()) => ("updated", "已核实平台 ROI 改值成功。".into()),
                Err(SubmissionError::NotSubmitted(e)) => ("skipped", e.message),
                Err(SubmissionError::Unknown) => {
                    ("unknown", "平台回执待核实，保留一小时锁定。".into())
                }
            };
        self.tickets.finish(claim, state, &message)?;
        ticket.state = state.into();
        ticket.message = message;
        Ok(self.receipt(&ticket))
    }
}
