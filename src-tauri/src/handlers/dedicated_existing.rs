//! Existing-plan repairs. Platform calls never run inside a Store transaction.
use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_dedicated_session::session::{
    Error, Result, existing_editor::Editor, relation_reader::PlanOptions, valid_id,
};
use aixkom_qianchuan_http::{
    errors::{Evidence, WriteState, diagnostic},
    jobs::casefold,
};
use aixkom_store::{BatchWrite, ExistingEditRow, GroupKey, ReadSnapshot, SqlCell, Store};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) const METHODS: &[(&str, Handler)] = &[("qianchuan_existing_plan", handle)];
const FIELDS: [&str; 5] = [
    "advertiser_id",
    "product_id",
    "plan_id",
    "source_account_id",
    "target_account_id",
];
const INCOMPLETE: &str =
    "最新查询未读全该商品的跨计划关系。请在工具箱用同一广告账户重新查询这个商品 ID。";
fn err(e: impl std::fmt::Display) -> Error {
    Error::new(e.to_string().trim_start_matches("ValueError: "), "", "")
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn truth(v: &Value) -> bool {
    qianchuan_domain::truthy(v)
}
fn strcell(v: &SqlCell) -> &str {
    if let SqlCell::Text(s) = v { s } else { "" }
}
fn decode(v: &SqlCell) -> Result<Value> {
    serde_json::from_str(strcell(v)).map_err(err)
}
fn group(req: &Value) -> GroupKey<'_> {
    GroupKey {
        advertiser: text(&req["advertiser_id"]),
        product: text(&req["product_id"]),
        target: text(&req["target_account_id"]),
    }
}
fn pending(stage: &str) -> bool {
    ["sending", "unknown"].contains(&stage)
}
fn detail(message: &str, reported: &str, kind: &str, p: &Value, state: WriteState) -> Value {
    diagnostic(
        &Evidence {
            message,
            reported,
            kind,
            ..Default::default()
        },
        "repair",
        p,
        state,
    )
}
fn transaction<T>(store: &Store, f: impl FnOnce(&BatchWrite<'_>) -> Result<T>) -> Result<T> {
    let mut problem = None;
    store
        .batch_transaction(|tx| {
            f(tx).map_err(|e| {
                problem = Some(e);
                aixkom_store::Error::Invalid("existing repair transaction rolled back")
            })
        })
        .map_err(|e| problem.unwrap_or_else(|| err(e)))
}
fn roster(store: &Store, req: &Value, historic: bool) -> Result<Value> {
    let mut rows = store
        .read_snapshot(|r| aixkom_qianchuan_library::load_accounts(r, &req["advertiser_id"]))
        .map_err(err)?;
    if historic {
        let extra = qianchuan_domain::registry::entries(
            &json!([{"id":req["source_account_id"]},{"id":req["target_account_id"]}]),
            &[],
        )
        .map_err(err)?;
        for row in array(&extra) {
            if !array(&rows)
                .iter()
                .any(|r| casefold(text(&r["id"])) == casefold(text(&row["id"])))
            {
                rows.as_array_mut().unwrap().push(row.clone());
            }
        }
    }
    Ok(rows)
}
pub(crate) fn request(data: &Value, universe: &Value) -> Result<Value> {
    // Reuse R10 validation. Its accepted handle domain is ASCII; select the
    // canonical identities through the shared Python-3.12 casefold port.
    let mut req = qianchuan_domain::evidence::repair_request(data, universe).map_err(err)?;
    let known: BTreeMap<_, _> = array(universe)
        .iter()
        .map(|r| (casefold(text(&r["id"])), text(&r["id"])))
        .collect();
    for k in &FIELDS[3..] {
        let id = data[k]
            .as_str()
            .and_then(|s| known.get(&casefold(s)))
            .ok_or_else(|| err("请分别选择当前已有的抖音号和需要补入的抖音号。"))?;
        req[k] = json!(id);
    }
    if casefold(text(&req[FIELDS[3]])) == casefold(text(&req[FIELDS[4]])) {
        return Err(err("请分别选择当前已有的抖音号和需要补入的抖音号。"));
    }
    Ok(req)
}
pub(crate) fn plan_action(row: &Value, separate: bool) -> &'static str {
    let product = &row["product_plans"];
    let members = array(&row["accounts"]);
    if truth(&row["action_blocked"]) || truth(&product["conflict"]) || members.is_empty() {
        return "review";
    }
    let hits: BTreeSet<_> = members
        .iter()
        .filter(|a| a["status"] == "covered" && truth(&a["plan_ids"]))
        .map(|a| text(&a["id"]))
        .collect();
    let absent: BTreeSet<_> = members
        .iter()
        .filter(|a| a["status"] == "missing" && !truth(&a["plan_ids"]))
        .map(|a| text(&a["id"]))
        .collect();
    if hits.len() + absent.len() != members.len() {
        return "review";
    }
    if !hits.is_empty() {
        return if absent.is_empty() { "skip" } else { "repair" };
    }
    if separate && product["status"] == "listed" && truth(&product["plan_ids"]) {
        return "new";
    }
    let others: Vec<_> = array(&row["coverage_accounts"])
        .iter()
        .filter(|a| !absent.contains(text(&a["id"])))
        .collect();
    if others
        .iter()
        .any(|a| a["status"] == "covered" && truth(&a["plan_ids"]))
    {
        return "repair";
    }
    if product["status"] == "none" && !truth(&product["plan_ids"]) {
        return "new";
    }
    let known: BTreeSet<_> = absent
        .iter()
        .copied()
        .chain(
            others
                .iter()
                .filter(|a| a["status"] == "missing" && !truth(&a["plan_ids"]))
                .map(|a| text(&a["id"])),
        )
        .collect();
    if product["status"] == "listed"
        && truth(&product["plan_ids"])
        && row["coverage_account_ids"].is_array()
        && !array(&row["coverage_account_ids"]).is_empty()
        && array(&row["coverage_account_ids"])
            .iter()
            .all(|s| s.as_str().is_some_and(|s| known.contains(s)))
        && members
            .iter()
            .all(|a| array(&row["coverage_account_ids"]).contains(&a["id"]))
    {
        return "new";
    }
    "review"
}
pub(crate) fn revalidate_repair(
    snapshot: &Value,
    product: &Value,
    selected: &Value,
    option: &Value,
    start: Option<f64>,
    now: f64,
    universe: &Value,
) -> Result<Value> {
    let captured = if let Some(b) = snapshot["captured_at"].as_bool() {
        Some(f64::from(b))
    } else {
        snapshot["captured_at"].as_f64()
    };
    if !captured.is_some_and(|t| {
        t.is_finite() && (0.0..=120.0).contains(&(now - t)) && start.is_none_or(|s| t >= s)
    }) {
        return Err(err("计划关系已过期，请重新读取登录工作台核对补号。"));
    }
    if !option.is_object() {
        return Err(err("请选择要补号的现有计划。"));
    }
    // The original inputs/compare selection contract, including casefold identity.
    let Some(rows) = universe.as_array() else {
        return Err(err("抖音号清单无效，请重新读取本机保存的抖音号。"));
    };
    let mut seen = BTreeSet::new();
    let mut known = vec![];
    for row in rows {
        let s = text(&row["id"]);
        if s.is_empty()
            || s.len() > 80
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || !seen.insert(casefold(s))
        {
            return Err(err("抖音号清单包含无效或重复的抖音号，请重新核对。"));
        }
        let mut row = row.clone();
        if !truth(&row["name"]) {
            row["name"] = json!(s);
        }
        known.push(row);
    }
    if !selected.as_array().is_some_and(|a| {
        !a.is_empty()
            && a.iter()
                .all(|s| s.as_str().is_some_and(|s| seen.contains(&casefold(s))))
    }) {
        return Err(err("请勾选需要查询的抖音号。"));
    }
    if !product.as_str().is_some_and(valid_id) {
        return Err(err("商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。"));
    }
    let picks: Vec<_> = known
        .iter()
        .filter(|r| {
            array(selected)
                .iter()
                .any(|s| casefold(text(s)) == casefold(text(&r["id"])))
        })
        .cloned()
        .collect();
    let lookup = super::dedicated_reads::live_compare(
        &json!({text(product):product}),
        &picks,
        snapshot,
        &json!(known),
    )
    .map_err(err)?;
    let row = &lookup["items"][0];
    if lookup["advertiser_id"] == option["advertiser_id"] {
        for m in array(&row["accounts"]) {
            if m["id"] == option["target_account_id"] && m["status"] == "covered" {
                return Err(err(format!(
                    "该商品的目标抖音号已在计划 {} 中，无需补号。",
                    array(&m["plan_ids"])
                        .iter()
                        .map(text)
                        .collect::<Vec<_>>()
                        .join("、")
                )));
            }
        }
    }
    for current in array(&row["repair_options"]) {
        if [
            "plan_id",
            "advertiser_id",
            "source_account_id",
            "target_account_id",
        ]
        .iter()
        .all(|k| option[k] == current[k])
            && ["source_name", "target_name"]
                .iter()
                .all(|k| option.get(k).is_none_or(|v| *v == current[k]))
        {
            return Ok(current.clone());
        }
    }
    Err(err(
        "当前广告账户、计划、原号或目标号覆盖情况已改变，请重新查询。",
    ))
}
struct EvidenceClock(f64);
impl qianchuan_domain::Clock for EvidenceClock {
    fn now(&self) -> f64 {
        self.0
    }
}
fn coverage(db: &ReadSnapshot<'_>, req: &Value, now: f64) -> Result<f64> {
    use qianchuan_domain::evidence::checks::{Check, EvidenceError, current_evidence};
    let row = db.relation_check(group(req)).map_err(err)?;
    let stored = row
        .map(|r| -> Result<Check> {
            Ok(Check {
                owner: strcell(&r.advertiser).into(),
                product: strcell(&r.product).into(),
                target: strcell(&r.target).into(),
                captured: match r.captured {
                    SqlCell::Real(n) => n,
                    SqlCell::Integer(n) => n as f64,
                    _ => f64::NAN,
                },
                options: array(&decode(&r.options)?)
                    .iter()
                    .map(|v| text(v).to_owned())
                    .collect(),
                reason: strcell(&r.reason).into(),
                covered: false,
            })
        })
        .transpose()?;
    current_evidence(stored.as_ref(), text(&req["plan_id"]), &EvidenceClock(now)).map_err(|e| {
        match e {
            EvidenceError::Pending(message) => {
                let mut e = err(message);
                e.evidence = Box::new(json!({"coverage_pending":true}));
                e
            }
            EvidenceError::Rejected(message) => err(message),
        }
    })
}
pub(crate) struct Repairs<'a> {
    pub store: &'a Store,
    pub now: &'a dyn Fn() -> f64,
    pub reader: &'a dyn Fn(&Value, &Value) -> Result<Value>,
}
impl Repairs<'_> {
    fn get(&self, ticket: &str) -> Result<ExistingEditRow> {
        self.store
            .read_snapshot(|r| r.existing_edit(Some(ticket)))
            .map_err(err)?
            .ok_or_else(|| err("未找到该次补号记录，请重新查找已有计划。"))
    }
    fn public(row: &ExistingEditRow) -> Result<Value> {
        let req = decode(&row.request)?;
        let p = decode(&row.proof)?;
        let mut item = req.clone();
        let stage = strcell(&row.stage);
        let stage = if stage == "sending" { "unknown" } else { stage };
        item.as_object_mut().ok_or_else(||err("invalid existing request"))?.extend(json!({"ticket_id":strcell(&row.ticket),"status":stage,"video_count":p["video_count"],"added_video_ids":p.get("added_video_ids").unwrap_or(&json!([])),"message":strcell(&row.message)}).as_object().unwrap().clone());
        if ["unknown", "review"].contains(&stage) {
            item["diagnostic"] = detail(
                strcell(&row.message),
                "",
                "",
                &req,
                if stage == "unknown" {
                    WriteState::Unknown
                } else {
                    WriteState::None
                },
            );
        }
        Ok(item)
    }
    pub fn status(&self, ticket: Option<&str>) -> Result<Value> {
        if let Some(t) = ticket.filter(|s| !s.is_empty()) {
            return Self::public(&self.get(t)?);
        }
        self.store
            .read_snapshot(|r| r.latest_existing_edit())
            .map_err(err)?
            .map(|r| Self::public(&r))
            .transpose()
            .map(|v| v.unwrap_or(Value::Null))
    }
    fn authorize(&self, req: &Value, editor: &dyn Editor, proof: Option<&Value>) -> Result<f64> {
        let start = (self.now)();
        // desktop.py installs the same independent worker reader for both branches.
        // Retain the original current-editor observation and its ordering nonetheless.
        if proof.is_none() {
            editor.has_open_editor(req);
        }
        let universe = roster(self.store, req, true)?;
        let snap = (self.reader)(req, &universe)?;
        if snap["source"] == "workbench_current_plans"
            && snap["advertiser_id"] == req["advertiser_id"]
        {
            let lookup = super::dedicated_reads::live_compare(
                &json!({text(&req["product_id"]):req["product_id"]}),
                array(&universe),
                &snap,
                &universe,
            )
            .map_err(err)?;
            super::dedicated_reads::StoreMemory(self.store.clone())
                .remember_at(
                    &lookup,
                    snap["captured_at"].as_f64().unwrap_or(f64::NAN),
                    (self.now)(),
                )
                .map_err(err)?;
            if array(&lookup["items"][0]["accounts"])
                .iter()
                .any(|a| a["id"] == req["target_account_id"] && a["status"] == "review")
            {
                let mut e = err(INCOMPLETE);
                e.evidence = Box::new(json!({"coverage_pending":true}));
                return Err(e);
            }
        }
        revalidate_repair(
            &snap,
            &req["product_id"],
            &json!([req["target_account_id"]]),
            req,
            Some(start),
            (self.now)(),
            &universe,
        )?;
        self.store
            .read_snapshot(|r| Ok(coverage(r, req, (self.now)())))
            .map_err(err)?
    }
    pub fn write(&self, ticket: &str, stage: &str, message: &str) -> Result<Value> {
        transaction(self.store, |tx| {
            let row = tx
                .read()
                .existing_edit(Some(ticket))
                .map_err(err)?
                .ok_or_else(|| err("未找到该次补号记录，请重新查找已有计划。"))?;
            let old = strcell(&row.stage);
            if !["updated", "unchanged"].contains(&old) && (stage != "review" || !pending(old)) {
                tx.set_existing_edit_stage(ticket, stage, message)
                    .map_err(err)?;
                if ["updated", "unchanged"].contains(&stage) {
                    // Parse this transaction's row, after setting the stage; all failures roll back.
                    let req = decode(&row.request)?;
                    let plan = req["plan_id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| err("补号记录缺少计划 ID。"))?;
                    let key = GroupKey {
                        advertiser: strcell(&row.advertiser),
                        product: strcell(&row.product),
                        target: strcell(&row.target),
                    };
                    let reason =
                        format!("该商品与目标抖音号已在计划 {plan} 的正式回执中核实覆盖。");
                    tx.record_positive_relation(key, (self.now)(), &reason)
                        .map_err(err)?;
                    tx.invalidate_prepared_edits(key, &reason).map_err(err)?;
                }
            }
            Ok(())
        })?;
        self.status(Some(ticket))
    }
    pub fn prepare(
        &self,
        data: &Value,
        editor: &dyn Editor,
        write: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        if !data.is_object() {
            return Err(err("请从查漏结果选择要补号的已有计划。"));
        }
        let req = request(data, &roster(self.store, data, true)?)?;
        let candidates = self
            .store
            .read_snapshot(|r| r.existing_edit_candidates(group(&req)))
            .map_err(err)?;
        if let Some(row) = candidates.uncertain {
            return Self::public(&row);
        }
        let req = request(data, &roster(self.store, &req, false)?)?;
        // Approved difference: closed policy alone does a read-only formal preflight before authorize.
        if let Err(denied) = write()
            && editor.needs_add(&req)?
        {
            return Err(denied);
        }
        let prior = candidates
            .prepared
            .as_ref()
            .filter(|row| decode(&row.request).is_ok_and(|r| r == req))
            .map(|row| decode(&row.proof))
            .transpose()?;
        if let Some(prior) = prior.filter(|p| truth(p) && editor.is_same_preview(&req, p)) {
            self.authorize(&req, editor, Some(&prior))?;
            return self.status(Some(strcell(&candidates.prepared.as_ref().unwrap().ticket)));
        }
        let checked = self.authorize(&req, editor, None)?;
        let mut p = editor.prepare(&req)?;
        p["coverage_checked_at"] = json!(checked);
        let valid = qianchuan_domain::evidence::checks::valid_proof(&req, &p);
        let (mut stage, mut message) = if valid && p["ready"] == true {
            (
                "prepared",
                if truth(&p["message"]) {
                    text(&p["message"])
                } else {
                    "已准备原计划补号，请核对新增账号与作品后确认保存。"
                }
                .to_owned(),
            )
        } else if valid && p["no_changes"] == true && p["already_present"] == true {
            let check = editor.inspect_saved(&req, &p)?;
            (
                if check["confirmed"] == true {
                    "unchanged"
                } else {
                    "review"
                },
                if truth(&check["message"]) {
                    text(&check["message"])
                } else {
                    "请在已保存的正式计划核对该抖音号与素材。"
                }
                .to_owned(),
            )
        } else {
            (
                "review",
                if truth(&p["message"]) {
                    text(&p["message"])
                } else {
                    "未能完整核对已有计划、补入账号或本商品的主页视频。"
                }
                .to_owned(),
            )
        };
        let ticket = uuid::Uuid::new_v4().simple().to_string();
        transaction(self.store, |tx| {
            if stage == "prepared"
                && let Err(e) = coverage(&tx.read(), &req, (self.now)())
            {
                if e.evidence["coverage_pending"] == true {
                    message.push_str(" 保存前需再核对本商品的跨计划覆盖。");
                } else {
                    stage = "review";
                    message = e.message;
                }
            }
            if ["prepared", "unchanged"].contains(&stage) {
                tx.invalidate_prepared_edits(group(&req), "已重新准备，请使用最新预览。")
                    .map_err(err)?;
            }
            tx.insert_existing_edit(&ExistingEditRow {
                ticket: SqlCell::Text(ticket.clone()),
                advertiser: SqlCell::Text(text(&req["advertiser_id"]).into()),
                product: SqlCell::Text(text(&req["product_id"]).into()),
                target: SqlCell::Text(text(&req["target_account_id"]).into()),
                request: SqlCell::Text(aixkom_qianchuan_library::dumps(&req)),
                proof: SqlCell::Text(aixkom_qianchuan_library::dumps(&p)),
                stage: SqlCell::Text(stage.into()),
                message: SqlCell::Text(message.clone()),
            })
            .map_err(err)?;
            Ok(())
        })?;
        self.status(Some(&ticket))
    }
    pub fn confirm(&self, ticket: &str, editor: &dyn Editor) -> Result<Value> {
        let row = self.get(ticket)?;
        if strcell(&row.stage) != "prepared" {
            return Self::public(&row);
        }
        let req = decode(&row.request)?;
        let p = decode(&row.proof)?;
        let mut armed = false;
        let attempt = (|| {
            self.authorize(&req, editor, Some(&p))?;
            editor.confirm(&req, &p, &mut || {
                let claimed = transaction(self.store, |tx| {
                    coverage(&tx.read(), &req, (self.now)())?;
                    tx.claim_existing_edit(ticket, "已请求保存，请核对原计划回执。")
                        .map_err(err)
                })?;
                if claimed != 1 {
                    return Err(err("这次保存请求已经处理，请核对原计划。"));
                }
                armed = true;
                Ok(())
            })
        })();
        match attempt {
            Err(e) if e.evidence["coverage_pending"] == true => {
                self.store
                    .batch_transaction(|tx| tx.message_prepared_edit(ticket, &e.message))
                    .map_err(err)?;
                let mut current = self.status(Some(ticket))?;
                if !armed && current["status"] == "prepared" {
                    current["save_not_attempted"] = json!(true);
                }
                Ok(current)
            }
            Err(e) => {
                let current = self.get(ticket)?;
                if !armed && strcell(&current.stage) != "prepared" {
                    Self::public(&current)
                } else {
                    self.write(
                        ticket,
                        if armed { "unknown" } else { "review" },
                        if e.message.is_empty() {
                            "无法确认原计划是否保存。"
                        } else {
                            &e.message
                        },
                    )
                }
            }
            Ok(r)
                if armed
                    && r["confirmed"] == true
                    && ["saved", "already_present"].contains(&text(&r["status"])) =>
            {
                self.write(
                    ticket,
                    "updated",
                    if truth(&r["message"]) {
                        text(&r["message"])
                    } else {
                        "已在正式计划中核实账号与作品。"
                    },
                )
            }
            Ok(r) => self.write(
                ticket,
                if armed { "unknown" } else { "review" },
                if truth(&r["message"]) {
                    text(&r["message"])
                } else {
                    "请重新核对该计划。"
                },
            ),
        }
    }
    pub fn reconcile(&self, ticket: &str, editor: &dyn Editor) -> Result<Value> {
        let row = self.get(ticket)?;
        let p = decode(&row.proof)?;
        let stage = strcell(&row.stage);
        if !["sending", "unknown", "prepared", "review"].contains(&stage) || !truth(&p["after"]) {
            return Self::public(&row);
        }
        let result = editor.inspect_saved(&decode(&row.request)?, &p);
        let message = match result {
            Ok(r)
                if r["confirmed"] == true
                    && ["saved", "already_present"].contains(&text(&r["status"])) =>
            {
                return self.write(
                    ticket,
                    if truth(&p["no_changes"]) {
                        "unchanged"
                    } else {
                        "updated"
                    },
                    if truth(&r["message"]) {
                        text(&r["message"])
                    } else {
                        "已在原计划核实保存结果。"
                    },
                );
            }
            Ok(r) => {
                if truth(&r["message"]) {
                    text(&r["message"]).into()
                } else {
                    "尚未核实全部账号及作品，请在正式计划核对。".into()
                }
            }
            Err(e) => e.message,
        };
        self.write(
            ticket,
            if pending(stage) { "unknown" } else { stage },
            &message,
        )
    }
}
pub(crate) fn handle(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let mut data = args
        .get(1)
        .filter(|p| p.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut started = false;
    let mut uncertain = false;
    let result = (|| -> Result<Value> {
        let write = || {
            ctx.state
                .registry
                .qianchuan_write_policy
                .require()
                .map_err(|message| {
                    let mut e = err(message);
                    e.evidence = Box::new(json!({"write_denied":true}));
                    e
                })
        };
        // Final save must be denied before opening Store or touching any ledger/page.
        if action == "confirm" {
            write()?;
        }
        let store = Store::open(&ctx.state.info.data_root.join("qianchuan")).map_err(err)?;
        let session = super::dedicated_session::provider(ctx)();
        let now = || session.roi_clock().wall();
        let reader = |req: &Value, universe: &Value| {
            session.plan_relations(
                array(universe),
                &[text(&req["product_id"]).to_owned()],
                Some(text(&req["advertiser_id"])),
                &PlanOptions::default(),
                None,
            )
        };
        let repairs = Repairs {
            store: &store,
            now: &now,
            reader: &reader,
        };
        let ticket = text(&data["ticket_id"]).to_owned();
        if action == "status" {
            return repairs.status(Some(&ticket));
        }
        if !ticket.is_empty() {
            let mut saved = repairs.status(Some(&ticket))?;
            saved
                .as_object_mut()
                .unwrap()
                .extend(data.as_object().unwrap().clone());
            data = saved;
        }
        let _access = super::dedicated_reads::access(ctx)?;
        started = true;
        let attempt =
            session.with_existing_editor(data["advertiser_id"].as_str(), &write, |editor| {
                match action {
                    "prepare" => repairs.prepare(&data, editor, &write),
                    "confirm" if !ticket.is_empty() => repairs.confirm(&ticket, editor),
                    "reconcile" if !ticket.is_empty() => repairs.reconcile(&ticket, editor),
                    _ => Err(err("请选择有效的原计划补号操作。")),
                }
            });
        if attempt.is_err() && action == "confirm" && !ticket.is_empty() {
            uncertain = repairs
                .status(Some(&ticket))
                .is_ok_and(|s| ["unknown", "updated"].contains(&text(&s["status"])));
        }
        attempt
    })();
    match result {
        Ok(v) => BridgeReply::success(v),
        Err(e) => {
            let d = detail(
                &e.message,
                &e.code,
                &e.kind,
                &data,
                if started && uncertain {
                    WriteState::Unknown
                } else {
                    WriteState::None
                },
            );
            BridgeReply::failure(
                BridgeErrorCode::InvalidArgs,
                text(&d["reason"]),
                Some(d.clone()),
            )
        }
    }
}
#[cfg(test)]
#[path = "dedicated_existing_tests.rs"]
mod tests;
