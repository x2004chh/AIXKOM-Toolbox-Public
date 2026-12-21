//! L11c-1: worker exit codes that can be reached without the approved model
//! (migration/l5/DESIGN.md:64). 13, 15 and 16 need a model whose length and SHA-256 match the pin,
//! so they are left to the real-model rerun. 10 is only observable on a CPU without AVX2, FMA or
//! F16C; on such a machine every model-path case below expects 10 instead.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

const WORKER: &str = env!("CARGO_BIN_EXE_liveclip-asr-worker");
const MODEL_BYTES: u64 = 574_041_195;

const USAGE: i32 = 2;
const CPU_UNSUPPORTED: i32 = 10;
const MODEL_MISSING: i32 = 11;
const MODEL_INTEGRITY: i32 = 12;
const PCM_ERROR: i32 = 14;

/// A private scratch directory under the test process TEMP, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("aix-l11c1-{tag}-{}", std::process::id()));
        fs::create_dir(&path).expect("fresh scratch directory");
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).expect("scratch file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cpu_supported() -> bool {
    is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c")
}

fn run<I, S>(args: I) -> (i32, String)
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = Command::new(WORKER)
        .args(args)
        .output()
        .expect("worker starts");
    let code = output.status.code().expect("worker exit code");
    (code, String::from_utf8_lossy(&output.stderr).into_owned())
}

fn job(model: &Path, pcm: &Path, output: &Path) -> (i32, String) {
    run([
        model.as_os_str(),
        pcm.as_os_str(),
        output.as_os_str(),
        OsStr::new("zh"),
        OsStr::new("1"),
    ])
}

/// Expected code for a case that passes argument validation; the CPU gate comes first.
fn after_cpu_gate(code: i32) -> i32 {
    if cpu_supported() {
        code
    } else {
        CPU_UNSUPPORTED
    }
}

#[test]
fn usage_errors_exit_2() {
    let missing = ["m", "p", "o", "zh"];
    let cases: [&[&str]; 7] = [
        &[],
        &missing,
        &["m", "p", "o", "zh", "1", "extra"],
        &["m", "p", "o", "zh", "0"],
        &["m", "p", "o", "zh", "5"],
        &["m", "p", "o", "zh", "four"],
        &["m", "p", "o", "en", "1"],
    ];
    for args in cases {
        let (code, stderr) = run(args);
        eprintln!("{args:?} -> {code}: {}", stderr.trim());
        assert_eq!(code, USAGE, "{args:?}: {stderr}");
    }
}

#[test]
fn invalid_pcm_exits_14_before_the_model_is_opened() {
    let scratch = Scratch::new("pcm");
    let model = scratch.0.join("absent-model.bin");
    let output = scratch.0.join("out.json");
    for (name, bytes) in [("empty.pcm", &b""[..]), ("odd.pcm", &[0_u8; 3][..])] {
        let pcm = scratch.file(name, bytes);
        let (code, stderr) = job(&model, &pcm, &output);
        eprintln!("{name} -> {code}: {}", stderr.trim());
        assert_eq!(code, after_cpu_gate(PCM_ERROR), "{name}: {stderr}");
    }
    assert!(!output.exists(), "failed worker wrote JSON");
}

#[test]
fn missing_model_exits_11() {
    let scratch = Scratch::new("missing");
    let pcm = scratch.file("silence.pcm", &[0; 3_200]);
    let output = scratch.0.join("out.json");
    let (code, stderr) = job(&scratch.0.join("absent-model.bin"), &pcm, &output);
    eprintln!("missing model -> {code}: {}", stderr.trim());
    assert_eq!(code, after_cpu_gate(MODEL_MISSING), "{stderr}");
    assert!(!output.exists(), "failed worker wrote JSON");
}

#[test]
fn synthetic_model_with_wrong_length_exits_12() {
    let scratch = Scratch::new("length");
    let pcm = scratch.file("silence.pcm", &[0; 3_200]);
    let model = scratch.file("fake-model.bin", b"lmgg not a model");
    let output = scratch.0.join("out.json");
    let (code, stderr) = job(&model, &pcm, &output);
    eprintln!("wrong length -> {code}: {}", stderr.trim());
    assert_eq!(code, after_cpu_gate(MODEL_INTEGRITY), "{stderr}");
    if cpu_supported() {
        assert!(stderr.contains("length"), "{stderr}");
    }
    assert!(!output.exists(), "failed worker wrote JSON");
}

#[test]
fn synthetic_model_with_pinned_length_but_wrong_hash_exits_12() {
    let scratch = Scratch::new("hash");
    let pcm = scratch.file("silence.pcm", &[0; 3_200]);
    let model = scratch.0.join("zero-model.bin");
    // Same length as the pin, all zero bytes: passes the length check, fails SHA-256.
    File::create(&model)
        .and_then(|file| file.set_len(MODEL_BYTES))
        .expect("synthetic model of pinned length");
    let output = scratch.0.join("out.json");
    let (code, stderr) = job(&model, &pcm, &output);
    eprintln!("wrong hash -> {code}: {}", stderr.trim());
    assert_eq!(code, after_cpu_gate(MODEL_INTEGRITY), "{stderr}");
    if cpu_supported() {
        assert!(stderr.contains("SHA-256"), "{stderr}");
    }
    assert!(!output.exists(), "failed worker wrote JSON");
    assert_eq!(fs::metadata(&model).expect("model kept").len(), MODEL_BYTES);
}
