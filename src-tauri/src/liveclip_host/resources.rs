use media_process::{DirectoryGuard, FileGuard, StorageError, Tools};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArtifactKind {
    Ffmpeg,
    Ffprobe,
    SpeechWorker,
    SpeechModel,
}

impl ArtifactKind {
    fn location(self) -> &'static [&'static str] {
        match self {
            Self::Ffmpeg => &["runtime", "liveclip", "bin", "ffmpeg.exe"],
            Self::Ffprobe => &["runtime", "liveclip", "bin", "ffprobe.exe"],
            Self::SpeechWorker => &["runtime", "liveclip", "bin", "liveclip-asr-worker.exe"],
            Self::SpeechModel => &["runtime", "liveclip", "models", "whisper", "ggml-model.bin"],
        }
    }
}

/// An immutable pin supplied by trusted native release code. No path comes from the manifest.
#[derive(Clone)]
pub(crate) struct ArtifactPin {
    pub bytes: u64,
    pub sha256: [u8; 32],
}

#[derive(Default)]
pub(crate) struct ResourceManifest {
    pub ffmpeg: Option<ArtifactPin>,
    pub ffprobe: Option<ArtifactPin>,
    pub speech_worker: Option<ArtifactPin>,
    pub speech_model: Option<ArtifactPin>,
}

impl ResourceManifest {
    /// L11a production manifest: the pins compiled into `aixkom-self-test`. Without the
    /// `release-bundle` feature that list is empty, so this equals `default()`.
    pub(crate) fn release() -> Self {
        Self::from_pins(aixkom_self_test::RELEASE_PINS)
    }

    /// A pin whose kind is unknown or whose path differs from `ArtifactKind::location` is
    /// dropped, so the artifact reports `PinUnavailable` rather than trusting another file.
    pub(super) fn from_pins(pins: &[aixkom_self_test::ReleasePin]) -> Self {
        let mut manifest = Self::default();
        for pin in pins {
            let (kind, slot) = match pin.kind {
                "ffmpeg" => (ArtifactKind::Ffmpeg, &mut manifest.ffmpeg),
                "ffprobe" => (ArtifactKind::Ffprobe, &mut manifest.ffprobe),
                "speech_worker" => (ArtifactKind::SpeechWorker, &mut manifest.speech_worker),
                "speech_model" => (ArtifactKind::SpeechModel, &mut manifest.speech_model),
                _ => continue,
            };
            if pin.path == kind.location().join("/") {
                *slot = Some(ArtifactPin {
                    bytes: pin.bytes,
                    sha256: pin.sha256,
                });
            }
        }
        manifest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResourceFailure {
    NotChecked,
    PinUnavailable,
    Missing,
    UnsafePath,
    SizeMismatch,
    HashMismatch,
    ReadFailed,
}

impl ResourceFailure {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::NotChecked => "liveclip_resource_not_checked",
            Self::PinUnavailable => "liveclip_resource_pin_unavailable",
            Self::Missing => "liveclip_resource_missing",
            Self::UnsafePath => "liveclip_resource_unsafe_path",
            Self::SizeMismatch => "liveclip_resource_size_mismatch",
            Self::HashMismatch => "liveclip_resource_hash_mismatch",
            Self::ReadFailed => "liveclip_resource_read_failed",
        }
    }
}

pub(crate) struct Resources {
    root: PathBuf,
    ffmpeg: Result<HeldArtifact, ResourceFailure>,
    ffprobe: Result<HeldArtifact, ResourceFailure>,
    speech_worker: LazyArtifact,
    speech_model: LazyArtifact,
}

struct HeldArtifact {
    path: PathBuf,
    sha256: [u8; 32],
    _guard: FileGuard,
}

struct LazyArtifact {
    pin: Option<ArtifactPin>,
    held: OnceLock<HeldArtifact>,
    failure: Mutex<Option<ResourceFailure>>,
    #[cfg(test)]
    checks: std::sync::atomic::AtomicUsize,
}

impl LazyArtifact {
    fn new(pin: Option<ArtifactPin>) -> Self {
        Self {
            pin,
            held: OnceLock::new(),
            failure: Mutex::default(),
            #[cfg(test)]
            checks: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn get(&self) -> Result<&HeldArtifact, ResourceFailure> {
        if let Some(held) = self.held.get() {
            return Ok(held);
        }
        // L11e: without a pin the artifact can never verify, so report that before any check
        // instead of `NotChecked`, which callers read as "deferred". Still no I/O; `prepare`
        // records the same reason through `check`.
        if self.pin.is_none() {
            return Err(ResourceFailure::PinUnavailable);
        }
        let failure = self.failure.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => ResourceFailure::NotChecked,
            std::sync::TryLockError::Poisoned(_) => ResourceFailure::ReadFailed,
        })?;
        self.held
            .get()
            .ok_or(failure.unwrap_or(ResourceFailure::NotChecked))
    }

    fn prepare(&self, root: &Path, kind: ArtifactKind, retry: bool) -> Result<(), ResourceFailure> {
        if self.held.get().is_some() {
            return Ok(());
        }
        let mut failure = self
            .failure
            .lock()
            .map_err(|_| ResourceFailure::ReadFailed)?;
        if self.held.get().is_some() {
            return Ok(());
        }
        if let Some(reason) = *failure
            && !retry
        {
            return Err(reason);
        }
        #[cfg(test)]
        self.checks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let result = check(root, kind, self.pin.as_ref());
        match result {
            Ok(held) => {
                self.held
                    .set(held)
                    .map_err(|_| ResourceFailure::ReadFailed)?;
                *failure = None;
                Ok(())
            }
            Err(reason) => {
                *failure = Some(reason);
                Err(reason)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResourceIssue {
    pub artifact: ArtifactKind,
    pub reason: ResourceFailure,
}

impl Resources {
    pub(super) fn verify(root: &Path, manifest: &ResourceManifest) -> Self {
        Self {
            root: root.into(),
            ffmpeg: check(root, ArtifactKind::Ffmpeg, manifest.ffmpeg.as_ref()),
            ffprobe: check(root, ArtifactKind::Ffprobe, manifest.ffprobe.as_ref()),
            speech_worker: LazyArtifact::new(manifest.speech_worker.clone()),
            speech_model: LazyArtifact::new(manifest.speech_model.clone()),
        }
    }

    pub(crate) fn path(&self, kind: ArtifactKind) -> Result<&Path, ResourceFailure> {
        self.artifact(kind).map(|held| held.path.as_path())
    }

    pub(super) fn sha256(&self, kind: ArtifactKind) -> Result<[u8; 32], ResourceFailure> {
        self.artifact(kind).map(|held| held.sha256)
    }

    fn artifact(&self, kind: ArtifactKind) -> Result<&HeldArtifact, ResourceFailure> {
        match kind {
            ArtifactKind::Ffmpeg => self.ffmpeg.as_ref().map_err(|error| *error),
            ArtifactKind::Ffprobe => self.ffprobe.as_ref().map_err(|error| *error),
            ArtifactKind::SpeechWorker => self.speech_worker.get(),
            ArtifactKind::SpeechModel => self.speech_model.get(),
        }
    }

    pub(super) fn prepare_speech(&self, retry: bool) -> Result<(), ResourceIssue> {
        // Both pins are independent. A bad model never invalidates the worker or media tools.
        let worker = self
            .speech_worker
            .prepare(&self.root, ArtifactKind::SpeechWorker, retry);
        let model = self
            .speech_model
            .prepare(&self.root, ArtifactKind::SpeechModel, retry);
        model.map_err(|reason| ResourceIssue {
            artifact: ArtifactKind::SpeechModel,
            reason,
        })?;
        worker.map_err(|reason| ResourceIssue {
            artifact: ArtifactKind::SpeechWorker,
            reason,
        })
    }

    #[cfg(test)]
    pub(crate) fn speech_checks(&self) -> (usize, usize) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            self.speech_worker.checks.load(Relaxed),
            self.speech_model.checks.load(Relaxed),
        )
    }

    /// Keep the enclosing instance alive through every use of the tool paths.
    pub(crate) fn media_tools(&self) -> Result<Tools, ResourceFailure> {
        Ok(Tools {
            ffmpeg: self.path(ArtifactKind::Ffmpeg)?.to_path_buf(),
            ffprobe: self.path(ArtifactKind::Ffprobe)?.to_path_buf(),
        })
    }
}

fn check(
    root: &Path,
    kind: ArtifactKind,
    pin: Option<&ArtifactPin>,
) -> Result<HeldArtifact, ResourceFailure> {
    verify_artifact(root, kind, pin.ok_or(ResourceFailure::PinUnavailable)?)
}
fn verify_artifact(
    root: &Path,
    kind: ArtifactKind,
    pin: &ArtifactPin,
) -> Result<HeldArtifact, ResourceFailure> {
    let (name, parents) = kind
        .location()
        .split_last()
        .expect("fixed artifact location");
    let directory = parents.iter().try_fold(
        DirectoryGuard::open(root).map_err(open_error)?,
        |directory, child| {
            directory
                .open_child_directory(Path::new(child))
                .map_err(open_error)
        },
    )?;
    let guard = directory.open_file(Path::new(name)).map_err(open_error)?;
    let mut file = guard.file();
    if pin.bytes == 0
        || file
            .metadata()
            .map_err(|_| ResourceFailure::ReadFailed)?
            .len()
            != pin.bytes
    {
        return Err(ResourceFailure::SizeMismatch);
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| ResourceFailure::ReadFailed)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if <[u8; 32]>::from(hasher.finalize()) != pin.sha256 {
        return Err(ResourceFailure::HashMismatch);
    }
    let path = root.join(parents.iter().collect::<PathBuf>()).join(name);
    Ok(HeldArtifact {
        path,
        sha256: pin.sha256,
        _guard: guard,
    })
}

fn open_error(error: StorageError) -> ResourceFailure {
    match error {
        StorageError::Os { source, .. } if source.kind() == io::ErrorKind::NotFound => {
            ResourceFailure::Missing
        }
        StorageError::Os { .. } => ResourceFailure::ReadFailed,
        _ => ResourceFailure::UnsafePath,
    }
}
