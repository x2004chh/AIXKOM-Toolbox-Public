use super::{
    process::{FixtureWorker, parse_result, read_bounded, window_bytes},
    *,
};
use crate::liveclip_host::{
    LiveclipHost, LiveclipInstance, WallClock,
    resources::{ArtifactPin, ResourceManifest},
    tests::{ports, temp},
};
use liveclip_service::*;
use media_process::{FileGuard, Managed, Tools};
use std::{fs, path::Path, process::Command, sync::Barrier, thread, time::Duration};

fn pin(bytes: &[u8]) -> ArtifactPin {
    ArtifactPin {
        sha256: Sha256::digest(bytes).into(),
        bytes: bytes.len() as u64,
    }
}

fn install_layout(root: &Path) -> ResourceManifest {
    let bin = root.join("runtime/liveclip/bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, data) in [
        ("ffmpeg.exe", b"mpeg".as_slice()),
        ("ffprobe.exe", b"probe"),
    ] {
        fs::write(bin.join(name), data).unwrap();
    }
    fs::create_dir_all(root.join("runtime/liveclip/models/whisper")).unwrap();
    ResourceManifest {
        ffmpeg: Some(pin(b"mpeg")),
        ffprobe: Some(pin(b"probe")),
        ..Default::default()
    }
}

fn host(data: &Path, install: &Path, manifest: ResourceManifest) -> Arc<LiveclipInstance> {
    LiveclipHost::new(data.into(), install.into(), manifest, |_, _, _| {
        Ok(ports(Arc::new(WallClock)))
    })
    .enter()
    .unwrap()
}

#[test]
fn speech_resources_are_deferred_single_flight_and_retry_only_the_failed_pin() {
    let data = temp();
    let install = temp();
    let mut manifest = install_layout(install.path());
    manifest.speech_model = Some(pin(b"model"));
    manifest.speech_worker = Some(pin(b"worker"));
    let worker = install
        .path()
        .join("runtime/liveclip/bin/liveclip-asr-worker.exe");
    let model = install
        .path()
        .join("runtime/liveclip/models/whisper/ggml-model.bin");
    fs::write(&worker, b"worker").unwrap();
    let instance = host(data.path(), install.path(), manifest);
    let speech = instance.speech();
    assert_eq!(speech.capability(), SpeechCapability::Deferred);
    assert_eq!(instance.resources().speech_checks(), (0, 0));
    fs::write(&worker, b"worker").unwrap(); // Entry did not pin the worker on disk.
    assert!(instance.recording().is_ok() && instance.export().unwrap().write_ready().is_ok());
    let start = Barrier::new(7);
    thread::scope(|threads| {
        for _ in 0..6 {
            threads.spawn(|| {
                start.wait();
                let issue = instance.resources().prepare_speech(false).unwrap_err();
                assert_eq!(
                    issue,
                    ResourceIssue {
                        artifact: ArtifactKind::SpeechModel,
                        reason: ResourceFailure::Missing
                    }
                );
            });
        }
        start.wait();
    });
    assert_eq!(instance.resources().speech_checks(), (1, 1));
    assert!(fs::write(&worker, b"changed").is_err());
    fs::write(&model, b"bogus").unwrap();
    assert_eq!(
        instance
            .resources()
            .prepare_speech(false)
            .unwrap_err()
            .reason,
        ResourceFailure::Missing
    );
    assert_eq!(
        speech.retry_resources().unwrap_err().message,
        "liveclip_resource_hash_mismatch"
    );
    assert_eq!(
        speech.capability(),
        SpeechCapability::Unavailable(ResourceIssue {
            artifact: ArtifactKind::SpeechModel,
            reason: ResourceFailure::HashMismatch,
        })
    );
    assert!(instance.recording().is_ok() && instance.export().unwrap().write_ready().is_ok());
    fs::write(&model, b"model").unwrap();
    speech.retry_resources().unwrap();
    assert_eq!(instance.resources().speech_checks(), (1, 3));
    assert_eq!(speech.capability(), SpeechCapability::ArtifactsVerified);
    assert!(fs::write(&model, b"changed").is_err());

    let other = temp();
    let no_pin = host(
        other.path(),
        install.path(),
        ResourceManifest {
            ffmpeg: Some(pin(b"mpeg")),
            ffprobe: Some(pin(b"probe")),
            speech_worker: Some(pin(b"worker")),
            speech_model: None,
        },
    );
    assert_eq!(
        no_pin.speech().retry_resources().unwrap_err().message,
        "liveclip_resource_pin_unavailable"
    );
    assert_eq!(
        no_pin.speech().capability(),
        SpeechCapability::Unavailable(ResourceIssue {
            artifact: ArtifactKind::SpeechModel,
            reason: ResourceFailure::PinUnavailable,
        })
    );
}

#[test]
fn cache_key_changes_with_each_pin_audio_identity_and_frozen_parameters() {
    let media = VerifiedMedia {
        media_id: "medium".into(),
        sha256: "a".repeat(64),
        file_bytes: 24,
        duration_ms: 600_001,
        streams: json!([]),
        first_pts: Some(-900),
        timebase: Some(TimeBase {
            numerator: 1,
            denominator: 90000,
        }),
        source_start_ms: None,
        source_time_basis: None,
    };
    let original = AsrInput {
        media,
        cache_key: String::new(),
        engine_build: "b".repeat(64),
        model_sha256: "c".repeat(64),
        language: Some("zh".into()),
        decode_parameters: json!({"offset":0,"threads":2}),
        window_strategy_version: 1,
        decode_spec_version: 1,
        transcript_schema_version: 1,
    };
    let plan = windows(original.media.duration_ms).unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].core.end_ms, 600_000);
    assert_eq!(plan[1].decode.start_ms, 598_000);
    let expected = cache_key(&original, &plan).unwrap();
    let changes: [fn(&mut AsrInput); 5] = [
        |input| input.engine_build = "d".repeat(64),
        |input| input.model_sha256 = "e".repeat(64),
        |input| input.media.sha256 = "f".repeat(64),
        |input| input.media.first_pts = Some(0),
        |input| input.decode_parameters["threads"] = json!(4),
    ];
    for change in changes {
        let mut updated = original.clone();
        change(&mut updated);
        assert_ne!(cache_key(&updated, &plan).unwrap(), expected);
    }
    assert_eq!(cache_key(&original, &plan).unwrap(), expected);
    assert_eq!(
        windows(0).unwrap_err().message,
        "liveclip_speech_window_count_invalid"
    );
}

#[test]
fn speech_deadline_scales_with_window_audio_and_worker_threads() {
    let samples = MAX_WINDOW_MS * RATE / 1000;
    let seconds = |samples, threads| process::worker_time(samples, threads).as_secs();
    assert_eq!(seconds(30 * RATE, 4), 180);
    assert_eq!(seconds(samples, 4), 1328);
    assert_eq!(seconds(samples, 2), 2536);
    assert_eq!(seconds(samples, 1), 4952);
    assert_eq!(seconds(u64::MAX, 1), 4952);
}

#[test]
fn pcm_window_and_json_byte_entry_and_time_limits() {
    let mut window = windows(604_000).unwrap().remove(0);
    assert_eq!(window_bytes(&window).unwrap(), 19_264_000);
    window.decode.end_ms = 604_001;
    assert_eq!(
        window_bytes(&window).unwrap_err().message,
        "liveclip_speech_window_limit"
    );
    let window = windows(2000).unwrap().remove(0);
    let temp = temp();
    let pcm = temp.path().join("oversize.pcm");
    let limit = window_bytes(&window).unwrap();
    fs::File::create_new(&pcm)
        .unwrap()
        .set_len(limit + 2)
        .unwrap();
    let held = FileGuard::open(&pcm).unwrap();
    assert_eq!(
        read_bounded(&held, limit, "liveclip_speech_pcm_limit")
            .unwrap_err()
            .message,
        "liveclip_speech_pcm_limit"
    );
    assert_eq!(
        parse_result(&vec![0; 8 * 1024 * 1024 + 1], &window, 16_000, 1, "hash")
            .unwrap_err()
            .message,
        "liveclip_speech_json_limit"
    );
    let segment = json!({"start_tick":2,"end_tick":900,"text":"synthetic"});
    let make = |segments: Vec<serde_json::Value>| {
        serde_json::to_vec(&json!({
            "abi_version": 1, "language": "zh", "sample_rate_hz": 16000,
            "samples": 16000, "threads": 1, "segments": segments,
        }))
        .unwrap()
    };
    assert_eq!(
        parse_result(
            &make(vec![segment.clone(); 65_537]),
            &window,
            16_000,
            1,
            "hash"
        )
        .unwrap_err()
        .message,
        "liveclip_speech_segment_limit"
    );
    let result = parse_result(&make(vec![segment]), &window, 16_000, 1, "hash").unwrap();
    let WindowOutput::Segments { segments, .. } = result else {
        panic!("segments expected")
    };
    assert_eq!(
        segments[0].time,
        TimeSpan {
            start_ms: 20,
            end_ms: 1000
        }
    );
}

#[test]
fn worker_child_fixture() {
    let Ok(mode) = std::env::var("AIXKOM_SPEECH_FIXTURE_MODE") else {
        return;
    };
    let output = PathBuf::from(std::env::var_os("AIXKOM_SPEECH_FIXTURE_OUTPUT").unwrap());
    let ready = PathBuf::from(std::env::var_os("AIXKOM_SPEECH_FIXTURE_READY").unwrap());
    fs::write(ready, b"owned child started").unwrap();
    match mode.as_str() {
        "stall" => thread::sleep(Duration::from_secs(30)),
        "malformed" => fs::write(output, b"{malformed").unwrap(),
        "oversize" => fs::File::create_new(output)
            .unwrap()
            .set_len(8 * 1024 * 1024 + 1)
            .unwrap(),
        "valid" => {
            let input = PathBuf::from(std::env::var_os("AIXKOM_SPEECH_FIXTURE_PCM").unwrap());
            let samples = fs::metadata(input).unwrap().len() / 2;
            let threads: u8 = std::env::var("AIXKOM_SPEECH_FIXTURE_THREADS")
                .unwrap()
                .parse()
                .unwrap();
            fs::write(output, serde_json::to_vec(&json!({
                "abi_version":1,"language":"zh","sample_rate_hz":16000,"samples":samples,
                "threads":threads,"segments":[{"start_tick":2,"end_tick":12,"text":"synthetic"}],
            })).unwrap()).unwrap();
        }
        _ => panic!("unexpected test worker mode"),
    }
}

#[test]
fn controlled_speech_worker_limits_and_reclaims_the_host_slot() {
    let data = temp();
    let install = temp();
    let mut manifest = install_layout(install.path());
    let worker = install
        .path()
        .join("runtime/liveclip/bin/liveclip-asr-worker.exe");
    fs::copy(std::env::current_exe().unwrap(), &worker).unwrap();
    manifest.speech_worker = Some(pin(&fs::read(worker).unwrap()));
    let model = install
        .path()
        .join("runtime/liveclip/models/whisper/ggml-model.bin");
    fs::write(model, b"synthetic model bytes").unwrap();
    manifest.speech_model = Some(pin(b"synthetic model bytes"));
    let instance = host(data.path(), install.path(), manifest);
    let speech = instance.speech();
    let tools = fixture_tools();
    let audio = data.path().join("合成 音轨.ts");
    let output = Managed::spawn(
        Command::new(&tools.ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=16000",
                "-t",
                "1.2",
                "-c:a",
                "mp2",
                "-f",
                "mpegts",
            ])
            .arg(&audio),
    )
    .unwrap()
    .finish(Duration::from_secs(15))
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    let probe = Managed::spawn(
        Command::new(&tools.ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_packets",
                "-show_streams",
                "-show_entries",
                "packet=pts:stream=index,start_pts,time_base",
                "-of",
                "json",
            ])
            .arg(&audio),
    )
    .unwrap()
    .finish(Duration::from_secs(15))
    .unwrap();
    assert!(probe.status.success(), "{probe:?}");
    let metadata: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
    let stream = &metadata["streams"][0];
    let (numerator, denominator) = stream["time_base"]
        .as_str()
        .unwrap()
        .split_once('/')
        .unwrap();
    let origin = ContainerOrigin {
        stream_index: stream["index"].as_u64().unwrap() as u32,
        pts: stream["start_pts"].as_i64().unwrap(),
        numerator: numerator.parse().unwrap(),
        denominator: denominator.parse().unwrap(),
    };
    let last_pts = metadata["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|packet| packet["pts"].as_i64().unwrap())
        .max()
        .unwrap();
    let bytes = fs::read(audio).unwrap();
    seed(
        &instance,
        "speech-media",
        &bytes,
        1100,
        Some((origin, last_pts)),
    );
    assert_eq!(
        instance
            .service()
            .capture_asr_projection_prefix_ms("speech-media")
            .unwrap(),
        Some(1100)
    );
    for (number, generation, mode, timeout, reason) in [
        (0, 0, "valid", Duration::from_secs(8), None),
        (
            1,
            1,
            "malformed",
            Duration::from_secs(8),
            Some("liveclip_speech_json_invalid"),
        ),
        (
            2,
            2,
            "oversize",
            Duration::from_secs(8),
            Some("liveclip_speech_json_limit"),
        ),
        (
            3,
            3,
            "stall",
            Duration::from_secs(2),
            Some("liveclip_speech_command_timeout"),
        ),
        (4, 4, "valid", Duration::from_secs(8), None),
        (5, 4, "cache-hit", Duration::from_secs(8), None),
    ] {
        let service = instance.service();
        let ticket = speech
            .submit(&TaskSubmission {
                kind: TaskKind::Transcribe,
                request_id: format!("speech-fixture-{number}"),
                input_version: 1,
                input: json!({"media_id":"speech-media","force_generation":generation}),
                max_attempts: 1,
            })
            .unwrap();
        let work = instance
            .scheduler()
            .dispatch_round(&[TaskKind::Transcribe])
            .unwrap()
            .claims
            .pop()
            .unwrap()
            .unwrap();
        assert_eq!(work.task.lease.identity.task_id, ticket.task_id);
        let ready = data.path().join(format!("worker-ready-{number}"));
        let outcome = speech.run_with(work, |adapter| {
            adapter.fixture(FixtureWorker {
                tools: tools.clone(),
                mode,
                time: timeout,
                ready: ready.clone(),
            })
        });
        assert_eq!(ready.is_file(), mode != "cache-hit", "{outcome:?}");
        if let Some(reason) = reason {
            let error = outcome.unwrap_err();
            assert_eq!(error.message, reason);
            assert_eq!(
                service
                    .task(&ticket.task_id)
                    .unwrap()
                    .error
                    .unwrap()
                    .message,
                reason
            );
        } else {
            assert!(matches!(
                outcome.unwrap(),
                SpeechRunOutcome::Complete { skipped: false, .. }
            ));
        }
        assert!(
            !fs::read_dir(&speech.scratch)
                .unwrap()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("speech-"))
        );
    }
    let tracks = instance.service().transcripts("speech-media").unwrap();
    assert_eq!(
        tracks
            .iter()
            .filter(|track| track.state == "complete")
            .count(),
        2
    );
}

#[test]
fn sealed_container_has_one_demuxer_and_only_sealed_import_names() {
    for (path, container, demuxer, name) in [
        (
            "media/lc-media-a/sealed.ts",
            SealedContainer::ImportTs,
            "mpegts",
            "sealed.ts",
        ),
        (
            "media/lc-media-a/sealed.mp4",
            SealedContainer::ImportMp4,
            "mov",
            "sealed.mp4",
        ),
    ] {
        let parsed = SealedContainer::of_import(path).unwrap();
        assert_eq!(parsed, container);
        assert_eq!(parsed.demuxer(), demuxer);
        assert!(!parsed.demuxer().contains(','));
        assert_eq!(parsed.sealed_name(), Some(name));
    }
    assert_eq!(SealedContainer::Recording.demuxer(), "mpegts");
    assert_eq!(SealedContainer::Recording.sealed_name(), None);
    for path in [
        "media/lc-media-a/sealed.mkv",
        "media/lc-media-a/source.ts",
        "media/lc-media-a/sealed.mp4.part",
        "media/lc-media-a/SEALED.MP4",
        "",
    ] {
        assert_eq!(
            SealedContainer::of_import(path).unwrap_err().message,
            "liveclip_speech_container_unsupported"
        );
    }
}

#[test]
fn mp4_packets_must_keep_one_frame_duration_because_mov_folds_gaps() {
    let origin = ContainerOrigin {
        stream_index: 1,
        pts: 0,
        numerator: 1,
        denominator: 48_000,
    };
    let span = TimeSpan {
        start_ms: 0,
        end_ms: 100,
    };
    let window = AsrWindow {
        number: 0,
        core: span.clone(),
        decode: span,
    };
    // AAC priming packet before the edit-list origin, then 1024-sample frames, last one trimmed.
    let regular = b"pts=-1024|duration=1024\npts=0|duration=1024\npts=1024|duration=1024\npts=2048|duration=1024\npts=3072|duration=1024\npts=4096|duration=704\n";
    pts::coverage(regular, origin, "1/48000", None)
        .unwrap()
        .verify(&window)
        .unwrap();
    pts::uniform(regular).unwrap();
    // Measured with the bundled ffprobe 9.0.2: a 0.5 s gap becomes one 24576-sample packet
    // with contiguous pts, so `verify` alone accepts it.
    let folded = b"pts=-1024|duration=1024\npts=0|duration=1024\npts=1024|duration=24576\npts=25600|duration=1024\n";
    pts::coverage(folded, origin, "1/48000", None)
        .unwrap()
        .verify(&window)
        .unwrap();
    for report in [
        folded.as_slice(),
        b"pts=0|duration=1024\npts=1024|duration=2048\n",
        b"pts=0|duration=1024\npts=1024|duration=512\npts=1536|duration=1024\n",
        b"pts=0|duration=1024\npts=1024\n",
        b"pts=0|duration=0\n",
        b"",
        b"\xff",
    ] {
        assert_eq!(
            pts::uniform(report).unwrap_err().message,
            "asr_range_unproven"
        );
    }
}

fn import_host(data: &Path, install: &Path) -> Arc<LiveclipInstance> {
    let mut manifest = crate::liveclip_host::phase_h_tests::tools_manifest(install);
    let worker = install.join("runtime/liveclip/bin/liveclip-asr-worker.exe");
    fs::copy(std::env::current_exe().unwrap(), &worker).unwrap();
    manifest.speech_worker = Some(pin(&fs::read(&worker).unwrap()));
    let models = install.join("runtime/liveclip/models/whisper");
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join("ggml-model.bin"), b"synthetic model bytes").unwrap();
    manifest.speech_model = Some(pin(b"synthetic model bytes"));
    LiveclipHost::new(data.into(), install.into(), manifest, |_, _, _| {
        let mut ports = ports(Arc::new(WallClock));
        ports.media_references = Arc::new(crate::liveclip_host::media_registry::NoExternalMedia);
        Ok(ports)
    })
    .enter()
    .unwrap()
}

fn install_tools(install: &Path) -> Tools {
    let bin = install.join("runtime/liveclip/bin");
    Tools {
        ffmpeg: bin.join("ffmpeg.exe"),
        ffprobe: bin.join("ffprobe.exe"),
    }
}

/// 2 s synthetic H.264 + AAC (440 Hz) with the bundled FFmpeg; `extra` picks muxer and filters.
fn synthesize(tools: &Tools, output: &Path, extra: &[&str]) {
    let mut ff = Command::new(&tools.ffmpeg);
    ff.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=160x120:rate=25",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000",
        "-t",
        "2",
        "-map",
        "0:v:0",
        "-map",
        "1:a:0",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "64k",
    ])
    .args(extra)
    .arg(output);
    let out = Managed::spawn(&mut ff)
        .unwrap()
        .finish(Duration::from_secs(30))
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// Hand-written evidence for states a real import never produces. Only the store's public
/// `prepare_local_media_import` sees it; the host then links and publishes as usual.
fn forged_evidence(
    tools: &Tools,
    file: &Path,
    format: LocalMediaFormat,
    with_origin: bool,
) -> LocalMediaEvidence {
    let out = Managed::spawn(
        Command::new(&tools.ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=index,codec_type,codec_name,width,height,start_pts,time_base",
                "-of",
                "json",
            ])
            .arg(file),
    )
    .unwrap()
    .finish(Duration::from_secs(15))
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    let mut value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let seconds: f64 = value["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let streams = value["streams"].take();
    let origin = with_origin.then(|| {
        let stream = &streams[0];
        let (numerator, denominator) = stream["time_base"]
            .as_str()
            .unwrap()
            .split_once('/')
            .unwrap();
        ContainerOrigin {
            stream_index: stream["index"].as_u64().unwrap() as u32,
            pts: stream["start_pts"].as_i64().unwrap(),
            numerator: numerator.parse().unwrap(),
            denominator: denominator.parse().unwrap(),
        }
    });
    LocalMediaEvidence {
        format,
        duration_ms: (seconds * 1000.0).round() as u64,
        streams,
        origin,
    }
}

/// Native local import through the host; `forged` evidence is committed before the run.
fn import_media(
    host: &LiveclipInstance,
    file: &Path,
    name: &str,
    forged: Option<LocalMediaEvidence>,
) -> TaskResult<String> {
    let reference = host.register_media_reference(
        FileGuard::open(file).unwrap(),
        MediaReferencePurpose::LocalImport,
        name,
    )?;
    let ticket = host.submit_local_import(&TaskSubmission {
        request_id: format!("import-{name}"),
        input_version: 1,
        kind: TaskKind::Import,
        max_attempts: 1,
        input: json!({"media_refs":[reference]}),
    })?;
    let work = host
        .scheduler()
        .dispatch_round(&[TaskKind::Import])
        .unwrap()
        .claims
        .pop()
        .unwrap()
        .unwrap();
    assert_eq!(work.task.lease.identity.task_id, ticket.task_id);
    if let Some(evidence) = forged {
        let owner = &work.task.lease.identity;
        let item = host.service().next_local_media_import(owner)?.unwrap();
        host.service()
            .prepare_local_media_import(owner, &item.media_id, &evidence)?;
    }
    let progress = host.run_local_import(work)?;
    Ok(progress.media_ids[0].clone())
}

fn transcribe_import(
    host: &LiveclipInstance,
    tools: &Tools,
    media_id: &str,
    ready: &Path,
) -> TaskResult<SpeechRunOutcome> {
    let speech = host.speech();
    speech.submit(&TaskSubmission {
        kind: TaskKind::Transcribe,
        request_id: format!("speech-{media_id}"),
        input_version: 1,
        input: json!({"media_id":media_id}),
        max_attempts: 1,
    })?;
    let work = host
        .scheduler()
        .dispatch_round(&[TaskKind::Transcribe])
        .unwrap()
        .claims
        .pop()
        .unwrap()
        .unwrap();
    speech.run_with(work, |adapter| {
        adapter.fixture(FixtureWorker {
            tools: tools.clone(),
            mode: "valid",
            time: Duration::from_secs(20),
            ready: ready.into(),
        })
    })
}

#[test]
fn local_import_ts_and_mp4_transcribe_with_whole_piece_bound() {
    let data = temp();
    let install = temp();
    let host = import_host(data.path(), install.path());
    let tools = install_tools(install.path());
    for (file, extra, container) in [
        (
            "合成 片段.ts",
            &["-f", "mpegts"][..],
            SealedContainer::ImportTs,
        ),
        // AAC priming: an edit list moves the first audio packet before the origin.
        ("合成 片段.mp4", &[][..], SealedContainer::ImportMp4),
        // 8176 samples minus the AAC priming frame gives a 149 ms audio lead-in.
        (
            "延迟 音轨.mp4",
            &["-af", "asetpts=PTS+8176"][..],
            SealedContainer::ImportMp4,
        ),
        // Non-zero container start.
        (
            "偏移 片段.mp4",
            &["-output_ts_offset", "5"][..],
            SealedContainer::ImportMp4,
        ),
    ] {
        let source = data.path().join(file);
        synthesize(&tools, &source, extra);
        let media_id = import_media(&host, &source, file, None).unwrap();
        let speech = host.speech();
        let media = speech.verified_media(&media_id).unwrap();
        assert_eq!(speech.container(&media_id, &media).unwrap(), container);
        assert!(
            host.store
                .media_container_origin(&media_id)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            host.service()
                .capture_asr_projection_prefix_ms(&media_id)
                .unwrap(),
            None,
            "an import has no capture projection; only the sealed duration bounds it"
        );
        let ready = data.path().join(format!("ready-{media_id}"));
        let outcome = transcribe_import(&host, &tools, &media_id, &ready);
        assert!(
            matches!(
                outcome,
                Ok(SpeechRunOutcome::Complete { skipped: false, .. })
            ),
            "{file}: {outcome:?}"
        );
        assert!(ready.is_file(), "{file}: worker must run");
        let tracks = host.service().transcripts(&media_id).unwrap();
        assert_eq!(
            tracks
                .iter()
                .filter(|track| track.state == "complete")
                .count(),
            1,
            "{file}"
        );
    }
    // A recording-shaped medium keeps the recording rules (no bound → `asr_range_unproven`,
    // see `projection_refuses_unknown_and_short_media_without_blocking_srt`).
    seed(&host, "recorded-unbounded", b"sealed fixture", 1000, None);
    let speech = host.speech();
    let media = speech.verified_media("recorded-unbounded").unwrap();
    assert_eq!(
        speech.container("recorded-unbounded", &media).unwrap(),
        SealedContainer::Recording
    );
    assert_eq!(
        speech
            .submit(&TaskSubmission {
                kind: TaskKind::Transcribe,
                request_id: "speech-recorded-unbounded".into(),
                input_version: 1,
                input: json!({"media_id":"recorded-unbounded"}),
                max_attempts: 1,
            })
            .unwrap_err()
            .message,
        "asr_range_unproven"
    );
}

#[test]
fn local_import_refuses_unproven_origin_gaps_mismatched_and_unsupported_containers() {
    let data = temp();
    let install = temp();
    let host = import_host(data.path(), install.path());
    let tools = install_tools(install.path());
    let ts = data.path().join("真 TS.ts");
    let mp4 = data.path().join("真 MP4.mp4");
    synthesize(&tools, &ts, &["-f", "mpegts"]);
    synthesize(&tools, &mp4, &[]);

    // Origin NULL on a positively identified import: refused before enqueueing.
    let evidence = forged_evidence(&tools, &mp4, LocalMediaFormat::Mp4, false);
    let no_origin = import_media(&host, &mp4, "无起点.mp4", Some(evidence)).unwrap();
    let media = host.speech().verified_media(&no_origin).unwrap();
    assert_eq!(
        host.speech().container(&no_origin, &media).unwrap(),
        SealedContainer::ImportMp4
    );
    assert_eq!(
        transcribe_import(&host, &tools, &no_origin, &data.path().join("ready-0"))
            .unwrap_err()
            .message,
        "asr_range_unproven"
    );

    // MP4 with a mid-stream audio gap: contiguous pts, folded duration, refused per window.
    let gap = data.path().join("断档.mp4");
    synthesize(&tools, &gap, &["-af", "aselect='not(between(t,0.8,1.2))'"]);
    let gap_id = import_media(&host, &gap, "断档.mp4", None).unwrap();
    let error =
        transcribe_import(&host, &tools, &gap_id, &data.path().join("ready-1")).unwrap_err();
    assert_eq!(error.message, "asr_range_unproven");
    assert!(!data.path().join("ready-1").exists(), "worker must not run");
    let tracks = host.service().transcripts(&gap_id).unwrap();
    let states: Vec<_> = tracks.iter().map(|track| track.state.as_str()).collect();
    assert!(!states.contains(&"complete"), "{states:?}");

    // Sealed name and actual container disagree: the single demuxer refuses to open it.
    for (bytes, name, format) in [
        (&ts, "伪 MP4.mp4", LocalMediaFormat::Mp4),
        (&mp4, "伪 TS.ts", LocalMediaFormat::Ts),
    ] {
        let evidence = forged_evidence(&tools, bytes, format, true);
        let id = import_media(&host, bytes, name, Some(evidence)).unwrap();
        let ready = data.path().join(format!("ready-{id}"));
        assert_eq!(
            transcribe_import(&host, &tools, &id, &ready)
                .unwrap_err()
                .message,
            "liveclip_speech_probe_failed",
            "{name}"
        );
        assert!(!ready.exists(), "{name}: worker must not run");
    }

    // mkv: refused by local import (`mov,mpegts` whitelist), so no medium is ever published,
    // and a forged MP4 seal of mkv bytes is refused by the `mov`-only demuxer.
    let mkv = data.path().join("片段.mkv");
    synthesize(&tools, &mkv, &["-f", "matroska"]);
    assert_eq!(
        import_media(&host, &mkv, "片段.mkv", None)
            .unwrap_err()
            .message,
        "liveclip_local_import_probe_error"
    );
    let evidence = forged_evidence(&tools, &mkv, LocalMediaFormat::Mp4, true);
    let id = import_media(&host, &mkv, "片段 封装.mkv", Some(evidence)).unwrap();
    assert_eq!(
        transcribe_import(&host, &tools, &id, &data.path().join("ready-mkv"))
            .unwrap_err()
            .message,
        "liveclip_speech_probe_failed"
    );
}

/// L11c-2b3：经 `phase_h_tests::media_tools_dir`（只取环境变量、红线拒绝在先）。
fn fixture_tools() -> Tools {
    let base = crate::liveclip_host::phase_h_tests::media_tools_dir();
    Tools {
        ffmpeg: base.join("ffmpeg.exe"),
        ffprobe: base.join("ffprobe.exe"),
    }
}

pub(in crate::liveclip_host) fn seed(
    instance: &LiveclipInstance,
    media_id: &str,
    bytes: &[u8],
    duration_ms: u64,
    projection: Option<(ContainerOrigin, i64)>,
) {
    let (owner, mut segment) = stage_fixture(instance, media_id, bytes, duration_ms);
    let service = instance.service();
    if let Some((origin, last_pts)) = projection {
        segment.media.streams = json!([{"index":origin.stream_index,"codec_type":"audio"}]);
        let recording = instance
            .speech()
            .store
            .recording_work(&owner, WallClock.now_ms())
            .unwrap();
        service
            .seal_segment_with_projection(
                &owner,
                &segment,
                origin,
                CapturePieceSource {
                    attempt: recording.view.attempt,
                    first_sequence: 5,
                    last_sequence: 5,
                    last_pts,
                },
            )
            .unwrap();
    } else {
        service.seal_segment_classified(&owner, &segment).unwrap();
    }
    service.finish(&owner, &TaskFinish::Succeeded).unwrap();
}

pub(in crate::liveclip_host) fn stage_fixture(
    instance: &LiveclipInstance,
    media_id: &str,
    bytes: &[u8],
    duration_ms: u64,
) -> (TaskFence, ClosedSegment) {
    let store = &instance.speech().store;
    let service = instance.service();
    let room = service
        .mutate_room(
            &RevisionRequest {
                request_id: format!("room-{media_id}"),
                expected_revision: 0,
            },
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: media_id.into(),
                display_name: "主播".into(),
                source_ref: "test".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
        )
        .unwrap();
    service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id,
            identity: BroadcastIdentity::ConfirmedSession("fixture".into()),
            recording_task: TaskSubmission {
                kind: TaskKind::Recording,
                request_id: format!("recording-{media_id}"),
                input_version: 1,
                input: json!({}),
                max_attempts: 2,
            },
        })
        .unwrap();
    let owner = service
        .claim_kinds(
            "speech-fixture",
            Duration::from_secs(60),
            &[TaskKind::Recording],
        )
        .unwrap()
        .unwrap()
        .lease
        .identity;
    let work = store.recording_work(&owner, WallClock.now_ms()).unwrap();
    fs::create_dir_all(store.storage_directory().join(&work.relative_dir)).unwrap();
    let staging = format!("{}/source.ready.ts", work.relative_dir);
    fs::write(store.storage_directory().join(&staging), bytes).unwrap();
    (
        owner,
        ClosedSegment {
            segment: 0,
            staged_relative_path: staging,
            destination_relative_path: format!("{}/source.ts", work.relative_dir),
            media: VerifiedMedia {
                media_id: media_id.into(),
                sha256: format!("{:x}", Sha256::digest(bytes)),
                file_bytes: bytes.len() as u64,
                duration_ms,
                streams: json!([]),
                first_pts: None,
                timebase: None,
                source_start_ms: None,
                source_time_basis: None,
            },
        },
    )
}

#[test]
fn projection_refuses_unknown_and_short_media_without_blocking_srt() {
    let data = temp();
    let install = temp();
    let manifest = install_layout(install.path());
    let instance = host(data.path(), install.path(), manifest);
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 90_000,
        numerator: 1,
        denominator: 90_000,
    };
    for (media, projection, prefix) in [
        ("legacy-unknown", None, None),
        ("tail-unproven", Some((origin, 135_000)), Some(500)),
    ] {
        seed(&instance, media, b"sealed fixture", 1000, projection);
        let service = instance.service();
        assert_eq!(
            service.capture_asr_projection_prefix_ms(media).unwrap(),
            prefix
        );
        let request = TaskSubmission {
            request_id: format!("speech-{media}"),
            input_version: 1,
            kind: TaskKind::Transcribe,
            input: json!({"media_id":media}),
            max_attempts: 1,
        };
        assert_eq!(
            instance.speech().submit(&request).unwrap_err().message,
            "asr_range_unproven"
        );
        // A persisted route can already have queued the task before the host checks it.
        let ticket = service.submit(&request).unwrap();
        let work = instance
            .scheduler()
            .dispatch_round(&[TaskKind::Transcribe])
            .unwrap()
            .claims
            .pop()
            .unwrap()
            .unwrap();
        let failure = instance.speech().run(work).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InsufficientEvidence);
        assert_eq!(failure.message, "asr_range_unproven");
        assert_eq!(
            service
                .task(&ticket.task_id)
                .unwrap()
                .error
                .unwrap()
                .message,
            failure.message
        );
        assert!(service.transcripts(media).unwrap().is_empty());
        let srt = service
            .import_srt(
                &RevisionRequest {
                    request_id: format!("srt-{media}"),
                    expected_revision: 0,
                },
                media,
                "1\n00:00:00,000 --> 00:00:00,500\nfixture\n",
            )
            .unwrap();
        assert_eq!(srt.state, "complete");
    }
    assert_eq!(instance.resources().speech_checks(), (0, 0));
}

#[test]
fn projected_audio_packets_must_cover_each_window_without_a_gap() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 100,
        numerator: 1,
        denominator: 1000,
    };
    let span = TimeSpan {
        start_ms: 20,
        end_ms: 60,
    };
    let window = AsrWindow {
        number: 0,
        core: span.clone(),
        decode: span,
    };
    let continuous = b"pts=100|duration=20\npts=120|duration=20\npts=140|duration=20\n";
    let check = |report: &[u8], base| pts::coverage(report, origin, base, None)?.verify(&window);
    check(continuous, "1/1000").unwrap();
    let gap = b"pts=100|duration=20\npts=120|duration=20\npts=150|duration=20\n";
    assert_eq!(
        check(gap, "1/1000").unwrap_err().message,
        "asr_range_unproven"
    );
    assert!(check(continuous, "1/90000").is_err());
    let mut late_duplicate = continuous.to_vec();
    late_duplicate.extend_from_slice(b"pts=130|duration=20\n");
    assert!(check(&late_duplicate, "1/1000").is_err());
}

#[test]
fn live_aac_accepts_limited_jitter_and_reports_folded_silence() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 0,
        numerator: 1,
        denominator: 90000,
    };
    let nominal = b"pts=0|duration=1016\npts=1016|duration=1024\npts=2040|duration=1032\n";
    assert!(
        pts::aac_adjustments(nominal, 48000, origin, 10000)
            .unwrap()
            .is_empty()
    );
    let folded = b"pts=13192176|duration=33776\npts=13225952|duration=1024\n";
    let gaps = pts::aac_adjustments(folded, 48000, origin, 4094963).unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].start_ms, 274858);
    assert_eq!(gaps[0].end_ms, 275541);
    assert!(pts::aac_adjustments(folded, 48000, origin, 300000).is_err());
    let mut coverage = pts::coverage(nominal, origin, "1/48000", Some(0)).unwrap();
    assert!(coverage.extend_aac_tail(400).is_err());
    assert_eq!(coverage.extend_aac_tail(284).unwrap(), 220000);
}

#[test]
fn aac_millisecond_timestamps_cancel_only_when_the_clock_stays_in_step() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 0,
        numerator: 1,
        denominator: 48000,
    };
    let packets = |sizes: &[i64], groups: usize| {
        use std::fmt::Write;
        let mut result = String::new();
        let mut pts = 0i64;
        for &size in sizes.iter().cycle().take(sizes.len() * groups) {
            writeln!(result, "pts={pts}|duration={size}").unwrap();
            pts += size;
        }
        result
    };
    for cycle in [[1008, 1056, 1008], [1056, 1008, 1008], [1008, 1008, 1056]] {
        let mut data = packets(&cycle, 2_000);
        let check = |raw: &str| pts::aac_adjustments(raw.as_bytes(), 48000, origin, 129_000);
        assert!(check(&data).unwrap().is_empty());
        // A genuine 50 ms mid-stream gap next to a quantized clock must remain visible.
        data.push_str("pts=6144000|duration=3424\npts=6147424|duration=1024\n");
        let holes = check(&data).unwrap();
        assert_eq!(holes.len(), 1);
        assert_eq!((holes[0].start_ms, holes[0].end_ms), (128021, 128072));
        assert!(check(&data.replace("6147424", "6147423")).is_err());
        assert!(check(&data.replace("6147424", "6147425")).is_err());
    }
    for sizes in [&[1056][..], &[1008][..], &[1056, 1008][..]] {
        let drifting = packets(sizes, 2000);
        assert!(pts::aac_adjustments(drifting.as_bytes(), 48000, origin, 129_000).is_err());
    }
}

#[test]
fn replay_audio_tail_requires_a_long_continuous_track_and_has_a_bound() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 0,
        numerator: 1,
        denominator: 1000,
    };
    let short = b"pts=0|duration=29683\n";
    let long = b"pts=0|duration=8773483\n";
    let gap = b"pts=0|duration=2000\npts=3000|duration=8770483\n";
    let extend = |packets: &[u8], duration| {
        pts::coverage(packets, origin, "1/1000", Some(0))?.extend_aac_tail(duration)
    };
    assert!(extend(short, 30_000).is_err());
    assert_eq!(extend(long, 8_773_800).unwrap(), 317_000);
    assert!(extend(long, 8_774_484).is_err());
    assert!(extend(gap, 8_773_800).is_err());
}

#[test]
fn packet_scan_budget_is_bounded_and_scales_for_long_recordings() {
    for s in [None, Some("NaN"), Some("0"), Some("-2"), Some("59.2")] {
        assert_eq!(
            process::packet_budget(s),
            (32 * 1024 * 1024, Duration::from_secs(60))
        );
    }
    assert_eq!(
        process::packet_budget(Some("28800")),
        (64 * 1024 * 1024, Duration::from_secs(160))
    );
    assert_eq!(
        process::packet_budget(Some("999999999999")),
        (96 * 1024 * 1024, Duration::from_secs(240))
    );
}

#[test]
fn cached_audio_coverage_preserves_overlap_and_rejects_unproven_lead_in_or_gap() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 0,
        numerator: 1,
        denominator: 1000,
    };
    let plan = windows(1_800_000).unwrap();
    let report = b"pts=149|duration=900000\npts=900149|duration=899851\n";
    let coverage = pts::coverage(report, origin, "1/1000", Some(149)).unwrap();
    for window in &plan {
        coverage.verify(window).unwrap();
    }
    for declared in [None, Some(148)] {
        let coverage = pts::coverage(report, origin, "1/1000", declared).unwrap();
        assert!(coverage.verify(&plan[0]).is_err());
    }
    let late = b"pts=251|duration=1800000\n";
    let coverage = pts::coverage(late, origin, "1/1000", Some(251)).unwrap();
    assert!(coverage.verify(&plan[0]).is_err());

    let gap = b"pts=0|duration=599999\npts=600001|duration=1199999\n";
    let coverage = pts::coverage(gap, origin, "1/1000", Some(0)).unwrap();
    assert!(coverage.verify(&plan[0]).is_err());
    assert!(coverage.verify(&plan[1]).is_err());
    coverage.verify(&plan[2]).unwrap();
}
