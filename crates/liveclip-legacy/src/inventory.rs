use std::fs;
use std::path::Path;

use liveclip_service::{ErrorCode, LegacyCompatibility, LegacyRecord, TaskResult};
use serde_json::json;

use crate::{
    error, issue, record,
    sanitize::{is_video, relative_join, safe_component, scoped_directories},
    snapshot::is_link,
};

pub(crate) const LOCATIONS: [&str; 6] = [
    "videos",
    "data/recorder/recording-sessions",
    "data/recorder/recording-metadata",
    "data/projects",
    "data/transcript-cache",
    "models",
];

pub(crate) fn enumerate(root: &Path, records: &mut Vec<LegacyRecord>) -> TaskResult<()> {
    for location in LOCATIONS {
        if let Err(err) = scoped_directories(root, location) {
            let kind = if err.kind() == std::io::ErrorKind::NotFound {
                LegacyCompatibility::MissingReference
            } else {
                LegacyCompatibility::Quarantined
            };
            records.push(issue(
                location,
                location,
                kind,
                "目录缺失、不可访问或含重解析点",
            ));
            continue;
        }
        let mut pending = vec![location.to_owned()];
        let mut visited = 0;
        while let Some(relative) = pending.pop() {
            let Ok(_guards) = scoped_directories(root, &relative) else {
                records.push(issue(
                    location,
                    &relative,
                    LegacyCompatibility::Quarantined,
                    "枚举期间目录状态变化",
                ));
                continue;
            };
            let entries = fs::read_dir(root.join(&relative))
                .map_err(|_| error(ErrorCode::StorageBusy, "旧资料目录当前不可枚举", true))?;
            for entry in entries {
                visited += 1;
                if visited > 100_000 {
                    return Err(error(
                        ErrorCode::CapabilityUnavailable,
                        "旧资料目录超出单次预览上限",
                        false,
                    ));
                }
                let entry =
                    entry.map_err(|_| error(ErrorCode::StorageBusy, "旧资料目录枚举中断", true))?;
                let name = entry.file_name();
                let Some(name) = name.to_str().filter(|s| safe_component(s)) else {
                    records.push(issue(
                        location,
                        &relative,
                        LegacyCompatibility::Unsupported,
                        "名称不可识别或属于敏感位置",
                    ));
                    continue;
                };
                let path = relative_join(&relative, name)
                    .to_string_lossy()
                    .replace('\\', "/");
                let meta = entry
                    .path()
                    .symlink_metadata()
                    .map_err(|_| error(ErrorCode::StorageBusy, "旧资料目录内容发生变化", true))?;
                if is_link(&meta) {
                    records.push(issue(
                        location,
                        &path,
                        LegacyCompatibility::Quarantined,
                        "跳过重解析点",
                    ));
                } else if meta.is_dir() {
                    if path.matches('/').count() >= 40 {
                        return Err(error(
                            ErrorCode::CapabilityUnavailable,
                            "旧资料目录层级超出预览上限",
                            false,
                        ));
                    }
                    pending.push(path);
                } else if meta.is_file()
                    && location == "videos"
                    && is_video(&path)
                    && meta.len() > 0
                {
                    records.push(record(location, &path, "reference-v1",
                        json!({"relative_path": path, "size": meta.len(), "verification": "pending"}), Vec::new()));
                } else {
                    let reason = match location {
                        "models" => "模型需要发行白名单长度和 SHA-256 校验",
                        "data/transcript-cache" => "历史缓存需要核对媒体与引擎身份",
                        "data/projects" => "项目清单和媒体指纹尚待解析核对",
                        _ => "仅枚举，文件用途或封片状态待核对",
                    };
                    records.push(issue(
                        location,
                        &path,
                        LegacyCompatibility::Unsupported,
                        reason,
                    ));
                }
            }
        }
    }
    Ok(())
}
