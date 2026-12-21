//! File-backed desktop operations for isolated bridge tests.
use super::DialogParent;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static PICKER: Mutex<()> = Mutex::new(());

/// Use a directory within the application's validated temporary data root.
pub fn initialize(data_root: &Path) -> io::Result<()> {
    let directory = data_root.join("desktop-test-doubles");
    fs::create_dir(&directory).or_else(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists && directory.is_dir() {
            Ok(())
        } else {
            Err(error)
        }
    })?;
    ROOT.set(directory)
        .map_err(|_| io::Error::other("desktop test doubles already initialized"))
}

fn pick() -> Option<Vec<PathBuf>> {
    let _lock = PICKER.lock().ok()?;
    let fixture = ROOT.get()?.join("picker.json");
    let choice = fs::read(&fixture).ok()?;
    fs::remove_file(fixture).ok()?;
    let paths: Vec<_> = serde_json::from_slice(&choice).ok()?;
    (!paths.is_empty()).then_some(paths)
}

pub(super) fn pick_images(_: &impl DialogParent) -> Option<Vec<PathBuf>> {
    pick()
}

pub(super) fn pick_folder(_: &impl DialogParent) -> Option<PathBuf> {
    let [path] = <[PathBuf; 1]>::try_from(pick()?).ok()?;
    Some(path)
}

fn record(name: &str, value: &str) -> io::Result<()> {
    append(name, serde_json::to_vec(value)?)
}

fn append(name: &str, mut line: Vec<u8>) -> io::Result<()> {
    let root = ROOT
        .get()
        .ok_or_else(|| io::Error::other("desktop test doubles not initialized"))?;
    line.push(b'\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(name))?
        .write_all(&line)
}

fn template_choice(directory: &Path, field: &str) -> Option<PathBuf> {
    let _lock = PICKER.lock().ok()?;
    let fixture = directory.join("picker.json");
    let choice = fs::read(&fixture).ok()?;
    fs::remove_file(fixture).ok()?;
    let doc: serde_json::Value = serde_json::from_slice(&choice).ok()?;
    Some(PathBuf::from(doc.get(field)?.as_str()?)).filter(|p| !p.as_os_str().is_empty())
}

pub(super) fn save_template_json(_: &impl DialogParent, _: &str) -> Option<PathBuf> {
    template_choice(ROOT.get()?, "save_template")
}

pub(super) fn open_template_json(_: &impl DialogParent) -> Option<PathBuf> {
    template_choice(ROOT.get()?, "load_template")
}

pub fn qianchuan_choice(directory: &Path, plan: bool) -> Option<PathBuf> {
    template_choice(directory, if plan { "plan_file" } else { "product_file" })
}
pub(super) fn pick_qianchuan_file(_: &impl DialogParent, plan: bool) -> Option<PathBuf> {
    qianchuan_choice(ROOT.get()?, plan)
}

#[cfg(test)]
#[test]
fn qianchuan_choices_return_path_or_cancel() {
    let root = tempfile::tempdir().unwrap();
    for plan in [false, true] {
        assert!(qianchuan_choice(root.path(), plan).is_none());
        let field = if plan { "plan_file" } else { "product_file" };
        fs::write(
            root.path().join("picker.json"),
            serde_json::json!({(field):"样例.csv"}).to_string(),
        )
        .unwrap();
        assert_eq!(
            qianchuan_choice(root.path(), plan),
            Some(PathBuf::from("样例.csv"))
        );
        assert!(qianchuan_choice(root.path(), plan).is_none());
    }
}

#[cfg(test)]
#[test]
fn template_choices_are_one_shot_and_default_to_cancel() {
    let root = tempfile::tempdir().unwrap();
    for field in ["save_template", "load_template"] {
        assert!(template_choice(root.path(), field).is_none());
        fs::write(
            root.path().join("picker.json"),
            serde_json::json!({(field):"模板.json"}).to_string(),
        )
        .unwrap();
        assert_eq!(
            template_choice(root.path(), field),
            Some(PathBuf::from("模板.json"))
        );
        fs::write(root.path().join("picker.json"), "[]").unwrap();
        assert!(template_choice(root.path(), field).is_none());
    }
}

pub(super) fn copy_path(path: &Path) -> io::Result<()> {
    record("clipboard.jsonl", &path.to_string_lossy())
}

pub(super) fn open_folder(target: &[u16]) -> io::Result<()> {
    let path = String::from_utf16_lossy(&target[..target.len() - 1]);
    record("folders.jsonl", &path)
}
