use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use serde_json::Value;

pub(crate) const METHODS: &[(&str, Handler)] = &[("read_doudian_workbench", read)];
#[derive(Default)]
pub(crate) struct Doudian {
    pub workbench: Option<aixkom_doudian::Ctx>,
}
pub(super) fn not_ready(stage: &str, payload: &Value, shop: bool) -> BridgeReply {
    let message = if shop {
        "请先在工具箱完成抖店专用登录。"
    } else {
        "请先在工具箱完成千川专用登录。"
    };
    let detail = diagnostic(
        &Evidence {
            message,
            reported: "login_required",
            kind: if shop { "catalog" } else { "qianchuan" },
            ..Default::default()
        },
        stage,
        payload,
        WriteState::None,
    );
    BridgeReply::failure(BridgeErrorCode::Busy, message, Some(detail))
}
fn read(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    if args.len() > 1 {
        return super::invalid("工作台读取参数无效。");
    }
    match &context.state.registry.doudian.workbench {
        Some(ctx) => aixkom_doudian::handle("read_doudian_workbench", args, ctx),
        None => read_dedicated(context, args),
    }
}
fn read_dedicated(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    use aixkom_dedicated_session::session::Error;
    use std::os::windows::fs::OpenOptionsExt;
    let latest = context.state.registry.qianchuan.latest_reads();
    let sequence = latest.begin("catalog");
    let result = (|| {
        let _file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(context.state.info.data_root.join("workbench.lock"))
            .map_err(|_| Error::new("工作台正在核对其他商品，请等该次操作结束。", "", ""))?;
        super::dedicated_session::get(context).catalog()
    })();
    let reply = latest.finish("catalog", sequence, || match result {
        Ok(mut data) => {
            let saved = (|| -> Result<(), String> {
                let items = data["items"]
                    .as_array()
                    .ok_or("在售清单未读全，已保留上次的货号。")?;
                let ids: std::collections::HashSet<_> =
                    items.iter().filter_map(|v| v["id"].as_str()).collect();
                if data["complete"] != true
                    || data["total"].as_u64() != Some(items.len() as u64)
                    || ids.len() != items.len()
                {
                    return Err("在售清单未读全，已保留上次的货号。".into());
                }
                let checked = super::dedicated_session::get(context).checked_at();
                let store =
                    aixkom_store::Store::open(&context.state.info.data_root.join("qianchuan"))
                        .map_err(|e| e.to_string())?;
                store
                    .batch_transaction(|tx| {
                        for row in items {
                            tx.observe_style(
                                row["id"].as_str(),
                                if row["product_code_issue"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .is_empty()
                                {
                                    row["product_code"].as_str().unwrap_or_default()
                                } else {
                                    ""
                                },
                                row["product_code_issue"].as_str().unwrap_or_default(),
                                checked,
                            )?;
                        }
                        Ok(())
                    })
                    .map_err(|e| e.to_string())
            })();
            if let Err(error) = saved {
                return super::dedicated_session::failure(
                    context,
                    &Error::new(error, "", ""),
                    "catalog",
                    &Value::Null,
                    true,
                );
            }
            if args.first() != Some(&Value::Bool(true)) {
                super::dedicated_session::sink(context).notify(
                    "在售商品已读取",
                    &format!("已读取 {} 款商品。", data["total"]),
                );
            }
            data["query_seq"] = serde_json::json!(sequence);
            BridgeReply::success(data)
        }
        Err(error) => {
            super::dedicated_session::failure(context, &error, "catalog", &Value::Null, true)
        }
    });
    let wire = serde_json::to_value(&reply).unwrap_or(Value::Null);
    if wire["stale"] == true {
        BridgeReply::failure(
            BridgeErrorCode::Cancelled,
            "已发起更新的商品读取，本次结果已忽略。",
            Some(serde_json::json!({"stale":true,"query_seq":sequence})),
        )
    } else {
        reply
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn absent_session_is_an_expected_failure() {
        let wire = serde_json::to_value(not_ready("catalog", &Value::Null, true)).unwrap();
        let expected: Value =
            serde_json::from_str(include_str!("../../../migration/r09w/unready.json")).unwrap();
        assert_eq!(wire, expected["read_doudian_workbench"]);
        assert_eq!(wire["ok"], false);
        assert_eq!(wire["code"], "busy");
        assert_eq!(wire["error"], "请先在工具箱完成抖店专用登录。");
        assert_eq!(wire["diagnostic"]["code"], "login_required");
    }
    #[test]
    fn verified_workbench_keeps_expanded_data_and_sequence() {
        struct Window;
        impl aixkom_doudian::Workbench for Window {
            fn expected_shop(&self) -> Result<String, String> {
                Ok("fixture".into())
            }
            fn first(&self) -> Result<aixkom_doudian::Page, String> {
                Ok(aixkom_doudian::Page {
                    shop: "fixture".into(),
                    url: "https://fxg.jinritemai.com/ffa/g/list".into(),
                    total_names: vec!["共 0 件商品".into()],
                    cell_names: vec![],
                    previous: false,
                    next: false,
                })
            }
            fn next(&self) -> Result<aixkom_doudian::Page, String> {
                unreachable!()
            }
        }
        let ctx = aixkom_doudian::Ctx::new(Box::new(Window));
        let wire =
            serde_json::to_value(aixkom_doudian::handle("read_doudian_workbench", &[], &ctx))
                .unwrap();
        assert_eq!(
            wire,
            json!({"ok":true,"data":{"items":[],"total":0,"source":"抖店工作台·售卖中","complete":true,"query_seq":1}})
        );
        assert_eq!(
            serde_json::to_value(aixkom_doudian::handle(
                "read_doudian_workbench",
                &[json!(1)],
                &ctx
            ))
            .unwrap()["code"],
            "invalid_args"
        );
    }
}
