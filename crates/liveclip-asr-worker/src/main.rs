mod ffi;

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const MODEL_BYTES: u64 = 574_041_195;
const MODEL_SHA256: &str = "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2";
const MAX_PCM_BYTES: u64 = 604 * 16_000 * 2;

const USAGE: u8 = 2;
const CPU_UNSUPPORTED: u8 = 10;
const MODEL_MISSING: u8 = 11;
const MODEL_INTEGRITY: u8 = 12;
const MODEL_FORMAT: u8 = 13;
const PCM_ERROR: u8 = 14;
const INFERENCE_ERROR: u8 = 15;
const OUTPUT_ERROR: u8 = 16;

type WorkerResult<T> = Result<T, (u8, String)>;

#[derive(Serialize)]
struct Output {
    abi_version: u32,
    language: &'static str,
    sample_rate_hz: u32,
    samples: usize,
    threads: i32,
    sha256_ms: u128,
    model_init_ms: u128,
    load_total_ms: u128,
    inference_ms: u128,
    system_info: String,
    segments: Vec<ffi::Segment>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}

fn run() -> WorkerResult<()> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    if let [flag, model] = args.as_slice()
        && flag == "--resident"
    {
        return resident(Path::new(model));
    }
    let [model, pcm, output, language, threads] = args.as_slice() else {
        return Err(error(
            USAGE,
            "usage: liveclip-asr-worker MODEL PCM_S16LE OUTPUT_JSON zh THREADS",
        ));
    };
    let threads = threads
        .to_str()
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|count| (1..=4).contains(count))
        .ok_or_else(|| error(USAGE, "thread count must be 1 through 4"))?;
    if language != "zh" {
        return Err(error(USAGE, "language must be zh"));
    }
    if !(is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c"))
    {
        return Err(error(
            CPU_UNSUPPORTED,
            "Whisper requires AVX2, FMA, and F16C",
        ));
    }

    let model = PathBuf::from(model);
    let samples = read_pcm(Path::new(pcm))?;
    let load_started = Instant::now();
    let model = model
        .canonicalize()
        .map_err(|problem| model_open_error(&problem))?;
    let model_guard = verify_model(&model)?;
    let sha256_ms = load_started.elapsed().as_millis();
    let init_started = Instant::now();
    let mut context = ffi::Context::load(&model).map_err(|problem| error(MODEL_FORMAT, problem))?;
    let model_init_ms = init_started.elapsed().as_millis();
    let load_total_ms = load_started.elapsed().as_millis();
    drop(model_guard);

    let result = recognize(
        &mut context,
        &samples,
        threads,
        sha256_ms,
        model_init_ms,
        load_total_ms,
    )?;
    let output_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|problem| error(OUTPUT_ERROR, problem))?;
    let mut writer = BufWriter::new(output_file);
    serde_json::to_writer(&mut writer, &result).map_err(|problem| error(OUTPUT_ERROR, problem))?;
    writer
        .flush()
        .map_err(|problem| error(OUTPUT_ERROR, problem))
}

fn verify_model(path: &Path) -> WorkerResult<File> {
    // Permit the shim to read the same path while denying writes and deletion.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map_err(|problem| model_open_error(&problem))?;
    let size = file
        .metadata()
        .map_err(|problem| error(MODEL_INTEGRITY, problem))?
        .len();
    if size != MODEL_BYTES {
        return Err(error(
            MODEL_INTEGRITY,
            "model length does not match the pin",
        ));
    }
    let mut sha256 = Sha256::new();
    io::copy(&mut file, &mut sha256).map_err(|problem| error(MODEL_INTEGRITY, problem))?;
    if format!("{:x}", sha256.finalize()) != MODEL_SHA256 {
        return Err(error(
            MODEL_INTEGRITY,
            "model SHA-256 does not match the pin",
        ));
    }
    Ok(file)
}

fn model_open_error(problem: &io::Error) -> (u8, String) {
    if problem.kind() == io::ErrorKind::NotFound {
        error(MODEL_MISSING, problem)
    } else {
        error(MODEL_INTEGRITY, problem)
    }
}

fn read_pcm(path: &Path) -> WorkerResult<Vec<f32>> {
    let file = File::open(path).map_err(|problem| error(PCM_ERROR, problem))?;
    let mut bytes = Vec::new();
    file.take(MAX_PCM_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|problem| error(PCM_ERROR, problem))?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_PCM_BYTES || !bytes.len().is_multiple_of(2) {
        return Err(error(PCM_ERROR, "invalid 16 kHz mono s16le PCM byte count"));
    }
    Ok(decode(&bytes))
}
fn decode(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| f32::from(i16::from_le_bytes(*chunk)) / 32_768.0)
        .collect()
}

fn error(code: u8, message: impl ToString) -> (u8, String) {
    (code, message.to_string())
}

fn recognize(
    context: &mut ffi::Context,
    samples: &[f32],
    threads: i32,
    sha256_ms: u128,
    model_init_ms: u128,
    load_total_ms: u128,
) -> WorkerResult<Output> {
    let infer_started = Instant::now();
    context
        .infer(samples, c"zh", threads)
        .map_err(|problem| error(INFERENCE_ERROR, problem))?;
    let inference_ms = infer_started.elapsed().as_millis();
    let segments = context
        .segments()
        .map_err(|problem| error(INFERENCE_ERROR, problem))?;
    let system_info = ffi::system_info()
        .ok_or_else(|| error(INFERENCE_ERROR, "Whisper system info unavailable"))?;

    Ok(Output {
        abi_version: ffi::abi_version(),
        language: "zh",
        sample_rate_hz: 16_000,
        samples: samples.len(),
        threads,
        sha256_ms,
        model_init_ms,
        load_total_ms,
        inference_ms,
        system_info,
        segments,
    })
}

// The only IPC is an inherited pipe. No paths or commands from incoming frames.
fn resident(model: &Path) -> WorkerResult<()> {
    let started = Instant::now();
    let path = model.canonicalize().map_err(|e| model_open_error(&e))?;
    let _guard = verify_model(&path)?;
    let sha = started.elapsed().as_millis();
    let init = Instant::now();
    let mut ctx = ffi::Context::load(&path).map_err(|e| error(MODEL_FORMAT, e))?;
    let mut costs = (
        sha,
        init.elapsed().as_millis(),
        started.elapsed().as_millis(),
    );
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    loop {
        let mut header = [0u8; 5];
        if let Err(e) = input.read_exact(&mut header) {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                return Ok(());
            }
            return Err(error(PCM_ERROR, e));
        }
        let n = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        if n == 0 || n as u64 > MAX_PCM_BYTES || n % 2 != 0 || !(1..=4).contains(&header[4]) {
            return Err(error(PCM_ERROR, "bad frame"));
        }
        let mut bytes = vec![0; n];
        input
            .read_exact(&mut bytes)
            .map_err(|e| error(PCM_ERROR, e))?;
        let pcm = decode(&bytes);
        let result = recognize(
            &mut ctx,
            &pcm,
            i32::from(header[4]),
            costs.0,
            costs.1,
            costs.2,
        )?;
        costs = (0, 0, 0);
        let data = serde_json::to_vec(&result).map_err(|e| error(OUTPUT_ERROR, e))?;
        if data.len() > 8 * 1024 * 1024 {
            return Err(error(OUTPUT_ERROR, "oversize"));
        }
        out.write_all(&(data.len() as u32).to_le_bytes())
            .and_then(|_| out.write_all(&data))
            .and_then(|_| out.flush())
            .map_err(|e| error(OUTPUT_ERROR, e))?;
    }
}
