use crate::{runtime::validate_external_request, *};

impl LiveclipService {
    pub fn change_source_authorization(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        change: SourceGrantChange,
        reference: &str,
        verified: Option<(&str, &str)>,
    ) -> TaskResult<(SourceGrantRevision, bool)> {
        validate_external_request(&command.request_id)?;
        self.mutate(|now| {
            self.store
                .change_source_authorization(command, room_id, change, reference, verified, now)
        })
    }

    pub fn claim_authorized_broadcast(
        &self,
        claim: &BroadcastClaim,
        reference: &str,
        room_revision: u64,
    ) -> TaskResult<SubmissionReceipt> {
        validate_external_request(&claim.recording_task.request_id)?;
        let BroadcastIdentity::ProviderStable(broadcast_id) = &claim.identity else {
            return Err(crate::runtime::fault(
                ErrorCode::InsufficientEvidence,
                "liveclip_source_requires_stable_broadcast",
            ));
        };
        let registration = BroadcastRegistration {
            room_id: &claim.room_id,
            broadcast_id,
            identity_source: "provider_stable",
            request: &claim.recording_task,
        };
        self.mutate(|now| {
            self.store
                .claim_authorized_broadcast(&registration, reference, room_revision, now)
        })
    }
}

impl LiveclipService {
    pub fn claim_authorized_confirmed_session(
        &self,
        claim: &BroadcastClaim,
        authorization_ref: &str,
        authorization_revision: u64,
        room_revision: u64,
    ) -> TaskResult<SubmissionReceipt> {
        validate_external_request(&claim.recording_task.request_id)?;
        let BroadcastIdentity::ConfirmedSession(broadcast_id) = &claim.identity else {
            return Err(crate::runtime::fault(
                ErrorCode::InsufficientEvidence,
                "liveclip_source_requires_confirmed_session",
            ));
        };
        let registration = BroadcastRegistration {
            room_id: &claim.room_id,
            broadcast_id,
            identity_source: "confirmed_session",
            request: &claim.recording_task,
        };
        self.mutate(|now| {
            self.store.claim_authorized_confirmed_session(
                &registration,
                authorization_ref,
                authorization_revision,
                room_revision,
                now,
            )
        })
    }
}
