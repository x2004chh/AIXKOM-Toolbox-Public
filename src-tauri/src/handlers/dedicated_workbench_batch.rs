//! Saved workbench batches, bounded by the host write policy and public Store ports.
use super::{Context, Handler};
use super::{
    dedicated_batch_archive as archive, dedicated_batch_guidance as guidance,
    dedicated_batch_journal as journal,
};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_dedicated_session::session::{Error, Result};
use aixkom_qianchuan_http::{
    errors::{Evidence, WriteState, diagnostic},
    jobs::casefold,
};
use aixkom_store::{BatchChange, BatchTable, BatchWrite, ReadSnapshot, SqlCell, Store};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
const COVERAGE: &str = "发布前尚未核实该商品与所选抖音号的计划关系。";
const ROSTER: &str = "该款没有已核实可用的所选号，已跳过。";
const CANCELLED: &str = "千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。";
const CONFLICT: &str = "已取消千川的互斥确认，本款尚未发布。继续发布可能删除冲突的全域计划，并终止不可恢复的小店随心推订单。";
const HELD: &str = "同商品已有待核实的提交回执，已保留本款；其他商品继续处理。";
const PENDING: &[&str] = &["sending", "submitted", "unknown", "published_pause_pending"];
const OUTCOMES: &[&str] = &["product_unavailable", "product_no_match"];
type CreationChecks = (
    BTreeMap<String, (String, String)>,
    BTreeMap<String, Value>,
    Option<Error>,
);
pub(crate) const METHODS: &[(&str, Handler)] = &[("qianchuan_workbench_batch", handle)];

pub(super) fn err(error: impl std::fmt::Display) -> Error {
    Error::new(error.to_string().trim_start_matches("ValueError: "), "", "")
}
pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub(super) fn truth(value: &Value) -> bool {
    qianchuan_domain::truthy(value)
}
pub(super) fn transaction<T>(
    store: &Store,
    action: impl FnOnce(&BatchWrite<'_>) -> Result<T>,
) -> Result<T> {
    let mut problem = None;
    store
        .batch_transaction(|tx| {
            action(tx).map_err(|e| {
                problem = Some(e);
                aixkom_store::Error::Invalid("workbench batch transaction rolled back")
            })
        })
        .map_err(|e| problem.unwrap_or_else(|| err(e)))
}
fn snapshot<T>(store: &Store, action: impl FnOnce(&ReadSnapshot<'_>) -> Result<T>) -> Result<T> {
    let mut problem = None;
    store
        .read_snapshot(|read| {
            action(read).map_err(|e| {
                problem = Some(e);
                aixkom_store::Error::Invalid("batch snapshot failed")
            })
        })
        .map_err(|e| problem.unwrap_or_else(|| err(e)))
}
fn cell(v: &SqlCell) -> Value {
    match v {
        SqlCell::Text(s) => json!(s),
        SqlCell::Integer(n) => json!(n),
        SqlCell::Real(n) => json!(n),
        SqlCell::Null | SqlCell::Blob(_) => Value::Null,
    }
}
fn decode(v: &SqlCell) -> Result<Value> {
    serde_json::from_str(text(&cell(v))).map_err(err)
}
fn decoded(v: &SqlCell, fallback: Value) -> Value {
    serde_json::from_str(text(&cell(v))).unwrap_or(fallback)
}
fn strings(v: &Value) -> Vec<String> {
    array(v).iter().map(|v| text(v).to_owned()).collect()
}
fn id(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| aixkom_dedicated_session::session::valid_id(s))
        .ok_or_else(|| err("请从本店清单和登录账户读取完整的账号、商品 ID。"))
}
fn put(tx: &BatchWrite<'_>, table: BatchTable, row: &Value) -> Result<()> {
    tx.apply(&[BatchChange::Upsert(
        table,
        row.as_object().ok_or_else(|| err("批次记录无效。"))?,
    )])
    .map_err(err)
}
fn insert(tx: &BatchWrite<'_>, table: BatchTable, row: &Value) -> Result<()> {
    let keys = table
        .columns()
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| row[c.name].clone())
        .collect::<Vec<_>>();
    if tx.read().batch_row(table, &keys).map_err(err)?.is_some() {
        return Err(unique_error(table));
    }
    put(tx, table, row)
}
fn unique_error(table: BatchTable) -> Error {
    err(format!(
        "UNIQUE constraint failed: {}",
        table
            .columns()
            .iter()
            .filter(|c| c.primary_key)
            .map(|c| format!("{}.{}", table.name(), c.name))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}
fn raw_row(read: &ReadSnapshot<'_>, table: BatchTable, key: &str) -> Result<Option<Value>> {
    Ok(read
        .batch_row(table, &[json!(key)])
        .map_err(err)?
        .map(Value::Object))
}
fn detail(message: &str, stage: &str, p: &Value, state: WriteState) -> Value {
    diagnostic(
        &Evidence {
            message,
            ..Default::default()
        },
        stage,
        p,
        state,
    )
}
fn product_accounts<'a>(config: &'a Value, pid: &str) -> &'a Value {
    if config.get("product_accounts").is_some() {
        &config["product_accounts"][pid]
    } else {
        &config["account_ids"]
    }
}
fn multiply(budget: &Value, count: usize) -> Result<String> {
    let s = text(budget);
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    let digits = format!("{whole}{fraction}").parse::<u128>().map_err(err)?;
    let value = digits
        .checked_mul(count as u128)
        .ok_or_else(|| err("预算总额超出范围。"))?;
    if fraction.is_empty() {
        Ok(value.to_string())
    } else {
        let scale = 10u128.pow(fraction.len() as u32);
        Ok(format!(
            "{}.{:0width$}",
            value / scale,
            value % scale,
            width = fraction.len()
        ))
    }
}
fn wanted_scope(raw: &Value) -> Value {
    let Some(values) = raw.as_array().filter(|v| !v.is_empty()) else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    for value in values {
        let Some(s) = value.as_str().filter(|s| {
            !s.is_empty()
                && s.len() <= 80
                && !s.contains("...")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        }) else {
            return json!({});
        };
        if out.insert(casefold(s), json!(s)).is_some() {
            return json!({});
        }
    }
    Value::Object(out)
}
fn overlap(selected: &Value, previous: &Value) -> Vec<String> {
    let wanted = wanted_scope(selected);
    let known = wanted_scope(previous);
    if !truth(&wanted) || !truth(&known) {
        return vec!["原提交记录的抖音号待核实".into()];
    }
    wanted
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| known.get(k.as_str()).is_some())
        .map(|(_, v)| text(v).to_owned())
        .collect()
}
fn duplicate(
    read: &ReadSnapshot<'_>,
    owner: &str,
    pid: &str,
    selected: &Value,
    exclude: Option<&str>,
    prior: Option<&[String]>,
) -> Result<Vec<String>> {
    let web = read
        .workbench_duplicate_rows(owner, pid, exclude)
        .map_err(err)?;
    let mut all = BTreeSet::new();
    for row in web.items {
        let previous = if matches!(row.handles, SqlCell::Null) {
            let config = decoded(&row.config, json!({}));
            if truth(&config["product_accounts"][pid]) {
                config["product_accounts"][pid].clone()
            } else {
                config["account_ids"].clone()
            }
        } else {
            let handles = decoded(&row.handles, json!([]));
            if truth(&handles) {
                handles
            } else {
                decoded(&row.targets, json!([]))
            }
        };
        all.extend(overlap(selected, &previous));
    }
    for authors in web.loose_authors {
        all.extend(overlap(selected, &decoded(&authors, json!([]))));
    }
    let api = read.api_creation_evidence(owner, pid).map_err(err)?;
    for row in api {
        let handles = decoded(&row.handles, json!([]));
        let plan = cell(&row.plan);
        let stage = cell(&row.stage);
        if !truth(&wanted_scope(&handles))
            && truth(&plan)
            && ["created", "paused", "pause_pending"].contains(&text(&stage))
            && prior.is_none_or(|p| p.iter().any(|id| *id == text(&plan)))
        {
            continue;
        }
        all.extend(overlap(selected, &handles));
    }
    Ok(all.into_iter().collect())
}
fn held(read: &ReadSnapshot<'_>, owner: &str) -> Result<BTreeSet<String>> {
    Ok(read
        .unresolved_creation_rows(owner)
        .map_err(err)?
        .iter()
        .map(|r| text(&cell(&r.product)).to_owned())
        .collect())
}
fn raw_items(read: &ReadSnapshot<'_>, batch: &str) -> Result<Vec<Value>> {
    Ok(read.batch_receipt_items(batch).map_err(err)?.into_iter().map(|r|json!({"item_id":cell(&r.item_id),"product_id":cell(&r.product_id),"plan_name":cell(&r.plan_name),"targets":cell(&r.targets),"handles":cell(&r.handles),"group_kind":cell(&r.group_kind),"separate_group":cell(&r.separate_group),"status":cell(&r.status),"plan_id":cell(&r.plan_id),"message":cell(&r.message),"submitted":cell(&r.submitted),"official_id":cell(&r.official_id),"retried":cell(&r.retried),"halted":cell(&r.halted),"merchant_excluded":cell(&r.merchant_excluded),"has_receipt":cell(&r.has_receipt)})).collect())
}
fn evidence(row: &Value) -> bool {
    truth(&row["plan_id"])
        || !row["submitted"].is_null()
        || truth(&row["official_id"])
        || truth(&row["has_receipt"])
}
fn unresolved(row: &Value) -> bool {
    PENDING.contains(&text(&row["status"]))
        || [
            "ready",
            "needs_draft",
            "skipped",
            "product_failed",
            "delivery_conflict",
            "product_unavailable",
            "product_no_match",
        ]
        .contains(&text(&row["status"]))
            && evidence(row)
}
fn open(row: &Value) -> bool {
    ![
        "published",
        "paused",
        "skipped",
        "product_unavailable",
        "product_no_match",
    ]
    .contains(&text(&row["status"]))
        || row["status"] == "skipped" && text(&row["message"]).starts_with(ROSTER)
        || unresolved(row)
}
fn excluded(read: &ReadSnapshot<'_>, pid: &str) -> Result<bool> {
    Ok(read
        .excluded_ids()
        .map_err(err)?
        .iter()
        .any(|v| v.as_deref() == Some(pid)))
}
#[derive(Default)]
pub(super) struct Progress {
    current: Mutex<BTreeMap<String, (String, Value)>>,
}
impl Progress {
    fn get(&self, batch: &str) -> Value {
        self.current
            .lock()
            .unwrap()
            .get(batch)
            .map(|r| r.1.clone())
            .unwrap_or(Value::Null)
    }
    fn begin(&self, batch: &str, total: usize, phase: &str, now: f64) -> Result<Run<'_>> {
        let mut all = self.current.lock().unwrap();
        if all.contains_key(batch) {
            return Err(err("本批次仍在处理中，请查看当前进度。"));
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        all.insert(batch.into(),(token.clone(),json!({"phase":phase,"product_id":"","item_id":"","position":0,"total":total,"started_at":now,"updated_at":now})));
        Ok(Run {
            progress: self,
            batch: batch.into(),
            token,
        })
    }
}
struct Run<'a> {
    progress: &'a Progress,
    batch: String,
    token: String,
}
struct StepLog<'a> {
    steps: &'a mut Vec<Value>,
    now: f64,
}
impl qianchuan_domain::progress::StepObserver for StepLog<'_> {
    type Error = ();
    fn observe(&mut self, phase: &str, detail: Value) -> std::result::Result<(), ()> {
        if self
            .steps
            .last()
            .is_none_or(|s| s["phase"] != phase || s["detail"] != detail)
        {
            self.steps
                .push(json!({"phase":phase,"detail":detail,"at":self.now}));
            if self.steps.len() > 80 {
                self.steps.drain(..self.steps.len() - 80);
            }
        }
        Ok(())
    }
}
impl Run<'_> {
    fn advance(&self, phase: &str, pid: &str, item: &str, position: usize, extra: Value, now: f64) {
        if let Some((token, value)) = self.progress.current.lock().unwrap().get_mut(&self.batch)
            && token == &self.token
        {
            if value["item_id"] != item || value["product_id"] != pid || phase == "preparing_draft"
            {
                value.as_object_mut().unwrap().remove("steps");
            }
            let detail = qianchuan_domain::progress::clean_detail(&extra["detail"]);
            value["detail"] = detail.clone();
            if !item.is_empty() || !pid.is_empty() {
                let mut steps = array(&value["steps"]).to_vec();
                let before = steps.len();
                qianchuan_domain::progress::report_step(
                    &mut StepLog {
                        steps: &mut steps,
                        now,
                    },
                    phase,
                    &detail,
                );
                if before > 0 || !steps.is_empty() {
                    value["steps"] = json!(steps);
                }
            }
            value["phase"] = json!(phase);
            value["product_id"] = json!(pid);
            value["item_id"] = json!(item);
            value["position"] = json!(position);
            value["updated_at"] = json!(now);
            if let Some(retry) = extra.get("retry_round") {
                value["retry_round"] = retry.clone();
            }
            if let Some(retry) = extra.get("receipt_retry") {
                value["receipt_retry"] = retry.clone();
            } else {
                value.as_object_mut().unwrap().remove("receipt_retry");
            }
            if truth(&extra["error"]) {
                value["latest_issue"] =
                    json!({"item_id":item,"product_id":pid,"message":extra["error"]});
            }
            if phase != "checking_plans" {
                value.as_object_mut().unwrap().remove("plans_read");
                value.as_object_mut().unwrap().remove("plans_total");
            }
        }
    }
}
impl Drop for Run<'_> {
    fn drop(&mut self) {
        let mut all = self.progress.current.lock().unwrap();
        if all.get(&self.batch).is_some_and(|r| r.0 == self.token) {
            all.remove(&self.batch);
        }
    }
}
struct Overlay {
    meta: Value,
    rows: Vec<Value>,
}
enum Mutation {
    Put(BatchTable, Value),
    Insert(BatchTable, Value),
    Delete(BatchTable, String),
    DeletePreflight(String),
}
fn apply_mutations(tx: &BatchWrite<'_>, mutations: &[Mutation]) -> Result<()> {
    for m in mutations {
        match m {
            Mutation::Put(table, row) => put(tx, *table, row)?,
            Mutation::Insert(table, row) => insert(tx, *table, row)?,
            Mutation::Delete(table, key) => tx
                .apply(&[BatchChange::Delete(*table, &[json!(key)])])
                .map_err(err)?,
            Mutation::DeletePreflight(key) => {
                tx.delete_preflight(key).map_err(err)?;
            }
        }
    }
    Ok(())
}
fn validate_insertions(read: &ReadSnapshot<'_>, mutations: &[Mutation]) -> Result<()> {
    let mut present = BTreeMap::new();
    for mutation in mutations {
        match mutation {
            Mutation::Delete(table, key) => {
                present.insert(
                    (
                        table.name(),
                        serde_json::to_string(&[json!(key)]).map_err(err)?,
                    ),
                    false,
                );
            }
            Mutation::Insert(table, row) => {
                let keys = table
                    .columns()
                    .iter()
                    .filter(|c| c.primary_key)
                    .map(|c| row[c.name].clone())
                    .collect::<Vec<_>>();
                let identity = (table.name(), serde_json::to_string(&keys).map_err(err)?);
                let exists = if let Some(v) = present.get(&identity) {
                    *v
                } else {
                    read.batch_row(*table, &keys).map_err(err)?.is_some()
                };
                if exists {
                    return Err(unique_error(*table));
                }
                present.insert(identity, true);
            }
            _ => {}
        }
    }
    Ok(())
}
// RFC 4122 URL-namespace UUIDv5, only used for deterministic local regroup IDs.
// No dependency or token/authorization use; Python uuid5 differential covers the seed bytes.
fn regroup_uuid(seed: &str) -> String {
    let mut message = vec![
        0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30,
        0xc8,
    ];
    message.extend_from_slice(seed.as_bytes());
    let bits = (message.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    let mut hash = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (i, bytes) in block.as_chunks::<4>().0.iter().enumerate() {
            words[i] = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = hash;
        for (i, w) in words.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*w);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (h, n) in hash.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(n);
        }
    }
    let mut bytes = hash
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    bytes[6] = (bytes[6] & 15) | 0x50;
    bytes[..8].iter().map(|b| format!("{b:02x}")).collect()
}
fn requested(rows: &[Value], products: &Value, items: &Value) -> Result<Vec<String>> {
    if !items.is_null() {
        let error = || err("所选计划行已变化，请刷新批次后重新选择。");
        let chosen = items
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(error)?;
        if chosen.iter().any(|v| !v.is_string())
            || chosen.iter().map(text).collect::<BTreeSet<_>>().len() != chosen.len()
            || chosen
                .iter()
                .any(|v| !rows.iter().any(|r| r["item_id"] == *v))
        {
            return Err(error());
        }
        if !products.is_null() {
            let selected: Vec<_> = chosen
                .iter()
                .map(|v| rows.iter().find(|r| r["item_id"] == *v).unwrap()["product_id"].clone())
                .collect();
            if json!(selected) != *products {
                return Err(err("计划行与商品不一致，请刷新批次后确认。"));
            }
        }
        return Ok(strings(items));
    }
    let values = products
        .as_array()
        .filter(|a| !a.is_empty() && a.iter().all(Value::is_string))
        .ok_or_else(|| err("请选择本次要处理的计划。"))?;
    if values.iter().map(text).collect::<BTreeSet<_>>().len() != values.len()
        || values
            .iter()
            .any(|p| rows.iter().filter(|r| r["product_id"] == *p).count() != 1)
    {
        return Err(err("商品已拆为多条计划或本批已变化，请按计划行重新选择。"));
    }
    Ok(values
        .iter()
        .map(|p| text(&rows.iter().find(|r| r["product_id"] == *p).unwrap()["item_id"]).to_owned())
        .collect())
}
struct Batch<'a> {
    store: &'a Store,
    clock: &'a dyn Fn() -> f64,
    ids: &'a dyn Fn() -> String,
    progress: &'a Progress,
}
struct ItemSpec<'a> {
    batch: &'a str,
    position: i64,
    owner: &'a str,
    product: &'a str,
    tracking: &'a str,
    targets: &'a Value,
    handles: &'a Value,
    kind: &'a str,
    config: &'a Value,
    base: &'a Value,
    issue: &'a str,
    scoped: bool,
}
struct Outcome<'a> {
    stage: &'a str,
    message: &'a str,
    plan: &'a str,
    error: Option<&'a Error>,
    error_stage: &'a str,
}
impl<'a> Outcome<'a> {
    fn new(stage: &'a str, message: &'a str) -> Self {
        Self {
            stage,
            message,
            plan: "",
            error: None,
            error_stage: "draft",
        }
    }
}
type Submit<'a> = dyn FnMut() -> Result<Option<String>> + 'a;
type Prepared<'a> = dyn FnMut(&Value, &mut Submit<'_>) -> Result<()> + 'a;
trait Workbench {
    fn owner(&self) -> Result<String>;
    fn verify_owner(&self, owner: &str) -> Result<String>;
    fn catalog(&self) -> Result<Value>;
    fn rosters(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force: bool,
    ) -> Result<Value>;
    fn plans(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        separate: bool,
        final_pass: bool,
    ) -> Result<Value>;
    fn prepare(
        &self,
        request: &Value,
        note: &dyn Fn(&str) -> Result<()>,
        f: &mut Prepared<'_>,
    ) -> Result<()>;
    fn receipts(
        &self,
        f: &mut dyn FnMut(
            &mut dyn aixkom_dedicated_session::session::receipt_view::BatchReceiptPage,
        ) -> Result<()>,
    ) -> Result<()>;
    fn mono(&self) -> f64;
    fn sleep(&self, seconds: f64);
    fn write(&self) -> Result<()>;
}
struct Native<'a, 'b> {
    ctx: &'a Context<'b>,
    session: Arc<aixkom_dedicated_session::session::Session>,
}
struct PlanScope<'a> {
    owner: &'a str,
    products: &'a [String],
    handles: &'a [String],
    separate: bool,
    final_pass: bool,
    universe: &'a Value,
}
fn plan_inputs(scope: &PlanScope<'_>) -> Result<(Value, Vec<Value>)> {
    if scope.handles.is_empty()
        || scope.handles.iter().any(|h| {
            !array(scope.universe)
                .iter()
                .any(|a| casefold(text(&a["id"])) == casefold(h))
        })
    {
        return Err(err("请勾选需要查询的抖音号。"));
    }
    if scope.products.is_empty() {
        return Err(err("请粘贴完整商品 ID，或先读取在售商品清单。"));
    }
    let mut wanted = json!({});
    for pid in scope.products {
        if !aixkom_dedicated_session::session::valid_id(pid) {
            return Err(err("商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。"));
        }
        wanted[pid] = json!(pid);
    }
    if scope.final_pass && wanted.as_object().unwrap().len() != 1 {
        return Err(err("提交前核对需要一个完整商品 ID。"));
    }
    let selected = array(scope.universe)
        .iter()
        .filter(|a| {
            scope
                .handles
                .iter()
                .any(|h| casefold(h) == casefold(text(&a["id"])))
        })
        .cloned()
        .collect();
    Ok((wanted, selected))
}
fn plan_decisions(scope: &PlanScope<'_>, reading: Result<Value>, now: f64) -> Result<Value> {
    let (wanted, selected) = plan_inputs(scope)?;
    let snapshot = reading.map_err(|e| {
        if scope.final_pass
            && truth(&e.evidence["filter_failure"])
            && e.evidence["filter_failure"] != "unverified"
            && !(e.evidence["filter_failure"] == "incomplete"
                && e.evidence["account_id"] == scope.owner
                && e.evidence["product_id"] == scope.products[0])
        {
            err(e.message)
        } else {
            e
        }
    })?;
    if scope.final_pass && snapshot["advertiser_id"] != scope.owner {
        return Err(Error::new(
            "计划视图的广告账户与本批不同。",
            "account_mismatch",
            "qianchuan",
        ));
    }
    if scope.final_pass
        && (snapshot["lookup"] != "product_filter"
            || snapshot["filter_product_ids"] != json!(scope.products))
    {
        return Err(err("计划视图未返回本款商品 ID 的搜索结果。"));
    }
    let web = super::dedicated_reads::live_compare(&wanted, &selected, &snapshot, scope.universe)
        .map_err(err)?;
    if scope.final_pass {
        final_decision(
            scope.owner,
            &scope.products[0],
            scope.handles,
            scope.separate,
            &snapshot,
            &web,
            now,
        )
    } else {
        if web["advertiser_id"] != scope.owner {
            return Err(err("计划视图的账户与当前批次不同。"));
        }
        Ok(creation_decisions(&web, scope.separate))
    }
}
fn universe(read: &ReadSnapshot<'_>, owner: &str, handles: &[String]) -> Result<Value> {
    let mut rows = aixkom_qianchuan_library::load_accounts(read, &json!(owner)).map_err(err)?;
    let additions = qianchuan_domain::registry::entries(
        &json!(handles.iter().map(|h| json!({"id":h})).collect::<Vec<_>>()),
        &[],
    )
    .map_err(err)?;
    for row in array(&additions) {
        if !array(&rows)
            .iter()
            .any(|a| casefold(text(&a["id"])) == casefold(text(&row["id"])))
        {
            rows.as_array_mut().unwrap().push(row.clone());
        }
    }
    Ok(rows)
}
fn creation_decisions(result: &Value, separate: bool) -> Value {
    let mut warnings = vec![];
    for w in array(&result["warnings"]) {
        if truth(w) {
            let s = match w {
                Value::String(s) => s.clone(),
                Value::Bool(true) => "True".into(),
                Value::Bool(false) => "False".into(),
                _ => w.to_string(),
            };
            if !warnings.contains(&s) {
                warnings.push(s);
            }
        }
    }
    let reason = warnings.join(" ");
    let mut out = json!({});
    for row in array(&result["items"]) {
        let action = super::dedicated_existing::plan_action(row, separate);
        out[text(&row["id"])] = if action == "review" && !reason.is_empty() {
            json!({"action":action,"reason":reason})
        } else {
            json!(action)
        };
    }
    out
}
fn checked_final(
    owner: &str,
    pid: &str,
    handles: &[String],
    result: &Value,
    separate: bool,
) -> Result<&'static str> {
    if result["advertiser_id"] != owner {
        return Err(Error::new(
            "最终核对的广告账户与本批不同。",
            "account_mismatch",
            "qianchuan",
        ));
    }
    let rows = array(&result["items"]);
    if rows.len() != 1 || rows[0]["id"] != pid {
        return Err(err("提交前核对返回的商品 ID 与本款不同。"));
    }
    let members = array(&rows[0]["accounts"]);
    if members.len() != handles.len()
        || members
            .iter()
            .map(|a| text(&a["id"]))
            .collect::<BTreeSet<_>>()
            != handles.iter().map(String::as_str).collect()
    {
        return Err(err("提交前核对未返回本款全部所选抖音号。"));
    }
    let action = super::dedicated_existing::plan_action(&rows[0], separate);
    Ok(
        if action == "new" && (result["complete"] != true || truth(&result["rate_limited"])) {
            "review"
        } else {
            action
        },
    )
}
fn final_decision(
    owner: &str,
    pid: &str,
    handles: &[String],
    separate: bool,
    snapshot: &Value,
    web: &Value,
    now: f64,
) -> Result<Value> {
    let action = checked_final(owner, pid, handles, web, separate)?;
    if action != "review" {
        let captured = snapshot["captured_at"].as_f64();
        let prior = array(&snapshot["plans"])
            .iter()
            .map(|p| p["plan_id"].clone())
            .collect::<Vec<_>>();
        let number = |v: &Value| {
            v.as_f64()
                .or_else(|| v.as_bool().map(|b| f64::from(u8::from(b))))
        };
        let fresh = captured.is_some_and(|t| (0.0..=60.0).contains(&(now - t)));
        if action == "new"
            && snapshot["scope_verified"] == true
            && snapshot["complete"] == true
            && prior.iter().all(|p| {
                p.as_str()
                    .is_some_and(aixkom_dedicated_session::session::valid_id)
            })
            && number(&snapshot["total"]) == Some(prior.len() as f64)
            && number(&snapshot["read_count"]) == Some(prior.len() as f64)
            && prior.iter().map(text).collect::<BTreeSet<_>>().len() == prior.len()
            && (prior.is_empty() || separate)
            && fresh
        {
            let mut sorted = handles.to_vec();
            sorted.sort();
            let mut proof = json!({"account_id":owner,"product_id":pid,"account_ids":sorted,"source":"web_product_filter","complete":true,"total":prior.len(),"checked_at":snapshot["captured_at"]});
            if !prior.is_empty() {
                let mut prior = strings(&json!(prior));
                prior.sort();
                proof["prior_plan_ids"] = json!(prior);
            }
            return Ok(json!({pid:{"action":"new","preflight_zero":proof}}));
        }
        return Ok(json!({pid:action}));
    }
    let web_error = text(&snapshot["exact_search_error"]);
    if !web_error.is_empty() {
        if snapshot["scope_verified"] == true {
            return Ok(json!({pid:{"action":"review","reason":web_error}}));
        }
        return Err(err(web_error));
    }
    let mut reasons = vec![];
    for a in array(&web["items"][0]["accounts"]) {
        if a["status"] == "review" && truth(&a["reason"]) {
            let reason = text(&a["reason"]).to_owned();
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    for w in array(&web["warnings"]) {
        if truth(w) {
            let reason = text(w).to_owned();
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    let reason = if reasons.is_empty() {
        "本款商品和所选抖音号的计划关系待核实。".into()
    } else {
        reasons.join(" ")
    };
    Ok(json!({pid:{"action":"review","reason":reason}}))
}
impl Workbench for Native<'_, '_> {
    fn owner(&self) -> Result<String> {
        self.session.require_ready(None)
    }
    fn verify_owner(&self, owner: &str) -> Result<String> {
        self.session.verify_saved_batch_owner(owner)
    }
    fn catalog(&self) -> Result<Value> {
        self.session.catalog()
    }
    fn rosters(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force: bool,
    ) -> Result<Value> {
        read_saved_rosters(self.ctx, owner, products, handles, &json!(force))
    }
    fn plans(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        separate: bool,
        final_pass: bool,
    ) -> Result<Value> {
        let store = Store::open(&self.ctx.state.info.data_root.join("qianchuan")).map_err(err)?;
        let universe = snapshot(&store, |r| universe(r, owner, handles))?;
        let scope = PlanScope {
            owner,
            products,
            handles,
            separate,
            final_pass,
            universe: &universe,
        };
        let (_, selected) = plan_inputs(&scope)?;
        let reading = self.session.plan_relations(
            &selected,
            products,
            Some(owner),
            &aixkom_dedicated_session::session::relation_reader::PlanOptions {
                single_product_only: final_pass,
                ..Default::default()
            },
            None,
        );
        plan_decisions(&scope, reading, self.session.roi_clock().wall())
    }
    fn prepare(
        &self,
        request: &Value,
        note: &dyn Fn(&str) -> Result<()>,
        f: &mut Prepared<'_>,
    ) -> Result<()> {
        self.session.with_batch_draft(
            request,
            &uuid::Uuid::new_v4().simple().to_string(),
            &|| self.write(),
            note,
            |proof, submit| f(proof, submit),
        )
    }
    fn receipts(
        &self,
        f: &mut dyn FnMut(
            &mut dyn aixkom_dedicated_session::session::receipt_view::BatchReceiptPage,
        ) -> Result<()>,
    ) -> Result<()> {
        self.session.with_batch_receipts(|page| f(page))
    }
    fn mono(&self) -> f64 {
        self.session.roi_clock().mono()
    }
    fn sleep(&self, seconds: f64) {
        self.session.roi_clock().sleep(seconds)
    }
    fn write(&self) -> Result<()> {
        self.ctx
            .state
            .registry
            .qianchuan_write_policy
            .require()
            .map_err(err)
    }
}
fn selected_roster(
    proof: &Value,
    owner: &str,
    pid: &str,
    handles: &[String],
    now: f64,
) -> (Option<bool>, String) {
    if !proof.is_object() || proof["product_id"] != pid {
        return (None, "尚未取得该投放户、本商品的可选号记录。".into());
    }
    let reason = || {
        ["selection_reason", "message"]
            .iter()
            .find_map(|k| proof.get(k).filter(|v| truth(v)))
            .map(|v| text(v).to_owned())
    };
    if proof["account_id"] != owner {
        return (
            None,
            if truth(&proof["account_id"]) {
                "可选号记录属于其他投放户，请核对当前登录。".into()
            } else {
                reason().unwrap_or("未能确认可选号所属投放户。".into())
            },
        );
    }
    if aixkom_qianchuan_http::jobs::confirmed_product_outcome(proof, owner, pid) {
        return (Some(false), text(&proof["diagnostic"]["reason"]).into());
    }
    if proof["source"] == "legacy_batch" {
        // Validate the saved selection at this authorization boundary, including
        // the exact historical roster. The synchronous reader never grants consent.
        let stamp = proof
            .get("evidence_at")
            .unwrap_or(&proof["checked_at"])
            .as_f64();
        let expiry = proof["expires_at"].as_f64();
        let group = proof
            .get("evidence_handles")
            .unwrap_or(&proof["selected_account_ids"]);
        let scope = wanted_scope(group);
        let group = strings(group);
        let eligible = if proof["legacy_origin"] == "official_selection" {
            json!(true)
        } else {
            Value::Null
        };
        let valid = !handles.is_empty()
            && proof["evidence_scope"] == "selection"
            && stamp.zip(expiry).is_some_and(|(s, e)| {
                s.is_finite() && e.is_finite() && s > 0.0 && s <= now && now < e.min(s + 86400.0)
            })
            && truth(&scope)
            && group.len() <= 30
            && ["official_selection", "saved_selection"].contains(&text(&proof["legacy_origin"]))
            && proof["selection_ready"] == true
            && proof["accounts"].is_array()
            && array(&proof["accounts"]).len() == group.len()
            && array(&proof["accounts"]).iter().all(|a| {
                a.is_object()
                    && group.contains(&text(&a["id"]).to_owned())
                    && a.get("eligible").is_some()
                    && a["eligible"] == eligible
                    && !truth(&a["issue"])
            })
            && array(&proof["accounts"])
                .iter()
                .map(|a| text(&a["id"]))
                .collect::<BTreeSet<_>>()
                == group.iter().map(String::as_str).collect()
            && group.iter().collect::<BTreeSet<_>>() == handles.iter().collect();
        return if valid {
            (Some(true), String::new())
        } else {
            (None, "原批次选号记录已过期或与本次所选抖音号不符。".into())
        };
    }
    let reason = reason().unwrap_or("所选抖音号的本款资格尚未读全。".into());
    if proof
        .get("roster_complete")
        .unwrap_or(&proof["accounts_complete"])
        != true
        || !proof["accounts"].is_array()
    {
        return (None, reason);
    }
    let mut selected = vec![];
    for handle in handles {
        let matches: Vec<_> = array(&proof["accounts"])
            .iter()
            .filter(|r| r.is_object() && casefold(text(&r["id"])) == casefold(handle))
            .collect();
        if matches.is_empty() {
            return (
                Some(false),
                format!("{handle} 未列入本商品的完整可选号名单。"),
            );
        }
        if matches.len() != 1 || matches[0]["id"] != *handle || !matches[0]["eligible"].is_boolean()
        {
            return (None, reason);
        }
        if matches[0]["eligible"] == false {
            return (
                Some(false),
                format!("{handle} 不能投放本商品。{}", text(&matches[0]["reason"])),
            );
        }
        selected.push(matches[0]);
    }
    if proof["requires_mall"] == true && !selected.iter().any(|r| r["mall"] == true) {
        return (
            if selected.iter().all(|r| r["mall"] == false) {
                Some(false)
            } else {
                None
            },
            reason,
        );
    }
    if proof.get("selection_ready").is_some() && proof["selection_ready"] != true {
        return (None, reason);
    }
    (Some(true), String::new())
}
struct NamingClock(f64);
impl qianchuan_domain::names::Clock for NamingClock {
    fn now(&self) -> f64 {
        self.0
    }
}
fn sql_archived(value: &Value) -> bool {
    value["archived"] == true || value["archived"].as_f64() == Some(1.0)
}
fn sql_archive_filter(read: &ReadSnapshot<'_>, batch: &str, owner: &str) -> Result<bool> {
    let raw = read
        .preference(Some(&format!("workbench_archive:{owner}")), Some(batch))
        .map_err(err)?;
    raw.map(|s| {
        serde_json::from_str::<Value>(&s)
            .map(|v| sql_archived(&v))
            .map_err(|_| err("malformed JSON"))
    })
    .transpose()
    .map(|v| v.unwrap_or(false))
}
fn remaining(rows: &[Value], conflicts: bool) -> Vec<Value> {
    let allowed: Vec<_> = rows
        .iter()
        .filter(|r| {
            !truth(&r["has_submission_evidence"])
                && !truth(&r["merchant_excluded"])
                && !truth(&r["recheck_kind"])
                && !truth(&r["blocked_by_receipt"])
        })
        .collect();
    [
        vec!["ready", "needs_draft"],
        vec!["product_failed"],
        if conflicts {
            vec!["delivery_conflict"]
        } else {
            vec![]
        },
    ]
    .iter()
    .flat_map(|stages| {
        allowed
            .iter()
            .filter(|r| stages.contains(&text(&r["status"])))
            .map(|r| (*r).clone())
    })
    .collect()
}
const ITEM_READ: &[&str] = &[
    "author_picker_unverified",
    "product_search_unverified",
    "draft_read_unverified",
    "material_read_unverified",
];
fn retryable(e: &Error) -> bool {
    ITEM_READ.contains(&e.code.as_str())
        || [
            "page_loading",
            "browser_timeout",
            "navigation_timeout",
            "navigation_failed",
            "incomplete_product_result",
            "unverified_plan_scope",
        ]
        .contains(&e.code.as_str())
        || e.evidence["incomplete_product_result"] == true
        || e.evidence["unverified_plan_scope"] == true
        || ["incomplete", "unverified"].contains(&text(&e.evidence["filter_failure"]))
}
fn error_reason(e: &Error, stage: &str) -> String {
    diagnostic(
        &Evidence {
            message: &e.message,
            reported: &e.code,
            kind: &e.kind,
            ..Default::default()
        },
        stage,
        &Value::Null,
        WriteState::None,
    )["reason"]
        .as_str()
        .unwrap_or_default()
        .into()
}
impl Batch<'_> {
    fn publish(
        &self,
        io: &dyn Workbench,
        batch: &str,
        action: &str,
        data: &Value,
    ) -> Result<Value> {
        io.write()?;
        let accept = data
            .get("accept_delivery_conflicts")
            .unwrap_or(&Value::Bool(false));
        let accept = accept
            .as_bool()
            .ok_or_else(|| err("请明确确认本次所选计划的投放互斥处理方式。"))?;
        let scope = match action {
            "resolve_conflicts" => "conflicts",
            "publish_remaining" => "remaining",
            _ => "queue",
        };
        let retry_failed = action == "retry_failed";
        let resume = action != "publish";
        let owner = data["advertiser_id"].as_str();
        let products = &data["expected_product_ids"];
        let items = &data["expected_item_ids"];
        let explicit = !products.is_null() || !items.is_null();
        if scope == "conflicts" && !accept {
            return Err(err("请明确确认本次所选计划的投放互斥处理方式。"));
        }
        if (accept || scope == "remaining") && (owner.is_none_or(str::is_empty) || !explicit) {
            return Err(err("请先核对本次投放户、计划清单及预算。"));
        }
        let state = self.status(Some(batch), owner)?;
        if truth(&state["archived"])
            || truth(&state["activity"])
            || truth(&state["receipt_pending_count"])
                && (!explicit || owner.is_none_or(str::is_empty))
        {
            return Ok(state);
        }
        let mut permission = if retry_failed {
            "can_retry_failed"
        } else if resume {
            "can_resume"
        } else {
            "can_publish"
        };
        if scope == "remaining" {
            permission = "can_publish_remaining";
        }
        if !truth(&state[permission]) && (!accept || scope == "remaining") {
            return Ok(state);
        }
        let confirmed = if explicit {
            Some(requested(array(&state["rows"]), products, items)?)
        } else {
            None
        };
        let conflicts = array(&state["rows"])
            .iter()
            .filter(|r| {
                r["status"] == "delivery_conflict"
                    && !truth(&r["blocked_by_receipt"])
                    && !truth(&r["merchant_excluded"])
            })
            .map(|r| text(&r["item_id"]).to_owned())
            .collect::<BTreeSet<_>>();
        let mut queued;
        if scope == "conflicts" {
            permission = "can_resolve_conflicts";
            queued = confirmed.clone().unwrap_or_default();
            if queued.iter().any(|id| !conflicts.contains(id))
                || !data["run_limit"].is_null()
                    && data["run_limit"].as_u64() != Some(queued.len() as u64)
            {
                return Err(err("本次互斥清单已变化，请核对选择的计划与条数。"));
            }
        } else {
            queued = if scope == "remaining" {
                remaining(array(&state["rows"]), accept)
                    .iter()
                    .map(|r| text(&r["item_id"]).to_owned())
                    .collect()
            } else {
                array(&state["rows"])
                    .iter()
                    .filter(|r| {
                        (if retry_failed {
                            r["status"] == "product_failed"
                        } else {
                            ["ready", "needs_draft"].contains(&text(&r["status"]))
                        }) && !truth(&r["recheck_kind"])
                            && !truth(&r["blocked_by_receipt"])
                            && !truth(&r["merchant_excluded"])
                    })
                    .map(|r| text(&r["item_id"]).to_owned())
                    .collect::<Vec<_>>()
            };
            if !data["run_limit"].is_null() {
                let limit = data["run_limit"]
                    .as_u64()
                    .filter(|n| *n >= 1 && *n <= queued.len() as u64)
                    .ok_or_else(|| err("本次处理数量已变化，请重新确认商品数量与预算。"))?;
                if confirmed.is_none() {
                    return Err(err("请选择本次要处理的商品，并确认这几款的预算。"));
                }
                queued.truncate(limit as usize);
            }
            if confirmed.as_ref().is_some_and(|c| *c != queued)
                || confirmed.is_none() && truth(&state["independent_account_ids"])
            {
                return Err(err(
                    "本批可提交的商品已经变化，请刷新进度后确认当前商品与预算。",
                ));
            }
        }
        if !truth(&state[permission]) {
            return Ok(state);
        }
        let owner = text(&state["account_id"]);
        let token = (self.ids)();
        archive::run(self.store, batch, owner, &token, self.clock, || {
            let run = self
                .progress
                .begin(batch, queued.len(), "loading_batch", (self.clock)())?;
            transaction(self.store, |tx| {
                journal::begin(
                    tx,
                    batch,
                    owner,
                    &json!(queued),
                    if retry_failed { "failed" } else { scope },
                    accept,
                    self.clock,
                )
            })?;
            let rows = queued
                .iter()
                .map(|id| {
                    array(&state["rows"])
                        .iter()
                        .find(|r| r["item_id"] == *id)
                        .unwrap()
                        .clone()
                })
                .collect::<Vec<_>>();
            let result = self.publish_rows(io, batch, rows, &run, accept);
            transaction(self.store, |tx| {
                journal::finish(tx, batch, owner, self.clock)
            })?;
            result
        })?;
        self.status(Some(batch), data["advertiser_id"].as_str())
    }
    fn publish_rows(
        &self,
        io: &dyn Workbench,
        batch: &str,
        mut rows: Vec<Value>,
        run: &Run<'_>,
        accept: bool,
    ) -> Result<()> {
        let authorized = rows
            .iter()
            .map(|r| text(&r["item_id"]).to_owned())
            .collect::<BTreeSet<_>>();
        for round in 0..4 {
            if self.halted(batch, None)? {
                return Ok(());
            }
            let Some(pending) = self.publish_round(io, batch, &rows, run, accept)? else {
                return Ok(());
            };
            if !self.recheck_receipts(io, batch, &authorized, run)? {
                return Ok(());
            }
            let state = self.status(Some(batch), None)?;
            if pending.is_empty() {
                return Ok(());
            }
            let retry_stage = |r: &Value| {
                r["status"] == "needs_draft" || accept && r["status"] == "delivery_conflict"
            };
            let mut next = array(&state["rows"]).to_vec();
            for row in next.iter_mut().filter(|r| {
                pending.contains_key(text(&r["item_id"]))
                    && retry_stage(r)
                    && truth(&r["merchant_excluded"])
            }) {
                self.write(
                    batch,
                    text(&row["item_id"]),
                    &Outcome::new("skipped", "本商品已加入排除清单。"),
                )?;
                row["status"] = json!("skipped");
            }
            let retry = next
                .iter()
                .filter(|r| {
                    pending.contains_key(text(&r["item_id"]))
                        && authorized.contains(text(&r["item_id"]))
                        && retry_stage(r)
                        && ![
                            "has_submission_evidence",
                            "merchant_excluded",
                            "recheck_kind",
                            "blocked_by_receipt",
                        ]
                        .iter()
                        .any(|k| truth(&r[*k]))
                })
                .map(|r| text(&r["item_id"]).to_owned())
                .collect::<Vec<_>>();
            if retry.is_empty() || self.halted(batch, None)? {
                return Ok(());
            }
            if round == 3 {
                for item in retry {
                    self.write(
                        batch,
                        &item,
                        &Outcome::new(
                            "product_failed",
                            &format!("自动重试已达 3 轮，本款已跳过。{}", pending[&item]),
                        ),
                    )?;
                }
                return Ok(());
            }
            run.advance(
                "retry_wait",
                "",
                "",
                0,
                json!({"retry_round":round+1}),
                (self.clock)(),
            );
            io.sleep(8.0);
            if self.halted(batch, None)? {
                return Ok(());
            }
            let state = self.status(Some(batch), None)?;
            rows = array(&state["rows"])
                .iter()
                .filter(|r| {
                    retry.contains(&text(&r["item_id"]).to_owned())
                        && retry_stage(r)
                        && ![
                            "has_submission_evidence",
                            "recheck_kind",
                            "blocked_by_receipt",
                        ]
                        .iter()
                        .any(|k| truth(&r[*k]))
                })
                .cloned()
                .collect();
            if rows.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }
    fn publish_round(
        &self,
        io: &dyn Workbench,
        batch: &str,
        rows: &[Value],
        run: &Run<'_>,
        accept: bool,
    ) -> Result<Option<BTreeMap<String, String>>> {
        let meta = transaction(self.store, |tx| {
            let mut meta = raw_row(&tx.read(), BatchTable::Batch, batch)?
                .ok_or_else(|| err("请选择确切的本机批次。"))?;
            meta["started"] = json!(1);
            put(tx, BatchTable::Batch, &meta)?;
            for row in raw_items(&tx.read(), batch)? {
                if truth(&row["halted"]) {
                    let item = text(&row["item_id"]);
                    let mut progress =
                        raw_row(&tx.read(), BatchTable::ItemProgress, item)?.unwrap();
                    progress["halted"] = json!(0);
                    put(tx, BatchTable::ItemProgress, &progress)?;
                }
            }
            Ok(meta)
        })?;
        let config = meta["config"].clone();
        let owner = text(&meta["account"]);
        let mut shared = 0;
        let mut pending = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            if self.halted(batch, Some(owner))? {
                return Ok(None);
            }
            let position = index + 1;
            let product = text(&row["product_id"]);
            let item = text(&row["item_id"]);
            let handles = strings(&row["account_ids"]);
            let mut request = config.clone();
            for k in [
                "product_accounts",
                "verify_new_products",
                "independent_account_ids",
            ] {
                request.as_object_mut().unwrap().remove(k);
            }
            request.as_object_mut().unwrap().extend(json!({"phase":"apply","product_id":product,"plan_name":row["plan_name"],"account_ids":handles,"accept_delivery_conflicts":accept}).as_object().unwrap().clone());
            let (reference, is_excluded, is_held, duplicates) = transaction(self.store, |tx| {
                let reference = self.receipt_ref(&tx.read(), batch, owner, row)?;
                if truth(&row["previously_attempted"]) {
                    let mut progress = raw_row(&tx.read(), BatchTable::ItemProgress, item)?
                        .unwrap_or(json!({"tracking":item,"batch":batch,"halted":0}));
                    progress["retried"] = json!(1);
                    put(tx, BatchTable::ItemProgress, &progress)?;
                }
                if row["status"] == "delivery_conflict" {
                    tx.batch_conflict_transition(
                        batch,
                        owner,
                        item,
                        aixkom_store::ConflictTransition::NormalizeLegacy {
                            cancelled_message: CANCELLED,
                            message: CONFLICT,
                        },
                    )
                    .map_err(err)?;
                }
                Ok((
                    reference,
                    excluded(&tx.read(), product)?,
                    held(&tx.read(), owner)?.contains(product),
                    duplicate(
                        &tx.read(),
                        owner,
                        product,
                        &row["account_ids"],
                        Some(item),
                        None,
                    )?,
                ))
            })?;
            let name = text(&reference["tracking"]);
            if truth(&reference["named"]) {
                request["receipt_key"] = json!(name);
            }
            if is_excluded {
                self.write(
                    batch,
                    name,
                    &Outcome::new("skipped", "本商品已加入排除清单。"),
                )?;
                continue;
            }
            if is_held {
                self.write(batch, name, &Outcome::new("needs_draft", HELD))?;
                pending.insert(item.into(), HELD.into());
                continue;
            }
            if !duplicates.is_empty() {
                self.write(batch,name,&Outcome::new("skipped",&format!("该商品已有提交记录的抖音号：{}。请核对原计划，有缺号时使用「处理补号」。",duplicates.join("、"))))?;
                continue;
            }
            let mut armed = false;
            let mut submitted = None;
            let mut sent = 0.0;
            let mut stop = false;
            let mut skipped = false;
            let attempt = (|| -> Result<()> {
                transaction(self.store, |tx| {
                    journal::attempt(tx, batch, owner, item, self.clock)
                })?;
                run.advance(
                    "preparing_draft",
                    product,
                    item,
                    position,
                    json!({}),
                    (self.clock)(),
                );
                let note = |code: &str| {
                    transaction(self.store, |tx| {
                        journal::submission_event(tx, batch, owner, item, code, self.clock)
                    })
                };
                io.prepare(&request, &note, &mut |proof, submit| {
                    if self.halted(batch, Some(owner))? {
                        stop = true;
                        return Ok(());
                    }
                    if !aixkom_dedicated_session::session::draft::batch_proof_matches(
                        &request, proof,
                    )? {
                        return Err(err(
                            "当前草稿与已确认的商品、账号、设置或素材不一致，请核对后继续。",
                        ));
                    }
                    let mut preflight = BTreeMap::new();
                    if !handles.is_empty() {
                        run.advance(
                            "checking_product",
                            product,
                            item,
                            position,
                            json!({}),
                            (self.clock)(),
                        );
                        let (blocked, proofs, error) = self.blocked_creations(
                            io,
                            owner,
                            &[product.into()],
                            &handles,
                            true,
                            truth(&row["separate_group"]),
                        );
                        preflight = proofs;
                        if let Some((stage, message)) = blocked.get(product) {
                            if let Some(e) = error {
                                return Err(e);
                            }
                            self.write(
                                batch,
                                name,
                                &Outcome::new(
                                    if stage == "needs_draft" {
                                        "product_failed"
                                    } else {
                                        stage
                                    },
                                    message,
                                ),
                            )?;
                            skipped = true;
                            return Ok(());
                        }
                    }
                    io.write()?;
                    let claimed = transaction(self.store, |tx| {
                        if archive::stopped(&tx.read(), batch, owner)? {
                            stop = true;
                            return Ok(false);
                        }
                        if excluded(&tx.read(), product)? {
                            self.write_in(
                                tx,
                                batch,
                                name,
                                &Outcome::new("skipped", "本商品已加入排除清单。"),
                            )?;
                            skipped = true;
                            return Ok(false);
                        }
                        if held(&tx.read(), owner)?.contains(product) {
                            self.write_in(tx, batch, name, &Outcome::new("needs_draft", HELD))?;
                            pending.insert(item.into(), HELD.into());
                            skipped = true;
                            return Ok(false);
                        }
                        let prior = preflight.get(product);
                        let prior_ids = prior
                            .filter(|p| {
                                (0.0..=60.0).contains(
                                    &((self.clock)() - p["checked_at"].as_f64().unwrap_or(0.0)),
                                )
                            })
                            .map(|p| strings(&p["prior_plan_ids"]))
                            .unwrap_or_default();
                        if !duplicate(
                            &tx.read(),
                            owner,
                            product,
                            &row["account_ids"],
                            Some(item),
                            Some(&prior_ids),
                        )?
                        .is_empty()
                        {
                            self.write_in(
                                tx,
                                batch,
                                name,
                                &Outcome::new(
                                    "skipped",
                                    "本机已有同款相关账号的提交记录，请核对原计划和回执。",
                                ),
                            )?;
                            skipped = true;
                            return Ok(false);
                        }
                        let claimed = tx
                            .claim_workbench_creation(
                                batch,
                                name,
                                text(&row["status"]),
                                "正在等待平台回执。",
                            )
                            .map_err(err)?
                            != 0;
                        if claimed
                            && request["pause_when_empty"] == true
                            && array(&proof["video_results"])
                                .iter()
                                .all(|r| r["count"].as_f64() == Some(0.0))
                            && !super::dedicated_receipts::record_in(
                                tx,
                                &request,
                                proof,
                                (self.clock)(),
                                false,
                            )
                            .map_err(err)?
                        {
                            return Err(err("未能登记本款无视频暂停规则，请核对草稿。"));
                        }
                        if claimed && truth(&reference["named"]) {
                            let now = (self.clock)();
                            submitted = Some(now);
                            tx.set_plan_submitted(name, Some(now)).map_err(err)?;
                            if let Some(zero) = prior.filter(|p| {
                                (0.0..=60.0)
                                    .contains(&(now - p["checked_at"].as_f64().unwrap_or(0.0)))
                            }) {
                                tx.insert_preflight(
                                    Some(name),
                                    &serde_json::to_string(zero).map_err(err)?,
                                )
                                .map_err(err)?;
                            }
                        }
                        Ok(claimed)
                    })?;
                    if !claimed {
                        if !skipped {
                            stop = true;
                        }
                        return Ok(());
                    }
                    armed = true;
                    sent = io.mono();
                    run.advance(
                        "submitting",
                        product,
                        item,
                        position,
                        json!({}),
                        (self.clock)(),
                    );
                    let official = submit()?;
                    if truth(&reference["named"])
                        && let Some(official) =
                            official.filter(|v| aixkom_dedicated_session::session::valid_id(v))
                    {
                        transaction(self.store, |tx| {
                            tx.confirm_workbench_creation(name, &official)
                                .map_err(err)?;
                            Ok(())
                        })?;
                    }
                    self.write(
                        batch,
                        name,
                        &Outcome::new("submitted", "发布操作已发出，等待官方计划 ID。"),
                    )
                })
            })();
            if stop {
                return Ok(None);
            }
            if skipped {
                continue;
            }
            if let Err(e) = attempt {
                if armed {
                    if e.evidence["delivery_conflict_cancelled"] == true
                        && transaction(self.store, |tx| {
                            tx.release_workbench_creation(batch, name, submitted, CONFLICT)
                                .map(|r| r.released)
                                .map_err(err)
                        })?
                    {
                        continue;
                    }
                    self.write(
                        batch,
                        name,
                        &Outcome::new(
                            "submitted",
                            &format!(
                                "发布回执待核对。{}",
                                aixkom_contracts::public_reason_with_fallback(&e.message, "")
                            ),
                        ),
                    )?;
                } else {
                    let mut outcome = Outcome::new("needs_draft", "");
                    outcome.error = Some(&e);
                    if e.kind == "qianchuan"
                        && OUTCOMES.contains(&e.code.as_str())
                        && e.evidence["account_id"] == owner
                        && e.evidence["product_id"] == product
                    {
                        let message = format!("千川：{}", error_reason(&e, "draft"));
                        outcome.stage = &e.code;
                        outcome.message = &message;
                        self.write(batch, name, &outcome)?;
                        continue;
                    }
                    if retryable(&e) {
                        let reason = error_reason(&e, "draft");
                        pending.insert(item.into(), reason.clone());
                        let message = format!("当前页未读全，将自动重试。{reason}");
                        outcome.message = &message;
                        if ["incomplete_product_result", "unverified_plan_scope"]
                            .contains(&e.code.as_str())
                            || ["incomplete", "unverified"]
                                .contains(&text(&e.evidence["filter_failure"]))
                        {
                            outcome.error_stage = "lookup";
                        }
                        self.write(batch, name, &outcome)?;
                        run.advance(
                            "deferred",
                            product,
                            item,
                            position,
                            json!({"error":reason}),
                            (self.clock)(),
                        );
                        shared = if ITEM_READ.contains(&e.code.as_str())
                            || e.code == "incomplete_product_result"
                            || e.evidence["filter_failure"] == "incomplete"
                        {
                            0
                        } else {
                            shared + 1
                        };
                        if shared < 5 {
                            continue;
                        }
                        let message =
                            format!("连续 5 款未能读取共用的千川页面，本批暂停。{reason}");
                        outcome.message = &message;
                        self.write(batch, name, &outcome)?;
                        self.stop(batch, name)?;
                        return Ok(None);
                    }
                    if e.evidence["product_issue"] == true {
                        let reason = error_reason(&e, "draft");
                        outcome.stage = "product_failed";
                        outcome.message = &reason;
                        self.write(batch, name, &outcome)?;
                        run.advance(
                            "deferred",
                            product,
                            item,
                            position,
                            json!({"error":reason}),
                            (self.clock)(),
                        );
                        shared = 0;
                        continue;
                    }
                    let reason = aixkom_contracts::public_reason_with_fallback(
                        &e.message,
                        "未能完成本款草稿。",
                    );
                    let message = format!("本批暂停。{reason}");
                    outcome.message = &message;
                    self.write(batch, name, &outcome)?;
                    self.stop(batch, name)?;
                    return Ok(None);
                }
            }
            run.advance(
                "checking_receipt",
                product,
                item,
                position,
                json!({}),
                (self.clock)(),
            );
            match self.confirm_submission(io, batch, owner, row, sent, (run, position))? {
                "stop" => {
                    self.stop(batch, name)?;
                    return Ok(None);
                }
                "isolated" => {
                    run.advance(
                        "deferred",
                        product,
                        item,
                        position,
                        json!({"error":"本款待回执已保留，其他商品继续处理。"}),
                        (self.clock)(),
                    );
                    continue;
                }
                _ => shared = 0,
            }
        }
        Ok(Some(pending))
    }
    fn halted(&self, batch: &str, owner: Option<&str>) -> Result<bool> {
        snapshot(self.store, |r| {
            let meta = raw_row(r, BatchTable::Batch, batch)?
                .ok_or_else(|| err("请选择确切的本机批次。"))?;
            archive::stopped(r, batch, owner.unwrap_or(text(&meta["account"])))
        })
    }
    fn update_receipt(&self, name: &str, plan: &str, stage: &str, message: &str) -> Result<()> {
        transaction(self.store, |tx| {
            tx.update_receipt(name, Some(plan), stage, message)
                .map_err(err)?;
            Ok(())
        })
    }
    fn reconcile_pause(
        &self,
        io: &dyn Workbench,
        view: &mut dyn aixkom_dedicated_session::session::receipt_view::BatchReceiptPage,
        name: &str,
        options: (Option<f64>, bool, bool),
        report: &dyn Fn(&str, Value),
    ) -> Result<()> {
        use aixkom_dedicated_session::session::receipt_view::{can_pause, unchanged_empty};
        let (window, recover, confirmed) = options;
        let rows = self
            .store
            .read_snapshot(|r| r.pending_receipts(view.account()))
            .map_err(err)?;
        for row in rows.into_iter().filter(|r| cell(&r.name) == name) {
            let ids = [&row.plan, &row.official_id, &row.batch_plan]
                .into_iter()
                .map(cell)
                .filter(truth)
                .map(|v| text(&v).to_owned())
                .collect::<BTreeSet<_>>();
            let display = cell(&row.display);
            let mut rec = json!({"account":cell(&row.account),"product":cell(&row.product),"name":if truth(&display){display.clone()}else{json!(name)},"authors":cell(&row.authors),"created":if truth(&cell(&row.batch)){cell(&row.submitted)}else{cell(&row.created)},"plan":if ids.len()==1{json!(ids.first())}else{Value::Null},"stage":cell(&row.stage),"message":cell(&row.message),"display":display,"official_id":cell(&row.official_id),"submitted":cell(&row.submitted),"batch":cell(&row.batch),"batch_plan":cell(&row.batch_plan),"proof":cell(&row.proof),"named":truth(&cell(&row.display)),"preflight_zero":if truth(&cell(&row.proof)){decode(&row.proof)?}else{Value::Null}});
            let attempt = (|| -> Result<()> {
                if ids.len() > 1 {
                    return Err(err("本地回执与批次绑定的计划 ID 不一致，请核对正式计划。"));
                }
                report(
                    if truth(&rec["plan"]) {
                        "checking_pause"
                    } else {
                        "checking_receipt"
                    },
                    json!({"label":"核对无视频新计划的官方状态"}),
                );
                let mut observed = view.locate(&rec)?;
                if !truth(&observed) {
                    return Ok(());
                }
                let plan = id(&observed["id"])
                    .map_err(|_| err("新计划 ID 与已记录回执不一致，请手动核对"))?
                    .to_owned();
                if truth(&rec["plan"]) && rec["plan"] != plan {
                    return Err(err("新计划 ID 与已记录回执不一致，请手动核对"));
                }
                if self
                    .store
                    .read_snapshot(|r| r.receipt_plan_used(text(&rec["account"]), &plan, name))
                    .map_err(err)?
                {
                    return Err(err("此计划 ID 已属于另一条本机回执，请核对本次新计划。"));
                }
                if observed["state"] == "paused" {
                    return self.update_receipt(name, &plan, "paused", "已回读官方状态：已暂停");
                }
                if rec["stage"] == "pause_requested" {
                    return self.update_receipt(
                        name,
                        &plan,
                        "pause_requested",
                        "已请求暂停，等待官方状态或确认弹窗。请在千川核对",
                    );
                }
                if observed["state"] != "active" {
                    return self.update_receipt(
                        name,
                        &plan,
                        "review",
                        "已取得本批计划 ID，当前状态未确认为可暂停",
                    );
                }
                let batch = text(&rec["batch"]).to_owned();
                let owner = text(&rec["account"]).to_owned();
                let allowed = || self.halted(&batch, Some(&owner)).map(|v| !v);
                let mut signature = None;
                if !confirmed
                    && window.is_none()
                    && recover
                    && truth(&rec["batch"])
                    && rec["plan"] == plan
                    && observed["submission_verified"] == true
                    && allowed()?
                {
                    self.update_receipt(
                        name,
                        &plan,
                        "needs_confirmation",
                        "等待核实正式计划当前素材，可重新核对本批回执。",
                    )?;
                    rec["stage"] = json!("needs_confirmation");
                    let fresh = view.verify_empty(&rec, &plan)?;
                    if truth(&fresh) && fresh["id"] == plan && fresh["submission_verified"] == true
                    {
                        if fresh["state"] == "paused" {
                            return self.update_receipt(
                                name,
                                &plan,
                                "paused",
                                "已回读官方状态：已暂停",
                            );
                        }
                        if fresh["state"] == "active" {
                            signature = fresh.get("signature").cloned();
                            observed = fresh;
                        }
                    }
                    if signature.as_ref().is_none_or(|v| !truth(v)) || !allowed()? {
                        return self.update_receipt(name,&plan,"needs_confirmation","未能核实本批新计划当前仍无视频。请核对正式计划的商品、所选号及素材后，再核对回执或手动确认。");
                    }
                } else if !confirmed
                    && (window.is_none()
                        || truth(&rec["named"]) && !truth(&rec["official_id"])
                        || !unchanged_empty(&rec, &observed)?)
                {
                    return self.update_receipt(
                        name,
                        &plan,
                        "needs_confirmation",
                        "请在官方计划核对所选抖音号及素材仍与无视频草稿一致，然后确认暂停。",
                    );
                }
                if let Some(sent) = window
                    && (!(0.0..=60.0).contains(&(io.mono() - sent)) || !allowed()?)
                {
                    return self.update_receipt(
                        name,
                        &plan,
                        "needs_confirmation",
                        "自动暂停窗口已结束。请重新核对本批回执及正式计划素材。",
                    );
                }
                if !can_pause(&observed) {
                    return self.update_receipt(
                        name,
                        &plan,
                        "review",
                        "已定位新计划，未能识别唯一暂停控件，可在官方页暂停后重新核对。",
                    );
                }
                io.write()?;
                let claimed = transaction(self.store, |tx| {
                    tx.claim_receipt_pause(
                        name,
                        &plan,
                        text(&rec["stage"]),
                        "已请求暂停，等待官方状态。",
                    )
                    .map_err(err)
                })?;
                if claimed == 0 {
                    return Ok(());
                }
                report("pausing_plan", json!({"label":"暂停已确认无视频的新计划"}));
                view.pause_verified(&rec, &plan, confirmed, signature.as_ref())?;
                report("checking_pause", json!({"label":"回读官方暂停结果"}));
                let fresh = view.locate(&rec)?;
                if fresh["id"] == plan && fresh["state"] == "paused" {
                    self.update_receipt(name, &plan, "paused", "已回读官方状态：已暂停")?;
                }
                Ok(())
            })();
            if let Err(e) = attempt {
                let mut message = aixkom_contracts::public_reason(&e.message);
                if recover && rec["stage"] == "needs_confirmation" {
                    message.push_str(" 请稍后重新核对本批回执及正式计划素材。");
                }
                transaction(self.store, |tx| {
                    tx.message_unpaused_receipt(name, &message).map_err(err)?;
                    Ok(())
                })?;
                if e.kind == "qianchuan"
                    && ![
                        "page_loading",
                        "browser_timeout",
                        "navigation_timeout",
                        "navigation_failed",
                        "author_picker_unverified",
                        "product_search_unverified",
                        "draft_read_unverified",
                    ]
                    .contains(&e.code.as_str())
                {
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    fn match_receipt(
        &self,
        io: &dyn Workbench,
        batch: &str,
        owner: &str,
        row: &Value,
        sent: Option<f64>,
        progress: (&Run<'_>, usize),
    ) -> Result<(bool, Option<String>, Option<String>)> {
        let (run, position) = progress;
        let mut pending = None;
        let mut blocked = None;
        let mut item_pending = false;
        let mut settled = false;
        let attempt = io.receipts(&mut |view| {
            if view.account() != owner {
                return Err(Error::new(
                    "专用登录的广告账户与该批发布账户不同，请选择发布账户后核对回执。",
                    "account_mismatch",
                    "qianchuan",
                ));
            }
            let mut rec = snapshot(self.store, |r| self.receipt_ref(r, batch, owner, row))?;
            let tracking = text(&rec["tracking"]).to_owned();
            let observed = view.locate(&rec)?;
            if !truth(&observed) {
                item_pending = true;
                pending = Some("尚未读到本款唯一的新计划，稍候重新核对。".into());
                return Err(err(
                    "当前账户仍未匹配到本款的唯一新计划。可稍后在工具箱选择「核对回执」。",
                ));
            }
            let plan = id(&observed["id"])?.to_owned();
            if truth(&rec["plan"]) && rec["plan"] != plan {
                return Err(err("计划名与上次读到的计划 ID 不再一致，请在官方页核对。"));
            }
            let pause = transaction(self.store, |tx| {
                for meta in tx
                    .read()
                    .workbench_batches_recent_first(Some(owner))
                    .map_err(err)?
                {
                    if raw_items(&tx.read(), text(&meta["batch"]))?
                        .iter()
                        .any(|r| r["plan_id"] == plan && r["item_id"] != tracking)
                    {
                        return Err(err("此计划 ID 已被另一批次核对，请检查本次计划回执。"));
                    }
                }
                if observed["submission_verified"] == true
                    && truth(&rec["named"])
                    && !truth(&rec["acknowledged_id"])
                {
                    if tx
                        .confirm_workbench_creation(&tracking, &plan)
                        .map_err(err)?
                        == 0
                    {
                        return Err(err("官方计划与本机提交占用不一致，请核对回执。"));
                    }
                    rec["acknowledged_id"] = json!(plan);
                }
                tx.read().receipt_by_name(&tracking).map_err(err)
            })?;
            if pause.as_ref().is_some_and(|p| cell(&p.stage) != "paused") {
                if row["status"] != "published_pause_pending" || row["plan_id"] != plan {
                    let mut out =
                        Outcome::new("published_pause_pending", "已找到新计划，等待核对暂停。");
                    out.plan = &plan;
                    self.write(batch, &tracking, &out)?;
                }
                let allowed = || self.halted(batch, Some(owner)).map(|v| !v);
                let just_created =
                    sent.is_some_and(|s| (0.0..=60.0).contains(&(io.mono() - s))) && allowed()?;
                let recovery = !just_created
                    && observed["submission_verified"] == true
                    && (!truth(&rec["named"]) || rec["acknowledged_id"] == plan);
                let report = |phase: &str, detail: Value| {
                    run.advance(
                        phase,
                        text(&row["product_id"]),
                        text(&row["item_id"]),
                        position,
                        json!({"detail":detail}),
                        (self.clock)(),
                    )
                };
                self.reconcile_pause(
                    io,
                    view,
                    &tracking,
                    (if just_created { sent } else { None }, recovery, false),
                    &report,
                )?;
                if just_created
                    && sent.is_some_and(|s| (0.0..=60.0).contains(&(io.mono() - s)))
                    && allowed()?
                    && (!truth(&rec["named"]) || rec["acknowledged_id"] == plan)
                {
                    let confirm = self
                        .store
                        .read_snapshot(|r| r.receipt_for_pause(owner, &tracking, &plan))
                        .map_err(err)?;
                    if confirm.is_some() {
                        self.reconcile_pause(io, view, &tracking, (sent, false, true), &report)?;
                    }
                }
                let pause = self
                    .store
                    .read_snapshot(|r| r.receipt_by_name(&tracking))
                    .map_err(err)?
                    .ok_or_else(|| err("本机暂停回执已变化。"))?;
                if cell(&pause.stage) != "paused" {
                    let message = cell(&pause.message);
                    let mut out = Outcome::new("published_pause_pending", text(&message));
                    out.plan = &plan;
                    self.write(batch, &tracking, &out)?;
                    pending = Some(text(&message).into());
                    return Ok(());
                }
            }
            let mut out = Outcome::new(
                "published",
                if pause.is_some() {
                    "已回读计划 ID 及暂停状态。"
                } else {
                    "已回读官方新计划 ID。"
                },
            );
            out.plan = &plan;
            self.write(batch, &tracking, &out)?;
            let stored = snapshot(self.store, |r| raw_row(r, BatchTable::Item, &tracking))?;
            if stored.is_none_or(|r| {
                !["published", "paused"].contains(&text(&r["stage"])) || r["plan"] != plan
            }) {
                return Err(err(
                    "已读到官方计划，但本机提交记录已变化，请先核对这款回执。",
                ));
            }
            settled = true;
            Ok(())
        });
        if let Err(e) = attempt {
            if retryable(&e) {
                pending = Some(error_reason(&e, "receipt"));
            } else if !item_pending {
                blocked = Some(error_reason(&e, "receipt"));
            }
            transaction(self.store, |tx| {
                if let Some(mut stored) =
                    raw_row(&tx.read(), BatchTable::Item, text(&row["item_id"]))?
                    && stored["batch"] == batch
                    && ["sending", "submitted", "published_pause_pending"]
                        .contains(&text(&stored["stage"]))
                {
                    stored["message"] = json!(e.message);
                    put(tx, BatchTable::Item, &stored)?;
                }
                Ok(())
            })?;
        }
        Ok((settled, pending, blocked))
    }
    fn confirm_submission(
        &self,
        io: &dyn Workbench,
        batch: &str,
        owner: &str,
        row: &Value,
        sent: f64,
        progress: (&Run<'_>, usize),
    ) -> Result<&'static str> {
        let (run, position) = progress;
        for attempt in 0..3 {
            let (settled, pending, blocked) =
                self.match_receipt(io, batch, owner, row, Some(sent), progress)?;
            if settled {
                return Ok("confirmed");
            }
            if blocked.is_some() || pending.is_none() {
                return Ok("stop");
            }
            if attempt == 2 {
                return Ok("isolated");
            }
            run.advance(
                "checking_receipt",
                text(&row["product_id"]),
                text(&row["item_id"]),
                position,
                json!({"receipt_retry":attempt+1,"error":pending}),
                (self.clock)(),
            );
            io.sleep([2.0, 5.0][attempt]);
        }
        Ok("isolated")
    }
    fn recheck_receipts(
        &self,
        io: &dyn Workbench,
        batch: &str,
        authorized: &BTreeSet<String>,
        run: &Run<'_>,
    ) -> Result<bool> {
        let state = self.status(Some(batch), None)?;
        for row in array(&state["rows"]).iter().filter(|r| {
            authorized.contains(text(&r["item_id"])) && PENDING.contains(&text(&r["status"]))
        }) {
            if self.halted(batch, Some(text(&state["account_id"])))? {
                return Ok(false);
            }
            run.advance(
                "checking_receipt",
                text(&row["product_id"]),
                text(&row["item_id"]),
                0,
                json!({}),
                (self.clock)(),
            );
            if row["status"] == "unknown" {
                transaction(self.store, |tx| {
                    tx.normalize_receipt_claim(batch, text(&row["item_id"]))
                        .map_err(err)?;
                    Ok(())
                })?;
            }
            if self
                .match_receipt(io, batch, text(&state["account_id"]), row, None, (run, 0))?
                .2
                .is_some()
            {
                self.stop(batch, text(&row["item_id"]))?;
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn reconcile(&self, io: &dyn Workbench, batch: &str, owner: Option<&str>) -> Result<Value> {
        let state = self.status(Some(batch), owner)?;
        if !truth(&state["can_reconcile"]) {
            return Ok(state);
        }
        let rows = array(&state["rows"])
            .iter()
            .filter(|r| PENDING.contains(&text(&r["status"])))
            .collect::<Vec<_>>();
        {
            let run = self
                .progress
                .begin(batch, rows.len(), "checking_receipt", (self.clock)())?;
            for (i, row) in rows.iter().enumerate() {
                run.advance(
                    "checking_receipt",
                    text(&row["product_id"]),
                    text(&row["item_id"]),
                    i + 1,
                    json!({}),
                    (self.clock)(),
                );
                if row["status"] == "unknown" {
                    transaction(self.store, |tx| {
                        tx.normalize_receipt_claim(batch, text(&row["item_id"]))
                            .map_err(err)?;
                        Ok(())
                    })?;
                }
                self.match_receipt(
                    io,
                    batch,
                    text(&state["account_id"]),
                    row,
                    None,
                    (&run, i + 1),
                )?;
            }
        }
        self.status(Some(batch), owner)
    }
    fn blocked_creations(
        &self,
        io: &dyn Workbench,
        owner: &str,
        products: &[String],
        handles: &[String],
        final_pass: bool,
        separate: bool,
    ) -> CreationChecks {
        let result = io
            .plans(owner, products, handles, separate, final_pass)
            .and_then(|v| {
                if v.is_object() {
                    Ok(v)
                } else {
                    Err(err("计划视图未返回逐商品核对结果。"))
                }
            });
        let mut blocked = BTreeMap::new();
        let mut preflight = BTreeMap::new();
        let decisions = match result {
            Ok(v) => v,
            Err(e) => {
                let why =
                    detail(&e.message, "lookup", &Value::Null, WriteState::None)["reason"].clone();
                for pid in products {
                    blocked.insert(
                        pid.clone(),
                        ("needs_draft".into(), format!("{COVERAGE}{}", text(&why))),
                    );
                }
                return (blocked, preflight, Some(e));
            }
        };
        for pid in products {
            let result = &decisions[pid];
            let action = if result.is_object() {
                text(&result["action"])
            } else {
                text(result)
            };
            let stop = match action {
                "repair" => Some((
                    "skipped",
                    "一个号已有计划，请到「处理补号」给原计划添加缺少的号和视频。".to_owned(),
                )),
                "skip" => Some(("skipped", "所选抖音号都已在该商品的计划中。".to_owned())),
                "new" => None,
                _ => {
                    let reason = if result.is_object() && truth(&result["reason"]) {
                        text(
                            &detail(
                                text(&result["reason"]),
                                "lookup",
                                &Value::Null,
                                WriteState::None,
                            )["reason"],
                        )
                        .to_owned()
                    } else {
                        String::new()
                    };
                    Some(("needs_draft", format!("{COVERAGE}{reason}")))
                }
            };
            if let Some((stage, message)) = stop {
                blocked.insert(pid.clone(), (stage.into(), message));
                continue;
            }
            if final_pass && result.is_object() {
                let zero = if truth(&result["preflight"]) {
                    &result["preflight"]
                } else {
                    &result["preflight_zero"]
                };
                let prior = zero.get("prior_plan_ids").cloned().unwrap_or(json!([]));
                let mut sorted = handles.to_vec();
                sorted.sort();
                if zero.is_object()
                    && zero["account_id"] == owner
                    && zero["product_id"] == *pid
                    && zero["account_ids"] == json!(sorted)
                    && zero["source"] == "web_product_filter"
                    && zero["complete"] == true
                    && zero["total"]
                        .as_u64()
                        .is_some_and(|n| n == 0 || separate && n > 0)
                    && prior.is_array()
                    && zero["total"].as_u64() == Some(array(&prior).len() as u64)
                    && array(&prior).iter().all(|p| {
                        p.as_str()
                            .is_some_and(aixkom_dedicated_session::session::valid_id)
                    })
                    && array(&prior)
                        .iter()
                        .map(text)
                        .collect::<BTreeSet<_>>()
                        .len()
                        == array(&prior).len()
                    && zero["checked_at"].is_number()
                {
                    preflight.insert(pid.clone(), zero.clone());
                }
            }
        }
        (blocked, preflight, None)
    }
    fn recheck(
        &self,
        io: &dyn Workbench,
        batch: &str,
        owner: Option<&str>,
        products: &Value,
        items: &Value,
    ) -> Result<Value> {
        let state = self.status(Some(batch), owner)?;
        if truth(&state["activity"]) || truth(&state["archived"]) {
            return Ok(state);
        }
        let owner = text(&state["account_id"]);
        let explicit = !products.is_null() || !items.is_null();
        let mut targets = array(&state["rows"])
            .iter()
            .filter(|r| truth(&r["recheck_kind"]))
            .cloned()
            .collect::<Vec<_>>();
        if explicit {
            let ids = requested(array(&state["rows"]), products, items)?;
            let mut available = targets.clone();
            for row in array(&state["rows"]) {
                if truth(&row["product_outcome"]) {
                    let mut row = row.clone();
                    row["recheck_kind"] = json!("accounts");
                    if let Some(old) = available
                        .iter_mut()
                        .find(|v| v["item_id"] == row["item_id"])
                    {
                        *old = row;
                    } else {
                        available.push(row);
                    }
                }
            }
            targets = ids
                .iter()
                .map(|id| {
                    available
                        .iter()
                        .find(|r| r["item_id"] == *id)
                        .cloned()
                        .ok_or_else(|| err("本款状态已变化，请刷新批次后核对。"))
                })
                .collect::<Result<_>>()?;
        }
        if targets.is_empty() {
            return Ok(state);
        }
        let mut refresh: Vec<(bool, Vec<String>, Vec<usize>)> = vec![];
        let mut forced = BTreeSet::new();
        for (index, row) in targets.iter().enumerate() {
            if row["recheck_kind"] == "accounts" {
                let previous =
                    text(&row["message"]).starts_with(ROSTER) && row["message"] != ROSTER;
                let force = truth(&row["product_outcome"]) || explicit && previous;
                if force {
                    forced.insert(index);
                }
                let group = strings(&row["target_account_ids"]);
                if let Some((_, _, indices)) = refresh
                    .iter_mut()
                    .find(|(f, g, _)| *f == force && *g == group)
                {
                    indices.push(index);
                } else {
                    refresh.push((force, group, vec![index]));
                }
            }
        }
        let mut rosters = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for (force, group, indices) in refresh {
            let pids = indices
                .iter()
                .map(|i| targets[*i]["product_id"].clone())
                .collect::<Vec<_>>();
            match io
                .rosters(owner, &json!(pids), &group, force)
                .and_then(|v| {
                    if v.is_object() {
                        Ok(v)
                    } else {
                        Err(err("可选号查询未返回逐款记录。"))
                    }
                }) {
                Ok(reads) => {
                    for i in indices {
                        if let Some(value) = reads.get(text(&targets[i]["product_id"])) {
                            rosters.insert(i, value.clone());
                        }
                    }
                }
                Err(e) => {
                    let reason = text(
                        &detail(&e.message, "accounts", &Value::Null, WriteState::None)["reason"],
                    )
                    .to_owned();
                    for i in indices {
                        errors.insert(i, reason.clone());
                    }
                }
            }
        }
        let mut groups: Vec<(Vec<String>, bool, Vec<usize>)> = vec![];
        let mut results: Vec<(usize, String, String)> = vec![];
        let mut restored = BTreeMap::<usize, Vec<String>>::new();
        for (index, row) in targets.iter().enumerate() {
            let pid = text(&row["product_id"]);
            let handles = strings(&row["target_account_ids"]);
            if !truth(&row["plan_name"]) {
                results.push((
                    index,
                    "skipped".into(),
                    "原批次缺少计划名称，请补全货号后重新预览。".into(),
                ));
                continue;
            }
            let mut wanted = strings(&row["account_ids"]);
            if row["recheck_kind"] == "accounts" {
                let mut proof = rosters.get(&index).unwrap_or(&Value::Null);
                if forced.contains(&index)
                    && proof.is_object()
                    && (proof["source"] == "legacy_batch"
                        || ["local", "legacy", "attempt"].contains(&text(&proof["cache_source"])))
                {
                    proof = &Value::Null;
                }
                let (verified, reason) =
                    selected_roster(proof, owner, pid, &handles, (self.clock)());
                if verified != Some(true) {
                    if aixkom_qianchuan_http::jobs::confirmed_product_outcome(proof, owner, pid) {
                        results.push((
                            index,
                            text(&proof["product_outcome"]).into(),
                            format!("千川：{reason}"),
                        ));
                    } else {
                        let detail = if rosters.contains_key(&index) {
                            reason
                        } else {
                            errors
                                .get(&index)
                                .cloned()
                                .unwrap_or("请重新读取本款可选抖音号。".into())
                        };
                        if truth(&row["product_outcome"]) && verified.is_none() {
                            let previous = text(&row["message"])
                                .split(" 本次重新检查：")
                                .next()
                                .unwrap_or_default();
                            results.push((
                                index,
                                text(&row["product_outcome"]).into(),
                                format!("{previous} 本次重新检查：{detail}"),
                            ));
                            continue;
                        }
                        results.push((
                            index,
                            "skipped".into(),
                            format!(
                                "{}{detail}",
                                if verified == Some(false) {
                                    "已核实本款所选号不可用。"
                                } else {
                                    ROSTER
                                }
                            ),
                        ));
                    }
                    continue;
                }
                wanted = handles.clone();
                restored.insert(index, handles);
            }
            wanted.sort();
            let separate = truth(&row["separate_group"]);
            if let Some((_, _, indices)) = groups
                .iter_mut()
                .find(|(h, s, _)| *h == wanted && *s == separate)
            {
                indices.push(index);
            } else {
                groups.push((wanted, separate, vec![index]));
            }
        }
        for (handles, separate, indices) in groups {
            let pids = indices
                .iter()
                .map(|i| text(&targets[*i]["product_id"]).to_owned())
                .collect::<Vec<_>>();
            let (blocked, _, _) =
                self.blocked_creations(io, owner, &pids, &handles, pids.len() == 1, separate);
            for i in indices {
                let (stage, message) = blocked
                    .get(text(&targets[i]["product_id"]))
                    .cloned()
                    .unwrap_or((
                        "ready".into(),
                        "已核实本款所选抖音号均无计划，等待确认发布。".into(),
                    ));
                results.push((i, stage, message));
            }
        }
        transaction(self.store, |tx| {
            if archive::stopped(&tx.read(), batch, owner)? {
                return self.status_in(&tx.read(), Some(batch), Some(owner), None, true);
            }
            let mut meta = raw_row(&tx.read(), BatchTable::Batch, batch)?.unwrap();
            let mut config = meta["config"].clone();
            let mut changed = false;
            for (i, mut stage, mut message) in results {
                let row = &targets[i];
                let item = text(&row["item_id"]);
                let pid = text(&row["product_id"]);
                let previous_stage = if truth(&row["product_outcome"]) {
                    text(&row["product_outcome"])
                } else {
                    text(&row["status"])
                };
                let prefix = if truth(&row["product_outcome"]) {
                    "千川："
                } else if row["recheck_kind"] == "accounts" {
                    ROSTER
                } else {
                    COVERAGE
                };
                let previous = tx
                    .read()
                    .recheckable_batch_items(
                        batch,
                        owner,
                        item,
                        previous_stage,
                        &format!("{prefix}%"),
                    )
                    .map_err(err)?;
                let Some(previous) = previous.first() else {
                    continue;
                };
                let current = if matches!(previous.handles, SqlCell::Null) {
                    product_accounts(&config, pid).clone()
                } else {
                    decode(&previous.handles)?
                };
                if current != row["account_ids"] {
                    continue;
                }
                let selected = restored.get(&i).map(|h| json!(h)).unwrap_or_else(|| {
                    if truth(&row["account_ids"]) {
                        row["account_ids"].clone()
                    } else {
                        row["target_account_ids"].clone()
                    }
                });
                if excluded(&tx.read(), pid)? {
                    stage = "skipped".into();
                    message = "本商品已加入排除清单。".into();
                } else if !duplicate(&tx.read(), owner, pid, &selected, Some(item), None)?
                    .is_empty()
                {
                    stage = "skipped".into();
                    message = "本商品的所选号已有提交记录，请先核对原计划及回执。".into();
                } else if let Some(handles) = restored.get(&i) {
                    if !matches!(previous.handles, SqlCell::Null) {
                        let mut group = raw_row(&tx.read(), BatchTable::ItemGroup, item)?.unwrap();
                        group["handles"] = json!(handles);
                        put(tx, BatchTable::ItemGroup, &group)?;
                    } else {
                        if config.get("product_accounts").is_none() {
                            config["product_accounts"] = json!({});
                        }
                        config["product_accounts"][pid] = json!(handles);
                        changed = true;
                    }
                }
                if stage == "ready" && !truth(&config["verify_new_products"]) {
                    config["verify_new_products"] = json!(true);
                    changed = true;
                }
                let mut stored = raw_row(&tx.read(), BatchTable::Item, item)?.unwrap();
                stored["stage"] = json!(stage);
                stored["message"] = json!(message);
                put(tx, BatchTable::Item, &stored)?;
            }
            if changed {
                meta["config"] = config;
                put(tx, BatchTable::Batch, &meta)?;
            }
            self.status_in(&tx.read(), Some(batch), owner.into(), None, true)
        })
    }
    fn scoped_draft(
        &self,
        io: &dyn Workbench,
        user_key: &str,
        action: &str,
        data: &Value,
    ) -> Result<Value> {
        let owner = io.owner()?;
        if !aixkom_dedicated_session::session::valid_id(&owner) || data["advertiser_id"] != owner {
            return Err(err(
                "当前连接的广告主与草稿不同，请切回原广告主或新建草稿。",
            ));
        }
        let purpose = text(&data["purpose"]);
        if !["batch_create", "gap_fill"].contains(&purpose) {
            return Err(err("请选择批量建计划或查漏补建用途。"));
        }
        let key = format!("workbench_draft_v1:{user_key}:{owner}");
        if action == "save_draft" {
            let form = aixkom_dedicated_session::session::draft::saved_batch_form(&data["form"])?;
            transaction(self.store, |tx| {
                if !data["batch_id"].is_null() {
                    let batch = text(&data["batch_id"]);
                    if batch.len() != 32
                        || !batch
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    {
                        return Err(err("请重新选择批次。"));
                    }
                    if self.draft_products(&tx.read(), batch, &owner)?
                        != strings(&form["product_ids"]).into_iter().collect()
                    {
                        return Err(err("批次商品与草稿不同，请重新选择。"));
                    }
                }
                tx.replace_preference(
                    Some(&key),
                    Some(purpose),
                    &aixkom_qianchuan_library::dumps(
                        &json!({"form":form,"batch_id":data["batch_id"]}),
                    ),
                )
                .map_err(err)?;
                Ok(())
            })?;
            return Ok(json!({"saved":true}));
        }
        if action != "restore_draft" {
            return Err(err("未知草稿操作。"));
        }
        if io.verify_owner(&owner)? != owner {
            return Err(err("广告主已切换，请重新连接并刷新。"));
        }
        let catalog = io.catalog()?;
        if catalog["complete"] != true || io.owner()? != owner {
            return Err(err("广告主或在售清单未核实，请重新连接并刷新。"));
        }
        snapshot(self.store, |read| {
            let saved = read
                .preference(Some(&key), Some(purpose))
                .map_err(err)?
                .ok_or_else(|| err("当前广告主和用途没有草稿，请重新选择商品。"))?;
            let saved: Value = serde_json::from_str(&saved).map_err(err)?;
            let products: BTreeSet<_> =
                strings(&saved["form"]["product_ids"]).into_iter().collect();
            if truth(&saved["batch_id"])
                && self.draft_products(read, text(&saved["batch_id"]), &owner)? != products
            {
                return Err(err("原批次商品已变更，请刷新并重新选择。"));
            }
            let current: BTreeSet<_> = array(&catalog["items"])
                .iter()
                .map(|r| text(&r["id"]).to_owned())
                .collect();
            let missing = products.difference(&current).count();
            if missing > 0 {
                return Err(err(format!(
                    "草稿有 {missing} 款商品已不在当前在售清单，请重新选择后保存。"
                )));
            }
            Ok(saved)
        })
    }
    fn write_in(
        &self,
        tx: &BatchWrite<'_>,
        batch: &str,
        name: &str,
        outcome: &Outcome<'_>,
    ) -> Result<()> {
        use aixkom_store::BatchItemStage as S;
        let stage = match outcome.stage {
            "skipped" => S::Skipped,
            "needs_draft" => S::NeedsDraft,
            "product_failed" => S::ProductFailed,
            "product_unavailable" => S::ProductUnavailable,
            "product_no_match" => S::ProductNoMatch,
            "submitted" => S::Submitted,
            "published_pause_pending" => S::PublishedPausePending,
            "published" => S::Published,
            _ => return Err(err("批次状态无效。")),
        };
        let changed = tx
            .write_batch_item(
                batch,
                name,
                stage,
                outcome.message,
                outcome.plan,
                &format!("{CONFLICT} 本次单独处理未完成。{}", outcome.message),
            )
            .map_err(err)?;
        if changed.changed + changed.conflict_message > 0 {
            let stored = raw_row(&tx.read(), BatchTable::Item, name)?
                .ok_or_else(|| err("本次计划行已变化，请刷新批次。"))?;
            journal::outcome(
                tx,
                batch,
                text(&stored["account"]),
                name,
                &journal::Outcome {
                    status: text(&stored["stage"]),
                    message: text(&stored["message"]),
                    error: outcome.error,
                    stage: outcome.error_stage,
                },
                self.clock,
            )?;
        }
        Ok(())
    }
    fn write(&self, batch: &str, name: &str, outcome: &Outcome<'_>) -> Result<()> {
        transaction(self.store, |tx| self.write_in(tx, batch, name, outcome))
    }
    fn stop(&self, batch: &str, name: &str) -> Result<()> {
        transaction(self.store, |tx| {
            let mut value = raw_row(&tx.read(), BatchTable::ItemProgress, name)?
                .unwrap_or(json!({"tracking":name,"batch":batch,"retried":0,"halted":0}));
            value["halted"] = json!(1);
            put(tx, BatchTable::ItemProgress, &value)
        })
    }
    fn receipt_ref(
        &self,
        read: &ReadSnapshot<'_>,
        batch: &str,
        owner: &str,
        row: &Value,
    ) -> Result<Value> {
        let item = read
            .batch_receipt_ref(batch, text(&row["product_id"]), text(&row["item_id"]))
            .map_err(err)?
            .ok_or_else(|| err("本次计划行已变化，请刷新批次。"))?;
        Ok(
            json!({"tracking":cell(&item.name),"account":owner,"name":row["plan_name"],"product":row["product_id"],"named":!matches!(item.display,SqlCell::Null),"created":cell(&item.submitted),"authors":row["account_ids"],"acknowledged_id":cell(&item.official_id),"plan":if truth(&row["plan_id"]){row["plan_id"].clone()}else{cell(&item.official_id)},"preflight_zero":if truth(&cell(&item.proof)){decode(&item.proof)?}else{Value::Null}}),
        )
    }
    fn prioritize(&self, batch: &str, owner: &str, items: &Value) -> Result<Value> {
        id(&json!(owner))?;
        {
            let _run = self
                .progress
                .begin(batch, 1, "reordering", (self.clock)())?;
            transaction(self.store, |tx| {
                let state = self.status_in(&tx.read(), Some(batch), Some(owner), None, true)?;
                if truth(&state["archived"]) {
                    return Err(err("本批已存档，请先恢复再调整队列。"));
                }
                let ids = requested(array(&state["rows"]), &Value::Null, items)?;
                let row = array(&state["rows"])
                    .iter()
                    .find(|r| r["item_id"] == ids[0])
                    .unwrap();
                if ids.len() != 1
                    || state["last_stop_item_id"] != ids[0]
                    || truth(&row["blocked_by_receipt"])
                    || row["status"] != "needs_draft"
                    || truth(&row["has_submission_evidence"])
                    || truth(&row["merchant_excluded"])
                    || truth(&row["recheck_kind"])
                {
                    return Err(err(
                        "这款已变化或有待核对的提交记录，请刷新批次后再加入队列。",
                    ));
                }
                let mut first = i64::MAX;
                for key in tx.read().batch_keys(BatchTable::Item).map_err(err)? {
                    if let Some(raw) = tx.read().batch_row(BatchTable::Item, &key).map_err(err)?
                        && raw["batch"] == batch
                    {
                        first = first.min(raw["position"].as_i64().unwrap_or(0));
                    }
                }
                let mut item = raw_row(&tx.read(), BatchTable::Item, &ids[0])?.unwrap();
                item["position"] = json!(
                    first
                        .checked_sub(1)
                        .ok_or_else(|| err("队列位置超出范围。"))?
                );
                put(tx, BatchTable::Item, &item)?;
                self.write_in(
                    tx,
                    batch,
                    &ids[0],
                    &Outcome::new("needs_draft", "已重新加入队首，点击开始发布后处理。"),
                )?;
                if let Some(mut p) = raw_row(&tx.read(), BatchTable::ItemProgress, &ids[0])?
                    && p["batch"] == batch
                {
                    p["halted"] = json!(0);
                    put(tx, BatchTable::ItemProgress, &p)?;
                }
                Ok(())
            })?;
        }
        self.status(Some(batch), Some(owner))
    }
    fn skip_conflict(
        &self,
        batch: &str,
        owner: &str,
        products: &Value,
        items: &Value,
    ) -> Result<Value> {
        id(&json!(owner))?;
        transaction(self.store, |tx| {
            let state = self.status_in(&tx.read(), Some(batch), Some(owner), None, true)?;
            if truth(&state["archived"]) {
                return Err(err("本批已存档，请先恢复再处理互斥。"));
            }
            let ids = requested(array(&state["rows"]), products, items)?;
            if ids.len() != 1
                || !array(&state["rows"])
                    .iter()
                    .any(|r| r["item_id"] == ids[0] && r["status"] == "delivery_conflict")
            {
                return Err(err("请选择一条等待确认投放互斥的计划。"));
            }
            if tx
                .batch_conflict_transition(
                    batch,
                    owner,
                    &ids[0],
                    aixkom_store::ConflictTransition::Skip {
                        cancelled_message: CANCELLED,
                    },
                )
                .map_err(err)?
                != 1
            {
                return Err(err("该商品的投放互斥状态已变化，请刷新进度。"));
            }
            Ok(())
        })?;
        self.status(Some(batch), Some(owner))
    }
    fn draft_products(
        &self,
        read: &ReadSnapshot<'_>,
        batch: &str,
        owner: &str,
    ) -> Result<BTreeSet<String>> {
        let config = archive::validate(read, batch, owner)?["config"].clone();
        let archive = archive::read(read, batch, owner)?;
        if truth(&archive["archived"]) || truth(&archive["pause_requested"]) {
            return Err(err("该任务已存档或已停止，请查看存档后重新建草稿。"));
        }
        if archive::running(&archive) {
            return Err(err("该任务正在被占用，请等执行结束后刷新。"));
        }
        let rows = read.journal_draft_products(batch).map_err(err)?;
        if rows.is_empty() {
            return Err(err("任务没有商品，请重新选择商品。"));
        }
        let mut products = BTreeSet::new();
        for row in rows {
            let plan = cell(&row.plan);
            let official = cell(&row.official_id);
            let status = cell(&row.stage);
            let pid = cell(&row.product);
            let name = cell(&row.name);
            if truth(&plan)
                || truth(&official)
                || ["published", "paused", "published_pause_pending"].contains(&text(&status))
            {
                return Err(err("该任务已发布，不能恢复为草稿，请查看发布回执。"));
            }
            if ["cancelled", "void", "skipped"].contains(&text(&status)) {
                return Err(err("该任务已作废或跳过，请重新建立草稿。"));
            }
            let handles = decoded(&row.handles, json!([]));
            let targets = decoded(&row.targets, json!([]));
            let selected = if truth(&handles) {
                handles
            } else if truth(&targets) {
                targets
            } else if truth(&config["product_accounts"][text(&pid)]) {
                config["product_accounts"][text(&pid)].clone()
            } else {
                config["account_ids"].clone()
            };
            if !["ready", "needs_draft"].contains(&text(&status))
                || !matches!(row.submitted, SqlCell::Null)
                || truth(&cell(&row.receipt))
                || !duplicate(
                    read,
                    owner,
                    text(&pid),
                    &selected,
                    Some(text(&name)),
                    Some(&[]),
                )?
                .is_empty()
            {
                return Err(err("该任务已有占用或状态待核实，请刷新批次并核对回执。"));
            }
            products.insert(text(&pid).to_owned());
        }
        Ok(products)
    }
    fn regroup(
        &self,
        batch: &str,
        owner: &str,
        independent: &Value,
        expected: &Value,
        preview: bool,
    ) -> Result<Value> {
        id(&json!(owner))?;
        if batch.is_empty() {
            return Err(err("请选择要调整抖音号分组的本地批次。"));
        }
        transaction(self.store, |tx| {
            let state = self.status_in(&tx.read(), Some(batch), Some(owner), None, true)?;
            if truth(&state["archived"]) {
                return Err(err("本批已存档，请先恢复再调整。"));
            }
            if truth(&state["activity"]) {
                return Err(err("批次正在处理，请等待本轮结束再调整分组。"));
            }
            if *expected
                != json!(
                    array(&state["rows"])
                        .iter()
                        .map(|r| r["item_id"].clone())
                        .collect::<Vec<_>>()
                )
            {
                return Err(err("批次计划行已变化，请刷新后重新预览分组。"));
            }
            let selected = strings(&state["account_ids"]);
            let independent =
                qianchuan_domain::validate_independent(&selected, independent).map_err(err)?;
            if state["independent_account_ids"] == independent {
                return Ok(state);
            }
            if state["regroupable_count"] == 0 {
                return Err(err("本批没有可以调整分组的未提交计划。"));
            }
            let mut meta = raw_row(&tx.read(), BatchTable::Batch, batch)?.unwrap();
            let mut config = meta["config"].clone();
            config["independent_account_ids"] = independent.clone();
            config["verify_new_products"] = json!(true);
            config["roster_storage"] = json!("per_product_cache");
            let mut overlay = raw_items(&tx.read(), batch)?;
            for row in &mut overlay {
                let item = raw_row(&tx.read(), BatchTable::Item, text(&row["item_id"]))?.unwrap();
                let group = raw_row(&tx.read(), BatchTable::ItemGroup, text(&row["item_id"]))?
                    .unwrap_or(json!({}));
                row["_position"] = item["position"].clone();
                row["_ordinal"] = group.get("ordinal").cloned().unwrap_or(json!(0));
            }
            let mut products = vec![];
            for row in array(&state["rows"]) {
                let pid = text(&row["product_id"]);
                if !products.iter().any(|s| s == pid) {
                    products.push(pid.to_owned());
                }
            }
            let mut changes = vec![];
            for pid in products {
                let rows: Vec<_> = array(&state["rows"])
                    .iter()
                    .filter(|r| r["product_id"] == pid)
                    .collect();
                let pending: Vec<_> = rows
                    .iter()
                    .filter(|r| truth(&r["regroupable"]))
                    .copied()
                    .collect();
                if pending.is_empty() {
                    continue;
                }
                let fixed: Vec<_> = rows
                    .iter()
                    .filter(|r| !truth(&r["regroupable"]))
                    .copied()
                    .collect();
                let occupied: BTreeSet<_> = fixed
                    .iter()
                    .flat_map(|r| {
                        strings(if truth(&r["target_account_ids"]) {
                            &r["target_account_ids"]
                        } else {
                            &state["account_ids"]
                        })
                    })
                    .collect();
                let targets: BTreeSet<_> = pending
                    .iter()
                    .flat_map(|r| strings(&r["target_account_ids"]))
                    .filter(|h| !occupied.contains(h))
                    .collect();
                let eligible: BTreeSet<_> = pending
                    .iter()
                    .flat_map(|r| strings(&r["account_ids"]))
                    .collect();
                let wanted: Vec<_> = selected
                    .iter()
                    .filter(|h| targets.contains(*h))
                    .cloned()
                    .collect();
                let desired = qianchuan_domain::plan_groups(&wanted, &strings(&independent));
                let unchanged = |kind: &Value, group: &Value| {
                    pending
                        .iter()
                        .rev()
                        .find(|r| {
                            r["separate_group"] == truth(&independent)
                                && r["group_kind"] == *kind
                                && r["target_account_ids"] == *group
                        })
                        .copied()
                };
                let retained: BTreeSet<_> = array(&desired)
                    .iter()
                    .filter_map(|d| unchanged(&d[0], &d[1]).map(|r| text(&r["item_id"]).to_owned()))
                    .collect();
                let changed: Vec<_> = pending
                    .iter()
                    .filter(|r| !retained.contains(text(&r["item_id"])))
                    .copied()
                    .collect();
                if changed.is_empty() {
                    continue;
                }
                let first = changed[0];
                let first_item =
                    raw_row(&tx.read(), BatchTable::Item, text(&first["item_id"]))?.unwrap();
                let group = raw_row(&tx.read(), BatchTable::ItemGroup, text(&first["item_id"]))?;
                let base = if let Some(group) = group {
                    group["base_name"].clone()
                } else {
                    raw_row(&tx.read(), BatchTable::PlanName, text(&first["item_id"]))?
                        .map(|n| n["display"].clone())
                        .unwrap_or(Value::Null)
                };
                let issue = if base == "" {
                    changed
                        .iter()
                        .find(|r| !truth(&r["plan_name"]))
                        .map(|r| text(&r["message"]))
                        .unwrap_or("请补充商品货号。")
                } else {
                    ""
                };
                let mut previous: Vec<_> = changed
                    .iter()
                    .map(|r| text(&r["item_id"]).to_owned())
                    .collect();
                previous.sort();
                for row in &changed {
                    let tracking = text(&row["item_id"]);
                    overlay.retain(|r| r["item_id"] != tracking);
                    for table in [BatchTable::Item, BatchTable::PlanName] {
                        changes.push(Mutation::Delete(table, tracking.into()));
                    }
                    changes.push(Mutation::DeletePreflight(tracking.into()));
                    for table in [BatchTable::ItemGroup, BatchTable::ItemProgress] {
                        changes.push(Mutation::Delete(table, tracking.into()));
                    }
                }
                for desired in array(&desired) {
                    if unchanged(&desired[0], &desired[1]).is_some() {
                        continue;
                    }
                    let seed = aixkom_qianchuan_library::dumps(&json!([
                        batch, pid, desired[0], desired[1], previous
                    ]));
                    let tracking = format!("商品乘方-{pid}-{}", regroup_uuid(&seed));
                    let handles = if array(&desired[1])
                        .iter()
                        .all(|v| eligible.contains(text(v)))
                    {
                        desired[1].clone()
                    } else {
                        json!([])
                    };
                    let spec = ItemSpec {
                        batch,
                        position: first_item["position"].as_i64().unwrap_or(0),
                        owner,
                        product: &pid,
                        tracking: &tracking,
                        targets: &desired[1],
                        handles: &handles,
                        kind: text(&desired[0]),
                        config: &config,
                        base: &base,
                        issue,
                        scoped: true,
                    };
                    let new = self.item_rows(&tx.read(), &spec)?;
                    let lookup = |t| {
                        new.iter()
                            .find(|(table, _)| *table == t)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(Value::Null)
                    };
                    let item = lookup(BatchTable::Item);
                    let group = lookup(BatchTable::ItemGroup);
                    let name = lookup(BatchTable::PlanName);
                    overlay.push(json!({"item_id":tracking,"product_id":pid,"plan_name":if name.is_null(){item["name"].clone()}else{name["display"].clone()},"targets":aixkom_qianchuan_library::dumps(&group["targets"]),"handles":aixkom_qianchuan_library::dumps(&group["handles"]),"group_kind":group["kind"],"separate_group":group["separate_group"],"status":item["stage"],"plan_id":item["plan"],"message":item["message"],"submitted":null,"official_id":null,"retried":null,"halted":null,"merchant_excluded":i64::from(excluded(&tx.read(),&pid)?),"has_receipt":0,"_position":item["position"],"_ordinal":group["ordinal"]}));
                    changes.extend(new.into_iter().map(|(t, v)| Mutation::Insert(t, v)));
                }
            }
            overlay.sort_by_key(|r| {
                (
                    r["_position"].as_i64().unwrap_or(0),
                    r["_ordinal"].as_i64().unwrap_or(0),
                )
            });
            for row in &mut overlay {
                row.as_object_mut().unwrap().remove("_position");
                row.as_object_mut().unwrap().remove("_ordinal");
            }
            meta["config"] = config;
            changes.push(Mutation::Put(BatchTable::Batch, meta.clone()));
            validate_insertions(&tx.read(), &changes)?;
            let result = self.status_in(
                &tx.read(),
                Some(batch),
                Some(owner),
                Some(&Overlay {
                    meta,
                    rows: overlay,
                }),
                true,
            )?;
            if !preview {
                apply_mutations(tx, &changes)?;
            }
            Ok(result)
        })
    }
    fn mapping(
        &self,
        data: &Value,
        key: &str,
        products: &[String],
        selected: &[String],
    ) -> Result<Option<Value>> {
        let Some(raw) = data.get(key) else {
            return Ok(None);
        };
        if !raw.is_object()
            || raw.as_object().unwrap().keys().collect::<BTreeSet<_>>()
                != products.iter().collect::<BTreeSet<_>>()
        {
            return Err(err("逐款选号需要包括本次全部商品，请刷新整批读取结果。"));
        }
        for rows in raw.as_object().unwrap().values() {
            if *rows != json!([]) {
                let (_, _, ids) = aixkom_dedicated_session::session::draft::batch_inputs(
                    &json!("1"),
                    &json!("1"),
                    rows,
                )?;
                if ids.iter().any(|s| !selected.contains(s)) {
                    return Err(err("逐款抖音号须来自本批勾选的账号。"));
                }
            }
        }
        Ok(Some(raw.clone()))
    }
    fn item_rows(
        &self,
        read: &ReadSnapshot<'_>,
        i: &ItemSpec<'_>,
    ) -> Result<Vec<(BatchTable, Value)>> {
        let mut rows = vec![];
        let independent = &i.config["independent_account_ids"];
        let named = !i.base.is_null() || truth(independent);
        let mut issue = i.issue.to_owned();
        if named {
            let base = if i.base.is_null() {
                format!("商品乘方-{}", i.product)
            } else {
                text(i.base).into()
            };
            let display =
                match qianchuan_domain::group_plan_name(&base, &strings(i.targets), i.kind, None) {
                    Ok(v) => v,
                    Err(e) => {
                        issue = err(e).message;
                        json!("")
                    }
                };
            rows.push((BatchTable::PlanName,json!({"tracking":i.tracking,"display":display,"submitted":null,"official_id":null})));
        }
        if i.scoped {
            let ordinal = if i.kind == "independent" {
                array(&i.config["account_ids"])
                    .iter()
                    .position(|s| Some(s) == array(i.targets).first())
                    .unwrap_or(0)
                    + 1
            } else {
                0
            };
            rows.push((BatchTable::ItemGroup,json!({"tracking":i.tracking,"targets":i.targets,"handles":i.handles,"kind":i.kind,"separate_group":i64::from(truth(independent)),"ordinal":ordinal,"base_name":i.base})));
        }
        let why = if !truth(i.targets) {
            "本次所选抖音号均无需为该商品新建计划。".into()
        } else if !truth(i.handles) {
            ROSTER.into()
        } else if !issue.is_empty() {
            issue
        } else if !duplicate(read, i.owner, i.product, i.handles, None, None)?.is_empty() {
            "本商品的所选号已有提交记录，请先核对原计划及回执。".into()
        } else if excluded(read, i.product)? {
            "本商品已加入排除清单。".into()
        } else {
            String::new()
        };
        rows.push((BatchTable::Item,json!({"batch":i.batch,"position":i.position,"account":i.owner,"product":i.product,"name":i.tracking,"stage":if why.is_empty(){"ready"}else{"skipped"},"plan":"","message":if why.is_empty(){"等待商家确认发布。"}else{&why}})));
        Ok(rows)
    }
    fn insert_item(&self, tx: &BatchWrite<'_>, i: &ItemSpec<'_>) -> Result<()> {
        for (table, row) in self.item_rows(&tx.read(), i)? {
            insert(tx, table, &row)?;
        }
        Ok(())
    }
    fn preview(&self, data: &Value) -> Result<Value> {
        let owner = id(&data["advertiser_id"])?;
        let values = data["product_ids"]
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| err("请选择要建计划的商品。"))?;
        let mut products = vec![];
        for p in values {
            let p = id(p)?.to_owned();
            if !products.contains(&p) {
                products.push(p);
            }
        }
        let (budget, roi, selected) = aixkom_dedicated_session::session::draft::batch_inputs(
            &data["budget"],
            &data["roi"],
            &data["account_ids"],
        )?;
        let mut config = json!({"budget":budget,"roi":roi,"account_ids":selected,"expected_account_id":owner,"roster_storage":"per_product_cache","auto_accounts":data["auto_accounts"]==true,"include_videos":data["include_videos"]==true,"pause_when_empty":data["pause_when_empty"]==true});
        if data["verify_new_products"] == true {
            config["verify_new_products"] = json!(true);
        }
        if selected
            .iter()
            .map(|s| casefold(s))
            .collect::<BTreeSet<_>>()
            .len()
            != selected.len()
        {
            return Err(err("所选抖音号 ID 重复，请核对。"));
        }
        let independent = qianchuan_domain::validate_independent(
            &selected,
            data.get("independent_account_ids").unwrap_or(&json!([])),
        )
        .map_err(err)?;
        if truth(&independent) {
            config["independent_account_ids"] = independent.clone();
            config["verify_new_products"] = json!(true);
        }
        for (key, label) in [
            ("commission", "含达人佣金出价"),
            ("smart_coupon", "智能优惠券"),
            ("aigc_creative", "AIGC 动态创意"),
        ] {
            if let Some(v) = data.get(key).filter(|v| !v.is_null()) {
                if !v.is_boolean() {
                    return Err(err(format!("{label}设置无效。")));
                }
                config[key] = v.clone();
            }
        }
        let mut names = BTreeMap::new();
        if let Some(naming) = data.get("naming") {
            let naming =
                qianchuan_domain::names::preview_names(naming, &NamingClock((self.clock)()))
                    .map_err(err)?;
            for row in array(&naming["rows"]) {
                names.insert(text(&row["product_id"]).to_owned(), row.clone());
            }
            if names.keys().collect::<BTreeSet<_>>() != products.iter().collect::<BTreeSet<_>>() {
                return Err(err("命名清单与当前批次商品不一致，请重新预览。"));
            }
            config["naming_date"] = naming["naming_date"].clone();
        }
        let targets = self.mapping(data, "product_target_accounts", &products, &selected)?;
        if let Some(mapping) = self.mapping(data, "product_accounts", &products, &selected)? {
            if !truth(&independent)
                && targets.is_none()
                && data["require_all_accounts"] == true
                && mapping.as_object().unwrap().values().any(|ids| {
                    truth(ids)
                        && strings(ids).into_iter().collect::<BTreeSet<_>>()
                            != selected.iter().cloned().collect()
                })
            {
                return Err(err(
                    "本批每款须包含全部所选号，部分账号不可用的商品应跳过。",
                ));
            }
            config["product_accounts"] = mapping;
        }
        let batch = (self.ids)();
        transaction(self.store, |tx| {
            insert(
                tx,
                BatchTable::Batch,
                &json!({"batch":batch,"account":owner,"config":config,"created":(self.clock)(),"started":0}),
            )?;
            for (pos, pid) in products.iter().enumerate() {
                let eligible = product_accounts(&config, pid);
                let target = targets.as_ref().map(|m| m[pid].clone()).unwrap_or_else(|| {
                    if truth(&independent) {
                        json!(selected)
                    } else if truth(eligible) {
                        eligible.clone()
                    } else {
                        json!(selected)
                    }
                });
                let chosen: Vec<_> = selected
                    .iter()
                    .filter(|h| array(&target).contains(&json!(h)))
                    .cloned()
                    .collect();
                let mut groups = qianchuan_domain::plan_groups(&chosen, &strings(&independent));
                if !truth(&groups) {
                    groups = json!([["shared", []]]);
                }
                for group in array(&groups) {
                    let accounts = &group[1];
                    let item = names.get(pid).unwrap_or(&Value::Null);
                    let tracking = format!("商品乘方-{pid}-{}", &(self.ids)()[..16]);
                    let empty = json!([]);
                    let handles = if array(accounts).iter().all(|v| array(eligible).contains(v)) {
                        accounts
                    } else {
                        &empty
                    };
                    self.insert_item(
                        tx,
                        &ItemSpec {
                            batch: &batch,
                            position: pos as i64,
                            owner,
                            product: pid,
                            tracking: &tracking,
                            targets: accounts,
                            handles,
                            kind: text(&group[0]),
                            config: &config,
                            base: &item["plan_name"],
                            issue: if truth(item) && item["status"] != "ready" {
                                text(&item["reason"])
                            } else {
                                ""
                            },
                            scoped: truth(&independent) || targets.is_some(),
                        },
                    )?;
                }
            }
            Ok(())
        })?;
        self.status(Some(&batch), None)
    }
    fn archives(&self, owner: Option<&str>) -> Result<Value> {
        if let Some(owner) = owner.filter(|s| !s.is_empty()) {
            id(&json!(owner))?;
        }
        snapshot(self.store, |read| {
            let mut summaries = vec![];
            for meta in read
                .workbench_batches_recent_first(owner.filter(|s| !s.is_empty()))
                .map_err(err)?
            {
                let state = self.status_in(
                    read,
                    Some(text(&meta["batch"])),
                    Some(text(&meta["account"])),
                    None,
                    false,
                )?;
                let mut summary = json!({});
                for key in [
                    "batch_id",
                    "account_id",
                    "title",
                    "created_at",
                    "updated_at",
                    "archived",
                    "pause_requested",
                    "paused",
                    "archive_message",
                    "stop_reason",
                    "activity",
                    "account_ids",
                    "independent_account_ids",
                    "counts",
                    "remaining_count",
                    "remaining_with_conflicts_count",
                    "receipt_pending_count",
                    "submission_evidence_count",
                    "budget",
                    "roi",
                    "daily_budget_total",
                    "failed_count",
                    "conflict_count",
                    "held_count",
                    "started",
                    "can_reconcile",
                    "last_stop_item_id",
                ] {
                    summary[key] = state[key].clone();
                }
                summary["total"] = json!(array(&state["rows"]).len());
                summary["product_total"] = json!(
                    array(&state["rows"])
                        .iter()
                        .map(|r| text(&r["product_id"]))
                        .collect::<BTreeSet<_>>()
                        .len()
                );
                summary["published_count"] = json!(
                    ["published", "paused", "published_pause_pending"]
                        .iter()
                        .map(|s| state["counts"][s].as_u64().unwrap_or(0))
                        .sum::<u64>()
                );
                summary["remaining_daily_budget_total"] = json!(multiply(
                    &state["budget"],
                    state["remaining_count"].as_u64().unwrap_or(0) as usize
                )?);
                summaries.push(summary);
            }
            Ok(json!({"archives":summaries}))
        })
    }
    fn status(&self, batch: Option<&str>, owner: Option<&str>) -> Result<Value> {
        snapshot(self.store, |r| self.status_in(r, batch, owner, None, true))
    }
    fn status_in(
        &self,
        read: &ReadSnapshot<'_>,
        batch: Option<&str>,
        owner: Option<&str>,
        overlay: Option<&Overlay>,
        include_recent: bool,
    ) -> Result<Value> {
        let owner = owner.filter(|s| !s.is_empty());
        if let Some(owner) = owner {
            id(&json!(owner))?;
        }
        let raw = |meta: &Value| -> Result<Vec<Value>> {
            if let Some(o) = overlay.filter(|o| o.meta["batch"] == meta["batch"]) {
                Ok(o.rows.clone())
            } else {
                raw_items(read, text(&meta["batch"]))
            }
        };
        let mut metas = read
            .workbench_batches_recent_first(owner)
            .map_err(err)?
            .into_iter()
            .map(Value::Object)
            .collect::<Vec<_>>();
        if let Some(o) = overlay {
            for meta in &mut metas {
                if meta["batch"] == o.meta["batch"] {
                    *meta = o.meta.clone();
                }
            }
        }
        let meta = if let Some(batch) = batch.filter(|s| !s.is_empty()) {
            let meta = if let Some(o) = overlay.filter(|o| o.meta["batch"] == batch) {
                Some(o.meta.clone())
            } else {
                raw_row(read, BatchTable::Batch, batch)?
            };
            let meta = meta.ok_or_else(|| err("本机没有这次发布预览。"))?;
            if owner.is_some_and(|o| meta["account"] != o) {
                return Err(err("本批次与当前投放户不同，请切回对应的投放户。"));
            }
            Some(meta)
        } else {
            let mut available = vec![];
            for meta in &metas {
                if !sql_archive_filter(read, text(&meta["batch"]), text(&meta["account"]))? {
                    available.push(meta.clone());
                }
            }
            let mut selected = None;
            if owner.is_some() {
                for meta in &available {
                    if meta["started"] == 1 && raw(meta)?.iter().any(open) {
                        selected = Some(meta.clone());
                        break;
                    }
                }
            }
            selected.or_else(|| available.first().cloned())
        };
        let Some(meta) = meta else {
            return Ok(
                json!({"batch_id":"","rows":[],"can_publish":false,"can_resume":false,"can_reconcile":false,"can_recheck":false,"recheck_count":0,"can_publish_remaining":false,"remaining_count":0,"remaining_with_conflicts_count":0,"activity":null,"receipt_pending_count":0,"submission_evidence_count":0,"regroupable_count":0,"account_ids":[],"independent_account_ids":[],"title":"","created_at":null,"updated_at":null,"archived":false,"pause_requested":false,"paused":false,"archive_message":"","stop_reason":""}),
            );
        };
        let account = text(&meta["account"]);
        let config = &meta["config"];
        let batch = text(&meta["batch"]);
        let archive_data = archive::read(read, batch, account)?;
        let held = held(read, account)?;
        let mut recent = vec![];
        if include_recent {
            for candidate in read
                .workbench_batches_recent_first(Some(account))
                .map_err(err)?
                .into_iter()
                .map(Value::Object)
            {
                if candidate["started"] != 1
                    || sql_archive_filter(read, text(&candidate["batch"]), account)?
                {
                    continue;
                }
                let rows = raw(&candidate)?;
                if !rows.is_empty()
                    && rows
                        .iter()
                        .any(|r| open(r) || OUTCOMES.contains(&text(&r["status"])))
                {
                    recent.push(json!({"batch_id":candidate["batch"],"account_id":candidate["account"],"started":candidate["started"],"total":rows.len(),"unresolved":rows.iter().filter(|r|unresolved(r)).count()}));
                }
            }
        }
        let mut rows = raw(&meta)?;
        let last_run = journal::attach(&archive_data, &mut rows);
        let mut last_stop = String::new();
        for row in &mut rows {
            let raw = row.clone();
            let pid = text(&raw["product_id"]);
            let status = text(&raw["status"]);
            row["merchant_excluded"] = json!(truth(&raw["merchant_excluded"]));
            row["account_ids"] = if raw["handles"].is_null() {
                product_accounts(config, pid).clone()
            } else {
                serde_json::from_str(text(&raw["handles"])).map_err(err)?
            };
            row["target_account_ids"] = if raw["targets"].is_null() {
                if truth(&row["account_ids"]) {
                    row["account_ids"].clone()
                } else {
                    config["account_ids"].clone()
                }
            } else {
                serde_json::from_str(text(&raw["targets"])).map_err(err)?
            };
            row["group_kind"] = if truth(&raw["group_kind"]) {
                raw["group_kind"].clone()
            } else {
                json!("shared")
            };
            row["separate_group"] = json!(truth(&raw["separate_group"]));
            row["previously_attempted"] = json!(truth(&raw["retried"]));
            if truth(&raw["halted"]) {
                last_stop = text(&raw["item_id"]).into();
            }
            let has = evidence(&raw);
            row["has_submission_evidence"] = json!(
                has || PENDING.contains(&status) || ["published", "paused"].contains(&status)
            );
            row["blocked_by_receipt"] = json!(
                held.contains(pid)
                    && !truth(&row["has_submission_evidence"])
                    && [
                        "ready",
                        "needs_draft",
                        "product_failed",
                        "delivery_conflict"
                    ]
                    .contains(&status)
            );
            if ([
                "ready",
                "needs_draft",
                "skipped",
                "product_failed",
                "delivery_conflict",
            ]
            .contains(&status)
                || OUTCOMES.contains(&status))
                && has
            {
                row["status"] = json!("unknown");
                row["message"] = json!("本机留有提交或回执记录，请先核实这款的官方计划。");
            } else if status == "delivery_conflict"
                || status == "needs_draft" && raw["message"] == CANCELLED
            {
                row["status"] = json!("delivery_conflict");
                if !text(&row["message"]).starts_with(CONFLICT) {
                    row["message"] = json!(CONFLICT);
                }
            } else if OUTCOMES.contains(&status) {
                row["status"] = json!("skipped");
                row["product_outcome"] = json!(status);
            }
            let status = text(&row["status"]).to_owned();
            let message = text(&row["message"]).to_owned();
            row["regroupable"] = json!(
                !truth(&archive_data["archived"])
                    && ["ready", "needs_draft", "product_failed", "skipped"]
                        .contains(&status.as_str())
                    && !truth(&row["has_submission_evidence"])
                    && !truth(&row["blocked_by_receipt"])
                    && !truth(&row["product_outcome"])
                    && !(status == "skipped"
                        && [
                            "已按选择跳过",
                            "所选抖音号都已在",
                            "本次所选抖音号均无需",
                            "本商品已加入排除清单"
                        ]
                        .iter()
                        .any(|p| message.starts_with(p)))
            );
            if status == "needs_draft" && message.starts_with(COVERAGE) {
                row["recheck_kind"] = json!("coverage");
            } else if status == "skipped"
                && !truth(&row["account_ids"])
                && message.starts_with(ROSTER)
            {
                row["recheck_kind"] = json!("accounts");
            }
            let mut info = if truth(&row["recheck_kind"]) {
                Some(detail(
                    &message,
                    if row["recheck_kind"] == "accounts" {
                        "accounts"
                    } else {
                        "lookup"
                    },
                    row,
                    WriteState::None,
                ))
            } else if PENDING.contains(&status.as_str()) {
                Some(detail(
                    &message,
                    if status == "published_pause_pending" {
                        "pause"
                    } else {
                        "receipt"
                    },
                    row,
                    if status == "published_pause_pending" {
                        WriteState::Confirmed
                    } else {
                        WriteState::Unknown
                    },
                ))
            } else if status == "needs_draft" {
                Some(detail(&message, "draft", row, WriteState::None))
            } else if status == "delivery_conflict" {
                let mut d = detail(&message, "publish", row, WriteState::None);
                d["code"] = json!("delivery_conflict");
                d["next_action"] = json!("review_conflict");
                d["retryable"] = json!(false);
                d["recovery"] =
                    json!("普通队列会继续处理其他商品。需要处理本款时，可单独查看互斥影响并选择。");
                Some(d)
            } else if status == "product_failed" {
                let mut d = detail(
                    &message,
                    if message.starts_with(COVERAGE) {
                        "lookup"
                    } else {
                        "draft"
                    },
                    row,
                    WriteState::None,
                );
                d["next_action"] = json!("retry_failed");
                d["recovery"] = json!("本款已跳过。可在批次中选择「仅重试失败商品」。");
                Some(d)
            } else if status == "skipped" && !truth(&row["product_outcome"]) {
                let mut d = detail(&message, "draft", row, WriteState::None);
                d["code"] = json!("skipped");
                d["retryable"] = json!(false);
                d["next_action"] = json!("check_settings");
                d["recovery"] = json!(
                    "如需处理这款，请先核对提示中的货号、可用抖音号或已有计划，再生成新的预览。"
                );
                Some(d)
            } else {
                None
            };
            if let Some(d) = info.take() {
                row["message"] = d["reason"].clone();
                row["diagnostic"] = d;
            }
            if [
                "product_failed",
                "delivery_conflict",
                "published",
                "published_pause_pending",
                "paused",
            ]
            .contains(&status.as_str())
                || status == "skipped" && !truth(&row["recheck_kind"])
            {
                row["previously_attempted"] = json!(true);
            }
            for key in [
                "handles",
                "targets",
                "submitted",
                "official_id",
                "has_receipt",
                "retried",
                "halted",
            ] {
                row.as_object_mut().unwrap().remove(key);
            }
        }
        let count = |test: &dyn Fn(&Value) -> bool| rows.iter().filter(|r| test(r)).count();
        let queued = count(&|r| {
            ["ready", "needs_draft"].contains(&text(&r["status"]))
                && !truth(&r["recheck_kind"])
                && !truth(&r["blocked_by_receipt"])
                && !truth(&r["merchant_excluded"])
        });
        let failed = count(&|r| r["status"] == "product_failed");
        let conflicts = count(&|r| r["status"] == "delivery_conflict");
        let available = |stage: &str| {
            count(&|r| {
                r["status"] == stage
                    && !truth(&r["blocked_by_receipt"])
                    && !truth(&r["merchant_excluded"])
            })
        };
        let available_failed = available("product_failed");
        let available_conflicts = available("delivery_conflict");
        let receipt_count = count(&|r| PENDING.contains(&text(&r["status"])));
        let fields = archive::public(&archive_data, &meta, rows.len(), &self.progress.get(batch))?;
        let archived = truth(&fields["archived"]);
        let active = truth(&fields["activity"]);
        let started = truth(&meta["started"]);
        let mut explanation = fields.clone();
        explanation["last_run"] = last_run.clone();
        explanation["last_stop_item_id"] = json!(last_stop);
        explanation["user_paused"] = json!(archived);
        for row in &mut rows {
            row["guidance"] = guidance::row_guidance(row, None, &explanation);
        }
        let remaining = remaining(&rows, true);
        let recheck = rows.iter().filter(|r| truth(&r["recheck_kind"])).count();
        let mut result = fields;
        let counts = rows
            .iter()
            .fold(serde_json::Map::<String, Value>::new(), |mut m, r| {
                let key = text(&r["status"]);
                let n = m.get(key).and_then(Value::as_u64).unwrap_or(0) + 1;
                m.insert(key.into(), json!(n));
                m
            });
        let extra = json!({"last_run":last_run,"execution_channel":"web","batch_id":batch,"account_id":account,"rows":rows,"publishable_count":queued,
            "daily_budget_total":multiply(&config["budget"],queued)?,"budget":config["budget"],"roi":config["roi"],"can_recheck":recheck>0&&!active&&!archived,"recheck_count":recheck,"started":started,
            "can_publish":queued>0&&!active&&!archived&&!started,"can_resume":queued>0&&!active&&!archived&&started,"can_retry_failed":available_failed>0&&!active&&!archived&&started,
            "can_publish_remaining":!remaining.is_empty()&&!active&&!archived,"remaining_count":remaining.iter().filter(|r|r["status"]!="delivery_conflict").count(),"remaining_with_conflicts_count":remaining.len(),
            "failed_count":failed,"retry_daily_budget_total":multiply(&config["budget"],available_failed)?,"conflict_count":conflicts,"conflict_daily_budget_total":multiply(&config["budget"],available_conflicts)?,"can_resolve_conflicts":available_conflicts>0&&!active&&!archived&&started,
            "held_count":rows.iter().filter(|r|truth(&r["blocked_by_receipt"])).count(),"last_stop_item_id":last_stop,"can_reconcile":receipt_count>0&&!active,"receipt_pending_count":receipt_count,
            "submission_evidence_count":rows.iter().filter(|r|truth(&r["has_submission_evidence"])).count(),"regroupable_count":rows.iter().filter(|r|truth(&r["regroupable"])).count(),"counts":counts,
            "recent_batches":recent,"account_ids":config["account_ids"],"independent_account_ids":config.get("independent_account_ids").unwrap_or(&json!([])),"include_videos":config["include_videos"],"pause_when_empty":config["pause_when_empty"],"commission":config["commission"],"smart_coupon":config["smart_coupon"],"aigc_creative":config["aigc_creative"],"naming_date":config["naming_date"],"auto_accounts":config["auto_accounts"]==true});
        result
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        Ok(result)
    }
}

/// Called before opening Store, taking workbench access, or recording run/attempt/claim.
fn authorize_action(ctx: &Context<'_>, action: &str) -> Result<()> {
    if [
        "publish",
        "resume",
        "retry_failed",
        "resolve_conflicts",
        "publish_remaining",
    ]
    .contains(&action)
    {
        ctx.state
            .registry
            .qianchuan_write_policy
            .require()
            .map_err(err)?;
    }
    Ok(())
}

/// The caller holds the workbench lease for this entire synchronous read. The
/// shared jobs instance takes product locks and never reacquires workbench access.
fn read_saved_rosters(
    ctx: &Context<'_>,
    owner: &str,
    products: &Value,
    handles: &[String],
    force: &Value,
) -> Result<Value> {
    let registry = &ctx.state.registry;
    let root = &ctx.state.info.data_root;
    registry
        .set_qianchuan_legacy_roster_reader(
            root,
            Some(Arc::new(super::dedicated_legacy::LegacyReader {
                root: root.join("qianchuan"),
            })),
        )
        .map_err(err)?;
    registry
        .set_qianchuan_web_roster_reader(
            root,
            Some(Arc::new(super::dedicated_roster::WebRoster {
                session: super::dedicated_session::provider(ctx),
                root: root.clone(),
            })),
        )
        .map_err(err)?;
    let engine = registry.qianchuan.engine(root).map_err(err)?;
    engine
        .read_for_batch(owner, products, handles, force.as_bool() == Some(true))
        .map(Value::Object)
        .map_err(|e| {
            let e = *e;
            let mut result = Error::new(e.message, &e.code, &e.kind);
            result.evidence = Box::new(json!({"product_id":e.product_id,"account_id":e.account_id,
                "category":e.category,"write_state":e.write_state}));
            result
        })
}

fn with_wait_progress(state: Value, now: f64) -> Result<Value> {
    qianchuan_domain::progress::with_wait_progress(&state, &NamingClock(now)).map_err(err)
}
fn notification(before: &Value, result: &Value, action: &str) -> Option<(String, String)> {
    let permission = match action {
        "publish" => "can_publish",
        "resume" => "can_resume",
        "retry_failed" => "can_retry_failed",
        "resolve_conflicts" => "can_resolve_conflicts",
        "publish_remaining" => "can_publish_remaining",
        _ => return None,
    };
    if !truth(&before[permission]) || truth(&result["activity"]) {
        return None;
    }
    let published = ["published", "paused", "published_pause_pending"]
        .iter()
        .map(|s| result["counts"][*s].as_u64().unwrap_or(0))
        .sum::<u64>();
    let paused = array(&result["rows"])
        .iter()
        .find(|r| r["item_id"] == result["last_stop_item_id"]);
    let pending = result["receipt_pending_count"].as_u64().unwrap_or(0);
    let title = if truth(&result["archived"]) {
        "批次已暂停并存档"
    } else if pending > 0 || paused.is_some() {
        "发布批次已暂停"
    } else {
        "本轮商品已处理完"
    };
    let skipped = array(&result["rows"])
        .iter()
        .filter(|r| r["status"] == "skipped" && !truth(&r["recheck_kind"]))
        .count();
    let mut message = format!(
        "本批已发布 {published} 条，跳过 {skipped} 条，互斥 {} 条，失败 {} 条。",
        result["conflict_count"], result["failed_count"]
    );
    if truth(&result["archived"]) {
        message.push_str("本批已存档，可稍后恢复并继续。");
    }
    if pending > 0 {
        message.push_str(&format!("待核对回执 {pending} 条。"));
    } else if let Some(paused) = paused {
        message.push_str(text(&paused["message"]));
    }
    Some((title.into(), message))
}
fn failure_reply(
    e: &Error,
    stage: &str,
    payload: &Value,
    entered: bool,
    state: Option<Value>,
    now: f64,
) -> BridgeReply {
    let state = match state.map(|s| with_wait_progress(s, now)).transpose() {
        Ok(v) => v,
        Err(e) => return failure_reply(&e, stage, payload, entered, None, now),
    };
    let uncertain = entered
        && state
            .as_ref()
            .is_none_or(|s| truth(&s["receipt_pending_count"]));
    let d = diagnostic(
        &Evidence {
            message: &e.message,
            reported: &e.code,
            kind: &e.kind,
            ..Default::default()
        },
        stage,
        payload,
        if uncertain {
            WriteState::Unknown
        } else {
            WriteState::None
        },
    );
    let reply = BridgeReply::failure(
        BridgeErrorCode::InvalidArgs,
        text(&d["reason"]),
        Some(d.clone()),
    );
    if let Some(state) = state {
        reply.with_failure_data(state)
    } else {
        reply
    }
}
fn handle(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let payload = args.get(1).unwrap_or(&Value::Null);
    let empty = json!({});
    let data = if payload.is_object() { payload } else { &empty };
    let mut entered = false;
    let mut state_on_error = None;
    let mut now = super::qianchuan::clock().micros as f64 / 1e6;
    let result = (|| -> Result<Value> {
        authorize_action(ctx, action)?;
        if action == "names" {
            return qianchuan_domain::names::preview_names(data, &NamingClock(now)).map_err(err);
        }
        let store = Store::open(&ctx.state.info.data_root.join("qianchuan")).map_err(err)?;
        let session = super::dedicated_session::provider(ctx)();
        let clock = || session.roi_clock().wall();
        let ids = || uuid::Uuid::new_v4().simple().to_string();
        let batch = Batch {
            store: &store,
            clock: &clock,
            ids: &ids,
            progress: &ctx.state.registry.workbench_batch_progress,
        };
        let io = Native {
            ctx,
            session: session.clone(),
        };
        let bid = text(&data["batch_id"]);
        let owner = data["advertiser_id"].as_str();
        let call = (|| -> Result<Value> {
            match action {
                "status" => batch.status(data["batch_id"].as_str(), owner),
                "preview" => batch.preview(data),
                "archives" => batch.archives(owner),
                "archive" | "restore" | "rename_archive" => {
                    archive::change(
                        &store,
                        bid,
                        owner.unwrap_or_default(),
                        if action == "rename_archive" {
                            "rename"
                        } else {
                            action
                        },
                        data.get("title"),
                        &batch.progress.get(bid),
                        &clock,
                    )?;
                    batch.status(Some(bid), owner)
                }
                "save_draft" | "restore_draft" => {
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.scoped_draft(
                        &io,
                        &super::qianchuan_oauth::principal().map_err(err)?,
                        action,
                        data,
                    )
                }
                "regroup_preview" | "regroup" if !bid.is_empty() => {
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.regroup(
                        bid,
                        owner.unwrap_or_default(),
                        data.get("independent_account_ids").unwrap_or(&json!([])),
                        &data["expected_item_ids"],
                        action == "regroup_preview",
                    )
                }
                "recheck" if !bid.is_empty() => {
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.recheck(&io, bid, owner, &data["product_ids"], &data["item_ids"])
                }
                "skip_conflict" if !bid.is_empty() => {
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.skip_conflict(
                        bid,
                        owner.unwrap_or_default(),
                        &data["product_ids"],
                        &data["item_ids"],
                    )
                }
                "prioritize" if !bid.is_empty() => {
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.prioritize(bid, owner.unwrap_or_default(), &data["item_ids"])
                }
                "reconcile" if !bid.is_empty() => {
                    let state = batch.status(Some(bid), owner)?;
                    if !truth(&state["can_reconcile"]) {
                        return Ok(state);
                    }
                    let _access = super::dedicated_reads::access(ctx)?;
                    batch.reconcile(&io, bid, owner)
                }
                "publish" | "resume" | "retry_failed" | "resolve_conflicts"
                | "publish_remaining"
                    if !bid.is_empty() =>
                {
                    let accept = data
                        .get("accept_delivery_conflicts")
                        .unwrap_or(&Value::Bool(false));
                    if !accept.is_boolean() || action == "resolve_conflicts" && *accept != true {
                        return Err(err("请明确确认本次所选计划的投放互斥影响。"));
                    }
                    let before = batch.status(Some(bid), owner)?;
                    let result = if truth(&before["archived"]) {
                        before.clone()
                    } else {
                        let _access = super::dedicated_reads::access(ctx)?;
                        entered = true;
                        batch.publish(&io, bid, action, data)?
                    };
                    if let Some((title, message)) = notification(&before, &result, action)
                        && let Some(sink) = ctx.state.registry.notice.get()
                    {
                        sink.notify(&title, &message);
                    }
                    Ok(result)
                }
                _ => Err(err("请先选择本次预览的批次。")),
            }
        })();
        if call.is_err() && entered {
            state_on_error = batch.status(data["batch_id"].as_str(), owner).ok();
        }
        now = clock();
        call
    })();
    let result = result.and_then(|v| {
        if v.get("activity").is_some() {
            with_wait_progress(v, now)
        } else {
            Ok(v)
        }
    });
    match result {
        Ok(v) => BridgeReply::success(v),
        Err(e) => failure_reply(
            &e,
            match action {
                "names" => "naming",
                "recheck" => "lookup",
                "preview" | "save_draft" | "restore_draft" => "draft",
                "reconcile" => "receipt",
                _ => "publish",
            },
            payload,
            entered,
            state_on_error,
            now,
        ),
    }
}

#[cfg(test)]
#[path = "dedicated_workbench_batch_tests.rs"]
mod tests;
