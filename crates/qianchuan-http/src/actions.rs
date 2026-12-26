//! Service actions. SQL is confined to Store's closed ports, never around HTTP.
use crate::{Ctx, http::Error, writer};
use aixkom_store::{
    ApiKey, ApiPlanGroupRow, ApiScopeRow, BatchWrite, CreationRow, ReadSnapshot, RoiKey, RoiRow,
    SqlCell, Store, WorkbenchRoiRow,
};
use qianchuan_domain::truthy;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
#[cfg(any(test, feature = "test-doubles"))]
use std::sync::Arc;
mod inventory;
mod publish;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transaction_tests;

pub trait Clock: Send + Sync {
    fn now(&self) -> f64;
}
pub(crate) struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> f64 {
        crate::now()
    }
}
#[derive(Default)]
pub(crate) struct State {
    preview: Option<(String, &'static str, Value)>,
}
#[cfg(test)]
pub(crate) struct Race {
    pub barrier: std::sync::Barrier,
    loser: std::sync::Mutex<bool>,
    wake: std::sync::Condvar,
}
#[cfg(test)]
impl Race {
    fn new() -> Self {
        Self {
            barrier: std::sync::Barrier::new(2),
            loser: std::sync::Mutex::new(false),
            wake: std::sync::Condvar::new(),
        }
    }
    fn before(&self) {
        self.barrier.wait();
    }
    fn after(&self, won: bool) {
        let mut loser = self.loser.lock().unwrap();
        if !won {
            *loser = true;
            self.wake.notify_all();
        } else {
            let (guard, timed) = self
                .wake
                .wait_timeout_while(loser, std::time::Duration::from_secs(8), |v| !*v)
                .unwrap();
            assert!(
                !timed.timed_out() && *guard,
                "race loser did not finish claim"
            );
        }
    }
}
impl Ctx {
    pub fn action(&self, action: &str, p: &Value) -> Result<Value, Error> {
        let mut state = self.actions.lock().unwrap();
        match action {
            "preview" => publish::preview(self, &mut state, p),
            "publish" => publish::publish(self, &mut state, p),
            "roi_preview" => {
                let target = amount(&p["roi"], "ROI")?;
                let ids = ids(&p["plan_ids"])?;
                if ids.is_empty() {
                    return Err(Error::local("请选择要修改的计划。"));
                }
                let rows = roi_rows(self, &ids, target)?;
                let ticket = state.ticket("roi", json!([rows, target]));
                Ok(json!({"preview_id":ticket,"rows":rows}))
            }
            "local_receipts"=>Progress::latest(self,p),
            "roi_apply" => roi_apply(self, &mut state, p),
            "pause_retry" => {
                let plan = identifier(&p["plan_id"])?;
                let record = self
                    .store
                    .read_snapshot(|db| db.pending_api_pause(self.advertiser(), &plan))
                    .map_err(db_error)?
                    .ok_or_else(|| Error::local("没有此计划的待暂停记录。"))?;
                let mut row = pause(self, &plan)?;
                row["id"] = cell(&record.product);
                row["name"] = cell(&record.name);
                row["plan_id"] = json!(plan);
                Ok(json!({"rows":[row]}))
            }
            "scan" => inventory::scan(self, p),
            _ => Err(Error::local("未知的千川操作。")),
        }
    }
    #[cfg(any(test, feature = "test-doubles"))]
    pub fn with_action_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.action_clock = clock;
        self
    }
    pub(crate) fn action_now(&self) -> f64 {
        self.action_clock.now()
    }
}
impl State {
    fn ticket(&mut self, kind: &'static str, value: Value) -> String {
        let key = uuid::Uuid::new_v4().simple().to_string();
        self.preview = Some((key.clone(), kind, value));
        key
    }
    fn consume(&mut self, p: &Value, kind: &str) -> Result<Value, Error> {
        if self
            .preview
            .as_ref()
            .is_none_or(|(key, k, _)| p["preview_id"] != *key || *k != kind)
        {
            return Err(Error::local("预览已失效，请重新预览。"));
        }
        Ok(self.preview.take().unwrap().2)
    }
}
pub fn manual_roi(store: &Store, p: &Value, record: bool, now: f64) -> Result<Value, Error> {
    let plan = identifier(&p["plan_id"])?;
    let changed = store
        .batch_transaction(|tx| {
            let row = tx.read().manual_roi(Some(&plan))?;
            let mut changed = row
                .as_ref()
                .map(|r| float(&r.changed))
                .transpose()?
                .unwrap_or(0.);
            if record && (changed == 0. || changed + 3600. <= now) {
                changed = now;
                tx.replace_manual_roi(&WorkbenchRoiRow {
                    plan: text(&plan),
                    changed: SqlCell::Real(changed),
                })?;
            }
            Ok(changed)
        })
        .map_err(db_error)?;
    let unlock = if changed != 0. { changed + 3600. } else { 0. };
    Ok(
        json!({"plan_id":plan,"changed_at":changed,"unlock_at":unlock,"remaining_seconds":(unlock-now).ceil().max(0.)}),
    )
}
fn db_error(_: aixkom_store::Error) -> Error {
    Error::local("本机记录未能读取或保存。")
}
fn registered(ctx: &Ctx, handles: &[String]) -> Result<Vec<Value>, Error> {
    let value = ctx
        .store
        .read_snapshot(|db| aixkom_qianchuan_library::load_accounts(db, &json!(ctx.advertiser())))
        .map_err(db_error)?;
    let mut rows = value.as_array().unwrap().clone();
    for handle in handles {
        if !crate::roster::handle_id(handle) {
            return Err(Error::local(
                "抖音号仅支持字母、数字、下划线、短横线和点，请填写完整号码。",
            ));
        }
        if !rows.iter().any(|r| {
            r["id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(handle))
        }) {
            rows.push(json!({"id":handle,"name":handle,"official_name":"","verified_name":false}));
        }
    }
    Ok(rows)
}
fn rule_error(e: String) -> Error {
    Error::local(e.strip_prefix("ValueError: ").unwrap_or(&e))
}
fn text(s: &str) -> SqlCell {
    SqlCell::Text(s.into())
}
fn cell(v: &SqlCell) -> Value {
    match v {
        SqlCell::Null => Value::Null,
        SqlCell::Text(s) => json!(s),
        SqlCell::Integer(n) => json!(n),
        SqlCell::Real(n) => json!(n),
        SqlCell::Blob(_) => Value::Null,
    }
}
fn string(v: &SqlCell) -> String {
    match v {
        SqlCell::Text(s) => s.clone(),
        _ => cell(v).to_string(),
    }
}
fn float(v: &SqlCell) -> aixkom_store::Result<f64> {
    match v {
        SqlCell::Integer(n) => Ok(*n as f64),
        SqlCell::Real(n) => Ok(*n),
        SqlCell::Text(s) => s
            .trim()
            .parse()
            .map_err(|_| aixkom_store::Error::Invalid("invalid float")),
        _ => Err(aixkom_store::Error::Invalid("invalid float")),
    }
}
fn value_float(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1. } else { 0. }),
        _ => v.as_f64(),
    }
}
fn identifier(v: &Value) -> Result<String, Error> {
    let s = v
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string());
    let s = s.trim();
    if s.is_empty() || s.len() > 20 || s.starts_with('0') || !s.bytes().all(|c| c.is_ascii_digit())
    {
        Err(Error::local("账户、商品和计划 ID 须为完整的数字文本。"))
    } else {
        Ok(s.into())
    }
}
fn ids(v: &Value) -> Result<Vec<String>, Error> {
    let rows = v
        .as_array()
        .ok_or_else(|| Error::local("请选择明细后再继续。"))?;
    let mut ids = Vec::new();
    for v in rows {
        let id = identifier(v)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}
fn amount(v: &Value, label: &str) -> Result<f64, Error> {
    writer::number(v, label, false)
        .map_err(|_| Error::local(&format!("{label}须为正数，最多保留两位小数。")))
}
fn full(batch: &Value, label: &str) -> Result<Vec<Value>, Error> {
    if batch["complete"] != true {
        return Err(Error::local(&format!(
            "{label}未读全。{}",
            batch["warnings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        )));
    }
    Ok(batch["items"].as_array().cloned().unwrap_or_default())
}
fn decoded(raw: &SqlCell, default: Value) -> Value {
    if let SqlCell::Text(s) = raw {
        serde_json::from_str(s).unwrap_or(default)
    } else {
        default
    }
}
fn dumps(v: &Value) -> String {
    let plain = aixkom_qianchuan_library::dumps(v);
    let mut result = String::new();
    for c in plain.chars() {
        if c.is_ascii() {
            result.push(c);
        } else {
            let mut buf = [0; 2];
            for unit in c.encode_utf16(&mut buf) {
                result.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    result
}
fn api_key<'a>(account: &'a str, pid: &'a str, name: &'a str, actors: &'a str) -> ApiKey<'a> {
    if actors.is_empty() {
        ApiKey::Legacy {
            account: Some(account),
            product: Some(pid),
            name,
        }
    } else {
        ApiKey::Group {
            account,
            product: pid,
            actors,
            name,
        }
    }
}
fn confirm(
    tx: &BatchWrite<'_>,
    account: &str,
    pid: &str,
    name: &str,
    plan: &str,
    actors: &str,
    inventory: bool,
) -> aixkom_store::Result<bool> {
    if identifier(&json!(plan)).is_err() {
        return Ok(false);
    }
    let key = api_key(account, pid, name, actors);
    if tx.confirm_api_creation(key, plan, inventory)? > 0 {
        if let Some(scope) = tx.read().api_scope(key, "")? {
            let handles = dumps(&decoded(&scope.handles, json!([])));
            tx.replace_api_scope(&ApiScopeRow {
                account: text(account),
                product: text(pid),
                actors: text(actors),
                name: text(name),
                plan: text(plan),
                handles: text(&handles),
            })?;
        }
        Ok(true)
    } else {
        tx.read().api_creation_matches(key, plan)
    }
}
fn observe(ctx: &Ctx, plan: &Value) -> Result<f64, Error> {
    ctx.store
        .batch_transaction(|tx| {
            let pid = plan["id"].as_str().unwrap();
            let key = RoiKey {
                account: Some(ctx.advertiser()),
                plan: Some(pid),
            };
            let value =
                value_float(&plan["roi"]).ok_or(aixkom_store::Error::Invalid("invalid roi"))?;
            let record = tx.read().api_roi(key)?;
            let mut changed = record
                .as_ref()
                .map(|r| float(&r.changed))
                .transpose()?
                .unwrap_or(0.);
            if record.as_ref().is_some_and(|r| {
                !matches!(&r.seen,SqlCell::Real(n) if *n==value)
                    && !matches!(&r.seen,SqlCell::Integer(n) if *n as f64==value)
            }) {
                changed = ctx.action_now();
            }
            let manual = tx
                .read()
                .manual_roi(Some(pid))?
                .map(|r| float(&r.changed))
                .transpose()?
                .unwrap_or(0.);
            changed = changed
                .max(value_float(&plan["roi_modified_at"]).unwrap_or(0.))
                .max(manual);
            tx.replace_api_roi(&RoiRow {
                account: text(ctx.advertiser()),
                plan: text(pid),
                changed: SqlCell::Real(changed),
                seen: SqlCell::Real(value),
            })?;
            Ok(changed)
        })
        .map_err(db_error)
}
fn roi_rows(ctx: &Ctx, ids: &[String], target: f64) -> Result<Vec<Value>, Error> {
    let plans = full(&ctx.reader.plans(None, false)?, "商品计划")?;
    let mut rows = Vec::new();
    for id in ids {
        let plan = plans.iter().find(|p| p["id"] == *id);
        let mut row = json!({"id":id,"name":plan.map(|p|p["name"].clone()).unwrap_or(json!(id)),"action":"skip","reason":"未取得商品乘方 ROI"});
        if let Some(plan) = plan.filter(|p| {
            p["plan_type"] == "OVERALL_PROJECT"
                && truthy(&p["roi"])
                && !truthy(&p["whole_shop"])
                && p["smart_bid_type"] == "SMART_BID_CUSTOM"
                && p["deep_external_action"] == writer::NET_ROI
                && !matches!(
                    p["status"].as_str(),
                    Some("DELETE" | "DELETED" | "TIME_DONE")
                )
        }) {
            let mut changed = observe(ctx, plan)?;
            let old = value_float(&plan["roi"]).unwrap();
            row["old"] = json!(old);
            if target == old {
                row["reason"] = json!("目标值相同");
            } else {
                let remote = match ctx.writer().roi_last_changed(&json!(id), ctx.action_now()) {
                    Ok(v) => v,
                    Err(e) if e.category == "invalid_input" => return Err(e),
                    Err(_) => {
                        let v = writer::modified_at(plan);
                        if v == 0. {
                            row["reason"] = json!("无法从后台核实最近一小时的修改记录");
                            rows.push(row);
                            continue;
                        }
                        v
                    }
                };
                changed = changed.max(remote);
                if changed + 3600. > ctx.action_now() {
                    row["reason"] = json!(format!(
                        "距离上次修改不足一小时，还需 {} 分钟",
                        ((changed + 3600. - ctx.action_now()) / 60.).ceil() as i64
                    ));
                } else {
                    row["action"] = json!("change");
                    row["reason"] = json!("可修改");
                }
            }
        }
        rows.push(row);
    }
    Ok(rows)
}
// Independent recovery file. Never replay a write from this journal.
struct Progress { path: std::path::PathBuf, rows: Vec<Value> }
impl Progress {
    fn latest(ctx:&Ctx,p:&Value)->Result<Value,Error>{
        let kind=match p["kind"].as_str(){Some("build")=>"create",Some("roi")=>"roi",_=>return Err(Error::local("回执类型错误"))};
        let dir=ctx.store.root().join("qc-progress");
        let empty=||Ok(json!({"rows":[]}));
        if !dir.exists(){return empty()}
        let invalid=||Error::local("本机回执不可读，请先核对平台");
        if dir.canonicalize().map_err(|_|invalid())?.parent()!=Some(ctx.store.root().canonicalize().map_err(|_|invalid())?.as_path()){return Err(invalid())}
        let mut files=Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|_|invalid())?{
            let e=entry.map_err(|_|invalid())?;
            let name=e.file_name();
            let s=name.to_string_lossy();
            if s.starts_with(&format!("{kind}-"))&&s.ends_with(".json")&&e.file_type().is_ok_and(|t|t.is_file()){
                let m=e.metadata().map_err(|_|invalid())?;
                if m.len()<=16*1024*1024{files.push((m.modified().map_err(|_|invalid())?,e.path()));}
            }
        }
        files.sort_unstable();
        for (_,file) in files.into_iter().rev(){
            let v:Value=serde_json::from_slice(&std::fs::read(file).map_err(|_|invalid())?).map_err(|_|invalid())?;
            if v["account"]==ctx.advertiser(){return Ok(v)}
        }
        empty()
    }
    fn start(ctx:&Ctx, kind:&str, rows:&[Value])->Result<Self,Error>{
        let path=format!("qc-progress/{}-{}.json",kind,uuid::Uuid::new_v4()).into();
        let this=Self{path,rows:rows.iter().map(|r|json!({"id":r["id"],"name":r["name"],"status":"skipped","message":"未开始"})).collect()};
        this.flush(ctx)?;
        Ok(this)
    }
    fn flush(&self,ctx:&Ctx)->Result<(),Error>{
        ctx.store.atomic_write(&self.path,&serde_json::to_vec(&json!({"account":ctx.advertiser(),"rows":self.rows})).unwrap()).map_err(db_error)
    }
    fn save(&mut self,ctx:&Ctx,i:usize,r:&Value)->Result<(),Error>{
        self.rows[i]=r.clone();
        self.flush(ctx)
    }
}
fn roi_apply(ctx: &Ctx, state: &mut State, p: &Value) -> Result<Value, Error> {
    let ticket = state.consume(p, "roi")?;
    let before = ticket[0].as_array().unwrap();
    let target = ticket[1].as_f64().unwrap();
    let selected = before
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let current = roi_rows(ctx, &selected, target)?;
    let mut results = Vec::new();
    let mut log=Progress::start(ctx,"roi",before)?;
    let mut stop=false;
    for prior in before {
        let pid = prior["id"].as_str().unwrap();
        let row = current.iter().find(|r| r["id"] == pid).unwrap();
        let mut receipt =
            json!({"id":pid,"name":prior["name"],"status":"skipped","message":prior["reason"]});
        if stop {receipt["message"]=json!("本机回执异常，未开始");results.push(receipt);continue;}
        let i=results.len();
        let result=(|| -> Result<(),Error>{
        if prior["action"] == "change" {
            if row["action"] != "change" || row["old"] != prior["old"] {
                receipt["message"] = if row["action"] == "skip" {
                    row["reason"].clone()
                } else {
                    json!("原目标值已变化")
                };
            } else {
                let stamp = ctx.action_now();
                #[cfg(test)]
                if let Some(race) = &ctx.write_race {
                    race.before();
                }
                let key = RoiKey {
                    account: Some(ctx.advertiser()),
                    plan: Some(pid),
                };
                let locked = ctx
                    .store
                    .batch_transaction(|tx| {
                        tx.claim_api_roi(key, stamp, row["old"].as_f64().unwrap())
                    })
                    .map_err(db_error)?;
                #[cfg(test)]
                if let Some(race) = &ctx.write_race {
                    race.after(locked > 0);
                }
                if locked == 0 {
                    receipt["message"] = json!("其他任务已锁定该计划");
                } else {
                    receipt["status"]=json!("unknown");
                    receipt["message"]=json!("平台修改待核实，请勿重复操作");
                    log.save(ctx,i,&receipt)?;
                    match ctx.writer().update_roi(&json!(pid), &json!(target)) {
                        Ok(()) => {
                            receipt["platform"]="updated".into();
                            receipt["status"]=json!("partial");
                            receipt["message"]=json!("平台已修改，本机记录待核对，请勿重复操作");
                            log.save(ctx,i,&receipt)?;
                            ctx.store
                                .batch_transaction(|tx| {
                                    tx.finish_api_roi(key, ctx.action_now(), target)
                                })
                                .map_err(db_error)?;
                            receipt["status"] = json!("updated");
                            receipt["message"] = json!("已修改，60 分钟后可再改");
                        }
                        Err(e) if e.rejected => {
                            ctx.store
                                .batch_transaction(|tx| tx.release_api_roi(key, stamp))
                                .map_err(db_error)?;
                            receipt["status"] = json!("failed");
                            receipt["message"] = json!(e.message);
                        }
                        Err(e) => {
                            receipt["status"] = json!("unknown");
                            receipt["message"] =
                                json!(format!("平台回执待核实，一小时内保留锁定。{}", e.message));
                        }
                    }
                }
            }
        }
        Ok(())})();
        if let Err(e)=result {
            stop=true;
            if receipt["status"]=="skipped"{receipt["message"]=json!(format!("未开始，{}",e.message));}
        }
        if log.save(ctx,i,&receipt).is_err(){stop=true;receipt["journal_error"]=json!(true);}
        results.push(receipt);
    }
    Ok(json!({"rows":results}))
}
fn pause(ctx: &Ctx, plan: &str) -> Result<Value, Error> {
    match ctx.writer().pause(&json!(plan)) {
        Err(e) => Ok(
            json!({"status":"pause_pending","message":format!("已建，暂停尚未确认，请重试暂停。{}",e.message)}),
        ),
        Ok(()) => {
            if ctx.store.batch_transaction(|tx| tx.pause_api_plan(ctx.advertiser(), plan)).is_err(){
                return Ok(json!({"plan_id":plan,"status":"partial","pause_accepted":true,"message":"平台已接受暂停，本机记录待核对，请勿重复操作"}))
            }
            Ok(json!({"status":"paused","message":"已建，平台已接受暂停"}))
        }
    }
}
