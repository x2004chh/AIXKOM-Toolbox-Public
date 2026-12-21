//! Stable file and directory references for the Windows storage adapters.

use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug)]
pub enum StorageError {
    Unsupported,
    InvalidPath,
    UnexpectedEntryType,
    ReparsePoint {
        tag: u32,
    },
    VolumePathUnavailable,
    VolumeMismatch,
    UnstableFileId,
    UnsupportedFileSystem {
        name: String,
    },
    ReadOnlyVolume,
    UnsupportedDrive(DriveRestriction),
    InvalidCapacity,
    Os {
        operation: &'static str,
        source: io::Error,
    },
}

impl StorageError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsupported => "storage_platform_unsupported",
            Self::InvalidPath => "storage_invalid_path",
            Self::UnexpectedEntryType => "storage_unexpected_entry_type",
            Self::ReparsePoint { .. } => "storage_reparse_point",
            Self::VolumePathUnavailable => "storage_volume_path_unavailable",
            Self::VolumeMismatch => "storage_volume_mismatch",
            Self::UnstableFileId => "storage_file_id_unstable",
            Self::UnsupportedFileSystem { .. } => "storage_filesystem_unsupported",
            Self::ReadOnlyVolume => "storage_volume_read_only",
            Self::UnsupportedDrive(reason) => reason.code(),
            Self::InvalidCapacity => "storage_invalid_capacity",
            Self::Os { .. } => "storage_os_error",
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os { operation, source } => write!(f, "{operation}: {source}"),
            Self::UnsupportedFileSystem { name } => write!(f, "{}: {name}", self.code()),
            Self::ReparsePoint { tag } => write!(f, "{}: {tag:#010x}", self.code()),
            _ => f.write_str(self.code()),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Os { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveRestriction {
    Unknown,
    NoRootDirectory,
    Removable,
    Remote,
    Optical,
    RamDisk,
}

impl DriveRestriction {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unknown => "storage_drive_unknown",
            Self::NoRootDirectory => "storage_drive_no_root",
            Self::Removable => "storage_drive_removable",
            Self::Remote => "storage_drive_remote",
            Self::Optical => "storage_drive_optical",
            Self::RamDisk => "storage_drive_ram_disk",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VolumeIdentity {
    guid_root: PathBuf,
    serial_number: u64,
}

impl VolumeIdentity {
    pub fn guid_root(&self) -> &Path {
        &self.guid_root
    }

    pub fn serial_number(&self) -> u64 {
        self.serial_number
    }

    /// A proved volume has passed the local fixed-drive, writable NTFS checks.
    pub fn file_system(&self) -> &'static str {
        "NTFS"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub volume_serial_number: u64,
    pub file_id: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryAttributes {
    pub flags: u32,
    pub reparse_tag: u32,
}

#[derive(Debug)]
struct Entry {
    file: File,
    identity: FileIdentity,
    attributes: EntryAttributes,
    volume: VolumeIdentity,
    #[cfg(windows)]
    final_path: PathBuf,
    #[cfg(windows)]
    _parent: Option<DirectoryGuard>,
}

/// Holds a verified directory and every ancestor up to the volume root.
/// No held component can be renamed, deleted or replaced while the guard lives. Ancestors
/// still accept new, renamed and removed sibling names. The leaf accepts no renames into it.
#[derive(Debug, Clone)]
pub struct DirectoryGuard(Arc<Entry>);

impl DirectoryGuard {
    /// Opens an absolute local path one component at a time without following reparse points.
    /// The caller authorizes the path and controls the permissions on its working directory.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        #[cfg(windows)]
        return windows::open_directory(path);
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(StorageError::Unsupported)
        }
    }

    #[cfg(windows)]
    pub(crate) fn open_writer_scope(path: &Path) -> Result<Self, StorageError> {
        windows::open_writer_scope(path)
    }

    /// Opens a single existing child directory, retaining the parent chain.
    pub fn open_child_directory(&self, name: &Path) -> Result<Self, StorageError> {
        #[cfg(windows)]
        return windows::open_child(self, name, true).map(|entry| Self(Arc::new(entry)));
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(StorageError::Unsupported)
        }
    }

    /// Opens a single existing regular file for reading, retaining the parent chain.
    pub fn open_file(&self, name: &Path) -> Result<FileGuard, StorageError> {
        #[cfg(windows)]
        return windows::open_child(self, name, false).map(FileGuard);
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(StorageError::Unsupported)
        }
    }

    pub fn file(&self) -> &File {
        &self.0.file
    }

    pub fn identity(&self) -> FileIdentity {
        self.0.identity
    }

    pub fn attributes(&self) -> EntryAttributes {
        self.0.attributes
    }

    pub fn volume(&self) -> &VolumeIdentity {
        &self.0.volume
    }

    pub fn disk_space(&self) -> Result<DiskSpace, StorageError> {
        #[cfg(windows)]
        return windows::disk_space(&self.0);
        #[cfg(not(windows))]
        Err(StorageError::Unsupported)
    }
}

/// Holds the read handle and its parent chain. Keep this guard alive during use.
#[derive(Debug)]
pub struct FileGuard(Entry);

impl FileGuard {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        #[cfg(windows)]
        return windows::open_file(path);
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(StorageError::Unsupported)
        }
    }

    /// Read from the handle owned by this guard.
    pub fn file(&self) -> &File {
        &self.0.file
    }

    pub fn identity(&self) -> FileIdentity {
        self.0.identity
    }

    pub fn attributes(&self) -> EntryAttributes {
        self.0.attributes
    }

    pub fn volume(&self) -> &VolumeIdentity {
        &self.0.volume
    }

    /// Compares two concurrently held, proved NTFS files. Hard-link names may differ.
    pub fn same_file(&self, other: &Self) -> bool {
        self.volume() == other.volume() && self.identity() == other.identity()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSpace {
    pub caller_available_bytes: u64,
    pub caller_total_bytes: u64,
}

#[derive(Debug)]
pub struct VolumeCapacity {
    pub volume: VolumeIdentity,
    pub required_bytes: u128,
    pub status: CapacityStatus,
}

#[derive(Debug)]
pub enum CapacityStatus {
    Enough { available_bytes: u64 },
    Insufficient { available_bytes: u64 },
    Unknown(StorageError),
}

/// Advisory preflight. Samples every directory and uses the smallest sample per volume.
/// Any failed sample leaves that volume unknown. Writes can still fail after a good sample.
pub fn preflight_capacity(requests: &[(&DirectoryGuard, u64)]) -> Vec<VolumeCapacity> {
    preflight_capacity_with(requests, DirectoryGuard::disk_space)
}

/// Same volume grouping with a caller-provided sampler for deterministic failure checks.
pub fn preflight_capacity_with(
    requests: &[(&DirectoryGuard, u64)],
    mut sample: impl FnMut(&DirectoryGuard) -> Result<DiskSpace, StorageError>,
) -> Vec<VolumeCapacity> {
    let mut volumes = BTreeMap::new();
    for &(directory, required_bytes) in requests {
        let sampled = sample(directory).and_then(|space| {
            if space.caller_available_bytes > space.caller_total_bytes {
                return Err(StorageError::InvalidCapacity);
            }
            Ok(space.caller_available_bytes)
        });
        let (required, available) = volumes
            .entry(directory.volume().clone())
            .or_insert((0_u128, Ok(u64::MAX)));
        *required += u128::from(required_bytes);
        match sampled {
            Ok(bytes) => {
                if let Ok(limit) = available {
                    *limit = (*limit).min(bytes);
                }
            }
            Err(error) => {
                if available.is_ok() {
                    *available = Err(error);
                }
            }
        }
    }
    volumes
        .into_iter()
        .map(|(volume, (required_bytes, available))| {
            let status = match available {
                Ok(available_bytes) if u128::from(available_bytes) >= required_bytes => {
                    CapacityStatus::Enough { available_bytes }
                }
                Ok(available_bytes) => CapacityStatus::Insufficient { available_bytes },
                Err(error) => CapacityStatus::Unknown(error),
            };
            VolumeCapacity {
                volume,
                required_bytes,
                status,
            }
        })
        .collect()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use super::*;
    use std::{
        ffi::{OsStr, OsString},
        fs::OpenOptions,
        mem::size_of_val,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::AsRawHandle,
        },
        path::{Component, Prefix},
        ptr::null_mut,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_NAME_OPENED,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo, FileIdInfo,
        GetDiskFreeSpaceExW, GetDriveTypeW, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, VOLUME_NAME_DOS,
        VOLUME_NAME_GUID,
    };

    // winbase.h drive type values, which windows-sys puts outside the enabled feature set.
    const DRIVE_NO_ROOT_DIR: u32 = 1;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;
    const DRIVE_RAMDISK: u32 = 6;
    // winnt.h filesystem flag.
    const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

    // Ancestors share read and write but never delete. No held component can be renamed,
    // deleted or replaced, so the verified path keeps naming the same objects. Write sharing
    // only lets the application and others add, rename or remove sibling names inside an
    // ancestor, e.g. the atomic session.json replace in the data root or an export staging
    // rename. Windows opens the rename target parent for write and needs this sharing.
    // The leaf keeps read-only sharing.
    const ANCESTOR_SHARE_MODE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

    pub(super) fn open_directory(path: &Path) -> Result<DirectoryGuard, StorageError> {
        let (root_path, names) = split_absolute(path)?;
        let Some((leaf, ancestors)) = names.split_last() else {
            return open_root(&root_path, FILE_SHARE_READ)
                .map(|root| DirectoryGuard(Arc::new(root)));
        };
        let mut directory = DirectoryGuard(Arc::new(open_root(&root_path, ANCESTOR_SHARE_MODE)?));
        for name in ancestors {
            let entry =
                open_child_with_sharing(&directory, Path::new(name), true, ANCESTOR_SHARE_MODE)?;
            directory = DirectoryGuard(Arc::new(entry));
        }
        directory.open_child_directory(Path::new(leaf))
    }

    pub(super) fn open_writer_scope(path: &Path) -> Result<DirectoryGuard, StorageError> {
        // A writer scope can outlive an export staging rename into one of its ancestors.
        open_directory(path)
    }

    pub(super) fn open_file(path: &Path) -> Result<FileGuard, StorageError> {
        // Validate the whole spelling before Path::parent strips any components.
        let (_, names) = split_absolute(path)?;
        let name = names.last().ok_or(StorageError::InvalidPath)?;
        let parent = path.parent().ok_or(StorageError::InvalidPath)?;
        open_directory(parent)?.open_file(Path::new(name))
    }

    fn split_absolute(path: &Path) -> Result<(PathBuf, Vec<&OsStr>), StorageError> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(StorageError::InvalidPath);
        };
        let root = match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                PathBuf::from(format!(r"\\?\{}:\", char::from(letter)))
            }
            Prefix::Verbatim(name) if is_volume_guid(name) => {
                PathBuf::from(format!("{}\\", prefix.as_os_str().to_string_lossy()))
            }
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => {
                return Err(StorageError::UnsupportedDrive(DriveRestriction::Remote));
            }
            _ => return Err(StorageError::InvalidPath),
        };
        if components.next() != Some(Component::RootDir) {
            return Err(StorageError::InvalidPath);
        }
        let names = components
            .map(|component| match component {
                Component::Normal(name) if valid_name(name) => Ok(name),
                _ => Err(StorageError::InvalidPath),
            })
            .collect::<Result<_, _>>()?;
        Ok((root, names))
    }

    fn valid_name(name: &OsStr) -> bool {
        let bytes = name.as_encoded_bytes();
        bytes
            .last()
            .is_some_and(|last| !matches!(last, b' ' | b'.'))
            && bytes.iter().all(|byte| {
                !matches!(
                    byte,
                    0..=31 | b'"' | b'*' | b'/' | b':' | b'<' | b'>' | b'?' | b'\\' | b'|'
                )
            })
    }

    fn open_root(path: &Path, share_mode: u32) -> Result<Entry, StorageError> {
        let file = open(path, true, share_mode)?;
        let attributes = attributes(&file, true)?;
        let final_path = match final_path(&file, VOLUME_NAME_GUID | FILE_NAME_NORMALIZED) {
            Ok(path) => path,
            Err(_) if is_remote(&file) => {
                return Err(StorageError::UnsupportedDrive(DriveRestriction::Remote));
            }
            Err(_) => return Err(StorageError::VolumePathUnavailable),
        };
        let guid_root = volume_root(&final_path)?;
        if final_path != guid_root {
            // A substituted drive may denote a subdirectory and cannot be a traversal anchor.
            return Err(StorageError::VolumePathUnavailable);
        }
        check_drive(&guid_root)?;
        let serial = check_filesystem(&file)?;
        let identity = file_identity(&file)?;
        if identity.volume_serial_number as u32 != serial {
            return Err(StorageError::VolumeMismatch);
        }
        Ok(Entry {
            file,
            identity,
            attributes,
            final_path,
            volume: VolumeIdentity {
                guid_root,
                serial_number: identity.volume_serial_number,
            },
            _parent: None,
        })
    }

    pub(super) fn open_child(
        parent: &DirectoryGuard,
        name: &Path,
        directory: bool,
    ) -> Result<Entry, StorageError> {
        open_child_with_sharing(parent, name, directory, FILE_SHARE_READ)
    }

    fn open_child_with_sharing(
        parent: &DirectoryGuard,
        name: &Path,
        directory: bool,
        share_mode: u32,
    ) -> Result<Entry, StorageError> {
        if !valid_name(name.as_os_str()) {
            return Err(StorageError::InvalidPath);
        }
        let file = open(&parent.0.final_path.join(name), directory, share_mode)?;
        let attributes = attributes(&file, directory)?;
        let final_path = final_path(&file, VOLUME_NAME_GUID | FILE_NAME_NORMALIZED)?;
        let identity = file_identity(&file)?;
        if final_path.parent() != Some(&parent.0.final_path)
            || identity.volume_serial_number != parent.volume().serial_number
        {
            return Err(StorageError::VolumeMismatch);
        }
        Ok(Entry {
            file,
            identity,
            attributes,
            final_path,
            volume: parent.volume().clone(),
            _parent: Some(parent.clone()),
        })
    }

    fn open(path: &Path, directory: bool, share_mode: u32) -> Result<File, StorageError> {
        let mut options = OpenOptions::new();
        options.read(true).share_mode(share_mode);
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if directory {
            flags |= FILE_FLAG_BACKUP_SEMANTICS;
            options.access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES);
        }
        options
            .custom_flags(flags)
            .open(path)
            .map_err(|source| StorageError::Os {
                operation: "open storage entry",
                source,
            })
    }

    fn attributes(file: &File, directory: bool) -> Result<EntryAttributes, StorageError> {
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: file owns a live handle and info is the writable struct for FileAttributeTagInfo.
        let result = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
            )
        };
        if result == 0 {
            return Err(os_error("FileAttributeTagInfo"));
        }
        if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.ReparseTag != 0 {
            return Err(StorageError::ReparsePoint {
                tag: info.ReparseTag,
            });
        }
        if (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
            || info.FileAttributes & FILE_ATTRIBUTE_DEVICE != 0
        {
            return Err(StorageError::UnexpectedEntryType);
        }
        Ok(EntryAttributes {
            flags: info.FileAttributes,
            reparse_tag: info.ReparseTag,
        })
    }

    fn file_identity(file: &File) -> Result<FileIdentity, StorageError> {
        let query = || {
            let mut info = FILE_ID_INFO::default();
            // SAFETY: file owns a live handle and info is the writable struct for FileIdInfo.
            let result = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileIdInfo,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                )
            };
            if result == 0 {
                return Err(os_error("FileIdInfo"));
            }
            Ok(FileIdentity {
                volume_serial_number: info.VolumeSerialNumber,
                file_id: info.FileId.Identifier,
            })
        };
        let identity = query()?;
        if identity.file_id == [0; 16] || identity != query()? {
            return Err(StorageError::UnstableFileId);
        }
        Ok(identity)
    }

    fn final_path(file: &File, flags: u32) -> Result<PathBuf, StorageError> {
        let mut buffer = vec![0_u16; 256];
        loop {
            // SAFETY: the live handle is borrowed; buffer holds the specified number of WCHARs.
            let written = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    flags,
                )
            } as usize;
            if written == 0 {
                return Err(os_error("GetFinalPathNameByHandleW"));
            }
            if written < buffer.len() {
                if buffer[written] != 0 || buffer[..written].contains(&0) {
                    return Err(StorageError::VolumePathUnavailable);
                }
                return Ok(PathBuf::from(OsString::from_wide(&buffer[..written])));
            }
            // A required size from Win32 includes the terminator. Keep a strict allocation bound.
            if written <= buffer.len() || written > 32_768 {
                return Err(StorageError::VolumePathUnavailable);
            }
            buffer.resize(written, 0);
        }
    }

    fn is_remote(file: &File) -> bool {
        final_path(file, VOLUME_NAME_DOS | FILE_NAME_OPENED).is_ok_and(|path| {
            matches!(
                path.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
            )
        })
    }

    fn is_volume_guid(name: &OsStr) -> bool {
        let Some(name) = name.to_str() else {
            return false;
        };
        let data = name.as_bytes();
        if data.len() != 44 || !data[..7].eq_ignore_ascii_case(b"Volume{") || data[43] != b'}' {
            return false;
        }
        data[7..43].iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
    }

    fn volume_root(path: &Path) -> Result<PathBuf, StorageError> {
        let mut parts = path.components();
        if let Some(Component::Prefix(prefix)) = parts.next()
            && let Prefix::Verbatim(name) = prefix.kind()
            && is_volume_guid(name)
            && parts.next() == Some(Component::RootDir)
        {
            return Ok(PathBuf::from(format!(
                "{}\\",
                prefix.as_os_str().to_string_lossy()
            )));
        }
        Err(StorageError::VolumePathUnavailable)
    }

    fn check_drive(guid_root: &Path) -> Result<(), StorageError> {
        let wide = wide_path(guid_root)?;
        // SAFETY: the validated GUID root is NUL terminated and remains live for the call.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        let reason = match kind {
            DRIVE_FIXED => return Ok(()),
            DRIVE_NO_ROOT_DIR => DriveRestriction::NoRootDirectory,
            DRIVE_REMOVABLE => DriveRestriction::Removable,
            DRIVE_REMOTE => DriveRestriction::Remote,
            DRIVE_CDROM => DriveRestriction::Optical,
            DRIVE_RAMDISK => DriveRestriction::RamDisk,
            _ => DriveRestriction::Unknown,
        };
        Err(StorageError::UnsupportedDrive(reason))
    }

    fn check_filesystem(file: &File) -> Result<u32, StorageError> {
        let mut fs_name = [0_u16; 261];
        let mut serial = 0;
        let mut flags = 0;
        // SAFETY: file owns the live volume-root handle; output pointers have the specified sizes.
        let result = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                null_mut(),
                0,
                &mut serial,
                null_mut(),
                &mut flags,
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        if result == 0 {
            return Err(os_error("GetVolumeInformationByHandleW"));
        }
        let end = fs_name
            .iter()
            .position(|unit| *unit == 0)
            .ok_or(StorageError::VolumePathUnavailable)?;
        let name =
            String::from_utf16(&fs_name[..end]).map_err(|_| StorageError::VolumePathUnavailable)?;
        if !name.eq_ignore_ascii_case("NTFS") {
            return Err(StorageError::UnsupportedFileSystem { name });
        }
        if flags & FILE_READ_ONLY_VOLUME != 0 {
            return Err(StorageError::ReadOnlyVolume);
        }
        Ok(serial)
    }

    pub(super) fn disk_space(entry: &Entry) -> Result<DiskSpace, StorageError> {
        let path = final_path(&entry.file, VOLUME_NAME_GUID | FILE_NAME_NORMALIZED)?;
        let guid_root = volume_root(&path)?;
        if guid_root != entry.volume.guid_root || file_identity(&entry.file)? != entry.identity {
            return Err(StorageError::VolumeMismatch);
        }
        let wide = wide_path(&guid_root)?;
        let mut available = 0;
        let mut total = 0;
        // SAFETY: the held directory's verified GUID root is NUL terminated. Both counters
        // are writable u64 values, and the optional total-free-space pointer is null.
        let result =
            unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, null_mut()) };
        if result == 0 {
            return Err(os_error("GetDiskFreeSpaceExW"));
        }
        if available > total {
            return Err(StorageError::InvalidCapacity);
        }
        Ok(DiskSpace {
            caller_available_bytes: available,
            caller_total_bytes: total,
        })
    }

    fn wide_path(path: &Path) -> Result<Vec<u16>, StorageError> {
        let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(StorageError::InvalidPath);
        }
        wide.push(0);
        Ok(wide)
    }

    fn os_error(operation: &'static str) -> StorageError {
        StorageError::Os {
            operation,
            source: io::Error::last_os_error(),
        }
    }
}
