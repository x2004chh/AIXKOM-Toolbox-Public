//! Child of qianchuan_oauth: credentials and Connection never leave their owner.
use super::*;
fn now() -> f64 {
    #[cfg(feature = "test-doubles")]
    if let Some(now) = std::env::var("R16B_CLOCK")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite())
    {
        return now;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
pub(super) fn context(ctx: Ctx) -> Ctx {
    #[cfg(feature = "test-doubles")]
    {
        struct Fixed(f64);
        impl aixkom_qianchuan_http::actions::Clock for Fixed {
            fn now(&self) -> f64 {
                self.0
            }
        }
        if std::env::var_os("R16B_CLOCK").is_some() {
            return ctx.with_action_clock(Arc::new(Fixed(now())));
        }
    }
    ctx
}
pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "preview"
            | "publish"
            | "roi_preview"
            | "roi_apply"
            | "local_receipts"
            | "pause_retry"
            | "manual_roi_status"
            | "manual_roi_record"
    )
}
pub(super) fn scan(engine: &Engine, ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    let _gate = engine.service.action_gate.lock().unwrap();
    ctx.action("scan", p)
}
pub(super) fn dispatch(engine: &Engine, action: &str, p: &Value) -> BridgeReply {
    if let Err(e) = engine.runtime.service_ready(action) {
        return invalid(&e.message);
    }
    let result = if matches!(action, "manual_roi_status" | "manual_roi_record") {
        aixkom_qianchuan_http::actions::manual_roi(
            &engine.service.store,
            p,
            action == "manual_roi_record",
            now(),
        )
    } else {
        let generation = engine.runtime.generation();
        let result = {
            let _gate = engine.service.action_gate.lock().unwrap();
            let connection = engine.service.connection.lock().unwrap().clone();
            let Some(c) = connection else {
                return invalid("请先连接已授权的千川账户。");
            };
            if p.get("expected_advertiser_id")
                .filter(|v| !v.is_null())
                .is_some_and(|v| identifier(v).ok().as_deref() != Some(&c.primary))
            {
                return invalid("当前投放账户已经切换，请在新账户重新核对后再操作。");
            }
            let result = context(c.ctx).action(action, p);
            (result, c.token)
        };
        if result
            .0
            .as_ref()
            .is_err_and(|e| matches!(e.business_code, Some(40102 | 40104)))
            && let Some(message) = engine.runtime.handle_api_error(&result.1, generation)
        {
            return invalid(&message);
        }
        result.0
    };
    match result {
        Ok(data) => BridgeReply::success(data),
        Err(e) => invalid(&e.message),
    }
}
