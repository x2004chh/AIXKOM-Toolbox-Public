use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use liveclip_service::{ErrorCode, TaskError, TaskResult};
use tempfile::TempDir;

use crate::error;

pub(crate) const DATABASES: [&str; 3] = [
    "data/studio.sqlite",
    "data/recorder/rlive.db",
    "data/recorder/article-numbers.sqlite3",
];
const SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

pub(crate) struct Snapshot {
    _temp: TempDir,
    _root_guards: Vec<File>,
    pub paths: [Option<PathBuf>; 3],
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: SystemTime,
    created: SystemTime,
}

fn stamp(meta: &Metadata) -> io::Result<Stamp> {
    Ok(Stamp {
        bytes: meta.len(),
        modified: meta.modified()?,
        created: meta.created()?,
    })
}

pub(crate) fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(windows)]
fn protected_open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(not(windows))]
fn protected_open(_: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows sharing required",
    ))
}

pub(crate) fn guarded_directory(path: &Path) -> io::Result<File> {
    let file = protected_open(path)?;
    let meta = file.metadata()?;
    if is_link(&meta) || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain directory",
        ));
    }
    Ok(file)
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

struct Source {
    path: PathBuf,
    label: String,
    dir: bool,
    observed: Option<Stamp>,
    handle: Option<File>,
}

impl Source {
    fn acquire(path: PathBuf, label: &str, dir: bool) -> TaskResult<Self> {
        let mut source = Self {
            path,
            label: label.to_owned(),
            dir,
            observed: None,
            handle: None,
        };
        source.observed = source.inspect()?;
        if source.observed.is_some() {
            source.handle = Some(
                protected_open(&source.path)
                    .map_err(|_| deferred(label, "无法取得禁止写入和删除的只读句柄"))?,
            );
            source.check()?;
        }
        Ok(source)
    }

    fn inspect(&self) -> TaskResult<Option<Stamp>> {
        let Some(meta) =
            metadata(&self.path).map_err(|_| deferred(&self.label, "无法读取源文件状态"))?
        else {
            return Ok(None);
        };
        self.checked_stamp(&meta).map(Some)
    }

    fn checked_stamp(&self, meta: &Metadata) -> TaskResult<Stamp> {
        if is_link(meta)
            || !(if self.dir {
                meta.is_dir()
            } else {
                meta.is_file()
            })
        {
            return Err(deferred(&self.label, "检测到重解析点或文件类型不匹配"));
        }
        stamp(meta).map_err(|_| deferred(&self.label, "无法核对源文件时间和长度"))
    }

    fn check(&self) -> TaskResult<()> {
        if self.inspect()? != self.observed {
            return Err(deferred(&self.label, "复制窗口内源文件或侧车状态发生变化"));
        }
        if let Some(file) = &self.handle {
            let meta = file
                .metadata()
                .map_err(|_| deferred(&self.label, "无法核对已打开的只读句柄"))?;
            if Some(self.checked_stamp(&meta)?) != self.observed {
                return Err(deferred(&self.label, "只读句柄与源文件状态不一致"));
            }
        }
        Ok(())
    }

    fn has_data(&self) -> bool {
        self.observed.as_ref().is_some_and(|stat| stat.bytes > 0)
    }

    fn reject_hot_journal(&mut self) -> TaskResult<()> {
        let Some(file) = self.handle.as_mut() else {
            return Ok(());
        };
        // SQLite clears the journal magic on successful PERSIST commits. Refuse
        // every nonzero header, including short or corrupt candidates.
        let mut header = [0; 8];
        let count = self
            .observed
            .as_ref()
            .map_or(0, |stat| stat.bytes.min(8) as usize);
        file.read_exact(&mut header[..count])
            .map_err(|_| deferred(&self.label, "无法检查 rollback journal"))?;
        if header[..count].iter().any(|byte| *byte != 0) {
            return Err(deferred(
                &self.label,
                "存在可能为热的 rollback journal，需先由旧版恢复",
            ));
        }
        Ok(())
    }

    fn verify_wal_header(&mut self) -> TaskResult<()> {
        let mut header = [0; 32];
        self.handle
            .as_mut()
            .expect("nonempty WAL is open")
            .read_exact(&mut header)
            .map_err(|_| deferred(&self.label, "WAL 头不完整"))?;
        let be = |index| {
            u32::from_be_bytes(
                header[index..index + 4]
                    .try_into()
                    .expect("WAL header word"),
            )
        };
        let little_endian = match be(0) {
            0x377f0682 => true,
            0x377f0683 => false,
            _ => return Err(deferred(&self.label, "WAL 文件格式不受支持")),
        };
        let page_size = be(8);
        let mut sum = (0u32, 0u32);
        for pair in header[..24].as_chunks::<8>().0 {
            let read = |start| {
                let word = pair[start..start + 4]
                    .try_into()
                    .expect("WAL checksum word");
                if little_endian {
                    u32::from_le_bytes(word)
                } else {
                    u32::from_be_bytes(word)
                }
            };
            sum.0 = sum.0.wrapping_add(read(0)).wrapping_add(sum.1);
            sum.1 = sum.1.wrapping_add(read(4)).wrapping_add(sum.0);
        }
        if be(4) != 3_007_000
            || !(512..=65_536).contains(&page_size)
            || !page_size.is_power_of_two()
            || sum != (be(24), be(28))
        {
            return Err(deferred(&self.label, "WAL 文件头校验失败"));
        }
        Ok(())
    }

    fn copy_to(&mut self, dest: &Path) -> TaskResult<()> {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|_| {
                error(
                    ErrorCode::StorageUnavailable,
                    "无法创建临时数据库副本",
                    true,
                )
            })?;
        let file = self
            .handle
            .as_mut()
            .expect("source handles are acquired before copying");
        file.seek(SeekFrom::Start(0))
            .map_err(|_| deferred(&self.label, "无法定位源文件"))?;
        let copied =
            io::copy(file, &mut output).map_err(|_| deferred(&self.label, "复制源文件失败"))?;
        if Some(copied) != self.observed.as_ref().map(|stat| stat.bytes) {
            return Err(deferred(&self.label, "复制长度与源文件不一致"));
        }
        Ok(())
    }
}

fn deferred(label: &str, reason: &str) -> TaskError {
    error(
        ErrorCode::StorageBusy,
        &format!("旧资料快照延期：{label}，{reason}"),
        true,
    )
}

pub(crate) fn take(root: &Path, after_copy: impl FnOnce()) -> TaskResult<Snapshot> {
    #[cfg(not(windows))]
    return Err(deferred("工作区", "当前平台无法提供 Windows 文件共享保护"));
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "旧工作区必须是本地盘上的绝对目录",
                false,
            ));
        }
        take_windows(root, after_copy)
    }
}

#[cfg(windows)]
fn take_windows(root: &Path, after_copy: impl FnOnce()) -> TaskResult<Snapshot> {
    use std::path::{Component, Prefix};

    let mut ancestors: Vec<_> = root.ancestors().filter(|p| p.has_root()).collect();
    ancestors.reverse();
    let mut dirs = Vec::new();
    for path in ancestors {
        let guard = guarded_directory(path)
            .map_err(|_| deferred("工作区路径", "路径缺失、锁定或含重解析点"))?;
        dirs.push(guard);
    }
    let canonical = root
        .canonicalize()
        .map_err(|_| deferred("工作区", "无法核对本地卷"))?;
    if !matches!(canonical.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(deferred("工作区", "旧根无法确认位于本地卷"));
    }
    let parents = [
        Source::acquire(root.join("data"), "data", true)?,
        Source::acquire(root.join("data/recorder"), "data/recorder", true)?,
    ];

    let mut groups = Vec::new();
    for name in DATABASES {
        let group = SUFFIXES
            .iter()
            .map(|suffix| {
                let label = format!("{name}{suffix}");
                Source::acquire(root.join(&label), &label, false)
            })
            .collect::<TaskResult<Vec<_>>>()?;
        groups.push(group);
    }

    // Every existing member of all three database cohorts is now protected.
    for source in groups.iter().flatten().chain(&parents) {
        source.check()?;
    }
    let temp_base = std::env::temp_dir()
        .canonicalize()
        .map_err(|_| error(ErrorCode::StorageUnavailable, "无法核对系统临时目录", true))?;
    let fold = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    if !matches!(temp_base.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
        || fold(&temp_base).starts_with(fold(&canonical))
    {
        return Err(error(
            ErrorCode::StorageUnavailable,
            "系统临时目录必须位于旧工作区之外的本地卷",
            true,
        ));
    }
    let temp = tempfile::Builder::new()
        .prefix("aixkom-legacy-")
        .tempdir_in(temp_base)
        .map_err(|_| error(ErrorCode::StorageUnavailable, "无法创建隔离快照目录", true))?;
    let mut paths = [None, None, None];
    for (index, group) in groups.iter_mut().enumerate() {
        group[3].reject_hot_journal()?;
        if group[0].handle.is_none() {
            if group[1..].iter().any(|sidecar| sidecar.handle.is_some()) {
                return Err(deferred(&group[0].label, "缺少主库但存在侧车"));
            }
            continue;
        }
        let copy = temp.path().join(format!("{index}.sqlite"));
        group[0].copy_to(&copy)?;
        if group[1].has_data() {
            group[1].verify_wal_header()?;
            group[1].copy_to(&temp.path().join(format!("{index}.sqlite-wal")))?;
        }
        paths[index] = Some(copy);
    }
    after_copy();
    for source in groups.iter().flatten().chain(&parents) {
        source.check()?;
    }
    Ok(Snapshot {
        _temp: temp,
        _root_guards: dirs,
        paths,
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn detects_changed_main_stamp_with_injected_observer() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("example.sqlite");
        let original = b"synthetic original";
        fs::write(&path, original).unwrap();
        let observed = stamp(&path.symlink_metadata().unwrap()).unwrap();
        // Inject a stale observer result. Windows sharing deliberately
        // prevents ordinary writes while the real snapshot holds its handle.
        let source = Source {
            path: path.clone(),
            label: "example.sqlite".to_owned(),
            dir: false,
            observed: Some(observed),
            handle: None,
        };
        fs::write(&path, b"different length").unwrap();
        let err = source.check().unwrap_err();
        assert_eq!(err.code, ErrorCode::StorageBusy);
        assert!(err.message.contains("变化"));
        fs::write(&path, original).unwrap();
        assert_eq!(fs::read(path).unwrap(), original);
    }
}
