use super::*;

pub const MEDIA_LIMIT: u64 = 20 * 1024 * 1024;

impl Upgrade {
    pub fn documents(&self, table: &str) -> Result<Vec<LegacyRecord>> {
        if ![
            "preferences.json",
            "session.json",
            "watermarks.json",
            "watermark_presets.json",
            "platform_rules.json",
        ]
        .contains(&table)
        {
            return Err(Error::Invalid("invalid upgrade document"));
        }
        let state = self.state()?;
        self.store.read_snapshot(|r| {
            let mut rows = Vec::new();
            for input in &state.inputs {
                let path = checked_root(input)?;
                if !path.starts_with(self.base.join("sources"))
                    || path.file_name().is_none_or(|v| v != "input")
                {
                    return Err(Error::Invalid("invalid upgrade input"));
                }
                rows.extend(r.legacy_records(&path.join(table).to_string_lossy(), table)?);
            }
            Ok(rows)
        })
    }

    pub fn acknowledge(&self, ids: &[String]) -> Result<State> {
        self.store.batch_transaction(|tx| {
            let mut state: State = tx
                .read()
                .document(DocumentKind::Setting, KEY)?
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            state.applied.extend(ids.iter().cloned());
            tx.update_documents(&[(
                DocumentKind::Setting,
                KEY,
                Some(&serde_json::to_value(&state)?),
            )])?;
            Ok(state)
        })
    }

    pub fn complete_documents(&self) -> Result<State> {
        let mut state = self.state()?;
        state.phase = "completed".into();
        let saved = self.save(&state)?;
        self.cleanup_media()?;
        Ok(saved)
    }

    pub fn media_path(&self, record: &LegacyRecord) -> Result<PathBuf> {
        let input = Path::new(&record.source_path)
            .parent()
            .ok_or(Error::Invalid("invalid media source"))?;
        let state = self.state()?;
        if !state.inputs.iter().any(|p| p == input) {
            return Err(Error::Invalid("unknown media source"));
        }
        let directory = checked_root(
            &input
                .parent()
                .ok_or(Error::Invalid("invalid media parent"))?
                .join("media"),
        )?;
        if !directory.starts_with(self.base.join("sources")) {
            return Err(Error::Invalid("invalid media directory"));
        }
        Ok(
            directory
                .join(media_name(&record.payload).ok_or(Error::Invalid("invalid media name"))?),
        )
    }

    pub(super) fn cleanup_media(&self) -> Result<()> {
        for input in &self.state()?.inputs {
            let input = checked_root(input)?;
            if !input.starts_with(self.base.join("sources"))
                || input.file_name().is_none_or(|n| n != "input")
            {
                return Err(Error::Invalid("invalid media cleanup"));
            }
            clean(
                &input
                    .parent()
                    .ok_or(Error::Invalid("invalid media parent"))?
                    .join("media"),
            )?;
        }
        Ok(())
    }

    pub(super) fn capture_media(
        &self,
        source: &Path,
        input: &Path,
        handles: &mut Vec<(File, PathBuf, Vec<u8>)>,
    ) -> Result<()> {
        let bytes = match fs::read(input.join("watermarks.json")) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let rows: Value = serde_json::from_slice(&bytes)?;
        let directory = checked_root(
            &input
                .parent()
                .ok_or(Error::Invalid("invalid input"))?
                .join("media"),
        )?;
        fs::create_dir_all(&directory)?;
        for row in rows.as_array().into_iter().flatten() {
            if row["id"] == "builtin" {
                continue;
            }
            let Some(name) = media_name(row) else {
                continue;
            };
            let file = row["file"].as_str().unwrap_or_default();
            let path = source.join("watermarks").join(file);
            let capture = (|| -> Result<_> {
                Self::read_source(&source.join("watermarks"), self.base.parent().unwrap())?;
                if !aixkom_store::check_plain_file(&path)? {
                    return Ok(None);
                }
                let mut options = OpenOptions::new();
                options.read(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    options.share_mode(1);
                }
                let mut f = options.open(&path)?;
                aixkom_store::check_single_link(&f)?;
                if f.metadata()?.len() > MEDIA_LIMIT {
                    return Ok(None);
                }
                let mut data = Vec::new();
                Read::by_ref(&mut f)
                    .take(MEDIA_LIMIT + 1)
                    .read_to_end(&mut data)?;
                if data.len() as u64 > MEDIA_LIMIT {
                    return Ok(None);
                }
                let digest = Sha256::digest(&data).to_vec();
                if hex(&digest)
                    != row["sha256"]
                        .as_str()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                {
                    return Ok(None);
                }
                f.rewind()?;
                if hash(&mut f)? != digest {
                    return Err(Error::Invalid("source media changed"));
                }
                let target = directory.join(name);
                if aixkom_store::check_plain_file(&target)? {
                    if hash(&mut File::open(&target)?)? == digest {
                        return Ok(Some((f, digest)));
                    }
                    fs::remove_file(&target)?;
                }
                let mut dest = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)?;
                use std::io::Write;
                dest.write_all(&data)?;
                dest.sync_all()?;
                if hash(&mut File::open(target)?)? != digest {
                    return Err(Error::Invalid("media copy changed"));
                }
                Ok(Some((f, digest)))
            })();
            // Invalid individual assets remain visible as unavailable; never fall back to an arbitrary source path.
            if let Ok(Some((file, digest))) = capture {
                handles.push((file, path, digest));
            }
        }
        Ok(())
    }
}

fn media_name(row: &Value) -> Option<String> {
    let file = row["file"].as_str()?;
    if file.is_empty()
        || file.contains("..")
        || file
            .chars()
            .any(|c| c.is_control() || "/\\:<>\"|?*".contains(c))
        || file.ends_with([' ', '.'])
    {
        return None;
    }
    let digest = row["sha256"].as_str()?;
    let stem = file.split('.').next()?.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CLOCK$"].contains(&stem.as_str())
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9')
    {
        return None;
    }
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let ext = Path::new(file).extension()?.to_str()?.to_ascii_lowercase();
    if !["png", "webp", "jpg", "jpeg", "bmp"].contains(&ext.as_str()) {
        return None;
    }
    Some(format!("{}.{}", digest.to_ascii_lowercase(), ext))
}

pub fn document_item(record: LegacyRecord, key: String, payload: Value) -> Result<Item> {
    let id = hex(&Sha256::digest(serde_json::to_vec(&(
        &record.source_path,
        &record.source_table,
        &record.source_key,
        &record.source_version,
        &key,
    ))?));
    Ok(Item {
        id,
        key,
        table: record.source_table.clone(),
        payload,
        current: None,
        conflict: false,
        applicable: true,
        selected: true,
        applied: false,
        record,
        reason: String::new(),
        dependencies: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> (tempfile::TempDir, PathBuf, Upgrade) {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("legacy");
        fs::create_dir_all(source.join("watermarks")).unwrap();
        fs::write(source.join("watermarks/mark.png"), b"synthetic-media").unwrap();
        fs::write(source.join("watermarks.json"),json!([{"id":"mark","name":"Mark","file":"mark.png","sha256":hex(&Sha256::digest(b"synthetic-media"))}]).to_string()).unwrap();
        let u = Upgrade::new(&tmp.path().join("rust")).unwrap();
        u.detect(Some(&source)).unwrap();
        (tmp, source, u)
    }
    fn copied(u: &Upgrade) -> bool {
        let row = u.documents("watermarks.json").unwrap().remove(0);
        u.media_path(&row).unwrap().is_file()
    }
    #[test]
    fn media_filename_rejects_path_traversal_streams_and_devices() {
        for file in [
            "../a.png",
            r"a\b.png",
            "a/b.png",
            "..png",
            "a.png:stream",
            "CON.png",
            "LPT1.png",
            "a.png ",
        ] {
            assert!(
                media_name(&json!({"file":file,"sha256":"0".repeat(64)})).is_none(),
                "{file}"
            );
        }
    }
    #[test]
    fn source_hardlink_and_over_limit_media_are_not_copied() {
        for hardlink in [true, false] {
            let (_tmp, source, u) = source();
            let path = source.join("watermarks/mark.png");
            if hardlink {
                fs::hard_link(&path, source.join("hardlink.png")).unwrap();
            } else {
                let file = OpenOptions::new().write(true).open(&path).unwrap();
                file.set_len(MEDIA_LIMIT + 1).unwrap();
            }
            u.prepare().unwrap();
            assert!(!copied(&u));
        }
    }
    #[test]
    fn media_completion_cleans_only_media_and_leaves_legacy_records() {
        let (_tmp, _source, u) = source();
        u.prepare().unwrap();
        assert!(copied(&u));
        u.complete_documents().unwrap();
        assert!(!copied(&u));
        assert_eq!(u.documents("watermarks.json").unwrap().len(), 1);
    }
    #[cfg(windows)]
    #[test]
    fn source_reparse_directory_is_rejected_without_copying_image() {
        use std::os::windows::process::CommandExt;
        let (tmp, source, u) = source();
        let moved = tmp.path().join("redirected");
        fs::rename(source.join("watermarks"), &moved).unwrap();
        let output = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(source.join("watermarks"))
            .arg(moved)
            .creation_flags(0x08000000 | 0x4000)
            .output()
            .unwrap();
        assert!(output.status.success());
        u.prepare().unwrap();
        assert!(!copied(&u));
        fs::remove_dir(source.join("watermarks")).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn copied_media_source_handle_rejects_writers_until_history_import_finishes() {
        let (_tmp, source, u) = source();
        u.prepare_with(
            |_| Ok(()),
            |_, _| {
                assert!(
                    OpenOptions::new()
                        .write(true)
                        .open(source.join("watermarks/mark.png"))
                        .is_err()
                );
                Ok(())
            },
        )
        .unwrap();
        assert!(
            OpenOptions::new()
                .write(true)
                .open(source.join("watermarks/mark.png"))
                .is_ok()
        );
    }
}
