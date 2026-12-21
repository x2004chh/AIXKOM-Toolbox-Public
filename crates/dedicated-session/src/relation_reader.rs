use super::{
    plan_reader::{View, array, err, scope_ok, text, unique},
    *,
};
#[derive(Default)]
pub struct PlanOptions {
    pub prefer_product_filter: bool,
    pub single_product_only: bool,
}
fn unknown(meta: &Value, message: &str) -> Value {
    let mut p = meta.clone();
    for k in ["products", "accounts", "relations"] {
        p[k] = json!([]);
    }
    for k in [
        "products_complete",
        "accounts_complete",
        "relations_complete",
    ] {
        p[k] = json!(false);
    }
    p["reason"] = json!(message);
    p
}
fn filter_error(message: impl Into<String>, class: &str) -> Error {
    let mut e = err(message);
    e.evidence = Box::new(json!({"filter_failure":class}));
    e
}
fn identity(p: &Value) -> Value {
    let mut keys = array(&p["key"]).to_vec();
    keys.sort_by(|a, b| text(a).cmp(text(b)));
    json!([
        p["advertiser_id"],
        p["scope_info"],
        p["total"],
        p["prev"] == true,
        keys
    ])
}
pub(crate) fn collect(
    view: &View<'_, '_>,
    expected: Option<&str>,
    progress: Option<&dyn Fn(usize, Option<u64>)>,
) -> Value {
    let mut plans = Vec::new();
    let mut warnings = Vec::new();
    let mut scope = json!("千川乘方 · 商品 · 计划视图");
    let mut total = None;
    let mut complete = false;
    let mut unread = 0;
    let mut account = json!("");
    let mut info = json!({});
    let run = (|| -> Result<()> {
        view.first(false)?;
        let mut previous = None;
        loop {
            let page = view.stable(previous.as_ref())?;
            if total.is_none() {
                total = page["total"].as_u64();
                scope = page["scope"].clone();
                account = page["advertiser_id"].clone();
                info = page["scope_info"].clone();
                if let Some(f) = progress {
                    f(0, total);
                }
            }
            if page["scope"] != scope
                || page["total"].as_u64() != total
                || page["advertiser_id"] != account
                || page["scope_info"] != info
            {
                return Err(err("读取期间广告账户、日期、筛选或计划总数改变。"));
            }
            let ids = array(&page["rows"])
                .iter()
                .map(|p| p["plan_id"].clone())
                .collect::<Vec<_>>();
            if unique(ids.clone()).len() != ids.len()
                || plans.iter().any(|p: &Value| ids.contains(&p["plan_id"]))
            {
                return Err(err("计划重复或分页回到了已读页面。"));
            }
            for plan in array(&page["rows"]) {
                let detail = view
                    .details(plan)
                    .unwrap_or_else(|e| unknown(plan, &e.message));
                if account != "" && detail["advertiser_id"] != account {
                    return Err(err("计划明细与当前广告账户不一致。"));
                }
                plans.push(detail.clone());
                if let Some(pid) = expected
                    && (detail["products_complete"] != true
                        || !array(&detail["products"]).contains(&json!(pid)))
                {
                    return Err(err(format!(
                        "计划 {} 的明细未确认本次搜索的商品 ID。",
                        text(&plan["plan_id"])
                    )));
                }
                if let Some(f) = progress {
                    f(plans.len(), total);
                }
                if detail["products_complete"] == true || detail["accounts_complete"] == true {
                    unread = 0;
                } else {
                    unread += 1;
                }
                if unread >= 3 && Some(plans.len() as u64) < total {
                    return Err(err(format!(
                        "连续三条计划均未能识别当前明细，已读 {}/{} 条。剩余计划待核对，可导入包含商品 ID 和抖音号的现有计划明细。",
                        plans.len(),
                        total.unwrap_or(0)
                    )));
                }
            }
            if view.stable(None)? != page {
                return Err(err("读取明细期间当前计划页发生变化。"));
            }
            if Some(plans.len() as u64) == total && page["next"] != true {
                complete = true;
                break;
            }
            if ids.is_empty() || Some(plans.len() as u64) > total || page["next"] != true {
                return Err(err("实际读取的计划数量与列表总数未能对齐。"));
            }
            previous = Some(json!(ids));
            view.call("next", Value::Null)?;
        }
        Ok(())
    })();
    if let Err(e) = run {
        warnings.push(json!(e.message));
    }
    let unresolved = plans
        .iter()
        .filter(|p| p["relations_complete"] != true)
        .count();
    if unresolved > 0 {
        warnings.push(json!(format!(
            "{unresolved} 条计划未能核实完整商品与抖音号对应。"
        )));
    }
    json!({"plans":plans,"complete":complete,"total":total,"scope":scope,"scope_info":info,"advertiser_id":account,"warnings":warnings,"read_count":plans.len()})
}
fn choose_mode(view: &View<'_, '_>, kind: &str, timeout: f64) -> Result<()> {
    if view.call("filter", json!({"pid":""}))?["mode"] == kind {
        return Ok(());
    }
    view.call("open_filter_mode", Value::Null)?;
    view.wait(timeout, false, || {
        Ok(view.call("filter_option", json!({"kind":kind}))?["available"].clone())
    })?;
    view.call("pick_filter_mode", json!({"kind":kind}))?;
    view.wait(timeout, false, || {
        Ok(json!(
            view.call("filter", json!({"pid":""}))?["mode"] == kind
        ))
    })?;
    Ok(())
}
pub(crate) fn filtered(
    view: &mut View<'_, '_>,
    ids: &[String],
    single: bool,
) -> Result<Option<Value>> {
    let control = if single {
        view.wait(4.0, false, || view.call("filter", json!({"pid":""})))?
    } else {
        match view.call("filter", json!({"pid":""})) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        }
    };
    let managed = qianchuan_domain::truthy(&control["switchable"]);
    let switch = managed && control["mode"] == "计划";
    if !(qianchuan_domain::truthy(&control["usable"]) || switch) || control["value"] != "" {
        if single {
            return Err(filter_error(
                "千川计划视图没有可核实的商品 ID 搜索入口，或已带有其他搜索条件。",
                "unavailable",
            ));
        }
        return Ok(None);
    }
    let entry = view.page.url()?;
    let mut original_page = view.first(single)?;
    let mut original = original_page["scope_info"].clone();
    if single && !scope_ok(&original) {
        match view.wait(6.0, true, || {
            let p = view.page()?;
            original = p["scope_info"].clone();
            Ok(if p["prev"] != true && scope_ok(&original) {
                p
            } else {
                Value::Null
            })
        }) {
            Ok(p) => original_page = p,
            Err(_) => {
                let why = if !array(&original["filters"]).is_empty() {
                    array(&original["filters"])
                        .iter()
                        .map(text)
                        .collect::<Vec<_>>()
                        .join("、")
                } else if qianchuan_domain::truthy(&original["plan_search"]) {
                    "计划搜索框仍有内容".into()
                } else {
                    "日期或搜索框尚未就绪".into()
                };
                return Err(filter_error(
                    format!("千川计划视图的账户筛选、日期或投放状态未核实。{why}。"),
                    "unverified",
                ));
            }
        }
    }
    if !scope_ok(&original) {
        if single {
            return Err(filter_error(
                "千川计划视图的账户筛选、日期或投放状态未核实。",
                "unavailable",
            ));
        }
        return Ok(None);
    }
    let original_id = identity(&original_page);
    let result = (|| -> Result<Option<Value>> {
        if switch {
            choose_mode(view, "商品", 2.0)?;
        }
        let mut plans: Vec<Value> = Vec::new();
        let mut warnings = Vec::new();
        let mut last = Value::Null;
        for (index, pid) in ids.iter().enumerate() {
            let token = format!("{:016x}{index:016x}", view.page.session.checked_at());
            let before = view.call("filter", json!({"pid":pid}))?["value"].clone();
            let verify = managed || single;
            if verify {
                view.wait(15.0, true, || {
                    Ok(json!(!qianchuan_domain::truthy(
                        &view.call("filter", json!({"pid":before}))?["busy"]
                    )))
                })?;
            }
            let previous = if verify {
                if single {
                    view.wait(16.0, true, || view.page())?
                } else {
                    view.stable(None)?
                }
            } else {
                Value::Null
            };
            let end = view.page.session.clock.mono() + 15.0;
            while view.call(
                "set_filter",
                json!({"pid":pid,"before":before,"token":token,"require_idle":verify}),
            )?["wait_for_idle"]
                == true
            {
                let left = end - view.page.session.clock.mono();
                if left <= 0.0 {
                    return Err(err("前一次计划列表刷新尚未完成，本款搜索尚未发出。"));
                }
                view.wait(left, true, || {
                    Ok(json!(!qianchuan_domain::truthy(
                        &view.call("filter", json!({"pid":before}))?["busy"]
                    )))
                })?;
            }
            view.target = pid.clone();
            let ack = view.wait(if verify { 8.0 } else { 1.8 }, verify, || {
                let evidence = view.call("filter", json!({"pid":pid,"token":token}))?;
                if !qianchuan_domain::truthy(&evidence["applied"])
                    || verify && !qianchuan_domain::truthy(&evidence["fresh"])
                {
                    return Ok(Value::Null);
                }
                if !verify {
                    return Ok(json!(true));
                }
                let p = match view.page() {
                    Ok(p) => p,
                    Err(e) if e.code == "page_loading" => return Ok(Value::Null),
                    Err(e) => return Err(e),
                };
                if p["scope_info"] != original {
                    return Ok(Value::Null);
                }
                if (p["total"].clone(), p["key"].clone())
                    == (previous["total"].clone(), previous["key"].clone())
                    && !(single
                        && evidence["exact"] == true
                        && p["total"] == array(&p["rows"]).len() as u64)
                {
                    return Ok(Value::Null);
                }
                Ok(p)
            });
            if let Err(e) = ack {
                if single {
                    return Err(exact_error(view, pid, &token, &original, &e.message)?);
                }
                return Err(e);
            }
            let mut batch = collect(view, if single { Some(pid) } else { None }, None);
            if single
                && batch["advertiser_id"] == ""
                && array(&batch["plans"]).is_empty()
                && batch["complete"] != true
            {
                let reason = array(&batch["warnings"])
                    .first()
                    .map(text)
                    .unwrap_or("官方计划结果的行数或分页仍未核实。");
                return Err(exact_error(view, pid, &token, &original, reason)?);
            }
            let evidence = view.call("filter", json!({"pid":pid,"token":token}))?;
            let proved_zero = managed
                && ids.len() == 1
                && (original_page["total"].as_u64().unwrap_or(0) > 0 || single)
                && evidence["fresh"] == true
                && evidence["exact"] == true
                && batch["total"] == 0;
            if single {
                if !(batch["complete"] == true
                    && batch["scope_info"] == original
                    && evidence["applied"] == true
                    && evidence["fresh"] == true
                    && (!array(&batch["plans"]).is_empty() || proved_zero))
                {
                    let reason = array(&batch["warnings"])
                        .first()
                        .map(text)
                        .unwrap_or("未取得本次商品 ID 搜索的完整计划列表。")
                        .to_owned();
                    batch["complete"] = json!(false);
                    batch["exact_search_error"] = json!(reason);
                    batch["warnings"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(reason));
                    batch["warnings"] = json!(unique(array(&batch["warnings"]).to_vec()));
                }
                batch["lookup"] = json!("product_filter");
                batch["filter_product_ids"] = json!([pid]);
                batch["scope"] = json!(format!("{} · 已查询商品 ID {pid}", text(&batch["scope"])));
                return Ok(Some(batch));
            }
            if batch["complete"] != true
                || array(&batch["plans"]).is_empty() && !proved_zero
                || batch["scope_info"] != original
                || evidence["applied"] != true
                || managed && evidence["fresh"] != true
                || array(&batch["plans"]).iter().any(|p| {
                    p["products_complete"] != true || !array(&p["products"]).contains(&json!(pid))
                })
            {
                return Ok(None);
            }
            for p in array(&batch["plans"]) {
                if let Some(old) = plans.iter().find(|old| old["plan_id"] == p["plan_id"]) {
                    if old != p {
                        return Ok(None);
                    }
                } else {
                    plans.push(p.clone());
                }
            }
            warnings.extend(array(&batch["warnings"]).iter().cloned());
            last = batch;
        }
        last["plans"] = json!(plans);
        last["total"] = json!(plans.len());
        last["read_count"] = json!(plans.len());
        last["scope"] = json!(format!(
            "{} · 已应用商品 ID {}",
            text(&last["scope"]),
            ids.join("、")
        ));
        last["warnings"] = json!(unique(warnings));
        last["lookup"] = json!("product_filter");
        last["filter_product_ids"] = json!(ids);
        Ok(Some(last))
    })();
    if single {
        return result;
    }
    view.target.clear();
    let restore = (|| -> Result<()> {
        let end = view.page.session.clock.mono() + 15.0;
        let current = view.call("filter", json!({"pid":""}))?;
        if current["expanded"] == true {
            view.call("close_filter_mode", Value::Null)?;
            view.wait(
                (end - view.page.session.clock.mono()).max(0.1),
                true,
                || {
                    Ok(json!(!qianchuan_domain::truthy(
                        &view.call("filter", json!({"pid":""}))?["expanded"]
                    )))
                },
            )?;
        }
        if qianchuan_domain::truthy(&current["value"])
            || qianchuan_domain::truthy(&current["usable"])
        {
            view.call("set_filter", json!({"pid":"","before":current["value"]}))?;
            view.wait(
                (end - view.page.session.clock.mono()).max(0.1),
                true,
                || {
                    Ok(json!(
                        view.call("filter", json!({"pid":""}))?["value"] == ""
                            && identity(&view.page()?) == original_id
                    ))
                },
            )?;
        }
        if switch {
            choose_mode(
                view,
                "计划",
                (end - view.page.session.clock.mono()).max(0.1),
            )?;
        }
        view.wait(
            (end - view.page.session.clock.mono()).max(0.1),
            true,
            || Ok(json!(identity(&view.page()?) == original_id)),
        )?;
        Ok(())
    })();
    if restore.is_err() {
        view.page
            .navigate(entry.split('#').next().unwrap_or(&entry))?;
        view.select()?;
        let recovered = view.wait(15.0, true, || Ok(identity(&view.page()?)))?;
        if recovered[1] != original {
            return Err(err("重新进入专用计划列表后，原有筛选范围发生变化。"));
        }
        if recovered != original_id {
            return Ok(None);
        }
    }
    match result {
        Ok(v) => Ok(v),
        Err(_) => Ok(None),
    }
}
fn exact_error(
    view: &View<'_, '_>,
    pid: &str,
    token: &str,
    original: &Value,
    reason: &str,
) -> Result<Error> {
    let current = view.call("result_scope", json!({"token":token}))?;
    Ok(
        if current["bound"] == true
            && current["busy"] == false
            && current["scope"] == *original
            && owner(&view.page.url()?) == view.page.account
        {
            let mut e = filter_error(
                format!("计划视图未确认商品 {pid} 的搜索结果。{reason}"),
                "incomplete",
            );
            e.evidence["account_id"] = json!(view.page.account);
            e.evidence["product_id"] = json!(pid);
            e
        } else {
            filter_error(
                format!("计划视图未确认商品 {pid} 的结果及当前筛选范围。{reason}"),
                "unavailable",
            )
        },
    )
}
impl Session {
    pub fn plan_relations(
        self: &Arc<Self>,
        _selectors: &[Value],
        products: &[String],
        expected: Option<&str>,
        options: &PlanOptions,
        progress: Option<&dyn Fn(usize, Option<u64>)>,
    ) -> Result<Value> {
        if products.iter().any(|p| !valid_id(p)) {
            return Err(err("请选择具有完整商品 ID 的商品。"));
        }
        let ids: Vec<_> = products
            .iter()
            .enumerate()
            .filter(|(i, p)| !products[..*i].contains(p))
            .map(|(_, p)| p.clone())
            .collect();
        if options.single_product_only && ids.len() != 1 {
            return Err(err("提交前核对需要一个完整商品 ID。"));
        }
        let mut bound = expected.map(str::to_owned);
        for attempt in 0..2 {
            let result = self.with_page(PLANS, bound.as_deref(), |page| {
                if bound
                    .as_ref()
                    .is_some_and(|expected| expected != &page.account)
                {
                    return Err(Error::new(
                        "重新读取计划列表时投放户已变化。",
                        "account_mismatch",
                        "qianchuan",
                    ));
                }
                let mut view = View::new(page, "计划视图", true)?;
                let attempted = (|| {
                    view.select()?;
                    if !ids.is_empty() && (options.prefer_product_filter || ids.len() <= 3) {
                        filtered(&mut view, &ids, options.single_product_only)
                    } else {
                        Ok(None)
                    }
                })();
                let reading = match attempted {
                    Err(e)
                        if options.single_product_only
                            && (e.code.is_empty() || e.code == "page_loading") =>
                    {
                        let address = page.url()?;
                        if owner(&address).is_empty()
                            || !Url::parse(&address)
                                .is_ok_and(|u| u.path().trim_end_matches('/') == PLANS)
                        {
                            return Err(Error::new(
                                "专用窗口已离开当前投放户的计划视图，请验证千川登录。",
                                "login_verification",
                                "qianchuan",
                            ));
                        }
                        if owner(&address) != page.account {
                            return Err(Error::new(
                                "搜索商品期间专用窗口的广告账户已经改变。",
                                "account_mismatch",
                                "qianchuan",
                            ));
                        }
                        if e.evidence["filter_failure"].is_string() {
                            if attempt == 0
                                && ["unverified", "incomplete"]
                                    .contains(&text(&e.evidence["filter_failure"]))
                            {
                                page.origin(None)?;
                            }
                            return Err(e);
                        }
                        if e.evidence["pending_plan_list"] == true && view.target.is_empty() {
                            if attempt == 0 {
                                page.origin(None)?;
                            }
                            return Err(filter_error(
                                format!(
                                    "本款商品 ID 尚未搜索，千川初始计划列表未就绪。{}",
                                    e.message
                                ),
                                "unverified",
                            ));
                        }
                        return Err(filter_error(
                            format!("计划视图未确认商品 {} 的搜索结果。{}", ids[0], e.message),
                            "unavailable",
                        ));
                    }
                    other => other?,
                };
                let mut result = match reading {
                    Some(v) => v,
                    None if options.single_product_only => {
                        return Err(filter_error(
                            format!("计划视图未能核实商品 {} 的精确搜索结果。", ids[0]),
                            "unavailable",
                        ));
                    }
                    None => {
                        let mut v = collect(&view, None, progress);
                        v["lookup"] = json!("plan_index");
                        v
                    }
                };
                if result["advertiser_id"] == ""
                    && result["read_count"] == 0
                    && result["complete"] != true
                {
                    return Err(err(format!(
                        "尚未读到该投放户的计划列表。{}",
                        array(&result["warnings"])
                            .first()
                            .map(text)
                            .unwrap_or("请重试核对。")
                    )));
                }
                let verified = scope_ok(&result["scope_info"]);
                if !verified {
                    result["complete"] = json!(false);
                    result["warnings"].as_array_mut().unwrap().push(json!(
                        "筛选或日期范围尚未完整核实，该范围内未匹配的商品与抖音号待核对。"
                    ));
                }
                result["scope_verified"] = json!(verified);
                result["source"] = json!("workbench_current_plans");
                result["captured_at"] = json!(self.clock.wall());
                result["channel"] = json!("dedicated_web");
                Ok(result)
            });
            match result {
                Err(e)
                    if attempt == 0
                        && options.single_product_only
                        && ["unverified", "incomplete"]
                            .contains(&text(&e.evidence["filter_failure"])) =>
                {
                    let account = self.require_ready(bound.as_deref())?;
                    if e.evidence["filter_failure"] == "incomplete"
                        && (e.evidence["account_id"] != account
                            || ids != vec![text(&e.evidence["product_id"]).to_owned()])
                    {
                        return Err(Error::new(
                            "计划视图回显的投放户或商品与本次查询不一致。",
                            "",
                            "qianchuan",
                        ));
                    }
                    bound = Some(account);
                }
                other => return other,
            }
        }
        unreachable!()
    }
}
