use super::{LiveclipInstance, fault};
use crate::liveclip_desktop::{PreviewMediaRead, PreviewMediaResolution, ResolvedMedia};
use liveclip_service::{
    ErrorCode, ExportMediaLocator, ExportMediaReference, FileFingerprint, StoredPreviewLocator,
    StoredPreviewSource, TaskResult,
};
use media_process::FileGuard;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path},
};
use tauri_plugin_aixkom_assets::liveclip_preview::VideoFormat;

pub(crate) struct PreviewReader<'a> {
    pub(super) host: &'a LiveclipInstance,
    pub(super) project_id: Option<&'a str>,
}

impl PreviewMediaRead for PreviewReader<'_> {
    fn resolve(&self, media_id: &str) -> TaskResult<PreviewMediaResolution> {
        let (locator, fingerprint, revision) = match self
            .host
            .store
            .preview_media_source(self.project_id, media_id)?
        {
            StoredPreviewSource::Ready {
                locator,
                sha256,
                file_bytes,
                media_revision,
                project_revision,
            } => (
                locator,
                FileFingerprint { sha256, file_bytes },
                format!("{media_revision}:{project_revision:?}"),
            ),
            StoredPreviewSource::PendingSeal => return Ok(PreviewMediaResolution::PendingSeal),
            StoredPreviewSource::Unavailable => return Err(unavailable()),
        };

        let mut resolved = match locator {
            StoredPreviewLocator::Recording { relative_path } => {
                let relative = Path::new(&relative_path);
                if !relative.starts_with("recordings")
                    || !relative
                        .components()
                        .all(|component| matches!(component, Component::Normal(_)))
                {
                    return Err(unavailable());
                }
                let path = self.host.store.storage_directory().join(relative);
                let guard = FileGuard::open(&path).map_err(|_| unavailable())?;
                ResolvedMedia::from_sealed(guard, fingerprint, VideoFormat::MpegTs, revision)
            }
            StoredPreviewLocator::ManagedImport {
                relative_path,
                object_key,
            } => {
                let held = self
                    .host
                    .registry
                    .pin_managed(&relative_path, Some(&object_key))?;
                ResolvedMedia::from_sealed(held.guard, fingerprint, VideoFormat::Mp4, revision)
            }
            StoredPreviewLocator::ProjectRebind {
                project_id,
                readonly_ref,
            } => ResolvedMedia::from_l1(
                self.host.media_references.as_ref(),
                &ExportMediaReference {
                    project_id: &project_id,
                    media_id,
                    locator: ExportMediaLocator::ProjectRebind(&readonly_ref),
                    expected: &fingerprint,
                },
                VideoFormat::Mp4,
                revision,
            )?
            .ok_or_else(unavailable)?,
        };
        resolved.format = check_format(&resolved)?;
        Ok(PreviewMediaResolution::Ready(resolved))
    }
}

fn check_format(media: &ResolvedMedia) -> TaskResult<VideoFormat> {
    let mut source = media.guard.file();
    source.seek(SeekFrom::Start(0)).map_err(|_| unavailable())?;
    let mut prefix = Vec::new();
    source
        .by_ref()
        .take(189)
        .read_to_end(&mut prefix)
        .map_err(|_| unavailable())?;
    let format = if prefix.first() == Some(&0x47) && prefix.get(188) == Some(&0x47) {
        VideoFormat::MpegTs
    } else if matches!(
        prefix.get(4..8),
        Some(b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free")
    ) {
        VideoFormat::Mp4
    } else {
        return Err(unavailable());
    };
    let mut digest = Sha256::new();
    digest.update(&prefix);
    let tail_budget = media
        .fingerprint
        .file_bytes
        .saturating_sub(prefix.len() as u64);
    let tail = io::copy(&mut source.take(tail_budget.saturating_add(1)), &mut digest)
        .map_err(|_| unavailable())?;
    if tail.saturating_add(prefix.len() as u64) != media.fingerprint.file_bytes
        || format!("{:x}", digest.finalize()) != media.fingerprint.sha256
    {
        return Err(unavailable());
    }
    Ok(format)
}

fn unavailable() -> liveclip_service::TaskError {
    fault(
        ErrorCode::VerificationFailed,
        "liveclip_preview_source_unavailable",
        false,
    )
}
