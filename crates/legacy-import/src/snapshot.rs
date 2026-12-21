use crate::{Error, Result};
use aixkom_store::{check_plain_file, check_single_link};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

struct Captured {
    path: PathBuf,
    source: File,
    digest: [u8; 32],
}

pub struct Snapshot {
    temp: tempfile::TempDir,
    files: Vec<Captured>,
    missing: Vec<PathBuf>,
}

impl Snapshot {
    pub fn new() -> Result<Self> {
        Ok(Self {
            temp: tempfile::tempdir_in(aixkom_store::checked_root(&std::env::temp_dir())?)?,
            files: Vec::new(),
            missing: Vec::new(),
        })
    }

    /// Hold open read-only handles. On Windows these deny new write/delete opens
    /// and fail if there is already a writer. Never ask SQLite to touch the source.
    pub fn capture(&mut self, root: &Path, name: &str, copy: bool) -> Result<bool> {
        let Some(mut source) = self.open(root, name)? else {
            return Ok(false);
        };
        let digest = if copy {
            hash(&mut source, &mut File::create(self.path(name))?)?
        } else {
            hash(&mut source, &mut std::io::sink())?
        };
        self.files.push(Captured {
            path: root.join(name),
            source,
            digest,
        });
        Ok(true)
    }

    /// Keep original JSON bytes in memory only, including skipped fields.
    pub fn capture_json(&mut self, root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(mut source) = self.open(root, name)? else {
            return Ok(None);
        };
        let mut data = Vec::new();
        let digest = hash(&mut source, &mut data)?;
        self.files.push(Captured {
            path: root.join(name),
            source,
            digest,
        });
        Ok(Some(data))
    }

    fn open(&mut self, root: &Path, name: &str) -> Result<Option<File>> {
        let path = root.join(name);
        if !check_plain_file(&path)? {
            self.missing.push(path);
            return Ok(None);
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ
        }
        let source = options.open(&path)?;
        check_single_link(&source)?;
        Ok(Some(source))
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    pub fn verify(&mut self) -> Result<()> {
        for file in &mut self.files {
            if !check_plain_file(&file.path)? {
                return Err(Error::SourceChanged);
            }
            file.source.rewind()?;
            if hash(&mut file.source, &mut std::io::sink())? != file.digest {
                return Err(Error::SourceChanged);
            }
            // Also hash the current path, to detect a POSIX rename replacing the open file.
            let mut current = File::open(&file.path)?;
            check_single_link(&current)?;
            if hash(&mut current, &mut std::io::sink())? != file.digest {
                return Err(Error::SourceChanged);
            }
        }
        for path in &self.missing {
            if check_plain_file(path)? {
                return Err(Error::SourceChanged);
            }
        }
        Ok(())
    }
}

fn hash(source: &mut File, dest: &mut dyn Write) -> Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        dest.write_all(&buffer[..n])?;
    }
    Ok(hasher.finalize().into())
}
