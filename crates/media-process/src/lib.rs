#![deny(unsafe_code)]
#[cfg(windows)]
#[allow(unsafe_code)]
mod job;
#[cfg(windows)]
pub use job::Managed;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
#[derive(Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Media {
    pub path: PathBuf,
    pub duration_ms: u64,
    pub bytes: u64,
    pub has_audio: bool,
    pub has_video: bool,
}
impl Tools {
    pub fn probe(&self, path: &Path) -> io::Result<Media> {
        let mut c = Command::new(&self.ffprobe);
        c.args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path);
        let out = Managed::spawn(&mut c)?.finish(Duration::from_secs(15))?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "probe failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let seconds = v["format"]["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n > 0.)
            .ok_or_else(|| io::Error::other("no positive duration"))?;
        let streams = v["streams"]
            .as_array()
            .ok_or_else(|| io::Error::other("no streams"))?;
        Ok(Media {
            path: path.into(),
            duration_ms: (seconds * 1000.).round() as u64,
            bytes: std::fs::metadata(path)?.len(),
            has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
            has_video: streams.iter().any(|s| s["codec_type"] == "video"),
        })
    }
    /// Fully decode before publishing; ffprobe metadata alone is insufficient.
    pub fn validate(&self, path: &Path) -> io::Result<Media> {
        let m = self.probe(path)?;
        let mut c = Command::new(&self.ffmpeg);
        c.args(["-v", "error", "-xerror", "-i"])
            .arg(path)
            .args(["-f", "null", "-"]);
        if !Managed::spawn(&mut c)?
            .finish(Duration::from_secs(20))?
            .status
            .success()
        {
            return Err(io::Error::other("decode failed"));
        }
        Ok(m)
    }
}
pub fn pcm_args(input: &Path, output: &Path) -> Vec<std::ffi::OsString> {
    [
        "-n".into(),
        "-i".into(),
        input.as_os_str().into(),
        "-vn".into(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        "16000".into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        output.as_os_str().into(),
    ]
    .into()
}
#[cfg(test)]
mod tests {
    #[test]
    fn pcm_contract() {
        let a = super::pcm_args(std::path::Path::new("a"), std::path::Path::new("b"));
        assert!(a.contains(&"16000".into()));
        assert_eq!(a[0], "-n");
    }
}
mod windows_storage;
#[cfg(windows)]
pub use job::{
    JobObservation, ManagedWriter, WriterIdentity, WriterReclaimEvidence, WriterScope,
    WriterScopeGuard, WriterSession, WriterSessionReceipt, WriterSessionStatus, WriterStatus,
};
pub use windows_storage::{
    CapacityStatus, DirectoryGuard, DiskSpace, DriveRestriction, EntryAttributes, FileGuard,
    FileIdentity, StorageError, VolumeCapacity, VolumeIdentity, preflight_capacity,
    preflight_capacity_with,
};
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_publish;
#[cfg(windows)]
pub use windows_publish::{
    HeldRecordingFile, PublicationParent, check_publication_streams, guarded_directory_path,
    guarded_file_path, open_exclusive_export_lock, open_export_file_for_flush,
    probe_export_file_removal, publication_child_name, rename_export_directory,
};
