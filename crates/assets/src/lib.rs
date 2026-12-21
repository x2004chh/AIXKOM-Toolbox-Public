mod paths;
mod picture;
mod repository;

#[cfg(test)]
mod tests;

use aixkom_assets_core::digest;
pub use aixkom_assets_core::{folder_name, image_mime, path_key, relative_directory};
pub use paths::canonical_path;
pub use picture::{preview_png, thumbnail};
pub use repository::{AssetRepository, AssetState, JsonAssetRepository};

use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub relative_dir: PathBuf,
    pub sku: String,
    pub category: String,
    pub width: u32,
    pub height: u32,
    pub size_kb: f64,
    #[serde(flatten)]
    pub origin: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Origin {
    import_root: PathBuf,
    import_folder: String,
    import_folder_group: String,
}

#[derive(Serialize)]
pub struct AssetList<'a> {
    pub items: &'a [Asset],
    pub output: &'a Path,
}

impl AssetState {
    pub fn list(&self) -> AssetList<'_> {
        AssetList {
            items: &self.items,
            output: &self.output,
        }
    }

    pub fn find(&self, id: &str) -> Option<&Asset> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn set_notes(&mut self, ids: &HashSet<&str>, category: &str) {
        for asset in &mut self.items {
            if ids.contains(asset.id.as_str()) {
                asset.category = category.to_owned();
            }
        }
    }

    pub fn import(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        recursive: bool,
        authorize: impl Fn(&Path) -> io::Result<PathBuf>,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        let mut known = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (path_key(&item.path), i))
            .collect::<HashMap<_, _>>();
        for raw in paths {
            check_cancelled(&cancelled)?;
            let path = match authorize(&raw) {
                Ok(path) => path,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if path.is_dir() {
                let origin = self.origin(&path)?;
                let excluded = [path_key(&self.output), path_key(&path.join("AIXKOM输出"))];
                let entries = WalkDir::new(&path)
                    .min_depth(1)
                    .max_depth(if recursive { usize::MAX } else { 1 })
                    .sort_by_file_name()
                    .contents_first(false)
                    .into_iter()
                    .filter_entry(|entry| {
                        !paths::is_reparse_point(entry)
                            && (!entry.file_type().is_dir()
                                || !excluded.contains(&path_key(entry.path())))
                    });
                // Python os.walk emits the files in each directory before its descendants.
                let mut files = Vec::new();
                for entry in entries {
                    check_cancelled(&cancelled)?;
                    if let Ok(entry) = entry
                        && entry.file_type().is_file()
                        && image_mime(entry.path()).is_some()
                    {
                        files.push(entry.into_path());
                    }
                }
                files.sort_by(|a, b| a.parent().cmp(&b.parent()).then_with(|| a.cmp(b)));
                for file in files {
                    check_cancelled(&cancelled)?;
                    let file = authorize(&file)?;
                    if file.starts_with(&path) {
                        self.add(file, &origin, &mut known);
                    }
                }
                if self.output.as_os_str().is_empty() && !self.items.is_empty() {
                    self.output = path.join("AIXKOM输出");
                }
            } else if path.is_file() && image_mime(&path).is_some() {
                self.add(path, &Origin::default(), &mut known);
                if self.output.as_os_str().is_empty()
                    && let Some(parent) = self.items.first().and_then(|item| item.path.parent())
                {
                    self.output = parent.join("AIXKOM输出");
                }
            }
        }
        check_cancelled(&cancelled)
    }

    fn origin(&mut self, root: &Path) -> io::Result<Origin> {
        let key = path_key(root);
        if let Some(origin) = self.origins.get(&key) {
            return Ok(origin.clone());
        }
        let folder = paths::root_name(root);
        let base = folder_name(&folder, "导入文件夹");
        let used: HashSet<_> = self
            .origins
            .values()
            .map(|origin| paths::casefold(&origin.import_folder_group))
            .collect();
        let group = if used.contains(&paths::casefold(&base)) {
            let digest = digest(&key);
            let prefix: String = base.chars().take(60).collect();
            (8..=64)
                .step_by(4)
                .map(|n| format!("{prefix}_{}", &digest[..n]))
                .find(|candidate| !used.contains(&paths::casefold(candidate)))
                .ok_or_else(|| io::Error::other("无法区分同名导入文件夹，请调整文件夹名称。"))?
        } else {
            base
        };
        let origin = Origin {
            import_root: root.to_owned(),
            import_folder: folder,
            import_folder_group: group,
        };
        self.origins.insert(key, origin.clone());
        Ok(origin)
    }

    fn add(&mut self, path: PathBuf, origin: &Origin, known: &mut HashMap<String, usize>) {
        let key = path_key(&path);
        let relative_dir = relative_directory(&path, &origin.import_root).to_owned();
        let sku = origin
            .import_root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if let Some(index) = known.get(&key) {
            let asset = &mut self.items[*index];
            if asset.origin.import_root.as_os_str().is_empty()
                && !origin.import_root.as_os_str().is_empty()
            {
                asset.origin = origin.clone();
                asset.relative_dir = relative_dir;
                asset.sku = sku;
            }
            return;
        }
        known.insert(key.clone(), self.items.len());
        let mut asset = Asset {
            id: digest(&key)[..20].to_owned(),
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path,
            relative_dir,
            sku,
            category: String::new(),
            width: 0,
            height: 0,
            size_kb: 0.0,
            origin: origin.clone(),
            error: None,
        };
        match picture::open(&asset.path) {
            Ok(file) => {
                if let Ok(metadata) = file.metadata() {
                    asset.size_kb =
                        ((metadata.len() as f64 / 1024.0) * 100.0).round_ties_even() / 100.0;
                }
                match picture::dimensions(file) {
                    Ok((width, height)) => {
                        asset.width = width;
                        asset.height = height;
                    }
                    Err(error) => asset.error = Some(error.to_string()),
                }
            }
            Err(error) => asset.error = Some(error.to_string()),
        }
        self.items.push(asset);
    }
}

fn check_cancelled(cancelled: &impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "已取消素材导入。",
        ));
    }
    Ok(())
}
