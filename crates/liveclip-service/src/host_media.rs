use crate::{runtime::validate_external_request, *};

impl LiveclipService {
    pub fn register_media_reference(&self, entry: &RegisteredMediaReference) -> TaskResult<()> {
        self.mutate(|now| {
            if entry.expires_at_ms <= now {
                return Err(crate::runtime::fault(
                    ErrorCode::InvalidInput,
                    "liveclip_media_reference_expired",
                ));
            }
            self.store.register_media_reference(entry)
        })
    }

    pub fn rebind_registered_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
        held_object_key: Option<&str>,
    ) -> TaskResult<ProjectView> {
        validate_external_request(&command.request_id)?;
        self.mutate(|now| {
            self.store
                .rebind_registered_project_media(command, binding, held_object_key, now)
        })
    }

    pub fn submit_local_media_import(
        &self,
        request: &TaskSubmission,
    ) -> TaskResult<SubmissionReceipt> {
        validate_external_request(&request.request_id)?;
        self.mutate(|now| self.store.submit_local_media_import(request, now))
    }

    pub fn local_media_import_progress(
        &self,
        task_id: &str,
    ) -> TaskResult<LocalMediaImportProgress> {
        self.store.local_media_import_progress(task_id)
    }

    pub fn local_media_import_history(&self) -> TaskResult<Vec<LocalMediaImportRow>> {
        self.store.local_media_import_history()
    }

    pub fn next_local_media_import(
        &self,
        identity: &TaskFence,
    ) -> TaskResult<Option<LocalMediaImportItem>> {
        self.store
            .next_local_media_import(identity, self.clock.now_ms())
    }

    pub fn prepare_local_media_import(
        &self,
        identity: &TaskFence,
        media_id: &str,
        evidence: &LocalMediaEvidence,
    ) -> TaskResult<()> {
        self.mutate(|now| {
            self.store
                .prepare_local_media_import(identity, media_id, evidence, now)
        })
    }

    pub fn publish_local_media_import(
        &self,
        identity: &TaskFence,
        media_id: &str,
        held_object_key: &str,
    ) -> TaskResult<LocalMediaImportProgress> {
        let result = self.store.publish_local_media_import(
            identity,
            media_id,
            held_object_key,
            self.clock.now_ms(),
        )?;
        self.wake.wake();
        Ok(result)
    }

    pub fn record_actual_quality(
        &self,
        identity: &TaskFence,
        quality: Option<&str>,
    ) -> TaskResult<()> {
        self.store
            .record_actual_quality(identity, quality, self.clock.now_ms())?;
        self.wake.wake();
        Ok(())
    }

    pub fn snapshot_with_recording_associations(
        &self,
    ) -> TaskResult<SnapshotWithRecordingAssociations> {
        self.store.snapshot_with_recording_associations()
    }
}
