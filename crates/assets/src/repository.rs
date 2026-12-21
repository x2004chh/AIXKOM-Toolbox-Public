use crate::{Asset, Origin};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AssetState {
    pub items: Vec<Asset>,
    pub output: PathBuf,
    pub(crate) origins: BTreeMap<String, Origin>,
}

/// Replace this boundary with the R8 store when it owns the asset index.
pub trait AssetRepository: Send + Sync {
    fn load(&self) -> io::Result<AssetState>;
    fn save(&self, state: &AssetState) -> io::Result<()>;
}

pub struct JsonAssetRepository {
    directory: PathBuf,
}

impl JsonAssetRepository {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    fn index(&self) -> PathBuf {
        self.directory.join("index.json")
    }

    fn verify_directory(&self) -> io::Result<()> {
        if crate::canonical_path(&self.directory)? != self.directory {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "素材索引目录已变化。",
            ));
        }
        Ok(())
    }
}

impl AssetRepository for JsonAssetRepository {
    fn load(&self) -> io::Result<AssetState> {
        let index = self.index();
        match fs::symlink_metadata(&index) {
            Ok(_) => {
                self.verify_directory()?;
                if crate::canonical_path(&index)? != index {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "素材索引路径已变化。",
                    ));
                }
                Ok(serde_json::from_reader(BufReader::new(File::open(index)?))?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(AssetState::default()),
            Err(error) => Err(error),
        }
    }

    fn save(&self, state: &AssetState) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        self.verify_directory()?;
        let mut file = tempfile::NamedTempFile::new_in(Path::new(&self.directory))?;
        serde_json::to_writer(file.as_file_mut(), state)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(self.index())?;
        Ok(())
    }
}
