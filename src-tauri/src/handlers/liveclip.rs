pub(crate) const VIDEOS_MISSING: &str = "录像文件夹尚未创建。请先打开录制与切片工作台。";
use crate::{handlers::Context, liveclip_api, liveclip_entry};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use serde_json::{Value, json};

pub(crate) fn unavailable(code: &'static str) -> BridgeReply {
    BridgeReply::failure(
        BridgeErrorCode::InvalidArgs,
        "直播工作台所需能力暂不可用。",
        Some(json!({"code": code})),
    )
}

pub(crate) fn status(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    let host = liveclip_entry::enter(context).ok();
    let reply = liveclip_api::host::status(host.as_deref(), &context.state.info.data_root);
    let mut public = serde_json::to_value(reply).unwrap_or_default();
    public["data"]["ui_contract"] = json!(1);
    if let Some(host) = host {
        public["data"]["capabilities"] =
            liveclip_entry::capability(&host, context.state)["features"].clone();
    }
    BridgeReply::success(public["data"].take())
}

pub(crate) fn launch(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    liveclip_api::host::launch(|| {
        liveclip_entry::enter(context)?;
        if let Some(window) = context.window {
            use tauri::Emitter;
            #[cfg(not(feature = "test-doubles"))]
            {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            let _ = window.emit("liveclip-activate", ());
        }
        Ok(())
    })
}

pub(crate) fn open_videos(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    liveclip_api::host::open_videos(&context.state.info.data_root)
}
