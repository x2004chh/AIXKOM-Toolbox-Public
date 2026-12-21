mod release_checks;

use super::{Capability, CapabilityQuery, Descriptor, Host, State};
use crate::{handlers::{Context, liveclip}, liveclip_entry};
use serde_json::Value;
use std::{any::Any, io, path::Path};

const ID: &str = "liveclip";
const METHODS: &[&str] = &["liveclip_status", "launch_liveclip", "open_liveclip_videos"];

macro_rules! methods {
    ($($method:ident),* $(,)?) => {
        $(fn $method(context: &Context<'_>, args: &[Value]) -> aixkom_contracts::BridgeReply {
            liveclip_entry::call(context, stringify!($method), args)
        })*
        const HANDLERS: crate::handlers::Domain = &[
            ("liveclip_status", liveclip::status),
            ("launch_liveclip", liveclip::launch),
            ("open_liveclip_videos", liveclip::open_videos),
            $((stringify!($method), $method),)*
        ];
    };
}

methods!(
    liveclip_snapshot,
    liveclip_events,
    liveclip_task,
    liveclip_tasks,
    liveclip_submit,
    liveclip_cancel_checked,
    liveclip_retry_task,
    liveclip_rooms,
    liveclip_mutate_room,
    liveclip_source_capabilities,
    liveclip_observe_room,
    liveclip_start_recording,
    liveclip_capture_status,
    liveclip_stop_recording_checked,
    liveclip_media,
    liveclip_projects,
    liveclip_open_project,
    liveclip_project_work,
    liveclip_create_project,
    liveclip_rebind_project_media,
    liveclip_transcripts,
    liveclip_import_srt,
    liveclip_edit_transcript,
    liveclip_rule_versions,
    liveclip_write_rule_version,
    liveclip_rules_report,
    liveclip_review_state,
    liveclip_review_details,
    liveclip_create_review_draft,
    liveclip_revise_review,
    liveclip_approved_plan,
    liveclip_submit_export,
    liveclip_exports,
    liveclip_export_receipt,
    liveclip_settings,
    liveclip_import_preview,
    liveclip_confirm_import,
    liveclip_import_batch,
    liveclip_local_import_progress,
    liveclip_choose_local_media,
    liveclip_choose_rebind_file,
    liveclip_choose_export_directory,
    liveclip_choose_legacy_root,
    liveclip_preview_media,
    liveclip_open_export_directory,
    liveclip_diagnostics,
    liveclip_rename_project,
    liveclip_rename_media,
    liveclip_add_product_mark,
    liveclip_delete_product_mark,
);

pub(super) const DESCRIPTOR: Descriptor = Descriptor {
    module_id: ID,
    domains: &[(ID, HANDLERS)],
    compat_methods: METHODS,
    methods_json: include_str!("methods.json"),
    initialize,
    capability,
    lifecycle: None,
    self_check: Some(self_check),
    resources_json: Some(include_str!("resources.json")),
};

fn initialize(root: &Path, _: Host) -> io::Result<State> {
    Ok(Box::new(liveclip_entry::Runtime::new(root)?))
}

fn capability(state: &dyn Any, _: &Path, query: CapabilityQuery) -> Capability {
    if !state.is::<liveclip_entry::Runtime>() {
        return Capability::Unavailable { reason_code: "state_unavailable", message: "直播工作台暂不可用。" };
    }
    match query {
        CapabilityQuery::Bootstrap => Capability::Deferred {
            reason_code: "probe_on_entry",
            message: "进入直播工作台后检查能力。",
        },
        CapabilityQuery::Dispatch => Capability::Available,
    }
}

/// L11a: four release-enforced groups; see `release_checks` and `migration/l11/DESIGN.md` §3.3.
fn self_check(context: &Context<'_>) -> Value {
    release_checks::run(context)
}
