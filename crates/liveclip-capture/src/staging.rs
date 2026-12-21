use crate::{error, storage};
use liveclip_service::{CaptureRequest, ErrorCode, TaskResult};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const JOURNAL_RECORD: usize = 16;

pub(crate) struct Staging {
    pub dir: PathBuf,
    pub relative: String,
    _writer: File,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Piece {
    pub attempt: u64,
    pub first: u64,
    pub last: u64,
}

impl Piece {
    pub fn names(self) -> (String, String) {
        let key = self.key();
        (format!("{key}.ready.ts"), format!("{key}.ts"))
    }

    pub fn key(self) -> String {
        format!("{:020}-{:020}-{:020}", self.attempt, self.first, self.last)
    }

    pub fn parse(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".ts")?.trim_end_matches(".ready");
        let (attempt, rest) = stem.split_once('-')?;
        let (first, last) = rest.split_once('-')?;
        let piece = Self {
            attempt: attempt.parse().ok()?,
            first: first.parse().ok()?,
            last: last.parse().ok()?,
        };
        let (ready, final_name) = piece.names();
        (piece.first <= piece.last && (name == ready || name == final_name)).then_some(piece)
    }
}

impl Staging {
    pub fn lock(root: &Path, request: &CaptureRequest) -> TaskResult<Self> {
        Self::lock_recording(
            root,
            &request.recording_id,
            request.attempt,
            &request.relative_dir,
        )
    }

    pub fn lock_recording(root: &Path, id: &str, attempt: u64, relative: &str) -> TaskResult<Self> {
        if id.is_empty()
            || id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || relative != format!("recordings/{id}")
            || attempt == 0
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "invalid managed recording path",
            ));
        }
        let mut dir = root.to_path_buf();
        directory(&dir)?;
        for part in ["recordings", id] {
            dir.push(part);
            directory(&dir)?;
        }
        let lock = dir.join(".capture-writer");
        if let Some(metadata) = metadata(&lock)?
            && !plain_file(&metadata)
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "invalid recording writer lock",
            ));
        }
        let writer = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)
            .map_err(storage)?;
        writer.try_lock().map_err(|problem| match problem {
            std::fs::TryLockError::WouldBlock => {
                error(ErrorCode::StorageBusy, "recording writer already active")
            }
            std::fs::TryLockError::Error(problem) => storage(problem),
        })?;
        Ok(Self {
            dir,
            relative: relative.into(),
            _writer: writer,
        })
    }

    pub fn proves_closed(&self, piece: Piece, bytes: u64) -> TaskResult<bool> {
        let path = self.dir.join(piece.names().0);
        let Some(data) = metadata(&path)? else {
            return Ok(false);
        };
        if !plain_file(&data) || bytes == 0 || data.len() != bytes {
            return Ok(false);
        }
        Ok(
            committed_prefix(&self.journal(piece), piece.first, bytes)?
                == Some((piece.last, bytes)),
        )
    }

    pub fn journal(&self, piece: Piece) -> PathBuf {
        self.dir.join(format!(
            "{:020}-{:020}.progress",
            piece.attempt, piece.first
        ))
    }

    pub fn pieces(&self) -> TaskResult<Vec<(Piece, bool)>> {
        let mut pieces = Vec::new();
        for file in fs::read_dir(&self.dir).map_err(storage)? {
            let file = file.map_err(storage)?;
            let name = file.file_name();
            if let Some(piece) = name.to_str().and_then(Piece::parse) {
                file_metadata(&file.path())?;
                pieces.push((piece, name.to_string_lossy().ends_with(".ready.ts")));
            }
        }
        pieces.sort_unstable();
        Ok(pieces)
    }

    pub fn recover_open(
        &self,
        attempt: u64,
        registered: impl Fn(Piece) -> bool,
        control: impl Fn(u64) -> TaskResult<()>,
    ) -> TaskResult<()> {
        for file in fs::read_dir(&self.dir).map_err(storage)? {
            let file = file.map_err(storage)?;
            let name = file.file_name();
            let Some(stem) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".partial.ts"))
            else {
                continue;
            };
            let Some((origin, first)) = stem.split_once('-').and_then(|(origin, first)| {
                Some((origin.parse::<u64>().ok()?, first.parse::<u64>().ok()?))
            }) else {
                continue;
            };
            if origin >= attempt || stem != format!("{origin:020}-{first:020}") {
                continue;
            }
            control(0)?;
            let path = file.path();
            let journal = self.dir.join(format!("{stem}.progress"));
            let length = file_metadata(&path)?.len();
            let Some((last, committed)) = committed_prefix(&journal, first, length)? else {
                continue;
            };
            let piece = Piece {
                attempt: origin,
                first,
                last,
            };
            let (stage, _) = piece.names();
            let ready = self.dir.join(stage);
            if metadata(&ready)?.is_some() || registered(piece) {
                continue;
            }
            if length == committed {
                fs::rename(&path, &ready).map_err(storage)?;
            } else {
                let scratch = self.dir.join(format!("{stem}-{attempt:020}.recovering"));
                control(committed)?;
                let mut out = create(&scratch)?;
                copy_prefix(&path, &mut out, committed, &|| control(0))?;
                out.sync_all().map_err(storage)?;
                drop(out);
                fs::rename(scratch, ready).map_err(storage)?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Active {
    file: File,
    journal: File,
    path: PathBuf,
    piece: Piece,
    pub bytes: u64,
    pub duration_ms: u64,
}

impl Active {
    pub fn open(stage: &Staging, attempt: u64, sequence: u64) -> TaskResult<Self> {
        let stem = format!("{attempt:020}-{sequence:020}");
        let path = stage.dir.join(format!("{stem}.partial.ts"));
        let journal_path = stage.dir.join(format!("{stem}.progress"));
        Ok(Self {
            file: create(&path)?,
            journal: create(&journal_path)?,
            path,
            piece: Piece {
                attempt,
                first: sequence,
                last: sequence,
            },
            bytes: 0,
            duration_ms: 0,
        })
    }

    pub fn write(&mut self, sequence: u64, duration_ms: u64, bytes: &[u8]) -> TaskResult<()> {
        let length = self.bytes + bytes.len() as u64;
        self.file
            .write_all(bytes)
            .and_then(|()| self.file.sync_data())
            .map_err(storage)?;
        let mut record = [0; JOURNAL_RECORD];
        record[..8].copy_from_slice(&sequence.to_le_bytes());
        record[8..].copy_from_slice(&length.to_le_bytes());
        self.journal
            .write_all(&record)
            .and_then(|()| self.journal.sync_data())
            .map_err(storage)?;
        self.bytes = length;
        self.duration_ms += duration_ms;
        self.piece.last = sequence;
        Ok(())
    }

    pub fn close(self, stage: &Staging) -> TaskResult<Piece> {
        self.file.sync_all().map_err(storage)?;
        drop(self.file);
        drop(self.journal);
        let (ready, _) = self.piece.names();
        let ready = stage.dir.join(ready);
        if metadata(&ready)?.is_some() {
            return Err(error(
                ErrorCode::PublicationConflict,
                "capture staging already exists",
            ));
        }
        fs::rename(self.path, ready).map_err(storage)?;
        Ok(self.piece)
    }
}

fn committed_prefix(path: &Path, first: u64, length: u64) -> TaskResult<Option<(u64, u64)>> {
    if metadata(path)?.is_none() {
        return Ok(None);
    }
    file_metadata(path)?;
    let mut journal = File::open(path).map_err(storage)?;
    let mut record = [0; JOURNAL_RECORD];
    let mut last: Option<(u64, u64)> = None;
    loop {
        match journal.read_exact(&mut record) {
            Ok(()) => {}
            Err(problem) if problem.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(problem) => return Err(storage(problem)),
        }
        let (sequence, bytes) = record.split_at(8);
        let sequence = u64::from_le_bytes(sequence.try_into().expect("journal sequence length"));
        let bytes = u64::from_le_bytes(bytes.try_into().expect("journal byte count length"));
        let expected = last.map_or(first, |(previous, _)| previous.saturating_add(1));
        if sequence != expected
            || bytes > length
            || !bytes.is_multiple_of(188)
            || bytes <= last.map_or(0, |(_, prior)| prior)
        {
            break;
        }
        last = Some((sequence, bytes));
    }
    Ok(last)
}

fn copy_prefix(
    path: &Path,
    out: &mut File,
    count: u64,
    heartbeat: &impl Fn() -> TaskResult<()>,
) -> TaskResult<()> {
    let mut src = File::open(path).map_err(storage)?.take(count);
    let mut buffer = vec![0_u8; 1024 * 1024];
    while src.limit() > 0 {
        heartbeat()?;
        let n = src.read(&mut buffer).map_err(storage)?;
        if n == 0 {
            return Err(error(
                ErrorCode::VerificationFailed,
                "capture prefix is shorter than its journal",
            ));
        }
        out.write_all(&buffer[..n]).map_err(storage)?;
    }
    Ok(())
}

fn create(path: &Path) -> TaskResult<File> {
    File::options()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(storage)
}

fn directory(path: &Path) -> TaskResult<()> {
    if !fs::symlink_metadata(path).is_ok_and(|data| data.is_dir() && !redirected(&data)) {
        return Err(error(
            ErrorCode::StorageUnavailable,
            "recording directory is unavailable",
        ));
    }
    Ok(())
}

fn metadata(path: &Path) -> TaskResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(data) => Ok(Some(data)),
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(problem) => Err(storage(problem)),
    }
}

pub(crate) fn file_metadata(path: &Path) -> TaskResult<fs::Metadata> {
    let data = fs::symlink_metadata(path).map_err(storage)?;
    if !plain_file(&data) {
        return Err(error(ErrorCode::InvalidInput, "invalid capture file type"));
    }
    Ok(data)
}

fn plain_file(data: &fs::Metadata) -> bool {
    data.is_file() && !redirected(data)
}

#[cfg(windows)]
fn redirected(data: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    data.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn redirected(data: &fs::Metadata) -> bool {
    data.file_type().is_symlink()
}
