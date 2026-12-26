//! Local integration trial using only a synthetic MP4 and a disposable workspace.
use super::*;
use crate::{liveclip_entry::Runtime, liveclip_host::resources::ResourceManifest};
use liveclip_service::{
    MediaReferencePurpose, RevisionRequest, RulePackChange, TaskKind, TaskService, TaskSubmission,
};
use media_process::FileGuard;
use std::{thread, time::Instant};

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !ready() {
        assert!(Instant::now() < deadline, "four-step trial timed out");
        thread::sleep(Duration::from_millis(150));
    }
}

#[test]
#[ignore = "requires AIXKOM_DY_INSTALL and a synthetic 96-second AIXKOM_CUT_SAMPLE MP4"]
fn four_step_trial() {
    let install = PathBuf::from(std::env::var_os("AIXKOM_DY_INSTALL").unwrap());
    let sample = PathBuf::from(std::env::var_os("AIXKOM_CUT_SAMPLE").unwrap());
    assert!(install.is_absolute() && sample.is_absolute());
    let staging = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    // Never pass a production install root to the host. An install under 成品
    // opts into real recording storage and the shared import cache.
    let bin = Path::new("runtime/liveclip/bin");
    fs::create_dir_all(staging.path().join(bin)).unwrap();
    for name in ["ffmpeg.exe", "ffprobe.exe"] {
        fs::copy(
            install.join(bin).join(name),
            staging.path().join(bin).join(name),
        )
        .unwrap();
    }
    let runtime = Runtime::with_manifest(
        data.path(),
        staging.path().to_owned(),
        ResourceManifest::release(),
    );
    let host = runtime.enter(true).unwrap();
    let service = host.service();
    let tools = host.resources().media_tools().unwrap();
    let output = data.path().join("剪辑半成品");
    assert_eq!(runtime.quick.output, output);

    let reference = host
        .register_media_reference(
            FileGuard::open(&sample).unwrap(),
            MediaReferencePurpose::LocalImport,
            "冬装直播试录.mp4",
        )
        .unwrap();
    let ticket = host
        .submit_local_import(&TaskSubmission {
            request_id: "trial-import".into(),
            input_version: 1,
            kind: TaskKind::Import,
            max_attempts: 1,
            input: json!({"media_refs":[reference]}),
        })
        .unwrap();
    wait_until(|| {
        let task = service.task(&ticket.task_id).unwrap();
        assert!(
            !matches!(task.state, TaskState::Failed | TaskState::Cancelled),
            "import failed: {:?}",
            task.error
        );
        task.state == TaskState::Succeeded
    });
    let progress = host.local_import_progress(&ticket.task_id).unwrap();
    assert_eq!(progress.media_ids.len(), 1);
    let media_id = &progress.media_ids[0];
    let revision = |id: &str| RevisionRequest {
        request_id: id.into(),
        expected_revision: 0,
    };
    let track = service.import_srt(
        &revision("trial-track"), media_id,
        "1\n00:00:00,200 --> 00:00:26,200\n这款夹克很保暖。\n\n2\n00:00:30,000 --> 00:01:33,000\n这条长裤很显瘦。\n",
    ).unwrap();

    let run = |request: Value| {
        runtime
            .quick
            .command(host.clone(), serde_json::from_value(request).unwrap())
            .unwrap();
        wait_until(|| !runtime.quick.active());
        let view = runtime.quick.command(host.clone(), Request::List).unwrap();
        assert!(
            view["issue"].is_null() && view["batch"]["complete"] == true,
            "{view}"
        );
        let batch = runtime.quick.batch.lock().unwrap().clone().unwrap();
        assert_eq!(batch.items.len(), 1);
        let item = &batch.items[0];
        assert!(item.error.is_none(), "{view}");
        assert_eq!(
            item.prepared.transcript_id.as_ref(),
            Some(&track.transcript_id)
        );
        assert!(item.prepared.speech_id.is_none());
        batch
    };
    let transcribed = run(json!({"action":"subtitles","sources":[{"media_id":media_id}]}));
    assert!(transcribed.items[0].step == Step::Done);
    let subtitles = runtime
        .quick
        .destination(Some(&transcribed))
        .join("01 冬装直播试录.srt");
    assert!(
        fs::read_to_string(subtitles)
            .unwrap()
            .contains("这款夹克很保暖")
    );
    assert!(!output.exists() || fs::read_dir(&output).unwrap().next().is_none());

    let pack: liveclip_rules::RulePack = serde_json::from_value(json!({
        "products":[{"id":"jacket","name":"夹克"},{"id":"pants","name":"长裤"}],
        "merge_gap_ms":0,"min_duration_ms":1000
    }))
    .unwrap();
    let rules = service
        .write_rule_version(
            &revision("trial-pack"),
            &RulePackChange::Create {
                display_name: "冬装试筛".into(),
                rules: serde_json::to_value(pack.canonical().unwrap()).unwrap(),
            },
        )
        .unwrap();
    let filtered = run(json!({
        "action":"filter","batch_id":transcribed.id,"rule_version_id":rules.rule_version_id
    }));
    let item = &filtered.items[0];
    assert!(item.step == Step::Filtered);
    assert_eq!(item.folder_name, "冬装直播试录");
    assert_eq!(item.products, ["夹克", "长裤"]);
    assert_eq!(item.saved, 0);
    assert!(fs::read_dir(&output).unwrap().next().is_none());

    let exported = run(json!({
        "action":"export","batch_id":filtered.id,
        "renames":[{"index":0,"from":"夹克","to":"短款夹克"}]
    }));
    assert!(exported.items[0].step == Step::Done);
    assert_eq!(exported.items[0].saved, 2);
    assert_eq!(service.transcripts(media_id).unwrap().len(), 1);
    assert_eq!(fs::read_dir(&output).unwrap().count(), 1);
    let video = output.join("冬装直播试录");
    assert_eq!(fs::read_dir(&video).unwrap().count(), 2);
    for product in ["短款夹克", "长裤"] {
        let mut entries = fs::read_dir(video.join(product)).unwrap();
        let path = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        assert_eq!(path.extension().unwrap(), "mp4");
        let media = tools.validate(&path).unwrap();
        assert!(
            media.has_video
                && media.duration_ms.abs_diff(if product == "短款夹克" {
                    26_000
                } else {
                    63_000
                }) <= 250
        );
        println!(
            "冬装直播试录/{product} · {} ms · audio={}",
            media.duration_ms, media.has_audio
        );
    }
    runtime.begin_shutdown().unwrap();
    wait_until(|| runtime.shutdown_ready());
}
