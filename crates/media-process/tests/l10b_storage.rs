#![cfg(windows)]

use media_process::{
    CapacityStatus, DirectoryGuard, DiskSpace, FileGuard, StorageError, preflight_capacity,
    preflight_capacity_with,
};
use std::{
    env, fs,
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        Self::new_in(&env::temp_dir())
    }

    fn new_in(root: &Path) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = root.join(format!(
            "L10b-1 容量和身份 {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self::create(path)
    }

    fn create(path: PathBuf) -> Self {
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let result = fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            result.expect("clean up isolated storage fixture");
        }
    }
}

fn junction(link: &Path, target: &Path) {
    let output = Command::new("cmd.exe")
        .raw_arg(format!(
            r#"/d /c mklink /J "{}" "{}""#,
            link.display(),
            target.display()
        ))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn hard_links_and_long_unicode_paths_have_stable_ids() {
    let fixture = Fixture::new();
    let long = (0..5).fold(fixture.0.clone(), |parent, _| {
        parent.join("录制文件 sample ".repeat(6) + "尾")
    });
    let source = long.join("原文件.mp4");
    fs::create_dir_all(&long).unwrap();
    assert!(source.as_os_str().encode_wide().count() > 260);
    fs::write(&source, b"same bytes").unwrap();
    fs::hard_link(&source, long.join("硬链接.mp4")).unwrap();
    fs::write(long.join("副本.mp4"), b"same bytes").unwrap();

    let directory = DirectoryGuard::open(&long).unwrap();
    let original = FileGuard::open(&source).unwrap();
    let link = directory.open_file(Path::new("硬链接.mp4")).unwrap();
    let copy = directory.open_file(Path::new("副本.mp4")).unwrap();
    assert!(original.same_file(&link));
    assert_eq!(original.identity(), link.identity());
    assert!(!original.same_file(&copy));
    assert_eq!(
        original.identity().volume_serial_number,
        directory.volume().serial_number()
    );
    assert_eq!(original.attributes().reparse_tag, 0);
    assert_eq!(directory.volume().file_system(), "NTFS");
    assert!(directory.open_file(Path::new("原文件.mp4:stream")).is_err());
    assert!(
        directory
            .open_child_directory(Path::new(r"..\sibling"))
            .is_err()
    );
}

#[test]
fn rejects_junctions_at_leaf_and_ancestor() {
    let fixture = Fixture::new();
    let target = fixture.0.join("真实目录");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("clip.mp4"), b"clip").unwrap();
    let link = fixture.0.join("转接目录");
    junction(&link, &target);

    let fixture_guard = DirectoryGuard::open(&fixture.0).unwrap();
    for result in [
        fixture_guard.open_child_directory(Path::new("转接目录")),
        DirectoryGuard::open(&link),
    ] {
        assert!(matches!(
            result,
            Err(StorageError::ReparsePoint { tag: 0xA000_0003 })
        ));
    }
    assert!(matches!(
        FileGuard::open(&link.join("clip.mp4")),
        Err(StorageError::ReparsePoint { .. })
    ));
    fs::remove_dir(&link).unwrap();
    assert!(target.join("clip.mp4").is_file());
}

#[test]
fn direct_replacement_and_write_are_blocked_until_guard_drops() {
    let fixture = Fixture::new();
    let primary = fixture.0.join("primary.mp4");
    let old = fixture.0.join("old.mp4");
    let replacement = fixture.0.join("replacement.mp4");
    fs::write(&primary, b"original").unwrap();
    fs::write(&replacement, b"replacement").unwrap();

    let guard = FileGuard::open(&primary).unwrap();
    let original_id = guard.identity();
    assert!(fs::rename(&replacement, &primary).is_err());
    assert_eq!(
        fs::rename(&primary, &old).unwrap_err().raw_os_error(),
        Some(32)
    );
    assert_eq!(
        fs::OpenOptions::new()
            .write(true)
            .open(&primary)
            .unwrap_err()
            .raw_os_error(),
        Some(32)
    );
    assert!(guard.same_file(&FileGuard::open(&primary).unwrap()));
    let mut bytes = Vec::new();
    guard.file().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"original");

    drop(guard);
    fs::rename(&primary, &old).unwrap();
    fs::rename(&replacement, &primary).unwrap();
    let moved = FileGuard::open(&old).unwrap();
    let current = FileGuard::open(&primary).unwrap();
    assert_eq!(moved.identity(), original_id);
    assert!(!moved.same_file(&current));
}

#[test]
fn held_guard_allows_atomic_replace_in_ancestor_but_pins_its_chain() {
    let fixture = Fixture::new();
    let data_root = fixture.0.join("数据 根");
    let chain = data_root.join("liveclip-v2");
    let leaf = chain.join("authorization").join("publication-evidence");
    fs::create_dir_all(&leaf).unwrap();
    let session = data_root.join("session.json");
    fs::write(&session, b"{}").unwrap();

    // Long-lived, like the publication ledger held by an entered LiveClip instance.
    let guard = DirectoryGuard::open(&leaf).unwrap();

    // Same shape as the session.json save: sibling temporary file, flush, replace by rename.
    let temporary = data_root.join(".tmp session");
    let mut file = fs::File::create(&temporary).unwrap();
    file.write_all(br#"{"saved":true}"#).unwrap();
    file.sync_all().unwrap();
    drop(file);
    fs::rename(&temporary, &session).unwrap();
    assert_eq!(fs::read(&session).unwrap(), br#"{"saved":true}"#);

    // Every held component still refuses rename, so the verified path cannot be rebound.
    for held in [&chain, &leaf] {
        assert_eq!(
            fs::rename(held, held.with_file_name("moved"))
                .unwrap_err()
                .raw_os_error(),
            Some(32),
            "{}",
            held.display()
        );
    }
    // The guarded leaf itself keeps read-only sharing and refuses incoming names.
    let outside = data_root.join("outside.json");
    fs::write(&outside, b"outside").unwrap();
    assert_eq!(
        fs::rename(&outside, leaf.join("inside.json"))
            .unwrap_err()
            .raw_os_error(),
        Some(32)
    );
    assert_eq!(
        guard.identity(),
        DirectoryGuard::open(&leaf).unwrap().identity()
    );
    drop(guard);
    fs::rename(&outside, leaf.join("inside.json")).unwrap();
}

#[test]
fn rebinding_an_untrusted_path_cannot_change_a_held_file_or_sample() {
    let fixture = Fixture::new();
    let first = fixture.0.join("first");
    let second = fixture.0.join("second");
    let link = fixture.0.join("路径别名");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    fs::write(first.join("clip.mp4"), b"first").unwrap();
    fs::write(second.join("clip.mp4"), b"second").unwrap();
    junction(&link, &first);

    // Only the fixture resolves the untrusted alias. The guard opens the physical directory.
    let directory = DirectoryGuard::open(&fs::canonicalize(&link).unwrap()).unwrap();
    let first_file = directory.open_file(Path::new("clip.mp4")).unwrap();
    let before = first_file.identity();
    fs::remove_dir(&link).unwrap();
    junction(&link, &second);

    let replacement = FileGuard::open(&fs::canonicalize(link.join("clip.mp4")).unwrap()).unwrap();
    assert_eq!(first_file.identity(), before);
    let mut bytes = Vec::new();
    first_file.file().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"first");
    assert!(!first_file.same_file(&replacement));
    assert!(matches!(
        FileGuard::open(&link.join("clip.mp4")),
        Err(StorageError::ReparsePoint { .. })
    ));
    let space = directory.disk_space().unwrap();
    assert!(space.caller_available_bytes > 0);
    assert!(space.caller_available_bytes <= space.caller_total_bytes);
    fs::remove_dir(&link).unwrap();
}

fn sample(bytes: u64) -> DiskSpace {
    DiskSpace {
        caller_available_bytes: bytes,
        caller_total_bytes: u64::MAX,
    }
}

#[test]
fn same_volume_adds_demands_and_unknown_stays_unknown() {
    let fixture = Fixture::new();
    let a = Fixture::create(fixture.0.join("DB 父目录"));
    let b = Fixture::create(fixture.0.join("媒体 staging 父目录"));
    let database = DirectoryGuard::open(&a.0).unwrap();
    let media = DirectoryGuard::open(&b.0).unwrap();
    let requests = [(&database, 60), (&media, 50)];
    let mut calls = 0;
    let result = preflight_capacity_with(&requests, |directory| {
        calls += 1;
        Ok(sample(if directory.identity() == database.identity() {
            120
        } else {
            100
        }))
    });
    assert_eq!(calls, 2);
    assert_eq!(result.len(), 1);
    assert_eq!(&result[0].volume, database.volume());
    assert_eq!(result[0].required_bytes, 110);
    assert!(matches!(
        result[0].status,
        CapacityStatus::Insufficient {
            available_bytes: 100
        }
    ));

    let mut calls = 0;
    let unknown = preflight_capacity_with(&requests, |directory| {
        calls += 1;
        if directory.identity() == media.identity() {
            Err(StorageError::VolumePathUnavailable)
        } else {
            Ok(sample(120))
        }
    });
    assert_eq!(calls, 2);
    assert!(matches!(
        unknown[0].status,
        CapacityStatus::Unknown(StorageError::VolumePathUnavailable)
    ));
    let bad = preflight_capacity_with(&requests, |_| {
        Ok(DiskSpace {
            caller_available_bytes: 20,
            caller_total_bytes: 10,
        })
    });
    assert!(matches!(
        bad[0].status,
        CapacityStatus::Unknown(StorageError::InvalidCapacity)
    ));

    let high = preflight_capacity_with(&[(&database, u64::MAX), (&media, 1)], |_| {
        Ok(sample(u64::MAX))
    });
    assert_eq!(high[0].required_bytes, u128::from(u64::MAX) + 1);
    assert!(matches!(
        high[0].status,
        CapacityStatus::Insufficient { .. }
    ));
}

#[test]
fn real_two_volume_preflight_keeps_demands_separate() {
    let temp = Fixture::new();
    let target_tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(target_tmp).unwrap();
    let work = Fixture::new_in(target_tmp);
    fs::write(temp.0.join("clip.mp4"), b"same bytes").unwrap();
    fs::write(work.0.join("clip.mp4"), b"same bytes").unwrap();
    let c = DirectoryGuard::open(&temp.0).unwrap();
    let e = DirectoryGuard::open(&work.0).unwrap();
    assert_ne!(
        c.volume(),
        e.volume(),
        "TEMP ({}) and CARGO_TARGET_TMPDIR ({}) must be on separate volumes",
        temp.0.display(),
        work.0.display()
    );
    assert!(
        !c.open_file(Path::new("clip.mp4"))
            .unwrap()
            .same_file(&e.open_file(Path::new("clip.mp4")).unwrap())
    );
    let actual = preflight_capacity(&[(&c, 1), (&e, 1)]);
    assert_eq!(actual.len(), 2);
    for result in actual {
        assert!(
            matches!(result.status, CapacityStatus::Enough { available_bytes } if available_bytes > 0),
            "{result:?}"
        );
    }

    let separate = preflight_capacity_with(&[(&c, 60), (&e, 60)], |_| Ok(sample(100)));
    assert_eq!(separate.len(), 2);
    assert!(separate.iter().all(|result| result.required_bytes == 60
        && matches!(
            result.status,
            CapacityStatus::Enough {
                available_bytes: 100
            }
        )));
}
