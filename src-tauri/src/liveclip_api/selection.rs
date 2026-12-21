use super::*;
use crate::{
    liveclip_desktop::{ChooseVideo, ChosenObject, Purpose, SelectedLegacyRoot, Selections},
    liveclip_host::LiveclipInstance,
};
use std::collections::{HashMap, hash_map::Entry};
use tauri_plugin_aixkom_assets::DialogParent;

#[derive(Default)]
pub(crate) struct SelectionSession {
    selections: Selections,
    writes: HashMap<String, SelectionWrite>,
    legacy_previews: HashMap<String, i64>,
}

struct SelectionWrite {
    method: &'static str,
    arguments: Vec<Value>,
    target: Option<SelectedTarget>,
    receipt: Option<Value>,
}

enum SelectedTarget {
    Export(String),
    Legacy(String),
    Recording,
}

impl SelectionSession {
    /// Pass the main-window parent and video chooser on the native dialog executor.
    /// Return None for methods handled by the service or preview dispatcher.
    pub(crate) fn call(
        &mut self,
        host: &LiveclipInstance,
        parent: &impl DialogParent,
        dialogs: &impl ChooseVideo,
        method: &str,
        args: &[Value],
    ) -> Option<BridgeReply> {
        let result = match (method, args.len()) {
            ("liveclip_choose_local_media", 0) => self.choose_media(host, dialogs, false),
            ("liveclip_choose_rebind_file", 0) => self.choose_media(host, dialogs, true),
            ("liveclip_choose_export_directory", 0) => host.export().and_then(|runtime| {
                self.selections
                    .choose_export_directory(parent, runtime.directories())
                    .map(|picked| {
                        picked
                            .map(|value| {
                                json!({
                                    "destination_key": value.reference,
                                    "display_path": value.display_name,
                                })
                            })
                            .unwrap_or(Value::Null)
                    })
            }),
            ("liveclip_submit_export", 2) => self.submit_export(host, args),
            ("liveclip_rebind_project_media", 2) => self.rebind(host, args),
            _ => return None,
        };
        Some(match result {
            Ok(data) => BridgeReply::success(data),
            Err(error) => failure(error),
        })
    }

    pub(crate) fn choose_legacy_root(
        &mut self,
        parent: &impl DialogParent,
        confirm_offline_copy: &dyn Fn() -> bool,
    ) -> TaskResult<Value> {
        let Some(picked) = self
            .selections
            .choose_legacy_root(parent)
            .map_err(|_| fault(ErrorCode::VerificationFailed))?
        else {
            return Ok(Value::Null);
        };
        if !confirm_offline_copy() {
            self.selections.take_legacy_root(&picked.reference);
            return Ok(Value::Null);
        }
        Ok(json!({"root_ref": picked.reference, "display_path": picked.display_name}))
    }

    pub(crate) fn import_preview(
        &mut self,
        host: &LiveclipInstance,
        reference: &str,
    ) -> TaskResult<Value> {
        use crate::liveclip_host::legacy::LegacyRootEvidence;
        let SelectedLegacyRoot { path, directory } = self
            .selections
            .take_legacy_root(reference)
            .ok_or_else(|| fault(ErrorCode::InsufficientEvidence))?;
        let ticket = host.legacy().preview(
            path,
            directory,
            LegacyRootEvidence::UserConfirmedOfflineCopy,
        )?;
        let now = liveclip_service::Clock::now_ms(&crate::liveclip_host::WallClock);
        self.legacy_previews.retain(|_, deadline| *deadline > now);
        self.legacy_previews
            .insert(ticket.reference.clone(), ticket.expires_at_ms);
        let preview = ticket.report.preview;
        let records: Vec<_> = preview
            .records
            .into_iter()
            .map(|row| {
                json!({
                    "source_kind": row.source_kind,
                    "source_key": row.source_key,
                    "source_version": row.source_version,
                    "content_sha256": row.content_sha256,
                    "compatibility": row.compatibility,
                    "isolation_reason": row.isolation_reason,
                    "missing_refs": row.missing_refs,
                })
            })
            .collect();
        Ok(json!({
            "preview_ref": ticket.reference,
            "expires_at_ms": ticket.expires_at_ms,
            "partial": ticket.partial,
            "preview": {
                "workspace_id": preview.workspace_id,
                "snapshot_sha256": preview.snapshot_sha256,
                "records": records,
            },
        }))
    }

    pub(crate) fn confirm_import(
        &mut self,
        host: &LiveclipInstance,
        args: &[Value],
    ) -> TaskResult<Value> {
        let command = command(args)?;
        if command.expected_revision != 0 {
            return Err(fault(ErrorCode::RevisionConflict));
        }
        let reference = id_arg(args, 1)?;
        let indices: Vec<u32> = arg(args, 2)?;
        let owns_reference = self.legacy_previews.contains_key(&reference);
        let write = self.bind(&command, "liveclip_confirm_import", args, |_| {
            if !owns_reference {
                return Err(fault(ErrorCode::InsufficientEvidence));
            }
            Ok(SelectedTarget::Legacy(reference))
        })?;
        if let Some(receipt) = &write.receipt {
            return Ok(receipt.clone());
        }
        let Some(SelectedTarget::Legacy(reference)) = &write.target else {
            return Err(fault(ErrorCode::RequestConflict));
        };
        let receipt = wire(host.legacy().confirm(&command, reference, &indices)?)?;
        write.target = None;
        write.receipt = Some(receipt.clone());
        Ok(receipt)
    }

    pub(crate) fn start_recording(
        &mut self,
        host: &LiveclipInstance,
        args: &[Value],
    ) -> TaskResult<Value> {
        self.recording_receipt(args, |room_id, request_id, reference| {
            super::host::require_source_provider(host)?;
            host.start_recording(room_id, request_id, reference)
                .map_err(|error| {
                    if error.code == ErrorCode::SourceAuthorizationRequired {
                        return TaskError {
                            message: "source_observation_stale".into(),
                            ..fault(ErrorCode::InsufficientEvidence)
                        };
                    }
                    error
                })
        })
    }

    fn recording_receipt(
        &mut self,
        args: &[Value],
        start: impl FnOnce(&str, &str, Option<&str>) -> TaskResult<liveclip_service::SubmissionReceipt>,
    ) -> TaskResult<Value> {
        let room_id = id_arg(args, 0)?;
        let request_id = id_arg(args, 1)?;
        let reference = confirmed_observation(args)?;
        let command = RevisionRequest {
            request_id,
            expected_revision: 0,
        };
        let write = self.bind(&command, "liveclip_start_recording", args, |_| {
            Ok(SelectedTarget::Recording)
        })?;
        if let Some(receipt) = &write.receipt {
            return Ok(receipt.clone());
        }
        let receipt = wire(start(&room_id, &command.request_id, reference.as_deref())?)?;
        write.target = None;
        write.receipt = Some(receipt.clone());
        Ok(receipt)
    }
    fn submit_export(&mut self, host: &LiveclipInstance, args: &[Value]) -> TaskResult<Value> {
        let command = command(args)?;
        let mut export: liveclip_service::ExportSubmission = object_arg(args, 3)?;
        if !opaque_id(&export.review_id)
            || !opaque_id(&export.destination_key)
            || command.expected_revision != export.review_revision
        {
            return Err(fault(ErrorCode::InvalidInput));
        }
        let service = host.service();
        let write = self.bind(&command, "liveclip_submit_export", args, |selections| {
            let approved = service.approved_plan(&export.review_id, export.review_revision)?;
            check_plan(&approved.plan.settings)?;
            host.export()?.write_ready()?;
            selections
                .take_export_destination(&export.destination_key)
                .map(SelectedTarget::Export)
                .ok_or_else(|| fault(ErrorCode::InsufficientEvidence))
        })?;
        if let Some(receipt) = &write.receipt {
            return Ok(receipt.clone());
        }
        let Some(SelectedTarget::Export(key)) = &write.target else {
            return Err(fault(ErrorCode::RequestConflict));
        };
        export.destination_key.clone_from(key);
        let receipt = wire(service.submit_export(&command, &export)?)?;
        write.target = None;
        write.receipt = Some(receipt.clone());
        Ok(receipt)
    }

    fn rebind(&mut self, host: &LiveclipInstance, args: &[Value]) -> TaskResult<Value> {
        let command = command(args)?;
        let binding: liveclip_service::ProjectRebind = object_arg(args, 4)?;
        if !opaque_id(&binding.project_id)
            || !opaque_id(&binding.media_id)
            || !opaque_id(&binding.readonly_ref)
            || binding.sha256.len() != 64
            || !binding.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(fault(ErrorCode::InvalidInput));
        }
        wire(host.rebind_project_media(&command, &binding)?)
    }

    fn choose_media(
        &mut self,
        host: &LiveclipInstance,
        dialogs: &impl ChooseVideo,
        rebind: bool,
    ) -> TaskResult<Value> {
        use liveclip_service::MediaReferencePurpose;
        let (picked, purpose, key) = if rebind {
            (
                self.selections.choose_rebind_file(dialogs),
                Purpose::RebindFile,
                "readonly_ref",
            )
        } else {
            (
                self.selections.choose_local_media(dialogs),
                Purpose::LocalMedia,
                "media_ref",
            )
        };
        let Some(picked) = picked.map_err(|_| fault(ErrorCode::VerificationFailed))? else {
            return Ok(Value::Null);
        };
        let Some(ChosenObject::File(file)) = self.selections.take(&picked.reference, purpose)
        else {
            return Err(fault(ErrorCode::InsufficientEvidence));
        };
        let reference = if rebind {
            host.register_media_reference(
                file,
                MediaReferencePurpose::Rebind,
                &picked.display_name,
            )?
        } else {
            host.register_local_media_selection(file, &picked.display_name)?
        };
        let public = json!({(key): reference, "display_name": picked.display_name});
        Ok(if rebind { public } else { json!([public]) })
    }
    fn bind(
        &mut self,
        command: &RevisionRequest,
        method: &'static str,
        args: &[Value],
        take: impl FnOnce(&mut Selections) -> TaskResult<SelectedTarget>,
    ) -> TaskResult<&mut SelectionWrite> {
        match self.writes.entry(command.request_id.clone()) {
            Entry::Occupied(entry) => {
                let write = entry.into_mut();
                if write.method != method || write.arguments != args {
                    return Err(fault(ErrorCode::RequestConflict));
                }
                Ok(write)
            }
            Entry::Vacant(entry) => {
                let target = take(&mut self.selections)?;
                Ok(entry.insert(SelectionWrite {
                    method,
                    arguments: args.to_vec(),
                    target: Some(target),
                    receipt: None,
                }))
            }
        }
    }
}

fn command(args: &[Value]) -> TaskResult<RevisionRequest> {
    let command: RevisionRequest = arg(args, 0)?;
    if args[0].as_object().is_none_or(|fields| fields.len() != 2) || !opaque_id(&command.request_id)
    {
        return Err(fault(ErrorCode::InvalidInput));
    }
    Ok(command)
}

fn object_arg<T: DeserializeOwned>(args: &[Value], fields: usize) -> TaskResult<T> {
    if args[1]
        .as_object()
        .is_none_or(|object| object.len() != fields)
    {
        return Err(fault(ErrorCode::InvalidInput));
    }
    arg(args, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dialog(Option<PathBuf>);
    impl ChooseVideo for Dialog {
        fn pick_video(&self) -> Option<PathBuf> {
            self.0.clone()
        }
    }

    #[test]
    fn recording_replay_requires_identical_confirmation_and_never_accepts_urls() {
        let mut session = SelectionSession::default();
        let args = [
            json!("room"),
            json!("request"),
            json!({"observation_ref":"observed","confirmed":true}),
        ];
        let receipt = session
            .recording_receipt(&args, |room, request, reference| {
                assert_eq!(
                    (room, request, reference),
                    ("room", "request", Some("observed"))
                );
                Ok(liveclip_service::SubmissionReceipt {
                    task_id: "recording-task".into(),
                    state: liveclip_service::TaskState::Queued,
                    created: true,
                })
            })
            .unwrap();
        assert_eq!(
            session
                .recording_receipt(&args, |_, _, _| panic!("consumed observation"))
                .unwrap(),
            receipt
        );
        let mut changed = args.clone();
        changed[2]["observation_ref"] = json!("other");
        assert_eq!(
            session
                .recording_receipt(&changed, |_, _, _| unreachable!())
                .unwrap_err()
                .code,
            ErrorCode::RequestConflict
        );
        changed[2]["observation_ref"] = json!("https://example.invalid/?synthetic_url_secret=1");
        let error = session
            .recording_receipt(&changed, |_, _, _| unreachable!())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            !serde_json::to_string(&failure(error))
                .unwrap()
                .contains("synthetic_url_secret")
        );
        changed[2] =
            json!({"observation_ref":"observed","confirmed":true,"query":"synthetic_url_secret"});
        assert_eq!(
            session
                .recording_receipt(&changed, |_, _, _| unreachable!())
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn guarded_reference_is_single_use_and_bound_to_exact_intent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"fixture").unwrap();
        let mut session = SelectionSession::default();
        assert!(
            session
                .selections
                .choose_rebind_file(&Dialog(None))
                .unwrap()
                .is_none()
        );
        let reference = session
            .selections
            .choose_rebind_file(&Dialog(Some(path)))
            .unwrap()
            .unwrap()
            .reference;
        assert!(
            session
                .selections
                .take(&reference, Purpose::LocalMedia)
                .is_none()
        );
        let cmd = RevisionRequest {
            request_id: "original".into(),
            expected_revision: 0,
        };
        let request = [
            json!(&cmd),
            json!({"readonly_ref":reference,"media_id":"a"}),
        ];
        let write = session
            .bind(&cmd, "rebind", &request, |selections| {
                let Some(ChosenObject::File(_file)) =
                    selections.take(&reference, Purpose::RebindFile)
                else {
                    return Err(fault(ErrorCode::InsufficientEvidence));
                };
                Ok(SelectedTarget::Legacy(reference.clone()))
            })
            .unwrap();
        write.receipt = Some(json!({"project_id":"p"}));
        write.target = None;
        let replay = session
            .bind(&cmd, "rebind", &request, |_| {
                panic!("replay reopened selection")
            })
            .unwrap();
        assert_eq!(replay.receipt, Some(json!({"project_id":"p"})));
        let modified = [
            json!(&cmd),
            json!({"readonly_ref":reference,"media_id":"b"}),
        ];
        assert_eq!(
            session
                .bind(&cmd, "rebind", &modified, |_| unreachable!())
                .err()
                .unwrap()
                .code,
            ErrorCode::RequestConflict
        );
        assert!(
            session
                .selections
                .take(&reference, Purpose::RebindFile)
                .is_none()
        );
    }
}
