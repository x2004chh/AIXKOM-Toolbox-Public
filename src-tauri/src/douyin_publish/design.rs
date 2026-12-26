use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Design {
    pub cover: String,
    pub overlay: String,
    pub caption: String,
    pub layout: Value,
}

fn key(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn stash(root: &Path, bytes: &[u8], name: &str) -> R<()> {
    fs::create_dir_all(root)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(bytes)?;
    tmp.persist(root.join(name))?;
    Ok(())
}
fn put(root: &Path, v: &Value, field: &str, kind: &str) -> R<String> {
    let s = v[field].as_str().unwrap_or("");
    if s.is_empty() {
        return Ok(String::new());
    }
    if s.len() > 8_000_000 {
        return Err("图片过大，请重新调整封面".into());
    }
    let bytes = STANDARD.decode(s)?;
    if kind == "png" {
        let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?;
        if img.width().max(img.height()) > 2048 || img.width().min(img.height()) < 32 {
            return Err("文字图层尺寸有误".into());
        }
    } else if !bytes.starts_with(&[255, 216, 255]) || !bytes.ends_with(&[255, 217]) {
        return Err("封面格式错误".into());
    }
    let hash = key(&bytes);
    stash(root, &bytes, &format!("{hash}.{kind}"))?;
    Ok(hash)
}
fn asset(root: &Path, hash: &str, ext: &str) -> R<PathBuf> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("图片编号无效".into());
    }
    let path = root.join(format!("{hash}.{ext}"));
    if !path.is_file() || key(&fs::read(&path)?) != hash {
        return Err("编辑素材缺失，请重新保存预览".into());
    }
    Ok(path)
}
pub(super) fn allowed(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    u.scheme() == "https"
        && u.port().is_none()
        && u.password().is_none()
        && u.username().is_empty()
        && u.host_str().is_some_and(|h| {
            h.ends_with(".ecombdimg.com")
                || h.ends_with(".byteimg.com")
                || h.ends_with(".douyinpic.com")
        })
        && url.len() < 2048
}
fn picture(url: &str) -> R<String> {
    if !allowed(url) {
        return Err("暂无首图，请同步商品库".into());
    }
    let dir = home().join("item-pics");
    let name = key(url.as_bytes());
    let path = dir.join(&name);
    let bytes = if path.is_file() && path.metadata()?.len() <= 5_000_000 {
        fs::read(path)?
    } else {
        let mut buf = vec![];
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()?
            .get(url)
            .send()?
            .error_for_status()?
            .take(5_000_001)
            .read_to_end(&mut buf)?;
        if buf.len() > 5_000_000 {
            return Err("首图过大".into());
        }
        let _ = stash(&dir, &buf, &name);
        buf
    };
    let mime = if bytes.starts_with(&[255, 216, 255]) {
        "jpeg"
    } else if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.get(8..12) == Some(b"WEBP") {
        "webp"
    } else if matches!(bytes.get(4..12), Some(b"ftypavif" | b"ftypavis")) {
        "avif"
    } else {
        return Err("商品图片格式不支持".into());
    };
    Ok(format!(
        "data:image/{mime};base64,{}",
        STANDARD.encode(bytes)
    ))
}
pub(super) fn import(d: &mut Db, root: &Path) -> R<()> {
    let file = root.join("shop-images.json");
    if !file.is_file() || file.metadata()?.len() > 4_000_000 {
        return Ok(());
    }
    let Ok(map) = serde_json::from_slice::<Value>(&fs::read(&file)?) else {
        return Ok(());
    };
    for g in &mut d.catalog {
        if let Some(shop) = d.checks.get(&g.shop)
            && !shop.merchant_id.is_empty()
            && let Some(url) = map[&shop.merchant_id][&g.id]
                .as_str()
                .filter(|s| allowed(s))
            && g.stock.picture.is_empty()
        {
            g.stock.picture = url.into();
        }
    }
    d.save_at(root)?;
    let _ = fs::rename(file, root.join("shop-images.applied.json"));
    Ok(())
}

pub(super) fn photo(module: &Publisher, v: &Value) -> Result<Value, String> {
    let (url, cover) = {
        let lock = module.app.lock().map_err(|_| "工作台暂不可用")?;
        let app = lock.as_ref().ok_or("工作台未载入")?;
        let r = app
            .d
            .rows
            .iter()
            .find(|r| Some(r.id) == v["id"].as_u64())
            .ok_or("找不到视频")?;
        (
            r.product(&app.d)
                .map(|g| g.stock.picture.clone())
                .unwrap_or_default(),
            r.design.cover.clone(),
        )
    };
    if v["action"] == "itemphoto" {
        return picture(&url)
            .map(Value::String)
            .map_err(|_| "暂无商品首图，请同步商品库后重试".into());
    }
    let path = asset(&home().join("design-v1"), &cover, "jpg").map_err(|e| e.to_string())?;
    Ok(Value::String(format!(
        "data:image/jpeg;base64,{}",
        STANDARD.encode(fs::read(path).map_err(|_| "封面读取失败")?)
    )))
}

pub(super) fn render(r: &Row) -> R<PathBuf> {
    if r.stamp.is_empty() || stamp(&r.path)? != r.stamp {
        return Err("原片已变动，请重新导入".into());
    }
    if r.design.overlay.is_empty() {
        return Ok(r.path.clone());
    }
    let dir = home().join("design-v1");
    let layer = asset(&dir, &r.design.overlay, "png")?;
    let name = key(&serde_json::to_vec(&(
        &r.path,
        &r.stamp,
        &r.design.overlay,
    ))?);
    let out = dir.join(format!("{name}.mp4"));
    if out.is_file() {
        return Ok(out);
    }
    let work = tempfile::tempdir_in(&dir)?;
    let tmp = work.path().join("edited.mp4");
    let input = r.path.to_str().ok_or("素材路径错误")?;
    let filter = "[1:v][0:v]scale=w=rw:h=rh,format=rgba[words];[0:v][words]overlay=0:0:format=auto,format=yuv420p[v]";
    exec(
        &live().join("bin/ffmpeg.exe"),
        &[
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "2",
            "-protocol_whitelist",
            "file",
            "-i",
            input,
            "-i",
            layer.to_str().ok_or("文字路径错误")?,
            "-filter_complex_threads",
            "2",
            "-filter_complex",
            filter,
            "-map",
            "[v]",
            "-map",
            "0:a:0?",
            "-map_metadata",
            "-1",
            "-c:v",
            "libx264",
            "-crf",
            "17",
            "-preset",
            "veryfast",
            "-threads",
            "3",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            tmp.to_str().ok_or("输出路径错误")?,
        ],
        1800,
    )?;
    if stamp(&r.path)? != r.stamp || tmp.metadata()?.len() < 128 {
        return Err("原片已变化或合成失败".into());
    }
    fs::rename(tmp, &out)?;
    Ok(out)
}

pub(super) fn prepare(r: &Row, mut payload: Value) -> R<Value> {
    if !r.design.cover.is_empty() {
        let cover = asset(&home().join("design-v1"), &r.design.cover, "jpg")?;
        let picture = image::open(&cover)?;
        if picture.width() * 4 != picture.height() * 3 {
            return Err("请重新保存 3:4 竖封面".into());
        }
        let sample = picture.resize_exact(18, 24, image::imageops::FilterType::Triangle);
        payload["coverRgb"] = json!(sample.to_rgb8().into_raw());
        payload["cover"] = json!(cover);
    }
    if !r.can_resume(){payload["path"] = json!(render(r)?);}
    Ok(payload)
}

pub(super) fn save(app: &mut App, v: &Value) -> R<()> {
    let mut d = app.d.clone();
    let id = v["id"].as_u64().ok_or("缺少视频")?;
    let mut r = d
        .rows
        .iter()
        .find(|r| r.id == id && r.delivery.is_empty())
        .ok_or("已交接的作品仅可查看")?
        .clone();
    if !r.processed || r.stamp.is_empty() || stamp(&r.path)? != r.stamp {
        return Err("请确认原片和识别结果".into());
    }
    r.title = text(v, "title");
    r.tags = tags(&text(v, "tags"));
    if r.linked() {
        r.cart = text(v, "cart")
    }
    let root = home().join("design-v1");
    if v["updateArt"] == true {
        let caption = text(v, "caption");
        if caption.chars().count() > 60 || v["layout"].to_string().len() > 4096 {
            return Err("请精简文字".into());
        }
        let overlay = put(&root, v, "layer", "png")?;
        let cover = put(&root, v, "cover", "jpg")?;
        if caption.is_empty() != overlay.is_empty() {
            return Err("请重新生成文字图层".into());
        }
        r.design = Design {
            cover,
            overlay,
            caption,
            layout: v["layout"].clone(),
        };
    }
    let reason = r.validate_content(&d, true, false);
    if !reason.is_empty()
        && (r.confirmed
            || reason.contains("含「")
            || reason.contains("话题")
            || reason.contains("商品标题")
            || reason.contains("文案"))
    {
        return Err(reason.into());
    }
    *d.rows.iter_mut().find(|r| r.id == id).unwrap() = r;
    d.save_rows(&[id])?;
    app.d = d;
    app.msg = "已保存发布预览，原片未改动".into();
    Ok(())
}
pub(super) fn export(module: &Publisher, v: &Value) -> Result<Value, String> {
    let r = {
        let lock = module.app.lock().map_err(|_| "工作台暂不可用")?;
        let app = lock.as_ref().ok_or("工作台未载入")?;
        app.d
            .rows
            .iter()
            .find(|r| Some(r.id) == v["id"].as_u64())
            .ok_or("找不到视频")?
            .clone()
    };
    let video = v["video"] == true;
    let ext = if video { "mp4" } else { "jpg" };
    let name = format!(
        "{}_{}.{}",
        r.path.file_stem().unwrap_or_default().to_string_lossy(),
        if video { "全程文字" } else { "封面" },
        ext
    );
    #[cfg(not(feature = "test-doubles"))]
    let Some(dest) = ask()
        .set_title("另存副本")
        .add_filter(ext, &[ext])
        .set_file_name(&name)
        .save_file()
    else {
        return Ok(Value::Bool(false));
    };
    #[cfg(feature = "test-doubles")]
    let dest = home().join(name);
    let copy = || -> R<()> {
        if dest
            .extension()
            .and_then(|s| s.to_str())
            .is_none_or(|e| !e.eq_ignore_ascii_case(ext))
        {
            return Err("请保留正确的文件扩展名".into());
        }
        if video && r.design.overlay.is_empty() {
            return Err("尚未添加全程文字".into());
        }
        let source = if video {
            render(&r)?
        } else {
            asset(&home().join("design-v1"), &r.design.cover, "jpg")?
        };
        let mut tmp = tempfile::NamedTempFile::new_in(dest.parent().ok_or("目录无效")?)?;
        std::io::copy(&mut fs::File::open(source)?, &mut tmp)?;
        tmp.persist_noclobber(dest)
            .map_err(|_| "请换一个未使用的文件名")?;
        Ok(())
    };
    copy().map(|_| Value::Bool(true)).map_err(|e| e.to_string())
}
