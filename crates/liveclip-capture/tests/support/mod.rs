use liveclip_capture::Tools;
use std::path::{Path, PathBuf};

// ---- 媒体工具定位（L11c-2b3）：只从环境变量取，不回落到任何默认目录 ----

/// 红线根：工具路径等于或位于其下一律拒绝。红线根字符串只出现在这份清单里。
const FORBIDDEN_ROOTS: [&str; 4] = [
    r"E:\LiveClipStudio",
    r"E:\直播素材",
    r"E:\直播回放下载",
    r"C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱",
];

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

/// 沿用 `AIXKOM_L3_PHASE2_MEDIA_TOOLS`（目录），未设置时 panic，不回落。原来不做哈希，这里也不补
/// （首个调用方会在计时用例里多出约 2 s 的 debug 哈希），指纹由 check-guarded 预检核对。
pub fn media_tools() -> Tools {
    const KEY: &str = "AIXKOM_L3_PHASE2_MEDIA_TOOLS";
    let root = PathBuf::from(std::env::var_os(KEY).unwrap_or_else(|| {
        panic!(
            "未设置 {KEY}：请通过 tools/dev/check-guarded.ps1 -MediaToolsDirectory <获批工具目录> 运行，\
             或手工把 {KEY} 设为获批工具目录（含 ffmpeg.exe、ffprobe.exe）的绝对路径\
             （L11c-2b3：不再回落到任何默认目录）"
        )
    }));
    refuse_forbidden(&root);
    let canonical = root
        .canonicalize()
        .unwrap_or_else(|error| panic!("{KEY}={} 无法解析：{error}", root.display()));
    refuse_forbidden(&canonical);
    Tools {
        ffmpeg: root.join("ffmpeg.exe"),
        ffprobe: root.join("ffprobe.exe"),
    }
}
