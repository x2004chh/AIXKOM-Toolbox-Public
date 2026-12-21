//! L11a release pin embedding.
//!
//! Only `packaging/rust/release-pins.json` at its fixed in-repository path is read, and only when
//! the `release-pins` feature is enabled. No environment variable or caller-supplied path selects
//! the file, and nothing is read at run time: the validated values are compiled into the crate.
//! The JSON subset parser uses std only so the lock file does not change.
//!
//! Schema 1: `artifacts` holds all four kinds; `omitted` is not allowed.
//! Schema 2 (L11b-2): `artifacts` plus an optional `omitted` array whose entries are exactly
//! `{kind, reason, approval}` (non-blank strings). Every kind appears exactly once across both;
//! `ffmpeg`/`ffprobe` can never be omitted and `speech_worker`/`speech_model` only together.
//! `packaging/rust/archive.py` applies the same rules.
use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

const PINS: &str = "../../packaging/rust/release-pins.json";
const MAX_BYTES: u64 = 1 << 20;
/// (kind, fixed install-relative path, origin). Mirrors `ArtifactKind::location` in the host.
const KINDS: [(&str, &str, &str); 4] = [
    ("ffmpeg", "runtime/liveclip/bin/ffmpeg.exe", "external"),
    ("ffprobe", "runtime/liveclip/bin/ffprobe.exe", "external"),
    (
        "speech_worker",
        "runtime/liveclip/bin/liveclip-asr-worker.exe",
        "build",
    ),
    (
        "speech_model",
        "runtime/liveclip/models/whisper/ggml-model.bin",
        "external",
    ),
];
const REQUIRED: [&str; 7] = [
    "kind", "path", "bytes", "sha256", "origin", "source", "approval",
];
const OPTIONAL: [&str; 2] = ["version", "license"];
/// Schema 2 `omitted` entries carry exactly these fields.
const OMITTED_KEYS: [&str; 3] = ["kind", "reason", "approval"];
/// Only the speech pair may be omitted, and only together (KINDS[2] and KINDS[3]).
const OMITTABLE: [&str; 2] = ["speech_worker", "speech_model"];
const EMPTY: &str = "pub const RELEASE_PINS: &[ReleasePin] = &[];\n\
                     pub const RELEASE_OMITTED: &[&str] = &[];\n\
                     pub const RELEASE_OMITTED_REASONS: &[&str] = &[];\n";

fn main() -> ExitCode {
    println!("cargo:rerun-if-changed=build.rs");
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("release_pins.rs");
    let code = if env::var_os("CARGO_FEATURE_RELEASE_PINS").is_none() {
        Ok(EMPTY.to_owned())
    } else {
        let file = PathBuf::from(
            env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"),
        )
        .join(PINS);
        println!("cargo:rerun-if-changed={}", file.display());
        load(&file).map_err(|message| format!("packaging/rust/release-pins.json：{message}"))
    };
    match code {
        Ok(code) => {
            fs::write(&out, code).expect("write generated release pins");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!(
                "error: release-pins 校验失败。release-bundle 构建需要完整且已批准的 \
                 packaging/rust/release-pins.json（四项 pin，或 schema 2 的两项外部 pin \
                 加完整剔除声明），不降级为空清单。"
            );
            eprintln!("error: {message}");
            println!("cargo:warning=release-pins: {message}");
            ExitCode::FAILURE
        }
    }
}

struct Pin {
    kind: &'static str,
    path: &'static str,
    bytes: u64,
    sha256: [u8; 32],
}

fn load(file: &Path) -> Result<String, String> {
    let metadata =
        fs::metadata(file).map_err(|error| format!("文件不存在或无法读取（{error}）"))?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err("不是普通文件，或超过 1 MiB".into());
    }
    let text = fs::read_to_string(file).map_err(|error| format!("无法按 UTF-8 读取（{error}）"))?;
    let root = Parser::parse(&text)?;
    let top = object(&root, "顶层")?;
    only_keys(top, &["schema", "artifacts", "omitted"], "顶层")?;
    let schema = match field(top, "schema") {
        Some(Json::Number(number)) if number == "1" => 1,
        Some(Json::Number(number)) if number == "2" => 2,
        _ => return Err("schema 必须为 1 或 2".into()),
    };
    if schema == 1 && field(top, "omitted").is_some() {
        return Err("schema 1 不允许 omitted（剔除声明需要 schema 2）".into());
    }
    let Some(Json::Array(items)) = field(top, "artifacts") else {
        return Err("artifacts 必须为数组".into());
    };
    let mut pins: [Option<Pin>; 4] = std::array::from_fn(|_| None);
    for (index, item) in items.iter().enumerate() {
        let label = format!("artifacts[{index}]");
        let entry = object(item, &label)?;
        let allowed: Vec<&str> = REQUIRED.iter().chain(OPTIONAL.iter()).copied().collect();
        only_keys(entry, &allowed, &label)?;
        for key in REQUIRED {
            if field(entry, key).is_none() {
                return Err(format!("{label} 缺少必填字段 {key}"));
            }
        }
        let kind = string(entry, "kind", &label)?;
        let slot = KINDS
            .iter()
            .position(|(known, _, _)| *known == kind)
            .ok_or_else(|| format!("{label}.kind 未知：{kind}"))?;
        let (kind, fixed, origin) = KINDS[slot];
        if pins[slot].is_some() {
            return Err(format!("{label}.kind 重复：{kind}"));
        }
        let path = string(entry, "path", &label)?;
        check_path(path).map_err(|error| format!("{label}.path {error}"))?;
        if path != fixed {
            return Err(format!("{label}.path 必须为 {fixed}"));
        }
        let bytes = match field(entry, "bytes") {
            Some(Json::Number(number)) => parse_bytes(number),
            _ => None,
        }
        .ok_or_else(|| format!("{label}.bytes 必须是大于 0 的整数"))?;
        let sha256 = parse_sha256(string(entry, "sha256", &label)?)
            .ok_or_else(|| format!("{label}.sha256 必须是 64 位大写十六进制"))?;
        if string(entry, "origin", &label)? != origin {
            return Err(format!("{label}.origin 对 {kind} 必须为 {origin}"));
        }
        for key in ["source", "approval"] {
            if string(entry, key, &label)?.trim().is_empty() {
                return Err(format!("{label}.{key} 不能为空"));
            }
        }
        for key in OPTIONAL {
            if field(entry, key).is_some() {
                string(entry, key, &label)?;
            }
        }
        pins[slot] = Some(Pin {
            kind,
            path: fixed,
            bytes,
            sha256,
        });
    }
    let reasons = omissions(field(top, "omitted"), &pins)?;
    let mut code = String::from("pub const RELEASE_PINS: &[ReleasePin] = &[\n");
    let mut omitted_kinds = Vec::new();
    let mut omitted_reasons = Vec::new();
    for ((pin, reason), (kind, _, _)) in pins.iter().zip(&reasons).zip(KINDS) {
        match (pin, reason) {
            (Some(pin), None) => {
                let _ = writeln!(
                    code,
                    "    ReleasePin {{ kind: {:?}, path: {:?}, bytes: {}, sha256: {:?} }},",
                    pin.kind, pin.path, pin.bytes, pin.sha256
                );
            }
            (None, Some(reason)) => {
                omitted_kinds.push(kind);
                omitted_reasons.push(reason.as_str());
            }
            _ => return Err(format!("缺少 {kind} 的 pin，且未在 omitted 中声明剔除")),
        }
    }
    code.push_str("];\n");
    let _ = writeln!(
        code,
        "pub const RELEASE_OMITTED: &[&str] = &{omitted_kinds:?};"
    );
    let _ = writeln!(
        code,
        "pub const RELEASE_OMITTED_REASONS: &[&str] = &{omitted_reasons:?};"
    );
    Ok(code)
}

/// Schema 2 `omitted`, checked against the pins already read from `artifacts`. Returns the
/// reason per KINDS slot.
fn omissions(value: Option<&Json>, pins: &[Option<Pin>; 4]) -> Result<[Option<String>; 4], String> {
    let mut reasons: [Option<String>; 4] = std::array::from_fn(|_| None);
    let items = match value {
        None => return Ok(reasons),
        Some(Json::Array(items)) => items,
        Some(_) => return Err("omitted 必须为数组".into()),
    };
    for (index, item) in items.iter().enumerate() {
        let label = format!("omitted[{index}]");
        let entry = object(item, &label)?;
        only_keys(entry, &OMITTED_KEYS, &label)?;
        for key in OMITTED_KEYS {
            if field(entry, key).is_none() {
                return Err(format!("{label} 缺少必填字段 {key}"));
            }
            if string(entry, key, &label)?.trim().is_empty() {
                return Err(format!("{label}.{key} 不能为空"));
            }
        }
        let kind = string(entry, "kind", &label)?;
        let slot = KINDS
            .iter()
            .position(|(known, _, _)| *known == kind)
            .ok_or_else(|| format!("{label}.kind 未知：{kind}"))?;
        if !OMITTABLE.contains(&kind) {
            return Err(format!("{label}.kind {kind} 不得剔除"));
        }
        if pins[slot].is_some() {
            return Err(format!(
                "{label}.kind {kind} 已在 artifacts 中出现，不能同时声明剔除"
            ));
        }
        if reasons[slot].is_some() {
            return Err(format!("{label}.kind 重复：{kind}"));
        }
        reasons[slot] = Some(string(entry, "reason", &label)?.to_owned());
    }
    if reasons[2].is_some() != reasons[3].is_some() {
        return Err("speech_worker 与 speech_model 只能一起剔除，不能只剔除一项".into());
    }
    Ok(reasons)
}

fn check_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.starts_with('/') || path.contains(['\\', ':']) {
        return Err("必须是安装根下以 / 分隔的相对路径，不能是绝对路径");
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("不能含空段、. 或 ..");
    }
    Ok(())
}

fn parse_bytes(number: &str) -> Option<u64> {
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse::<u64>().ok().filter(|bytes| *bytes > 0)
}

fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let digits = text.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let nibble = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    let mut out = [0; 32];
    for (slot, pair) in out.iter_mut().zip(digits.chunks(2)) {
        *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(out)
}

/// Booleans and null are accepted by the grammar but carry no pin data.
enum Json {
    Null,
    Bool,
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

fn object<'a>(value: &'a Json, label: &str) -> Result<&'a [(String, Json)], String> {
    match value {
        Json::Object(fields) => Ok(fields),
        _ => Err(format!("{label} 必须是对象")),
    }
}

fn field<'a>(fields: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn string<'a>(fields: &'a [(String, Json)], key: &str, label: &str) -> Result<&'a str, String> {
    match field(fields, key) {
        Some(Json::String(text)) => Ok(text),
        _ => Err(format!("{label}.{key} 必须是字符串")),
    }
}

fn only_keys(fields: &[(String, Json)], allowed: &[&str], label: &str) -> Result<(), String> {
    match fields
        .iter()
        .find(|(name, _)| !allowed.contains(&name.as_str()))
    {
        Some((name, _)) => Err(format!("{label} 含未定义字段 {name}")),
        None => Ok(()),
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn parse(text: &'a str) -> Result<Json, String> {
        let mut parser = Self {
            text: text.strip_prefix('\u{feff}').unwrap_or(text),
            at: 0,
            depth: 0,
        };
        let value = parser.value()?;
        parser.space();
        if parser.at != parser.text.len() {
            return Err(parser.error("JSON 末尾有多余内容"));
        }
        Ok(value)
    }

    fn error(&self, message: &str) -> String {
        format!("JSON 第 {} 字节：{message}", self.at)
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let matched = self.peek() == Some(byte);
        if matched {
            self.at += 1;
        }
        matched
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn value(&mut self) -> Result<Json, String> {
        self.space();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') => self.literal("true", Json::Bool),
            Some(b'f') => self.literal("false", Json::Bool),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.error("应为 JSON 值")),
        }
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 32 {
            return Err(self.error("嵌套过深"));
        }
        self.at += 1;
        self.space();
        Ok(())
    }

    fn object(&mut self) -> Result<Json, String> {
        self.enter()?;
        let mut fields: Vec<(String, Json)> = Vec::new();
        if !self.eat(b'}') {
            loop {
                self.space();
                if self.peek() != Some(b'"') {
                    return Err(self.error("应为字段名"));
                }
                let key = self.string()?;
                if fields.iter().any(|(name, _)| *name == key) {
                    return Err(self.error(&format!("字段重复：{key}")));
                }
                self.space();
                if !self.eat(b':') {
                    return Err(self.error("应为 :"));
                }
                let value = self.value()?;
                fields.push((key, value));
                self.space();
                if self.eat(b'}') {
                    break;
                }
                if !self.eat(b',') {
                    return Err(self.error("应为 , 或 }"));
                }
            }
        }
        self.depth -= 1;
        Ok(Json::Object(fields))
    }

    fn array(&mut self) -> Result<Json, String> {
        self.enter()?;
        let mut items = Vec::new();
        if !self.eat(b']') {
            loop {
                items.push(self.value()?);
                self.space();
                if self.eat(b']') {
                    break;
                }
                if !self.eat(b',') {
                    return Err(self.error("应为 , 或 ]"));
                }
            }
        }
        self.depth -= 1;
        Ok(Json::Array(items))
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.error("无效字面量"))
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        self.eat(b'-');
        if !self.eat(b'0') && self.digits() == 0 {
            return Err(self.error("无效数字"));
        }
        if self.eat(b'.') && self.digits() == 0 {
            return Err(self.error("无效小数"));
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return Err(self.error("无效指数"));
            }
        }
        Ok(Json::Number(self.text[start..self.at].to_owned()))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| self.error("无效 \\u 转义"))?;
        let value = u32::from_str_radix(digits, 16).map_err(|_| self.error("无效 \\u 转义"))?;
        self.at += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(self.error("字符串未结束"));
            };
            match byte {
                b'"' => {
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.at += 1;
                    let escape = self.peek().ok_or_else(|| self.error("转义未结束"))?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let high = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&high) {
                                if !(self.eat(b'\\') && self.eat(b'u')) {
                                    return Err(self.error("代理对不完整"));
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return Err(self.error("代理对不完整"));
                                }
                                0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                            } else {
                                high
                            };
                            out.push(
                                char::from_u32(code)
                                    .ok_or_else(|| self.error("无效 Unicode 转义"))?,
                            );
                        }
                        _ => return Err(self.error("无效转义")),
                    }
                }
                0x00..=0x1f => return Err(self.error("字符串含控制字符")),
                _ => {
                    let next = self.text[self.at..].chars().next().unwrap_or_default();
                    out.push(next);
                    self.at += next.len_utf8();
                }
            }
        }
    }
}
