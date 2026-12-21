use media_process::{DirectoryGuard, FileGuard, StorageError};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    LocalMedia,
    RebindFile,
    LegacyRoot,
    ExportDirectory,
}

pub(crate) trait ChooseVideo {
    fn pick_video(&self) -> Option<PathBuf>;
}

pub(crate) enum ChosenObject {
    File(FileGuard),
    Directory(DirectoryGuard),
    ExportKey(String),
}

pub(crate) struct SelectedLegacyRoot {
    pub path: PathBuf,
    pub directory: DirectoryGuard,
}

struct Entry {
    legacy_path: Option<PathBuf>,
    purpose: Purpose,
    object: ChosenObject,
    deadline: Instant,
}

#[derive(Serialize)]
pub(crate) struct Selection {
    pub reference: String,
    pub display_name: String,
}

#[derive(Default)]
pub(crate) struct Selections {
    entries: HashMap<Uuid, Entry>,
}

impl Selections {
    pub(crate) fn choose_local_media(
        &mut self,
        dialogs: &impl ChooseVideo,
    ) -> Result<Option<Selection>, StorageError> {
        self.insert(dialogs.pick_video(), Purpose::LocalMedia)
    }

    pub(crate) fn choose_rebind_file(
        &mut self,
        dialogs: &impl ChooseVideo,
    ) -> Result<Option<Selection>, StorageError> {
        self.insert(dialogs.pick_video(), Purpose::RebindFile)
    }

    pub(crate) fn choose_legacy_root(
        &mut self,
        parent: &impl tauri_plugin_aixkom_assets::DialogParent,
    ) -> Result<Option<Selection>, StorageError> {
        self.insert(
            tauri_plugin_aixkom_assets::pick_folder(parent),
            Purpose::LegacyRoot,
        )
    }

    fn insert(
        &mut self,
        path: Option<PathBuf>,
        purpose: Purpose,
    ) -> Result<Option<Selection>, StorageError> {
        let Some(path) = path else { return Ok(None) };
        let object = if purpose == Purpose::LegacyRoot {
            ChosenObject::Directory(DirectoryGuard::open(&path)?)
        } else {
            ChosenObject::File(FileGuard::open(&path)?)
        };
        let display_name = display_name(&path);
        let legacy_path = (purpose == Purpose::LegacyRoot).then_some(path);
        Ok(Some(self.issue(object, purpose, display_name, legacy_path)))
    }

    fn issue(
        &mut self,
        object: ChosenObject,
        purpose: Purpose,
        display_name: String,
        legacy_path: Option<PathBuf>,
    ) -> Selection {
        let reference = Uuid::new_v4();
        self.entries
            .retain(|_, entry| Instant::now() < entry.deadline);
        self.entries.insert(
            reference,
            Entry {
                legacy_path,
                purpose,
                object,
                deadline: Instant::now() + Duration::from_secs(300),
            },
        );
        Selection {
            reference: reference.simple().to_string(),
            display_name,
        }
    }

    pub(crate) fn choose_export_directory(
        &mut self,
        parent: &impl tauri_plugin_aixkom_assets::DialogParent,
        directories: &crate::liveclip_publication::ExportDirectories,
    ) -> liveclip_service::TaskResult<Option<Selection>> {
        let Some(path) = tauri_plugin_aixkom_assets::pick_folder(parent) else {
            return Ok(None);
        };
        let name = format!("LiveClip-{}", Uuid::new_v4().simple());
        let key = directories.authorize_destination(&path, &name)?;
        Ok(Some(self.issue(
            ChosenObject::ExportKey(key),
            Purpose::ExportDirectory,
            display_name(&path),
            None,
        )))
    }

    pub(crate) fn take_export_destination(&mut self, reference: &str) -> Option<String> {
        match self.take(reference, Purpose::ExportDirectory)? {
            ChosenObject::ExportKey(key) => Some(key),
            _ => None,
        }
    }

    pub(crate) fn take_legacy_root(&mut self, reference: &str) -> Option<SelectedLegacyRoot> {
        let entry = self.take_entry(reference, Purpose::LegacyRoot)?;
        let ChosenObject::Directory(directory) = entry.object else {
            return None;
        };
        let path = entry.legacy_path?;
        // Reopen through the NTFS final-path checks and compare both held handles.
        let checked = DirectoryGuard::open(&path).ok()?;
        if checked.volume() != directory.volume() || checked.identity() != directory.identity() {
            return None;
        }
        Some(SelectedLegacyRoot { path, directory })
    }

    pub(crate) fn take(&mut self, reference: &str, purpose: Purpose) -> Option<ChosenObject> {
        self.take_entry(reference, purpose)
            .map(|entry| entry.object)
    }

    fn take_entry(&mut self, reference: &str, purpose: Purpose) -> Option<Entry> {
        self.entries
            .retain(|_, entry| Instant::now() < entry.deadline);
        let id = Uuid::parse_str(reference).ok()?;
        if self.entries.get(&id)?.purpose != purpose {
            return None;
        }
        self.entries.remove(&id)
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;

    struct Dialog(Option<PathBuf>);

    impl ChooseVideo for Dialog {
        fn pick_video(&self) -> Option<PathBuf> {
            self.0.clone()
        }
    }

    #[test]
    fn selected_objects_are_instance_and_purpose_bound_and_expire()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("视频 测试.mp4");
        std::fs::write(&path, b"fixture")?;
        let mut first = Selections::default();
        let mut second = Selections::default();
        assert!(first.choose_local_media(&Dialog(None))?.is_none());
        let selected = first
            .choose_local_media(&Dialog(Some(path.clone())))?
            .unwrap();
        assert_eq!(selected.display_name, "视频 测试.mp4");
        assert!(
            second
                .take(&selected.reference, Purpose::LocalMedia)
                .is_none()
        );
        assert!(
            first
                .take(&selected.reference, Purpose::RebindFile)
                .is_none()
        );
        assert!(
            first
                .take(&Uuid::new_v4().to_string(), Purpose::LocalMedia)
                .is_none()
        );
        assert!(
            first
                .take(&path.to_string_lossy(), Purpose::LocalMedia)
                .is_none()
        );
        assert!(matches!(
            first.take(&selected.reference, Purpose::LocalMedia),
            Some(ChosenObject::File(_))
        ));
        assert!(
            first
                .take(&selected.reference, Purpose::LocalMedia)
                .is_none()
        );
        let selected = first.choose_rebind_file(&Dialog(Some(path)))?.unwrap();
        first
            .entries
            .get_mut(&Uuid::parse_str(&selected.reference)?)
            .unwrap()
            .deadline = Instant::now();
        assert!(
            first
                .take(&selected.reference, Purpose::RebindFile)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn legacy_root_accepts_an_ordinary_directory_and_rejects_junctions()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().join("旧版 工作区");
        let junction = fixture.path().join("重定向 目录");
        std::fs::create_dir(&root)?;
        let mut selections = Selections::default();
        assert!(selections.insert(None, Purpose::LegacyRoot)?.is_none());
        let selected = selections
            .insert(Some(root.clone()), Purpose::LegacyRoot)?
            .unwrap();
        assert!(matches!(
            selections.take(&selected.reference, Purpose::LegacyRoot),
            Some(ChosenObject::Directory(_))
        ));
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&root)
            .output()?;
        assert!(status.status.success(), "{status:?}");
        let result = selections.insert(Some(junction.clone()), Purpose::LegacyRoot);
        std::fs::remove_dir(junction)?;
        assert!(result.is_err());
        assert!(root.is_dir());
        Ok(())
    }

    #[test]
    fn typed_legacy_root_consumes_selection_and_rechecks_path_identity() {
        let fixture = tempfile::tempdir().unwrap();
        let first = fixture.path().join("离线 副本");
        let other = fixture.path().join("另一 目录");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&other).unwrap();
        let mut selections = Selections::default();
        let mut foreign = Selections::default();
        let selected = selections
            .insert(Some(first.clone()), Purpose::LegacyRoot)
            .unwrap()
            .unwrap();
        assert!(foreign.take_legacy_root(&selected.reference).is_none());
        let held = selections.take_legacy_root(&selected.reference).unwrap();
        assert_eq!(held.path, first);
        assert_eq!(
            held.directory.identity(),
            DirectoryGuard::open(&first).unwrap().identity()
        );
        assert!(selections.take_legacy_root(&selected.reference).is_none());
        drop(held);

        let selected = selections
            .insert(Some(first), Purpose::LegacyRoot)
            .unwrap()
            .unwrap();
        let id = Uuid::parse_str(&selected.reference).unwrap();
        selections.entries.get_mut(&id).unwrap().legacy_path = Some(other);
        assert!(selections.take_legacy_root(&selected.reference).is_none());
        assert!(!selections.entries.contains_key(&id));
    }
}
