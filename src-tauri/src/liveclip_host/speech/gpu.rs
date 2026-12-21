//! Optional packaged CUDA path. Only the pinned local model and a private
//! mono WAV go to the worker. No network service or account data is used.
use super::{LANGUAGE, RATE};
use serde::Deserialize;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
pub(super) const TREE: &str = "c2f30782b174140383e069d2cfcbfafd2c6c40d04922f28be5a8e914d57563e4";

pub(super) fn verified(worker: &Path) -> Option<PathBuf> {
    static VERIFIED: OnceLock<Option<PathBuf>> = OnceLock::new();
    let dir = worker.parent()?.parent()?.join("gpu");
    let exe = dir.join("Aix.Worker.exe");
    if !exe.is_file() {
        return None;
    }
    let known = VERIFIED.get_or_init(|| {
        (crate::douyin::bundled_tree_digest(&dir).ok()?.as_str() == TREE).then(|| exe.clone())
    });
    known.as_ref().filter(|p| **p == exe).cloned()
}

fn wave(file: &Path, pcm: &[u8]) -> io::Result<()> {
    let len = u32::try_from(pcm.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    let size = len.checked_add(36).ok_or(io::ErrorKind::InvalidData)?;
    let rate = RATE as u32;
    let mut out = fs::File::create_new(file)?;
    out.write_all(b"RIFF")?;
    out.write_all(&size.to_le_bytes())?;
    out.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    out.write_all(&rate.to_le_bytes())?;
    out.write_all(&(rate * 2).to_le_bytes())?;
    out.write_all(b"\x02\0\x10\0data")?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(pcm)?;
    out.flush()
}

pub(super) fn prepare(
    exe: &Path,
    model: &Path,
    dir: &Path,
    pcm: &[u8],
) -> Option<(Command, Vec<u8>)> {
    let path = dir.join("input.wav");
    let root = std::env::var_os("SystemRoot")?;
    let dll = std::env::join_paths([exe.parent()?, &Path::new(&root).join("System32")]).ok()?;
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .current_dir(exe.parent()?)
        .env("PATH", dll)
        .env("SystemRoot", root)
        .env("TEMP", dir)
        .env("TMP", dir)
        .env("CUDA_CACHE_DISABLE", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1");
    let mut input = serde_json::to_vec(&serde_json::json!({
        "command":"transcribe","modelPath":model.to_str()?,"wavePath":path.to_str()?,"cpu":false,
    }))
    .ok()?;
    input.push(b'\n');
    if input.len() > 4096 {
        return None;
    }
    wave(&path, pcm).ok()?;
    Some((cmd, input))
}

#[derive(Deserialize)]
struct Document {
    result: Response,
}
#[derive(Deserialize)]
struct Response {
    backend: String,
    language: String,
    engine: String,
    segments: Vec<Cue>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cue {
    start_sec: f64,
    end_sec: f64,
    text: String,
}

/// Ignore progress notifications and require a complete, bounded response.
pub(super) fn decode(data: &[u8], samples: usize) -> Option<(String, Vec<(u64, u64, String)>)> {
    if !data.ends_with(b"\n") || data.len() >= 1024 * 1024 {
        return None;
    }
    let line = std::str::from_utf8(data).ok()?.lines().next_back()?;
    let r = serde_json::from_str::<Document>(line).ok()?.result;
    if r.language != LANGUAGE
        || !matches!(r.backend.as_str(), "Cuda" | "Cpu")
        || r.engine != "whisper-local"
        || r.segments.len() > 65_536
        || samples == 0
    {
        return None;
    }
    let end = samples as f64 / RATE as f64;
    let mut list = Vec::with_capacity(r.segments.len());
    for cue in r.segments {
        if !(cue.start_sec.is_finite() && cue.end_sec.is_finite())
            || cue.start_sec < 0.
            || cue.end_sec < cue.start_sec
            || cue.end_sec > end + 2.0
            || cue.text.len() > 16_384
        {
            return None;
        }
        list.push((
            (cue.start_sec * 100.).round() as u64,
            (cue.end_sec * 100.).round() as u64,
            cue.text,
        ));
    }
    Some((r.backend, list))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wav_length_and_last_line_are_verified() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("voice.wav");
        wave(&file, &[0, 1, 2, 3]).unwrap();
        let bytes = fs::read(file).unwrap();
        assert_eq!(bytes.len(), 48);
        assert_eq!(&bytes[40..], &[4, 0, 0, 0, 0, 1, 2, 3]);
        let sample = concat!(
            "{\"progress\":{}}\r\n",
            r#"{"result":{"engine":"whisper-local","language":"zh","backend":"Cuda","segments":[{"startSec":0.12,"endSec":1.6,"text":"衬衫"}]}}"#,
            "\r\n"
        );
        let (name, cues) = decode(sample.as_bytes(), 32_000).unwrap();
        assert_eq!(name, "Cuda");
        assert_eq!(cues, vec![(12, 160, "衬衫".to_string())]);
        for bad in [
            sample.replace("zh", "en"),
            sample.replace("1.6", "-1"),
            sample.replace("1.6", "60"),
            sample.trim().to_owned(),
        ] {
            assert!(decode(bad.as_bytes(), 32_000).is_none());
        }
    }
}
