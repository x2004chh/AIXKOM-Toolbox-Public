use crate::{Worker, pixels};
use aixkom_grade_core::bounds;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

pub(crate) struct Session {
    worker: Worker,
    scratch: TempDir,
    photos: HashMap<PathBuf, Photo>,
    active: Option<PathBuf>,
    settings: Value,
    masks: Vec<Value>,
    editing: bool,
    alpha: Option<image::GrayImage>,
}

struct Photo {
    origin: (SystemTime, u64),
    id: Value,
    alpha_path: Option<PathBuf>,
}

impl Session {
    pub async fn open(
        exe: &Path,
        prefix: &[std::ffi::OsString],
        dir: &Path,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let scratch = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
        if prefix.is_empty() {
            use sha2::{Digest, Sha256};
            let mut hash = Sha256::new();
            std::io::copy(
                &mut std::fs::File::open(exe).map_err(|e| e.to_string())?,
                &mut hash,
            )
            .map_err(|e| e.to_string())?;
            if format!("{:x}", hash.finalize())
                != "3c05bb500af6e220b741be8863fbaeacd463ccd2eb27905dd53673883e2a087c"
            {
                return Err("调色不可用：LightCraft 引擎校验失败。".into());
            }
        }
        let args: Vec<_> = prefix.iter().map(|s| s.as_os_str()).collect();
        let worker = Worker::open(exe, &args, dir, Duration::from_secs(120)).await?;
        Ok(Self {
            worker,
            scratch,
            photos: HashMap::new(),
            active: None,
            settings: json!({}),
            masks: Vec::new(),
            editing: false,
            alpha: None,
        })
    }

    pub async fn close(self) -> Result<(), String> {
        self.worker.close().await
    }
    pub fn invalidate(&self, path: &Path, stamp: (SystemTime, u64)) -> bool {
        self.photos
            .get(path)
            .map_or(self.photos.len() >= 32, |p| p.origin != stamp)
    }

    async fn end(&mut self) -> Result<(), String> {
        if self.editing {
            self.worker
                .command("develop.endInteraction", json!({}))
                .await?;
            self.editing = false;
        }
        Ok(())
    }

    pub async fn select(
        &mut self,
        path: &Path,
        stamp: (SystemTime, u64),
        proxy: u32,
    ) -> Result<(), String> {
        if self.active.as_deref() == Some(path) {
            return Ok(());
        }
        self.end().await?;
        if !self.photos.contains_key(path) {
            let index = self.photos.len().to_string();
            let (engine, has_alpha) =
                pixels::prepare(path, proxy, &self.scratch.path().join(index))?;
            let result = self
                .worker
                .command("library.import", json!({"paths":[engine],"mode":"add"}))
                .await?;
            let id = result["imported"]
                .get(0)
                .or_else(|| result["duplicates"].get(0)?.get("existing"))
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "调色引擎无法读取图片：{}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    )
                })?;
            self.photos.insert(
                path.into(),
                Photo {
                    origin: stamp,
                    id,
                    alpha_path: has_alpha.then(|| engine.with_extension("alpha.png")),
                },
            );
        }
        self.worker
            .command("library.select", json!({"ids":[self.photos[path].id]}))
            .await?;
        self.worker.command("develop.reset", json!({})).await?;
        self.alpha = self.photos[path]
            .alpha_path
            .as_deref()
            .map(pixels::load_alpha)
            .transpose()?;
        self.active = Some(path.into());
        self.settings = json!({});
        self.masks.clear();
        Ok(())
    }

    pub async fn apply(&mut self, settings: &Value) -> Result<(), String> {
        if self.settings == *settings {
            return Ok(());
        }
        if !self.editing {
            self.worker
                .command("develop.beginInteraction", json!({"label":"商品调色"}))
                .await?;
            self.editing = true;
        }
        let mut values = Map::new();
        for key in [settings, &self.settings]
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(|s| s.keys())
        {
            if let Some((_, _, default)) = bounds(key)
                && settings[key] != self.settings[key]
            {
                values.insert(
                    key.clone(),
                    settings
                        .get(key)
                        .cloned()
                        .unwrap_or_else(|| json!(default as i32)),
                );
            }
        }
        if !values.is_empty() {
            self.worker
                .command("develop.set", json!({"values":values}))
                .await?;
        }
        let masks = settings["masks"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        while self.masks.len() > masks.len() {
            self.worker
                .command("mask.delete", json!({"id":self.masks.pop()}))
                .await?;
        }
        for (i, m) in masks.iter().enumerate() {
            let old = &self.settings["masks"][i];
            if old == m {
                continue;
            }
            let mut shape =
                json!({"kind":"radial","rx":m["rx"],"ry":m["ry"],"feather":m["feather"]});
            if i == self.masks.len() {
                shape["center"] = json!([m["x"], m["y"]]);
                shape["name"] = json!("局部曝光");
                let new = self.worker.command("mask.add", shape).await?;
                self.masks
                    .push(new.get("activeMask").ok_or("调色引擎未返回蒙版。")?.clone());
            } else if ["x", "y", "rx", "ry", "feather"]
                .iter()
                .any(|k| m[k] != old[k])
            {
                shape["center"] = json!({"x":m["x"],"y":m["y"]});
                shape["angle"] = json!(0);
                shape["invert"] = json!(false);
                self.worker
                    .command("mask.update", json!({"id":self.masks[i],"shape":shape}))
                    .await?;
            }
            if m["exposure"] != old["exposure"] {
                self.worker
                    .command(
                        "mask.adjust",
                        json!({"id":self.masks[i],"values":{"exposure":m["exposure"]}}),
                    )
                    .await?;
            }
        }
        let spots = settings["spots"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let old = self.settings["spots"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let first = old.iter().zip(spots).take_while(|(a, b)| a == b).count();
        for i in (first..old.len()).rev() {
            self.worker
                .command("spot.delete", json!({"index":i}))
                .await?;
        }
        for s in &spots[first..] {
            let mut args = json!({"mode":s["mode"],"points":[[s["x"],s["y"]]],"size":s["size"]});
            if s.get("sx").is_some() {
                let delta = |a: &str, b: &str| {
                    s[a].as_f64().unwrap_or_default() - s[b].as_f64().unwrap_or_default()
                };
                args["source"] = json!([delta("sx", "x"), delta("sy", "y")]);
            }
            self.worker.command("spot.add", args).await?;
        }
        self.settings = settings.clone();
        Ok(())
    }

    pub async fn preview(&mut self, edge: u32, hq: bool) -> Result<String, String> {
        if hq {
            self.end().await?;
        }
        let alpha = self.alpha.is_some();
        let format = if hq || alpha { "png" } else { "jpeg" };
        let result = self
            .worker
            .tool("render_preview", json!({"max_side":edge,"format":format}))
            .await?;
        let image = result["content"]
            .as_array()
            .and_then(|v| v.iter().find(|p| p["type"] == "image"))
            .ok_or("调色引擎未返回图片。")?;
        pixels::preview(image, self.alpha.as_ref())
    }

    pub async fn export(&mut self, dest: &Path) -> Result<(), String> {
        self.end().await?;
        self.worker.command("app.export",json!({"path":dest,"format":"png","longEdge":0,"colorSpace":"srgb","metadata":"none"})).await?;
        if let Some(alpha) = &self.alpha {
            pixels::restore_file(alpha, dest)?;
        }
        Ok(())
    }
}
