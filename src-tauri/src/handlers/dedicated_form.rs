use super::{Context, Handler};
use aixkom_contracts::BridgeReply;
use aixkom_dedicated_session::session::{Error, Result, valid_id};
use serde_json::{Value, json};
pub(crate) const METHODS: &[(&str, Handler)] = &[("prepare_qianchuan_form", handle)];
fn err(e: impl std::fmt::Display) -> Error {
    Error::new(e.to_string().trim_start_matches("ValueError: "), "", "")
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn truth(v: &Value) -> bool {
    qianchuan_domain::truthy(v)
}
fn draft_name(product: &Value) -> Result<String> {
    let product = product
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or_else(|| err("须提供完整的商品 ID。"))?;
    Ok(format!(
        "商品乘方-{product}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    ))
}
struct NamingClock(f64);
impl qianchuan_domain::names::Clock for NamingClock {
    fn now(&self) -> f64 {
        self.0
    }
}
pub(crate) fn request(payload: &Value, now: f64) -> Result<(Value, bool)> {
    if !payload.is_object() {
        return Err(err("请先选择一个商品。"));
    }
    let mut p = payload.clone();
    p.as_object_mut().unwrap().remove("plan_name");
    p.as_object_mut().unwrap().remove("receipt_key");
    let track = p["phase"] == "apply" && p["pause_when_empty"] == true;
    if p["phase"] == "apply" && p.get("naming").is_some() {
        let naming = p.as_object_mut().unwrap().remove("naming").unwrap();
        let names =
            qianchuan_domain::names::preview_names(&naming, &NamingClock(now)).map_err(err)?;
        let matched = names["rows"]
            .as_array()
            .and_then(|rs| rs.iter().find(|r| r["product_id"] == p["product_id"]));
        let Some(row) = matched.filter(|r| r["status"] == "ready") else {
            return Err(err(matched
                .map(|r| text(&r["reason"]))
                .filter(|s| !s.is_empty())
                .unwrap_or("请核对该款商品货号和计划名称。")));
        };
        let raw = if truth(&p["author_ids"]) {
            &p["author_ids"]
        } else if truth(&p["account_ids"]) {
            &p["account_ids"]
        } else {
            &Value::Null
        };
        let actors: Vec<_> = raw
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| text(v).to_owned())
            .collect();
        let independent = qianchuan_domain::validate_independent(
            &actors,
            p.get("independent_account_ids").unwrap_or(&json!([])),
        )
        .map_err(err)?;
        p["plan_name"] = qianchuan_domain::group_plan_name(
            text(&row["plan_name"]),
            &actors,
            if truth(&independent) {
                "independent"
            } else {
                "shared"
            },
            None,
        )
        .map_err(err)?;
        if track {
            p["receipt_key"] = json!(draft_name(&p["product_id"])?);
        }
    } else if track {
        p["plan_name"] = json!(draft_name(&p["product_id"])?);
    }
    Ok((p, track))
}
pub(crate) fn handle(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let payload = args.first().unwrap_or(&Value::Null);
    let result = (|| -> Result<Value> {
        let session = super::dedicated_session::provider(ctx)();
        let (request, track) = request(payload, session.roi_clock().wall())?;
        let _access = super::dedicated_reads::access(ctx)?;
        let write = || {
            ctx.state
                .registry
                .qianchuan_write_policy
                .require()
                .map_err(err)
        };
        let mut result = session.prepare_form(&request, &write)?;
        if track {
            let store = aixkom_store::Store::open(&ctx.state.info.data_root.join("qianchuan"))
                .map_err(err)?;
            result["pause_registered"] = json!(super::dedicated_receipts::record(
                &store,
                &request,
                &result,
                session.roi_clock().wall()
            )?);
        }
        Ok(result)
    })();
    match result {
        Ok(v) => BridgeReply::success(v),
        Err(e) => super::dedicated_session::failure(ctx, &e, "draft", payload, false),
    }
}
#[cfg(test)]
#[path = "dedicated_form_tests.rs"]
mod tests;
