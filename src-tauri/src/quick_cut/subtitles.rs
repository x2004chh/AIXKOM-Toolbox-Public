//! Full-length local subtitles. Never send text to AI in this mode.
use media_process::{FileGuard, PublicationParent};
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const WRITE_ERROR: &str = "无法保存字幕文件，请检查目录权限和剩余空间。";
const BAD_CUE: &str = "部分字幕缺少文字或时间，请在「转写与字幕」中检查。";

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn encode(segments: &Value) -> Result<String, &'static str> {
    let rows = segments
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or(BAD_CUE)?;
    let mut cues = Vec::with_capacity(rows.len());
    for row in rows {
        let time = &row["time"];
        let (a, b) = time["start_ms"]
            .as_u64()
            .zip(time["end_ms"].as_u64())
            .filter(|(a, b)| a < b)
            .ok_or(BAD_CUE)?;
        let text = row["text"].as_str().ok_or(BAD_CUE)?.replace('\r', "\n");
        let text = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\r\n");
        if text.is_empty() || text.contains('\0') {
            return Err(BAD_CUE);
        }
        cues.push((a, b, text));
    }
    cues.sort_by_key(|(a, b, _)| (*a, *b));
    let mut content = String::from("\u{feff}");
    for (i, (a, b, text)) in cues.into_iter().enumerate() {
        content.push_str(&format!(
            "{}\r\n{} --> {}\r\n{}\r\n\r\n",
            i + 1,
            timestamp(a),
            timestamp(b),
            text
        ));
    }
    Ok(content)
}

pub(super) fn save(dir: &Path, index: usize, name: &str, segments: &Value) -> Result<(), String> {
    let data = encode(segments)?;
    let _guard = PublicationParent::open(dir).map_err(|_| WRITE_ERROR)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| WRITE_ERROR)?;
    temp.write_all(data.as_bytes())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| WRITE_ERROR)?;
    let stem = format!("{:02} {}", index + 1, super::safe_stem(name));
    for copy in 1..=999 {
        let suffix = if copy == 1 {
            String::new()
        } else {
            format!(" ({copy})")
        };
        let path = dir.join(format!("{stem}{suffix}.srt"));
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                if let Ok(_held) = FileGuard::open(&path)
                    && fs::metadata(&path).is_ok_and(|m| m.len() == data.len() as u64)
                    && fs::read(&path).is_ok_and(|v| v == data.as_bytes())
                {
                    return Ok(());
                }
                temp = e.file;
            }
            Err(_) => return Err(WRITE_ERROR.into()),
        }
    }
    Err(WRITE_ERROR.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn srt_preserves_absolute_long_times_and_multiline_chinese() {
        let rows = json!([{"time":{"start_ms":14703456,"end_ms":14704000},"text":"面料\r\n有弹力"},
          {"time":{"start_ms":0,"end_ms":1000},"text":"黑色"}]);
        let data = encode(&rows).unwrap();
        assert!(data.starts_with("\u{feff}1\r\n00:00:00,000 --> 00:00:01,000\r\n黑色"));
        assert!(data.contains("2\r\n04:05:03,456 --> 04:05:04,000\r\n面料\r\n有弹力"));
        assert!(encode(&json!([{"text":"bad","time":{"start_ms":12,"end_ms":3}}])).is_err());
    }
    #[test]
    fn srt_resume_preserves_user_edits_and_does_not_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let rows = json!([{"time":{"start_ms":0,"end_ms":1234},"text":"蓝色"}]);
        let user = tmp.path().join("01 样例.srt");
        fs::write(&user, "我改过的字幕").unwrap();
        save(tmp.path(), 0, "样例.mp4", &rows).unwrap();
        save(tmp.path(), 0, "样例.mp4", &rows).unwrap();
        assert_eq!(fs::read_to_string(user).unwrap(), "我改过的字幕");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}
