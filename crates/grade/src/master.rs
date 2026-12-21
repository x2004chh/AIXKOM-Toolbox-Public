use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io, path::Path};

fn snapshot(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(snapshot).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|k| format!("{}: {}", json!(k), snapshot(&map[k])))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Value::Number(n) if n.is_f64() => {
            let s = format!("{:?}", n.as_f64().unwrap_or_default());
            if let Some((m, e)) = s.split_once('e')
                && let Ok(power) = e.parse::<i32>()
            {
                return format!("{m}e{power:+03}");
            }
            s
        }
        _ => value.to_string(),
    }
}

pub fn key(path: &Path, id: &str, settings: &Value) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    hash.update(snapshot(&json!(["lightcraft-0.21.1", id, settings])).as_bytes());
    Ok(format!("{:x}", hash.finalize()))
}

pub fn valid_png(path: &Path, size: (u32, u32)) -> bool {
    use image::{ImageFormat, ImageReader};
    ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .ok()
        .filter(|r| r.format() == Some(ImageFormat::Png))
        .and_then(|r| r.decode().ok())
        .is_some_and(|i| (i.width(), i.height()) == size)
}

pub fn save_metadata(path: &Path, metadata: &Value) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, metadata)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
