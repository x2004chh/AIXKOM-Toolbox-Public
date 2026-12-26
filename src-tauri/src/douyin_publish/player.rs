//! Read-only, short-lived range URLs for videos already admitted into the publisher.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tauri_plugin_aixkom_assets::liveclip_preview::{LiveClipPreview, PreviewTicket, VideoFormat};

static SERVER: OnceLock<LiveClipPreview> = OnceLock::new();
static TICKETS: Mutex<Vec<PreviewTicket>> = Mutex::new(Vec::new());
static CONVERT: Mutex<()> = Mutex::new(());
pub(super) fn origin() -> Option<String> {
    let server = LiveClipPreview::bind(
        crate::liveclip_desktop::WEBVIEW_ORIGIN,
        Duration::from_secs(300),
    )
    .ok()?;
    let addr = server.address();
    SERVER.set(server).ok()?;
    Some(format!("http://{addr}"))
}

pub(crate) fn cache_info(root:&Path, clear:bool)->Result<Value,String>{
    use std::os::windows::fs::MetadataExt;
    let _guard=CONVERT.try_lock().map_err(|_|"预览正在转换，请稍后操作")?;
    let tickets=TICKETS.lock().map_err(|_|"预览服务繁忙")?;
    if clear && !tickets.is_empty(){return Err("请先关闭视频预览".into())}
    let mut path=root.to_owned();
    for part in ["douyin-publish","video-preview-v1"]{
        path.push(part);
        match fs::symlink_metadata(&path){
            Ok(m) if m.is_dir() && m.file_attributes() & 1024 == 0=>(),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>return Ok(json!({"bytes":0,"count":0})),
            _=>return Err("缓存路径异常，已停止".into())
        }
    }
    let (mut count,mut bytes)=(0,0u64);
    let (mut removed,mut skipped,mut failed,mut freed)=(0,0,0,0u64);
    for entry in fs::read_dir(path).map_err(|_|"无法检查预览缓存")?{
        let Ok(entry)=entry else{failed+=1;continue};let p=entry.path();
        if p.extension().is_none_or(|x|x!="mp4") || !p.file_stem().and_then(|s|s.to_str()).is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit())){skipped+=1;continue}
        let Ok(m)=fs::symlink_metadata(&p) else{failed+=1;continue};
        if !m.is_file() || m.file_attributes() & 1024 != 0 {skipped+=1;continue}
        if clear {if fs::remove_file(&p).is_ok(){removed+=1;freed+=m.len();continue}else{failed+=1}}
        count+=1;
        bytes+=m.len();
    }
    let available=media_process::PublicationParent::open(root).and_then(|dir|dir.directory()).and_then(|dir|dir.disk_space()).ok().map(|s|s.caller_available_bytes);
    Ok(json!({"bytes":bytes,"count":count,"removed":removed,"skipped":skipped,"failed":failed,"freed":freed,"available":available}))
}

#[test]
fn preview_cleanup_preserves_unrelated_files(){
    let dir=tempfile::tempdir().unwrap();
    let p=dir.path().join("douyin-publish/video-preview-v1");
    fs::create_dir_all(&p).unwrap();
    for f in ["a".repeat(64)+".mp4","z".repeat(64)+".mp4","source.mov".into(),"video.mp4".into()]{
        fs::write(p.join(f),"1234").unwrap();
    }
    assert_eq!(cache_info(dir.path(),false).unwrap()["bytes"],4);
    assert_eq!(cache_info(dir.path(),true).unwrap()["count"],0);
    assert_eq!(fs::read_dir(p).unwrap().count(),3);
}

fn trim(dir: &Path, keep: &Path) {
    let mut sizes = vec![];
    if let Ok(entries) = fs::read_dir(dir) {
        for f in entries.flatten() {
            let path = f.path();
            if path.extension().is_none_or(|s| s != "mp4")
                || path.file_stem().is_none_or(|s| s.len() != 64)
            {
                continue;
            }
            if let Ok(meta) = f.metadata() {
                sizes.push((
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    path,
                    meta.len(),
                ));
            }
        }
    }
    sizes.sort_by_key(|t| std::cmp::Reverse(t.0));
    let mut total = 0;
    for (time, path, size) in sizes {
        total += size;
        if path != keep
            && (total > 1024 * 1024 * 1024 || time.elapsed().is_ok_and(|t| t.as_secs() > 7 * 86400))
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn source(path: &Path, before: &str, force: bool, warm: bool) -> R<Option<PathBuf>> {
    let input = path.to_str().ok_or("文件名无效")?;
    if !matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "mp4" | "m4v" | "mov" | "webm"
    ) || !path.is_file()
    {
        return Err("找不到原片".into());
    }
    let cache = home().join("video-preview-v1");
    let key = format!(
        "{:x}",
        Sha256::digest(format!("{input}\0{before}").as_bytes())
    );
    let out = cache.join(format!("{key}.mp4"));
    if out.is_file() {
        return Ok(Some(out));
    }
    let raw = exec(
        &live().join("bin/ffprobe.exe"),
        &[
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-show_entries",
            "stream=codec_type,codec_name,width,height,pix_fmt:format=duration",
            "-of",
            "json",
            input,
        ],
        15,
    )?;
    let info: Value = serde_json::from_str(&raw)?;
    let streams = info["streams"].as_array().ok_or("缺少媒体信息")?;
    let video = streams
        .iter()
        .find(|v| v["codec_type"] == "video")
        .ok_or("未找到视频")?;
    let width = video["width"].as_u64().unwrap_or(0);
    let height = video["height"].as_u64().unwrap_or(0);
    if !force
        && video["codec_name"] == "h264"
        && video["pix_fmt"] == "yuv420p"
        && width.max(height) <= 1920
        && streams
            .iter()
            .filter(|v| v["codec_type"] == "audio")
            .all(|v| v["codec_name"] == "aac")
    {
        return Ok(Some(path.into()));
    }
    if warm
        && (info["format"]["duration"]
            .as_str()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(999.)
            > 180.)
    {
        return Ok(None);
    }
    let _slot = if warm {
        let Ok(slot) = CONVERT.try_lock() else {
            return Ok(None);
        };
        slot
    } else {
        CONVERT.lock().map_err(|_| "转换器暂不可用")?
    };
    if out.is_file() {
        return Ok(Some(out));
    }
    if stamp(path)? != before {
        return Err("文件已变更".into());
    }
    fs::create_dir_all(&cache)?;
    let work = tempfile::tempdir_in(&cache)?;
    let tmp = work.path().join("preview.mp4");
    let dims = if height > width {
        "720:1280"
    } else {
        "1280:720"
    };
    for hardware in [true, false] {
        let mut args = vec![
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-threads",
            "2",
            "-filter_threads",
            "2",
        ];
        if hardware {
            args.extend(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"])
        }
        args.extend([
            "-protocol_whitelist",
            "file",
            "-i",
            input,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
        ]);
        let filter = if hardware {
            format!(
                "fps=30,scale_cuda={dims}:force_original_aspect_ratio=decrease:force_divisible_by=2:format=nv12"
            )
        } else {
            format!(
                "fps=30,scale={dims}:force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p"
            )
        };
        args.extend(["-vf", &filter]);
        if hardware {
            args.extend(["-c:v", "h264_nvenc", "-preset", "p2", "-b:v", "2600k"])
        } else {
            args.extend([
                "-c:v", "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "23",
            ])
        }
        args.extend([
            "-g",
            "30",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-movflags",
            "+faststart",
            tmp.to_str().ok_or("预览路径无效")?,
        ]);
        if exec(&live().join("bin/ffmpeg.exe"), &args, 300).is_ok()
            && tmp.metadata().is_ok_and(|m| m.len() > 0)
        {
            if stamp(path)? != before {
                return Err("文件已变更".into());
            }
            fs::rename(&tmp, &out)?;
            trim(&cache, &out);
            return Ok(Some(out));
        }
    }
    Err("无法生成预览".into())
}

pub(super) fn request(module: &Publisher, v: &Value) -> Result<Value, String> {
    let server = SERVER.get().ok_or("本地播放器未就绪，请重启工具箱")?;
    let op = text(v, "action");
    if op == "closeplayer" {
        let url = text(v, "url");
        let mut tickets = TICKETS.lock().map_err(|_| "预览服务繁忙")?;
        tickets.retain(|t| {
            if t.url() == url {
                server.revoke(t);
                false
            } else {
                true
            }
        });
        return Ok(Value::Null);
    }
    let id = v["id"].as_u64().ok_or("视频编号无效")?;
    let (path, expected) = {
        let guard = module.app.lock().map_err(|_| "工作台繁忙")?;
        let row = guard
            .as_ref()
            .and_then(|a| a.d.rows.iter().find(|r| r.id == id))
            .ok_or("找不到这条视频")?;
        (row.path.clone(), row.stamp.clone())
    };
    let before = stamp(&path).map_err(|_| "原片已移走或无法读取")?;
    if !expected.is_empty() && before != expected {
        return Err("原片有变动，请重新导入".into());
    }
    let warm = op == "warmplayer";
    let result = source(&path, &before, v["fallback"] == true, warm)
        .map_err(|_| "预览准备失败，请检查原片和磁盘空间后重试")?;
    if warm {
        return Ok(Value::Null);
    }
    let file = result.ok_or("无法读取预览")?;
    if stamp(&path).ok() != Some(before) {
        return Err("原片已变更，请重新导入".into());
    }
    let mut tickets = TICKETS.lock().map_err(|_| "预览服务繁忙")?;
    while tickets.len() >= 3 {
        server.revoke(&tickets.remove(0))
    }
    let token = server
        .publish(
            fs::File::open(&file).map_err(|_| "找不到预览文件")?,
            VideoFormat::Mp4,
        )
        .map_err(|_| "无法读取视频")?;
    let value = json!({"url":token.url(),"proxy":file!=path});
    tickets.push(token);
    Ok(value)
}
