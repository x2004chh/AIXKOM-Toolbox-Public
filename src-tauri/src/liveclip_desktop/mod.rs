#![allow(dead_code)]

mod selection;

pub(crate) use selection::{ChooseVideo, ChosenObject, Purpose, SelectedLegacyRoot, Selections};

use serde::{Deserialize, Serialize};
use std::{
    io,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri_plugin_aixkom_assets::liveclip_preview::{LiveClipPreview, PreviewTicket, VideoFormat};

pub(crate) const WEBVIEW_ORIGIN: &str = "http://tauri.localhost";
const TTL: Duration = Duration::from_secs(300);

pub(crate) fn allowed_origin(origin: &str) -> bool {
    origin == WEBVIEW_ORIGIN
}

pub(crate) fn media_src(port: u16) -> String {
    format!("media-src 'self' http://127.0.0.1:{port}")
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub(crate) enum PreviewSelector {
    Media(MediaSelector),
    Export(ExportSelector),
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaSelector {
    pub media_id: String,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportSelector {
    pub export_id: String,
    pub item_no: u64,
}

#[derive(Serialize)]
pub(crate) struct PreviewResponse {
    pub url: String,
    pub mime: &'static str,
    pub expires_at_ms: u64,
}

#[derive(PartialEq, Eq)]
enum PreviewRevision {
    Media(String, liveclip_service::FileFingerprint),
    PublishedExport,
}

pub(crate) struct PreviewSession {
    server: LiveClipPreview,
    active: Option<PreviewTicket>,
    retry: Option<(PreviewSelector, PreviewRevision)>,
}

impl PreviewSession {
    pub(crate) fn bind() -> io::Result<Self> {
        Ok(Self {
            server: LiveClipPreview::bind(WEBVIEW_ORIGIN, TTL)?,
            active: None,
            retry: None,
        })
    }

    pub(crate) fn media_src(&self) -> String {
        media_src(self.server.address().port())
    }

    pub(crate) fn close(&mut self) {
        self.retry = None;
        if let Some(ticket) = self.active.take() {
            self.server.revoke(&ticket);
        }
    }

    pub(crate) fn preview_export(
        &mut self,
        directories: &crate::liveclip_publication::ExportDirectories,
        request: &ExportSelector,
    ) -> liveclip_service::TaskResult<PreviewResponse> {
        self.close();
        let guard = directories.open_published(&request.export_id)?;
        let (file, _, mime) = guard.video(request.item_no)?;
        // The verified file handle pins the export item. Release the tree and its
        // ancestor handles before playback so other exports can use the same parent.
        drop(guard);
        self.publish_guarded(file, VideoFormat::Mp4, mime, ())
            .map_err(ticket_error)
    }

    fn publish_guarded(
        &mut self,
        file: std::fs::File,
        format: VideoFormat,
        mime: &'static str,
        guard: impl Send + Sync + 'static,
    ) -> io::Result<PreviewResponse> {
        self.close();
        let expires_at_ms = u64::try_from(
            (SystemTime::now() + TTL)
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis(),
        )
        .map_err(io::Error::other)?;
        let ticket = self.server.publish_guarded(file, format, guard)?;
        let result = PreviewResponse {
            url: ticket.url().into(),
            mime,
            expires_at_ms,
        };
        self.active = Some(ticket);
        Ok(result)
    }
}

pub(crate) fn recording_directory(data_root: &Path) -> io::Result<std::path::PathBuf> {
    tauri_plugin_aixkom_assets::liveclip_directory::recording_directory(
        &data_root.join("liveclip-v2"),
    )
}

pub(crate) fn open_export_directory(
    directories: &crate::liveclip_publication::ExportDirectories,
    export_id: &str,
) -> liveclip_service::TaskResult<()> {
    let guarded: crate::liveclip_publication::PublishedExportRead =
        directories.open_published(export_id)?;
    tauri_plugin_aixkom_assets::open_folder(&guarded.directory_path()?).map_err(|_| {
        liveclip_service::TaskError {
            code: liveclip_service::ErrorCode::VerificationFailed,
            message: "export directory unavailable".into(),
            retryable: false,
            retry_at_ms: None,
        }
    })
}

pub(crate) fn open_recording_directory(data_root: &Path) -> io::Result<()> {
    tauri_plugin_aixkom_assets::open_folder(&recording_directory(data_root)?)
}

/// The native host maps a stable media ID to its sealed recording segment or authorized
/// project reference. The bridge has no access to this port's paths or reference locators.
pub(crate) trait PreviewMediaRead {
    fn resolve(&self, media_id: &str) -> liveclip_service::TaskResult<PreviewMediaResolution>;
}

pub(crate) enum PreviewMediaResolution {
    Ready(ResolvedMedia),
    PendingSeal,
}

pub(crate) struct ResolvedMedia {
    pub guard: media_process::FileGuard,
    pub fingerprint: liveclip_service::FileFingerprint,
    pub format: VideoFormat,
    pub revision: String,
    authorization: Option<Box<dyn liveclip_service::HeldExportMedia>>,
}

impl ResolvedMedia {
    /// The host supplies an already pinned file from a settled recording segment.
    pub(crate) fn from_sealed(
        guard: media_process::FileGuard,
        fingerprint: liveclip_service::FileFingerprint,
        format: VideoFormat,
        revision: String,
    ) -> Self {
        Self {
            guard,
            fingerprint,
            format,
            revision,
            authorization: None,
        }
    }

    pub(crate) fn from_l1(
        references: &dyn liveclip_service::MediaReferencePort,
        request: &liveclip_service::ExportMediaReference<'_>,
        format: VideoFormat,
        revision: String,
    ) -> liveclip_service::TaskResult<Option<Self>> {
        let Some(held) = references.hold_export_media(request)? else {
            return Ok(None);
        };
        let guard =
            media_process::FileGuard::open(held.readonly_path()).map_err(|_| media_error())?;
        Ok(Some(Self {
            guard,
            fingerprint: request.expected.clone(),
            format,
            revision,
            authorization: Some(held),
        }))
    }

    fn checked(self) -> liveclip_service::TaskResult<(std::fs::File, Self)> {
        use sha2::{Digest, Sha256};
        use std::io::{Seek, SeekFrom};
        let mut source = self.guard.file();
        source.seek(SeekFrom::Start(0)).map_err(|_| media_error())?;
        let mut hash = Sha256::new();
        let length = io::copy(&mut source, &mut hash).map_err(|_| media_error())?;
        if length != self.fingerprint.file_bytes
            || format!("{:x}", hash.finalize()) != self.fingerprint.sha256
        {
            return Err(media_error());
        }
        let file = source.try_clone().map_err(|_| media_error())?;
        Ok((file, self))
    }
}

fn media_error() -> liveclip_service::TaskError {
    liveclip_service::TaskError {
        code: liveclip_service::ErrorCode::VerificationFailed,
        message: "preview media evidence unavailable".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

impl PreviewSession {
    pub(crate) fn preview_media(
        &mut self,
        media: &impl PreviewMediaRead,
        exports: &crate::liveclip_publication::ExportDirectories,
        selector: &PreviewSelector,
    ) -> liveclip_service::TaskResult<PreviewResponse> {
        let (result, revision) = self.resolve_selector(media, exports, selector)?;
        self.retry = Some((selector.clone(), revision));
        Ok(result)
    }

    pub(crate) fn retry_preview(
        &mut self,
        media: &impl PreviewMediaRead,
        exports: &crate::liveclip_publication::ExportDirectories,
        stale_url: &str,
    ) -> liveclip_service::TaskResult<(PreviewResponse, bool)> {
        if self
            .active
            .as_ref()
            .is_none_or(|active| active.url() != stale_url)
        {
            return Err(media_error());
        }
        let (selector, previous) = self.retry.take().ok_or_else(media_error)?;
        let (response, current) = self.resolve_selector(media, exports, &selector)?;
        Ok((response, previous == current))
    }

    fn resolve_selector(
        &mut self,
        media: &impl PreviewMediaRead,
        exports: &crate::liveclip_publication::ExportDirectories,
        selector: &PreviewSelector,
    ) -> liveclip_service::TaskResult<(PreviewResponse, PreviewRevision)> {
        match selector {
            PreviewSelector::Media(request) => {
                if !valid_id(&request.media_id) {
                    return Err(media_error());
                }
                self.close();
                let PreviewMediaResolution::Ready(resolved) = media.resolve(&request.media_id)?
                else {
                    return Err(liveclip_service::TaskError {
                        code: liveclip_service::ErrorCode::InsufficientEvidence,
                        message: "recording has no sealed preview segment yet".into(),
                        retryable: true,
                        retry_at_ms: None,
                    });
                };
                let (file, guard) = resolved.checked()?;
                let format = guard.format;
                let mime = match format {
                    VideoFormat::Mp4 => "video/mp4",
                    VideoFormat::MpegTs => "video/mp2t",
                };
                let revision =
                    PreviewRevision::Media(guard.revision.clone(), guard.fingerprint.clone());
                let response = self
                    .publish_guarded(file, format, mime, guard)
                    .map_err(ticket_error)?;
                Ok((response, revision))
            }
            PreviewSelector::Export(request) => {
                if !valid_id(&request.export_id) {
                    return Err(media_error());
                }
                Ok((
                    self.preview_export(exports, request)?,
                    PreviewRevision::PublishedExport,
                ))
            }
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
        && id.as_bytes().get(1) != Some(&b':')
}
fn ticket_error(failure: io::Error) -> liveclip_service::TaskError {
    if failure.kind() == io::ErrorKind::WouldBlock {
        return liveclip_service::TaskError {
            code: liveclip_service::ErrorCode::StorageBusy,
            message: "preview ticket capacity exhausted".into(),
            retryable: true,
            retry_at_ms: None,
        };
    }
    media_error()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_and_csp_are_exact() {
        assert!(allowed_origin("http://tauri.localhost"));
        for origin in ["https://tauri.localhost", "http://tauri.localhost/", "null"] {
            assert!(!allowed_origin(origin));
        }
        assert_eq!(media_src(1234), "media-src 'self' http://127.0.0.1:1234");
    }

    #[test]
    fn selectors_are_exclusive_and_reject_paths() {
        for invalid in [
            r#"{"media_id":"a","export_id":"b","item_no":1}"#,
            r#"{"media_id":"a","path":"C:/media.mp4"}"#,
            r#"{"export_id":"b"}"#,
            r#""C:/media.mp4""#,
        ] {
            assert!(serde_json::from_str::<PreviewSelector>(invalid).is_err());
        }
        assert!(serde_json::from_str::<PreviewSelector>(r#"{"media_id":"a"}"#).is_ok());
        assert!(
            serde_json::from_str::<PreviewSelector>(r#"{"export_id":"b","item_no":1}"#).is_ok()
        );
    }
}
