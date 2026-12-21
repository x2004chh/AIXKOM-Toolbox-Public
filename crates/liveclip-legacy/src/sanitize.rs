use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use url::Url;

use crate::{
    canonical_hash,
    snapshot::{guarded_directory, is_link},
};

pub(crate) type Object = Map<String, Value>;
pub(crate) const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "ts", "mkv", "mov", "flv", "webm", "avi", "m4v"];

pub(crate) fn identifier(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.:".contains(&c))
        && !s.contains(".."))
    .then_some(s)
}

pub(crate) fn text(s: &str) -> Option<&str> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    (!s.is_empty()
        && s.len() <= 4096
        && !s.chars().any(char::is_control)
        && ![
            "http://",
            "https://",
            "cookie=",
            "cookie:",
            "authorization:",
            "bearer ",
            "token=",
            "api_key",
            "api-key",
            "password=",
            "x-bogus",
            "msToken",
            "sessionid=",
        ]
        .iter()
        .any(|pattern| lower.contains(&pattern.to_ascii_lowercase())))
    .then_some(s)
}

pub(crate) fn allowed(value: &Value, candidates: &[&str]) -> Option<Value> {
    candidates.contains(&value.as_str()?).then(|| value.clone())
}

pub(crate) fn safe_number(value: &Value) -> Option<Value> {
    let n = value.as_f64()?;
    (n.is_finite() && n >= 0.0 && n <= SAFE_INTEGER as f64).then(|| value.clone())
}

pub(crate) fn safe_uint(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= SAFE_INTEGER)
}

pub(crate) fn boolean(value: &Value) -> Option<Value> {
    match value {
        Value::Bool(_) => Some(value.clone()),
        v if v.as_i64() == Some(0) => Some(Value::Bool(false)),
        v if v.as_i64() == Some(1) => Some(Value::Bool(true)),
        _ => None,
    }
}

pub(crate) fn iso(value: &Value) -> Option<Value> {
    let s = value.as_str()?;
    let b = s.as_bytes();
    if b.len() < 20 || b.len() > 30 || !s.ends_with('Z') {
        return None;
    }
    for (index, c) in b[..b.len() - 1].iter().copied().enumerate() {
        let valid = match index {
            4 | 7 => c == b'-',
            10 => c == b'T',
            13 | 16 => c == b':',
            19 => c == b'.',
            _ => c.is_ascii_digit(),
        };
        if !valid {
            return None;
        }
    }
    Some(value.clone())
}

pub(crate) fn epoch(value: &Value) -> Option<Value> {
    safe_uint(value)?
        .checked_mul(1000)
        .filter(|n| *n <= SAFE_INTEGER)
        .map(Value::from)
}

pub(crate) fn is_video(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

pub(crate) fn safe_component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("");
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.ends_with([' ', '.'])
        && !name
            .chars()
            .any(|c| c.is_control() || ":?*\"<>|/\\%".contains(c))
        && !matches!(stem, "con" | "prn" | "aux" | "nul")
        && !["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|d| {
                matches!(
                    d,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
        && ![
            "cookie",
            "token",
            "session storage",
            "local storage",
            "browser",
            "wechat",
            "credential",
            "authorization",
            "login",
            "password",
            "indexeddb",
            "local state",
        ]
        .iter()
        .any(|word| lower.contains(word))
}

/// Check every component individually. A link or inaccessible component
/// never becomes a usable reference or an enumeration traversal target.
pub(crate) fn scoped_directories(root: &Path, relative: &str) -> io::Result<Vec<File>> {
    let mut path = root.to_path_buf();
    let mut guards = Vec::new();
    for part in relative.split('/') {
        if !safe_component(part) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe path component",
            ));
        }
        path.push(part);
        guards.push(guarded_directory(&path)?);
    }
    Ok(guards)
}

pub(crate) fn scoped_type(root: &Path, relative: &str, directory: bool) -> bool {
    if directory {
        return scoped_directories(root, relative).is_ok();
    }
    let Some((parent, _)) = relative.rsplit_once('/') else {
        return false;
    };
    let Ok(_guards) = scoped_directories(root, parent) else {
        return false;
    };
    fs::symlink_metadata(root.join(relative)).is_ok_and(|meta| meta.is_file() && !is_link(&meta))
}

pub(crate) struct Sanitizer<'a> {
    pub root: &'a Path,
    pub missing: Vec<String>,
    pub unexplained_evidence: usize,
}

impl<'a> Sanitizer<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            missing: Vec::new(),
            unexplained_evidence: 0,
        }
    }

    pub fn reference(&mut self, value: &Value, directory: bool) -> Option<Value> {
        let raw = value.as_str().filter(|s| !s.is_empty() && s.len() < 4096)?;
        let normalized = raw.replace('\\', "/");
        let root = self.root.to_str()?.replace('\\', "/");
        let lower = normalized.to_ascii_lowercase();
        let prefix = format!("{}/", root.trim_end_matches('/').to_ascii_lowercase());
        let rel = if lower.starts_with(&prefix) {
            &normalized[prefix.len()..]
        } else {
            &normalized
        };
        let parts_are_safe = rel.split('/').all(safe_component);
        let is_scoped = [
            "videos",
            "data/recorder/recording-sessions",
            "data/recorder/recording-metadata",
            "data/projects",
            "data/transcript-cache",
        ]
        .iter()
        .any(|base| {
            rel.eq_ignore_ascii_case(base)
                || rel.to_ascii_lowercase().starts_with(&format!("{base}/"))
        });
        if !parts_are_safe || !is_scoped || (!directory && !is_video(rel)) {
            let id = canonical_hash(value);
            let label = format!("外部或不受支持的引用 {}", &id[..16]);
            self.missing.push(label.clone());
            return Some(json!({"rebind": label}));
        }
        if !scoped_type(self.root, rel, directory) {
            self.missing.push(rel.to_owned());
        }
        Some(json!({"relative_path": rel}))
    }

    pub fn references(&mut self, value: &Value) -> Option<Value> {
        array(value, |v| self.reference(v, false))
    }
}

pub(crate) fn array(value: &Value, mut map: impl FnMut(&Value) -> Option<Value>) -> Option<Value> {
    let items = value.as_array()?;
    if items.len() > 100_000 {
        return None;
    }
    Some(Value::Array(items.iter().filter_map(&mut map).collect()))
}

pub(crate) fn pick(
    value: &Value,
    fields: &[&str],
    clean: impl Fn(&Value) -> Option<Value>,
    out: &mut Object,
) {
    for &field in fields {
        if let Some(safe) = clean(&value[field]) {
            out.insert(field.to_owned(), safe);
        }
    }
}

pub(crate) fn string(value: &Value) -> Option<Value> {
    text(value.as_str()?).map(Value::from)
}

pub(crate) fn id(value: &Value) -> Option<Value> {
    identifier(value.as_str()?).map(Value::from)
}

pub(crate) fn strings(value: &Value) -> Option<Value> {
    array(value, string)
}

pub(crate) fn ids(value: &Value) -> Option<Value> {
    array(value, id)
}

pub(crate) fn fingerprint(value: &Value) -> Option<Value> {
    let s = value.as_str()?;
    (s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| Value::from(s.to_ascii_lowercase()))
}

pub(crate) fn list_json(value: &Value) -> Option<Value> {
    if value.is_array() {
        return Some(value.clone());
    }
    let list: Value = serde_json::from_str(value.as_str()?).ok()?;
    list.is_array().then_some(list)
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_digit())
}

fn route_identity(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

pub(crate) fn public_room(raw: &str, platform: &str) -> Option<(&'static str, String)> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "https" | "http") || url.port().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path().trim_matches('/');
    let (provider, room) = match host {
        "live.douyin.com" => {
            let mut ids = url.query_pairs().filter(|(key, _)| key == "web_rid");
            let room = if let Some((_, id)) = ids.next() {
                if ids.next().is_some() || !digits(&id) {
                    return None;
                }
                id.into_owned()
            } else {
                let id = path.strip_prefix("live/").unwrap_or(path);
                if !digits(id) {
                    return None;
                }
                id.to_owned()
            };
            ("douyin", room)
        }
        "www.douyin.com" if path.strip_prefix("user/").is_some_and(route_identity) => {
            ("douyin", path.to_owned())
        }
        "live.bilibili.com" if digits(path) => ("bilibili", path.to_owned()),
        "live.kuaishou.com" if path.strip_prefix("u/").is_some_and(route_identity) => {
            ("kuaishou", path.to_owned())
        }
        "www.huya.com" if route_identity(path) => ("huya", path.to_owned()),
        "www.douyu.com" if digits(path) => ("douyu", path.to_owned()),
        _ => return None,
    };
    (platform.is_empty() || platform == provider)
        .then(|| (provider, format!("https://{host}/{room}")))
}

pub(crate) fn article_number(value: &Value) -> Option<Value> {
    let s = value.as_str()?;
    let lower = s.to_ascii_lowercase();
    if [
        "-",
        "--",
        "无",
        "暂无",
        "无货号",
        "未知",
        "不详",
        "其他",
        "其它",
        "n/a",
        "null",
    ]
    .contains(&lower.as_str())
    {
        return None;
    }
    (s.len() <= 128
        && !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || " ._-/".contains(c)))
    .then(|| value.clone())
}

pub(crate) fn evidence(value: &Value, number: &Value) -> Option<Value> {
    let field = allowed(&value["field"], &["货号", "商品货号", "产品货号"])?;
    if &value["value"] != number {
        return None;
    }
    // Use only official evidence origins. Paths and query components can
    // embed signing material and are not needed as migration proof.
    let url = Url::parse(value["url"].as_str()?).ok()?;
    let host = url.host_str()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.port().is_some()
        || !["douyin.com", "jinritemai.com", "snssdk.com"]
            .iter()
            .any(|base| host == *base || host.ends_with(&format!(".{base}")))
        || value["path"].as_str().is_none_or(str::is_empty)
    {
        return None;
    }
    Some(json!({"field": field, "value": number, "url": format!("https://{host}")}))
}

pub(crate) fn relative_join(parent: &str, name: &str) -> PathBuf {
    Path::new(parent).join(name)
}
