#![cfg(windows)]

use media_process::{
    DirectoryGuard, PublicationParent, StorageError, check_publication_streams,
    open_export_file_for_flush, rename_export_directory,
};
use std::{
    ffi::OsStr,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "发布 测试 {} {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        // A terminated child may still hold handles while Windows finishes cleanup.
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut delay = Duration::from_millis(25);
        loop {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => break,
                Err(error) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !matches!(error.raw_os_error(), Some(32 | 5 | 145)) || remaining.is_zero() {
                        panic!(
                            "failed to remove fixture {} (OS error {:?}): {error}",
                            self.0.display(),
                            error.raw_os_error()
                        );
                    }
                    thread::sleep(delay.min(remaining));
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
            }
        }
    }
}

#[test]
fn pinned_parent_rename_preserves_identity_and_refuses_occupied_name() {
    let root = TestRoot::new();
    let path = root
        .0
        .join("长路径 ".repeat(20) + "甲")
        .join("父目录 中文".repeat(18));
    fs::create_dir_all(path.join("暂存 一")).unwrap();
    fs::write(path.join("暂存 一/clip.mp4"), b"clip").unwrap();
    fs::create_dir(path.join("目标占用")).unwrap();
    let parent = DirectoryGuard::open(&path).unwrap();
    let staging = parent.open_child_directory(Path::new("暂存 一")).unwrap();
    let id = staging.identity();
    let (mut file, _) = open_export_file_for_flush(&staging, OsStr::new("clip.mp4")).unwrap();
    file.write_all(b"clip").unwrap();
    file.sync_all().unwrap();
    drop(file);
    drop(staging);
    drop(parent);
    let parent = PublicationParent::open(&path).unwrap();
    let result = rename_export_directory(
        &parent,
        OsStr::new("暂存 一"),
        id,
        &parent,
        OsStr::new("目标占用"),
    );
    assert!(result.is_err(), "occupied destination rename: {result:?}");
    let staging_path = path.join("暂存 一");
    let metadata = fs::metadata(&staging_path);
    if !metadata.as_ref().is_ok_and(fs::Metadata::is_dir) {
        let metadata_code = metadata
            .as_ref()
            .err()
            .and_then(std::io::Error::raw_os_error);
        let symlink_metadata = fs::symlink_metadata(&staging_path);
        let symlink_code = symlink_metadata
            .as_ref()
            .err()
            .and_then(std::io::Error::raw_os_error);
        let entries = fs::read_dir(&path).map(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Vec<_>>()
        });
        let occupied = path.join("目标占用");
        let occupied_staging = fs::symlink_metadata(occupied.join("暂存 一"));
        let occupied_clip = fs::symlink_metadata(occupied.join("clip.mp4"));
        let rename_code = match &result {
            Err(StorageError::Os { source, .. }) => source.raw_os_error(),
            _ => None,
        };
        panic!(
            "staging directory missing or inaccessible at {staging_path:?}\n\
             rename={result:?}, raw_os_error={rename_code:?}\n\
             metadata={metadata:?}, raw_os_error={metadata_code:?}\n\
             symlink_metadata={symlink_metadata:?}, raw_os_error={symlink_code:?}\n\
             parent_entries={entries:?}\n\
             occupied_staging={occupied_staging:?}\n\
             occupied_clip={occupied_clip:?}"
        );
    }
    let destination = rename_export_directory(
        &parent,
        OsStr::new("暂存 一"),
        id,
        &parent,
        OsStr::new("发布 二"),
    )
    .unwrap();
    assert_eq!(id, destination.identity());
    assert!(!path.join("暂存 一").exists());
    assert_eq!(fs::read(path.join("发布 二/clip.mp4")).unwrap(), b"clip");
    let file = destination.open_file(Path::new("clip.mp4")).unwrap();
    assert!(fs::rename(path.join("发布 二/clip.mp4"), path.join("替换.mp4")).is_err());
    assert!(fs::rename(path.join("发布 二"), path.join("替换目录")).is_err());
    drop(file);
}

#[test]
fn streams_and_hard_links_are_rejected_on_open_handles() {
    let root = TestRoot::new();
    let directory = root.0.join("目录");
    fs::create_dir(&directory).unwrap();
    let file = directory.join("文件");
    let link = directory.join("链接");
    fs::write(&file, b"abc").unwrap();
    fs::hard_link(&file, &link).unwrap();
    {
        let directory = DirectoryGuard::open(&directory).unwrap();
        let artifact = directory.open_file(Path::new("文件")).unwrap();
        assert!(matches!(
            check_publication_streams(artifact.file(), false),
            Err(StorageError::UnexpectedEntryType)
        ));
    }
    fs::remove_file(link).unwrap();
    fs::write(directory.join("文件:隐藏"), b"ADS").unwrap();
    {
        let directory = DirectoryGuard::open(&directory).unwrap();
        check_publication_streams(directory.file(), true).unwrap();
        let artifact = directory.open_file(Path::new("文件")).unwrap();
        assert!(matches!(
            check_publication_streams(artifact.file(), false),
            Err(StorageError::UnexpectedEntryType)
        ));
    }
    fs::write(root.0.join("目录:隐藏"), b"ADS").unwrap();
    let pinned = DirectoryGuard::open(&directory).unwrap();
    assert!(matches!(
        check_publication_streams(pinned.file(), true),
        Err(StorageError::UnexpectedEntryType)
    ));
}

#[test]
fn rejects_cross_volume_before_rename() {
    let root = TestRoot::new();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .unwrap();
    let parent = DirectoryGuard::open(&root.0).unwrap();
    let other_parent = DirectoryGuard::open(&workspace).unwrap();
    assert_ne!(
        parent.volume(),
        other_parent.volume(),
        "test requires system TEMP on a different NTFS volume"
    );
    fs::create_dir(root.0.join("source")).unwrap();
    let id = parent
        .open_child_directory(Path::new("source"))
        .unwrap()
        .identity();
    drop(parent);
    drop(other_parent);
    let parent = PublicationParent::open(&root.0).unwrap();
    let other_parent = PublicationParent::open(&workspace).unwrap();
    assert!(matches!(
        rename_export_directory(
            &parent,
            OsStr::new("source"),
            id,
            &other_parent,
            OsStr::new("unused")
        ),
        Err(StorageError::VolumeMismatch)
    ));
    assert!(root.0.join("source").is_dir());
}

#[test]
fn occupied_aligned_rename_preserves_source_identity_and_parent_entries() {
    use std::os::windows::ffi::OsStrExt;

    let root = TestRoot::new();
    let parent = PublicationParent::open(&root.0).unwrap();
    let source = OsStr::new("暂存 一");
    let prefix = "目标占用";
    let units = parent
        .path()
        .unwrap()
        .join(prefix)
        .as_os_str()
        .encode_wide()
        .count();
    let occupied = format!("{prefix}{}", "甲".repeat((2 + 4 - units % 4) % 4));
    let destination = OsStr::new(&occupied);
    let aligned_path = parent.path().unwrap().join(destination);
    let units = aligned_path.as_os_str().encode_wide().count();
    assert_eq!((20 + 2 * units) % 8, 0);

    fs::create_dir(root.0.join(source)).unwrap();
    fs::create_dir(&aligned_path).unwrap();
    let read_source_identity = || {
        DirectoryGuard::open(&root.0)
            .unwrap()
            .open_child_directory(Path::new(source))
            .unwrap()
            .identity()
    };
    let expected_id = read_source_identity();
    let result = rename_export_directory(&parent, source, expected_id, &parent, destination);
    assert!(result.is_err(), "occupied destination rename: {result:?}");
    assert!(root.0.join(source).is_dir(), "rename returned {result:?}");
    assert_eq!(read_source_identity(), expected_id);
    let entries: std::collections::BTreeSet<_> = fs::read_dir(&root.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [source.to_owned(), destination.to_owned()].into());
}
