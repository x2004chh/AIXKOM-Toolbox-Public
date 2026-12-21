//! NTFS publication primitives. Callers authorize the pinned parent and own its child names.

use crate::{DirectoryGuard, FileIdentity, StorageError, VolumeIdentity};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA},
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
        FILE_STREAM_INFO, FILE_TRAVERSE, FileAttributeTagInfo, FileIdInfo, FileRenameInfo,
        FileStandardInfo, FileStreamInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        SetFileInformationByHandle, VOLUME_NAME_DOS,
    },
};

const MAX_STREAM_BYTES: usize = 1024 * 1024;

fn os(operation: &'static str) -> StorageError {
    StorageError::Os {
        operation,
        source: io::Error::last_os_error(),
    }
}

pub fn publication_child_name(name: &OsStr) -> Result<(), StorageError> {
    let units: Vec<u16> = name.encode_wide().collect();
    if units.is_empty()
        || units.len() > 255
        || units.last().is_some_and(|&unit| unit == 32 || unit == 46)
        || units
            .iter()
            .any(|unit| matches!(*unit, 0..=31 | 34 | 42 | 47 | 58 | 60 | 62 | 63 | 92 | 124))
    {
        return Err(StorageError::InvalidPath);
    }
    let spelling = name.to_string_lossy();
    let stem = spelling
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|digit| {
            matches!(
                digit,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err(StorageError::InvalidPath);
    }
    Ok(())
}

fn query<T>(file: &File, class: i32, operation: &'static str) -> Result<T, StorageError>
where
    T: Default,
{
    let mut output = T::default();
    // SAFETY: T is the documented output structure supplied by the private callers for
    // this class. Its aligned writable storage and the borrowed File outlive the call.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&raw mut output).cast(),
            size_of::<T>() as u32,
        )
    };
    if success == 0 {
        return Err(os(operation));
    }
    Ok(output)
}

fn identity(file: &File) -> Result<FileIdentity, StorageError> {
    let info: FILE_ID_INFO = query(file, FileIdInfo, "publication FileIdInfo")?;
    if info.FileId.Identifier == [0; 16] {
        return Err(StorageError::UnstableFileId);
    }
    Ok(FileIdentity {
        volume_serial_number: info.VolumeSerialNumber,
        file_id: info.FileId.Identifier,
    })
}

fn check_attributes(file: &File, directory: bool) -> Result<(), StorageError> {
    let info: FILE_ATTRIBUTE_TAG_INFO = query(
        file,
        FileAttributeTagInfo,
        "publication FileAttributeTagInfo",
    )?;
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.ReparseTag != 0 {
        return Err(StorageError::ReparsePoint {
            tag: info.ReparseTag,
        });
    }
    if info.FileAttributes & FILE_ATTRIBUTE_DEVICE != 0
        || (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
    {
        return Err(StorageError::UnexpectedEntryType);
    }
    Ok(())
}

fn final_path(file: &File) -> Result<PathBuf, StorageError> {
    let mut buffer = vec![0_u16; 256];
    loop {
        // SAFETY: the File borrows a valid live handle and buffer holds the supplied number of WCHARs.
        let count = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                VOLUME_NAME_DOS,
            )
        } as usize;
        if count == 0 {
            return Err(os("publication GetFinalPathNameByHandleW"));
        }
        if count < buffer.len() {
            if buffer[count] != 0 || buffer[..count].contains(&0) {
                return Err(StorageError::VolumePathUnavailable);
            }
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..count])));
        }
        if count <= buffer.len() || count > 32_768 {
            return Err(StorageError::VolumePathUnavailable);
        }
        buffer.resize(count, 0);
    }
}

pub fn guarded_directory_path(directory: &DirectoryGuard) -> Result<PathBuf, StorageError> {
    if identity(directory.file())? != directory.identity() {
        return Err(StorageError::UnstableFileId);
    }
    final_path(directory.file())
}

/// Keep the file and its parent chain pinned for as long as a media tool uses this path.
pub fn guarded_file_path(file: &crate::FileGuard) -> Result<PathBuf, StorageError> {
    if identity(file.file())? != file.identity() {
        return Err(StorageError::UnstableFileId);
    }
    final_path(file.file())
}

/// A directory can have no streams. A regular file must have a single unnamed data stream.
pub fn check_publication_streams(file: &File, directory: bool) -> Result<(), StorageError> {
    check_attributes(file, directory)?;
    if !directory {
        let info: FILE_STANDARD_INFO =
            query(file, FileStandardInfo, "publication FileStandardInfo")?;
        if info.NumberOfLinks != 1 || info.DeletePending || info.Directory {
            return Err(StorageError::UnexpectedEntryType);
        }
    }
    let mut words = vec![0_u64; 64];
    let name_offset = offset_of!(FILE_STREAM_INFO, StreamName);
    loop {
        let bytes = words.len() * size_of::<u64>();
        // SAFETY: words owns an aligned zeroed buffer of bytes bytes. GetFileInformationByHandleEx
        // writes only to that buffer and borrows the live handle for the duration of the call.
        let success = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStreamInfo,
                words.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        if success == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_HANDLE_EOF) if directory => return Ok(()),
                Some(ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER) if bytes < MAX_STREAM_BYTES => {
                    words.resize(words.len() * 2, 0);
                    words.fill(0);
                    continue;
                }
                _ => {
                    return Err(StorageError::Os {
                        operation: "publication FileStreamInfo",
                        source: error,
                    });
                }
            }
        }
        // SAFETY: the initialized u64 buffer remains live and readable as bytes, including its
        // zeroed trailing capacity. Offsets and lengths are checked before reading the stream name.
        let data = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes) };
        let next = u32::from_le_bytes(data[..4].try_into().expect("fixed stream header"));
        let length =
            u32::from_le_bytes(data[4..8].try_into().expect("fixed stream header")) as usize;
        let unnamed: Vec<_> = "::$DATA"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        if next != 0
            || (length != unnamed.len() && !(directory && length == 0))
            || (length != 0 && data.get(name_offset..name_offset + length) != Some(&unnamed))
        {
            return Err(StorageError::UnexpectedEntryType);
        }
        return Ok(());
    }
}

fn open_child(
    parent: &DirectoryGuard,
    name: &OsStr,
    directory: bool,
    access: u32,
) -> Result<File, StorageError> {
    open_child_at(
        &guarded_directory_path(parent)?,
        parent.identity(),
        name,
        directory,
        access,
    )
}

fn open_child_at(
    parent_path: &Path,
    parent_id: FileIdentity,
    name: &OsStr,
    directory: bool,
    access: u32,
) -> Result<File, StorageError> {
    publication_child_name(name)?;
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if directory {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    let file = OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(flags)
        .open(parent_path.join(name))
        .map_err(|source| StorageError::Os {
            operation: "open publication entry",
            source,
        })?;
    check_attributes(&file, directory)?;
    if final_path(&file)?.parent() != Some(parent_path)
        || identity(&file)?.volume_serial_number != parent_id.volume_serial_number
    {
        return Err(StorageError::VolumeMismatch);
    }
    Ok(file)
}

/// Open, authenticate and flush from the same protected handle used to read a staged file.
pub fn open_export_file_for_flush(
    directory: &DirectoryGuard,
    name: &OsStr,
) -> Result<(File, FileIdentity), StorageError> {
    let file = open_child(
        directory,
        name,
        false,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_GENERIC_WRITE,
    )?;
    check_publication_streams(&file, false)?;
    let id = identity(&file)?;
    Ok((file, id))
}

/// Pins the authorized directory and its ancestors, but lets NTFS add the destination child.
#[derive(Debug)]
pub struct PublicationParent {
    _ancestors: DirectoryGuard,
    file: File,
    path: PathBuf,
    identity: FileIdentity,
    volume: VolumeIdentity,
}

impl PublicationParent {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let checked = DirectoryGuard::open(path)?;
        let path = guarded_directory_path(&checked)?;
        let ancestor_path = path.parent().ok_or(StorageError::InvalidPath)?;
        let ancestors = DirectoryGuard::open(ancestor_path)?;
        let file = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(|source| StorageError::Os {
                operation: "open publication parent",
                source,
            })?;
        check_attributes(&file, true)?;
        if identity(&file)? != checked.identity()
            || final_path(&file)? != path
            || ancestors.volume() != checked.volume()
        {
            return Err(StorageError::UnstableFileId);
        }
        Ok(Self {
            _ancestors: ancestors,
            file,
            path,
            identity: checked.identity(),
            volume: checked.volume().clone(),
        })
    }

    pub fn identity(&self) -> FileIdentity {
        self.identity
    }

    pub fn path(&self) -> Result<&Path, StorageError> {
        if identity(&self.file)? != self.identity || final_path(&self.file)? != self.path {
            return Err(StorageError::UnstableFileId);
        }
        Ok(&self.path)
    }

    pub fn directory(&self) -> Result<DirectoryGuard, StorageError> {
        let guard = DirectoryGuard::open(self.path()?)?;
        if guard.identity() != self.identity || guard.volume() != &self.volume {
            return Err(StorageError::UnstableFileId);
        }
        Ok(guard)
    }
}

/// Rename an exact child directory without replacement. Both parents must stay pinned.
pub fn rename_export_directory(
    source_parent: &PublicationParent,
    source_name: &OsStr,
    expected: FileIdentity,
    destination_parent: &PublicationParent,
    destination_name: &OsStr,
) -> Result<DirectoryGuard, StorageError> {
    if source_parent.volume != destination_parent.volume {
        return Err(StorageError::VolumeMismatch);
    }
    publication_child_name(destination_name)?;
    let source = open_child(
        &source_parent.directory()?,
        source_name,
        true,
        DELETE | FILE_READ_ATTRIBUTES,
    )?;
    if identity(&source)? != expected {
        return Err(StorageError::UnstableFileId);
    }
    check_publication_streams(&source, true)?;

    let destination_path = destination_parent.path()?.join(destination_name);
    let wide: Vec<u16> = destination_path.as_os_str().encode_wide().collect();
    rename(&source, &wide)?;
    drop(source);

    let final_dir = destination_parent
        .directory()?
        .open_child_directory(Path::new(destination_name))?;
    if final_dir.identity() != expected {
        return Err(StorageError::UnstableFileId);
    }
    Ok(final_dir)
}

fn rename_info_buffer(target: &[u16]) -> (Vec<usize>, usize) {
    let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
    let name_length = std::mem::size_of_val(target);
    let length = (name_offset + name_length + size_of::<u16>()).max(size_of::<FILE_RENAME_INFO>());
    let mut words = vec![[0; size_of::<usize>()]; length.div_ceil(size_of::<usize>())];
    let bytes = words.as_flattened_mut();
    let length_offset = offset_of!(FILE_RENAME_INFO, FileNameLength);
    bytes[length_offset..length_offset + size_of::<u32>()]
        .copy_from_slice(&(name_length as u32).to_ne_bytes());
    for (slot, unit) in bytes[name_offset..name_offset + name_length + size_of::<u16>()]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(target.iter().copied().chain([0]))
    {
        slot.copy_from_slice(&unit.to_ne_bytes());
    }
    (
        words.into_iter().map(usize::from_ne_bytes).collect(),
        length,
    )
}

fn rename(file: &File, wide: &[u16]) -> Result<(), StorageError> {
    let (buffer, length) = rename_info_buffer(wide);
    // SAFETY: buffer is usize-aligned for FILE_RENAME_INFO and covers length bytes,
    // including the terminating UTF-16 NUL. The zeroed header leaves replacement
    // disabled and RootDirectory null. Both the buffer and handle live through the call.
    let success = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            buffer.as_ptr().cast(),
            length as u32,
        )
    };
    if success == 0 {
        return Err(os("SetFileInformationByHandle(FileRenameInfo)"));
    }
    Ok(())
}

/// Excludes other openers while the caller owns a dedicated control filename.
pub fn open_exclusive_export_lock(
    directory: &DirectoryGuard,
    name: &OsStr,
) -> Result<File, StorageError> {
    publication_child_name(name)?;
    let parent = guarded_directory_path(directory)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(parent.join(name))
        .map_err(|source| StorageError::Os {
            operation: "open export lock",
            source,
        })?;
    check_publication_streams(&file, false)?;
    if final_path(&file)?.parent() != Some(&parent)
        || identity(&file)?.volume_serial_number != directory.identity().volume_serial_number
    {
        return Err(StorageError::VolumeMismatch);
    }
    Ok(file)
}

/// Check DELETE access, sharing and identity before unlinking a known private scratch file.
pub fn probe_export_file_removal(
    directory: &DirectoryGuard,
    name: &OsStr,
    expected: FileIdentity,
) -> Result<(), StorageError> {
    let file = open_child(directory, name, false, DELETE | FILE_READ_ATTRIBUTES)?;
    if identity(&file)? != expected {
        return Err(StorageError::UnstableFileId);
    }
    check_publication_streams(&file, false)
}

/// Holds an NTFS staging name and its writable handle. The directory guard pins
/// the parent chain and the file handle denies writes and moving either link.
pub struct HeldRecordingFile {
    parent: PublicationParent,
    path: PathBuf,
    file: File,
    id: FileIdentity,
    destination: Option<File>,
}

impl HeldRecordingFile {
    pub fn open(directory: &Path, name: &OsStr) -> Result<Self, StorageError> {
        let parent = PublicationParent::open(directory)?;
        let file = open_child_at(
            parent.path()?,
            parent.identity(),
            name,
            false,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_GENERIC_WRITE,
        )?;
        let id = identity(&file)?;
        let path = parent.path()?.join(name);
        Ok(Self {
            parent,
            path,
            file,
            id,
            destination: None,
        })
    }

    pub fn open_journal(&self, name: &OsStr) -> Result<File, StorageError> {
        open_child_at(
            self.parent.path()?,
            self.parent.identity(),
            name,
            false,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES,
        )
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    /// Flushes the opened object and links its protected name without replacing
    /// another file. A matching destination handle stays live with this proof.
    pub fn flush_and_link(&mut self, name: &OsStr) -> Result<bool, StorageError> {
        publication_child_name(name)?;
        let parent = self.parent.path()?;
        let destination = parent.join(name);
        if final_path(&self.file)? != self.path
            || identity(&self.file)? != self.id
            || destination == self.path
        {
            return Err(StorageError::UnstableFileId);
        }
        self.file.sync_all().map_err(|source| StorageError::Os {
            operation: "flush held recording file",
            source,
        })?;
        let created = match std::fs::hard_link(&self.path, &destination) {
            Ok(()) => true,
            Err(source) if source.kind() == io::ErrorKind::AlreadyExists => false,
            Err(source) => {
                return Err(StorageError::Os {
                    operation: "link held recording file",
                    source,
                });
            }
        };
        let file = OpenOptions::new()
            .access_mode(FILE_READ_DATA | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&destination)
            .map_err(|source| StorageError::Os {
                operation: "open recording destination",
                source,
            })?;
        let same = identity(&file)? == self.id && check_attributes(&file, false).is_ok();
        if same {
            self.destination = Some(file);
        } else if created {
            return Err(StorageError::UnstableFileId);
        }
        Ok(same)
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    #[test]
    fn rename_info_buffer_includes_terminator_for_every_alignment() {
        let long_path = format!(r"\\?\C:\{}发布 二", "长路径 中文\\".repeat(40));
        let long_target: Vec<_> = long_path.encode_utf16().collect();
        let targets = (0..4)
            .map(|length| vec![b'x' as u16; length])
            .chain((0..4).map(|suffix| {
                let mut target = long_target.clone();
                target.extend(std::iter::repeat_n(b'x' as u16, suffix));
                target
            }));
        for target in targets {
            let (buffer, length) = rename_info_buffer(&target);
            let bytes: Vec<_> = buffer.into_iter().flat_map(usize::to_ne_bytes).collect();
            let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
            let length_offset = offset_of!(FILE_RENAME_INFO, FileNameLength);
            let name_end = name_offset + 2 * target.len();
            assert_eq!(length, (name_end + 2).max(size_of::<FILE_RENAME_INFO>()));
            assert_eq!(bytes.len(), length.next_multiple_of(size_of::<usize>()));
            assert_eq!(
                u32::from_ne_bytes(bytes[length_offset..length_offset + 4].try_into().unwrap())
                    as usize,
                2 * target.len()
            );
            assert!(bytes[..length_offset].iter().all(|&byte| byte == 0));
            let actual: Vec<_> = bytes[name_offset..name_end]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_ne_bytes)
                .collect();
            assert_eq!(actual, target);
            assert_eq!(&bytes[name_end..name_end + 2], &[0, 0]);
        }
        assert!(matches!(
            publication_child_name(OsStr::new("目标\0名称")),
            Err(StorageError::InvalidPath)
        ));
    }
}
