use super::{
    LiveclipHost, LiveclipInstance, WallClock,
    media_registry::{NoExternalMedia, SOURCE_FILE, object_key},
    resources::{ArtifactPin, ResourceManifest},
    scheduler::ClaimedWork,
    speech::tests::seed,
    tests::{ports, temp},
};
use crate::liveclip_desktop::{PreviewMediaRead, PreviewMediaResolution};
use liveclip_service::*;
use media_process::{FileGuard, Managed};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

fn host(data: &Path, install: &Path, manifest: ResourceManifest) -> Arc<LiveclipInstance> {
    LiveclipHost::new(data.into(), install.into(), manifest, |_, _, _| {
        let mut ports = ports(Arc::new(WallClock));
        ports.media_references = Arc::new(NoExternalMedia);
        Ok(ports)
    })
    .enter()
    .unwrap()
}

fn command(id: &str, revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision: revision,
    }
}

fn claim(host: &LiveclipInstance, kind: TaskKind) -> ClaimedWork {
    host.scheduler()
        .dispatch_round(&[kind])
        .unwrap()
        .claims
        .pop()
        .unwrap()
        .unwrap()
}

fn import_request(id: &str, refs: &[&str]) -> TaskSubmission {
    TaskSubmission {
        request_id: id.into(),
        input_version: 1,
        kind: TaskKind::Import,
        max_attempts: 1,
        input: json!({"media_refs":refs}),
    }
}

#[test]
fn registered_rebind_replays_original_request_after_reopen_and_rejects_reuse() {
    let data = temp();
    let external = temp();
    let original = external.path().join("替换 素材.ts");
    let bytes = vec![0x47; 2 * 188];
    fs::write(&original, &bytes).unwrap();
    let first = host(data.path(), data.path(), ResourceManifest::default());
    seed(&first, "h-recorded", &bytes, 1000, None);
    let first_project = first
        .service()
        .create_project(&command("h-first", 0), "first", &["h-recorded".into()])
        .unwrap();
    let second_project = first
        .service()
        .create_project(&command("h-second", 0), "second", &["h-recorded".into()])
        .unwrap();
    let reference = first
        .register_media_reference(
            FileGuard::open(&original).unwrap(),
            MediaReferencePurpose::Rebind,
            "替换 素材.ts",
        )
        .unwrap();
    let binding = ProjectRebind {
        project_id: first_project.project_id.clone(),
        media_id: "h-recorded".into(),
        readonly_ref: reference.clone(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    let cmd = command("h-native-rebind", first_project.revision);
    let receipt = first.rebind_project_media(&cmd, &binding).unwrap();
    assert_eq!(receipt.revision, first_project.revision + 1);
    assert_eq!(fs::read(&original).unwrap(), bytes);
    drop(first);
    fs::write(&original, b"original moved on after selection").unwrap();

    let reopened = host(data.path(), data.path(), ResourceManifest::default());
    assert_eq!(
        reopened.rebind_project_media(&cmd, &binding).unwrap(),
        receipt
    );
    let PreviewMediaResolution::Ready(preview) = reopened
        .preview_reader(Some(&first_project.project_id))
        .resolve("h-recorded")
        .unwrap()
    else {
        panic!("expected registered project preview")
    };
    assert_eq!(preview.fingerprint.sha256, binding.sha256);
    let managed = reopened
        .store
        .storage_directory()
        .join("media")
        .join(&reference)
        .join(SOURCE_FILE);
    let registered = FileGuard::open(&managed).unwrap();
    assert!(preview.guard.same_file(&registered));
    let other_binding = ProjectRebind {
        project_id: second_project.project_id,
        ..binding.clone()
    };
    assert!(
        reopened
            .rebind_project_media(
                &command("h-reuse-ref", second_project.revision),
                &other_binding
            )
            .is_err()
    );
    assert!(reopened.rebind_project_media(&cmd, &other_binding).is_err());
    assert!(
        reopened
            .submit_local_import(&import_request("h-purpose-mismatch", &[&reference]))
            .is_err()
    );

    drop(preview);
    drop(registered);
    let replaced = managed.with_file_name("held source.bak");
    fs::rename(&managed, &replaced).unwrap();
    fs::write(&managed, &bytes).unwrap();
    assert!(
        reopened
            .preview_reader(Some(&first_project.project_id))
            .resolve("h-recorded")
            .is_err()
    );
    assert_eq!(
        reopened.rebind_project_media(&cmd, &binding).unwrap(),
        receipt
    );
}

#[test]
fn recording_associations_pin_route_and_publish_only_observed_public_quality() {
    let data = temp();
    let host = host(data.path(), data.path(), ResourceManifest::default());
    let service = host.service();
    let settings = |lane: &str| RoomSettings {
        provider: "fixture".into(),
        room_key: "h-association".into(),
        display_name: "fixture".into(),
        source_ref: "private_native_key".into(),
        media_settings: json!({"quality":"2160p"}),
        route_settings: json!([{"lane":lane,"rule_version_id":null,
            "parameters":{"url":"https://example.invalid/?signature=private","key":"private_native_key"}}]),
    };
    let room = service
        .mutate_room(
            &command("h-room", 0),
            &MonitorChange::Create(settings("frozen-lane")),
        )
        .unwrap();
    let ticket = service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id.clone(),
            identity: BroadcastIdentity::ConfirmedSession("h-broadcast".into()),
            recording_task: TaskSubmission {
                request_id: "h-record".into(),
                kind: TaskKind::Recording,
                max_attempts: 2,
                input_version: 1,
                input: json!({"authorization_key":"private_native_key"}),
            },
        })
        .unwrap();
    let waiting = host.snapshot_with_recording_associations().unwrap();
    let queued = &waiting.recordings[0];
    assert_eq!(queued.task_id, ticket.task_id);
    assert_eq!(queued.actual_quality, None);
    assert!(queued.route_dispatch_available);
    service
        .mutate_room(
            &command("h-new-route", room.revision),
            &MonitorChange::Update {
                room_id: room.room_id,
                settings: settings("edited-later"),
            },
        )
        .unwrap();
    let owner = service
        .claim_kinds(
            "h-quality-fixture",
            Duration::from_secs(60),
            &[TaskKind::Recording],
        )
        .unwrap()
        .unwrap()
        .lease
        .identity;
    service.record_actual_quality(&owner, Some("720p")).unwrap();
    assert!(
        service
            .record_actual_quality(&owner, Some("https://example.invalid/?signature=private"))
            .is_err()
    );
    let first = host
        .capture_status_with_association(&queued.recording_id)
        .unwrap();
    assert_eq!(first.association.route[0].lane, "frozen-lane");
    assert_eq!(first.association.actual_quality.as_deref(), Some("720p"));
    assert_eq!(
        first.association.task_revision,
        service.task(&ticket.task_id).unwrap().revision
    );
    let public = serde_json::to_string(&first.association).unwrap();
    assert!(!public.contains("private"));
    assert!(!public.contains("http"));
    service.finish(&owner, &TaskFinish::Succeeded).unwrap();
    drop(host);
    let reopened = self::host(data.path(), data.path(), ResourceManifest::default());
    let current = reopened
        .capture_status_with_association(&queued.recording_id)
        .unwrap();
    assert_eq!(current.association.task_id, ticket.task_id);
    assert_eq!(
        current.association.actual_quality,
        first.association.actual_quality
    );
    assert_eq!(
        current.association.task_revision,
        reopened.service().task(&ticket.task_id).unwrap().revision
    );
}

// ---- 媒体工具定位（L11c-2b3）：只从环境变量取，不回落到任何默认目录 ----
// recording_tests 与 speech::tests 也经 `media_tools_dir` 取工具，src-tauri 只此一份红线清单。

/// 红线根：工具路径等于或位于其下一律拒绝。红线根字符串只出现在这份清单里。
const FORBIDDEN_ROOTS: [&str; 4] = [
    r"E:\LiveClipStudio",
    r"E:\直播素材",
    r"E:\直播回放下载",
    r"C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱",
];

/// `packaging/rust/release-pins.json` 的 ffmpeg/ffprobe pin（长度、SHA-256）。
const FFMPEG_PIN: (u64, &str) = (
    105_423_872,
    "3256173F3F8BFFD7DF12227C68ADF68025EDB1832273A9530688A7BB1ED8EDEC",
);
const FFPROBE_PIN: (u64, &str) = (
    105_221_120,
    "F0D36ECBBDD3BCFAC3EFA078C96C7271C2E68B3810595552AC3B7F17E9A65C52",
);

/// 纯字符串规范化（不访问文件系统）：去掉 `\\?\`、`\\.\`、`\??\` 前缀，`/` 改 `\`，解析 `.`
/// 与 `..`，去掉分量尾部的点与空格，合并重复分隔符，转大写。只接受 `X:\…`；含 `~` 的分量
/// 可能是 8.3 短名，无法按字符串判断，拒绝。
fn lexical_key(text: &str) -> Result<String, &'static str> {
    let mut text = text.trim().replace('/', "\\");
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_owned();
            break;
        }
    }
    let drive = match text.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => letter.to_ascii_uppercase(),
        _ => return Err("必须是带盘符的绝对路径（X:\\…）"),
    };
    let mut parts = Vec::new();
    for part in text[3..].split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ if part.contains('~') => return Err("含 `~`（可能是 8.3 短名），无法按字符串判断"),
            _ => {
                let part = part.trim_end_matches(['.', ' ']);
                if !part.is_empty() {
                    parts.push(part);
                }
            }
        }
    }
    Ok(format!("{}:\\{}", char::from(drive), parts.join("\\")).to_uppercase())
}

/// 路径落在红线根下（或无法按字符串判断）就 panic。先于对该路径的任何文件系统访问调用。
fn refuse_forbidden(path: &Path) {
    let text = path.to_string_lossy();
    let key = lexical_key(&text).unwrap_or_else(|why| panic!("媒体工具路径 {text} 不可用：{why}"));
    let protected = r"\APPDATA\LOCAL\AIXKOM电商工具箱";
    if key.ends_with(protected) || key.contains(&format!("{protected}\\")) {
        panic!("拒绝读取本地工具箱数据目录");
    }
    for root in FORBIDDEN_ROOTS {
        let root_key = lexical_key(root).expect("红线根是带盘符的绝对路径");
        if key == root_key || key.starts_with(&format!("{root_key}\\")) {
            panic!("媒体工具路径 {text} 落在红线目录 {root} 下，拒绝（L11c-2b3）");
        }
    }
}

/// 获批媒体工具目录：只取 `AIXKOM_L3_PHASE2_MEDIA_TOOLS`，未设置时 panic，不回落；红线拒绝先于
/// 任何文件系统访问，规范化（解析链接）后再拒绝一次。指纹：`tools_manifest` 对复制件按 pin
/// 核对；`recording_tests`、`speech::tests` 的 `fixture_tools` 原来不做哈希，这里也不补（计时
/// 用例里多出约 2 s 的 debug 哈希），由 check-guarded 预检核对。
pub(super) fn media_tools_dir() -> PathBuf {
    const KEY: &str = "AIXKOM_L3_PHASE2_MEDIA_TOOLS";
    let path = PathBuf::from(std::env::var_os(KEY).unwrap_or_else(|| {
        panic!(
            "未设置 {KEY}：请通过 tools/dev/check-guarded.ps1 -MediaToolsDirectory <获批工具目录> 运行，\
             或手工把 {KEY} 设为获批工具目录（含 ffmpeg.exe、ffprobe.exe）的绝对路径\
             （L11c-2b3：不再回落到任何默认目录）"
        )
    }));
    refuse_forbidden(&path);
    let canonical = path
        .canonicalize()
        .unwrap_or_else(|error| panic!("{KEY}={} 无法解析：{error}", path.display()));
    refuse_forbidden(&canonical);
    path
}

pub(super) fn tools_manifest(install: &Path) -> ResourceManifest {
    let fixture = media_tools_dir();
    let bin = install.join("runtime/liveclip/bin");
    fs::create_dir_all(&bin).unwrap();
    let copy = |name: &str, (pin_bytes, pin_sha256): (u64, &str)| {
        let path = bin.join(name);
        fs::copy(fixture.join(name), &path).unwrap();
        let mut source = fs::File::open(path).unwrap();
        let mut digest = Sha256::new();
        let bytes = io::copy(&mut source, &mut digest).unwrap();
        let sha256 = digest.finalize();
        assert_eq!(
            (bytes, format!("{sha256:X}")),
            (pin_bytes, pin_sha256.to_owned()),
            "{name} 与 release-pins 的长度或 SHA-256 不符"
        );
        Some(ArtifactPin {
            sha256: sha256.into(),
            bytes,
        })
    };
    ResourceManifest {
        ffmpeg: copy("ffmpeg.exe", FFMPEG_PIN),
        ffprobe: copy("ffprobe.exe", FFPROBE_PIN),
        ..Default::default()
    }
}

#[test]
fn local_import_freezes_native_snapshot_and_publishes_verified_media_after_restart() {
    let data = temp();
    let install = temp();
    let external = temp();
    let manifest = tools_manifest(install.path());
    let original = external.path().join("导入 原片.ts");
    let ffmpeg = install.path().join("runtime/liveclip/bin/ffmpeg.exe");
    let mut ff = Command::new(ffmpeg);
    ff.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=96x64:r=25",
        "-t",
        "0.8",
        "-c:v",
        "mpeg2video",
        "-f",
        "mpegts",
    ])
    .arg(&original);
    let generated = Managed::spawn(&mut ff)
        .unwrap()
        .finish(Duration::from_secs(15))
        .unwrap();
    assert!(generated.status.success(), "{generated:?}");
    let original_bytes = fs::read(&original).unwrap();

    let first = host(
        data.path(),
        install.path(),
        ResourceManifest {
            ffmpeg: manifest.ffmpeg.clone(),
            ffprobe: manifest.ffprobe.clone(),
            ..Default::default()
        },
    );
    let reference = first
        .register_media_reference(
            FileGuard::open(&original).unwrap(),
            MediaReferencePurpose::LocalImport,
            "导入 原片.ts",
        )
        .unwrap();
    let request = import_request("h-local-import", &[&reference]);
    let forged = import_request("h-forged", &[&reference, "not-a-native-reference"]);
    assert!(first.submit_local_import(&forged).is_err());
    let ticket = first.submit_local_import(&request).unwrap();
    assert!(ticket.created);
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    drop(first);
    fs::write(&original, b"new user data").unwrap();

    let reopened = host(data.path(), install.path(), manifest);
    let work = claim(&reopened, TaskKind::Import);
    assert_eq!(work.task.lease.identity.task_id, ticket.task_id);
    let progress = reopened.run_local_import(work).unwrap();
    let [media_id] = progress.media_ids.as_slice() else {
        panic!("expected one published medium")
    };
    assert_eq!(
        reopened.service().task(&ticket.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        reopened.local_import_progress(&ticket.task_id).unwrap(),
        progress
    );
    assert_eq!(
        reopened
            .service()
            .media_metadata(media_id)
            .unwrap()
            .display_name,
        "导入 原片.ts"
    );
    assert!(matches!(
        reopened.preview_reader(None).resolve(media_id),
        Ok(PreviewMediaResolution::Ready(_))
    ));
    let private = reopened
        .store
        .storage_directory()
        .join("media")
        .join(&reference);
    assert_eq!(fs::read(private.join("sealed.ts")).unwrap(), original_bytes);
    assert!(
        FileGuard::open(&private.join("sealed.ts"))
            .unwrap()
            .same_file(&FileGuard::open(&private.join(SOURCE_FILE)).unwrap())
    );
    assert_eq!(fs::read(&original).unwrap(), b"new user data");
    assert_eq!(
        reopened.submit_local_import(&request).unwrap().task_id,
        ticket.task_id
    );
    assert!(
        reopened
            .submit_local_import(&import_request("h-local-reuse", &[&reference]))
            .is_err()
    );
}

#[test]
fn local_import_recovers_prepared_link_but_rejects_identical_foreign_file() {
    let data = temp();
    let original_root = temp();
    let original = original_root.path().join("模拟 封片.ts");
    let bytes = vec![0x47; 2 * 188];
    fs::write(&original, &bytes).unwrap();
    for (id, same_file) in [("h-prepared-ours", true), ("h-prepared-foreign", false)] {
        let first = host(data.path(), data.path(), ResourceManifest::default());
        let reference = first
            .register_media_reference(
                FileGuard::open(&original).unwrap(),
                MediaReferencePurpose::LocalImport,
                "模拟 封片.ts",
            )
            .unwrap();
        let ticket = first
            .submit_local_import(&import_request(id, &[&reference]))
            .unwrap();
        let work = claim(&first, TaskKind::Import);
        let owner = &work.task.lease.identity;
        let item = first
            .service()
            .next_local_media_import(owner)
            .unwrap()
            .unwrap();
        let evidence = LocalMediaEvidence {
            format: LocalMediaFormat::Ts,
            duration_ms: 900,
            streams: json!([{"index":0,"codec_type":"video"}]),
            origin: None,
        };
        first
            .service()
            .prepare_local_media_import(owner, &item.media_id, &evidence)
            .unwrap();
        let path = first
            .store
            .storage_directory()
            .join("media")
            .join(&reference);
        let expected_id = FileGuard::open(&path.join(SOURCE_FILE)).unwrap().identity();
        let destination = path.join("sealed.ts");
        if same_file {
            fs::hard_link(path.join(SOURCE_FILE), &destination).unwrap();
        } else {
            fs::write(&destination, &bytes).unwrap();
        }
        let before = object_key(&FileGuard::open(&destination).unwrap());
        first.service().finish(owner, &TaskFinish::Yielded).unwrap();
        drop(work);
        drop(first);

        let reopened = host(data.path(), data.path(), ResourceManifest::default());
        assert!(matches!(
            reopened.preview_reader(None).resolve(&item.media_id),
            Ok(PreviewMediaResolution::PendingSeal)
        ));
        let recovered = reopened.run_local_import(claim(&reopened, TaskKind::Import));
        if same_file {
            assert_eq!(recovered.unwrap().media_ids, [item.media_id]);
            assert_eq!(
                FileGuard::open(&destination).unwrap().identity(),
                expected_id
            );
        } else {
            assert_eq!(recovered.unwrap_err().code, ErrorCode::PublicationConflict);
            assert!(
                reopened
                    .local_import_progress(&ticket.task_id)
                    .unwrap()
                    .media_ids
                    .is_empty()
            );
        }
        assert_eq!(object_key(&FileGuard::open(&destination).unwrap()), before);
    }
}
