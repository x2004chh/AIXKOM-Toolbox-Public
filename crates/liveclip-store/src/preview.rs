use crate::{
    db::{from_json, required_id},
    *,
};
use rusqlite::{OptionalExtension, params};

/// Native-only locator. Neither branch grants access to a file by itself.
#[derive(Debug, PartialEq, Eq)]
pub enum StoredPreviewLocator {
    Recording {
        relative_path: String,
    },
    ManagedImport {
        relative_path: String,
        object_key: String,
    },
    ProjectRebind {
        project_id: String,
        readonly_ref: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum StoredPreviewSource {
    Ready {
        locator: StoredPreviewLocator,
        sha256: String,
        file_bytes: u64,
        media_revision: u64,
        project_revision: Option<u64>,
    },
    PendingSeal,
    Unavailable,
}

impl LiveclipStore {
    pub fn preview_media_source(
        &self,
        project_id: Option<&str>,
        media_id: &str,
    ) -> TaskResult<StoredPreviewSource> {
        required_id(media_id)?;
        if let Some(id) = project_id {
            required_id(id)?;
        }
        self.read(|db| {
            let row = db
                .query_row(
                    "SELECT m.seal_state,m.recording_id,m.managed_relative_path,m.content_sha256,
                        m.file_bytes,m.metadata_revision,p.rebound_readonly_ref,j.revision
                 FROM live_media m LEFT JOIN live_project_media p
                   ON p.media_id=m.media_id AND p.project_id=?1 AND p.state='linked'
                 LEFT JOIN live_project j ON j.project_id=p.project_id
                 WHERE m.media_id=?2",
                    params![project_id, media_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<u64>>(4)?,
                            r.get::<_, u64>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, Option<u64>>(7)?,
                        ))
                    },
                )
                .optional()?;
            let Some((
                seal,
                recording,
                managed,
                sha256,
                file_bytes,
                media_revision,
                rebound,
                revision,
            )) = row
            else {
                let prepared = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_file_intent
                     WHERE kind='recording_segment' AND state='prepared'
                       AND json_extract(publication_json,'$.publication.metadata.media_id')=?1)
                    OR EXISTS(SELECT 1 FROM live_local_media_import WHERE media_id=?1 AND published=0)",
                    [media_id],
                    |r| r.get::<_, bool>(0),
                )?;
                return Ok(if prepared {
                    StoredPreviewSource::PendingSeal
                } else {
                    StoredPreviewSource::Unavailable
                });
            };
            if seal != "sealed" {
                return Ok(if recording.is_some() {
                    StoredPreviewSource::PendingSeal
                } else {
                    StoredPreviewSource::Unavailable
                });
            }
            let Some((sha256, file_bytes)) = sha256.zip(file_bytes) else {
                return Ok(StoredPreviewSource::Unavailable);
            };
            if let (Some(project_id), Some(readonly_ref), Some(project_revision)) =
                (project_id, rebound, revision)
            {
                return Ok(StoredPreviewSource::Ready {
                    locator: StoredPreviewLocator::ProjectRebind {
                        project_id: project_id.into(),
                        readonly_ref,
                    },
                    sha256,
                    file_bytes,
                    media_revision,
                    project_revision: Some(project_revision),
                });
            }
            if let (None, Some(relative_path)) = (&recording, &managed) {
                let import: Option<(String, String, LocalMediaEvidence)> = db.query_row(
                    "SELECT i.reference,r.object_key,i.evidence_json FROM live_local_media_import i
                     JOIN live_media_reference r USING(reference)
                     WHERE i.media_id=?1 AND i.published=1 AND r.purpose='local_import'
                       AND r.consumed_task_id=i.task_id AND r.sha256=?2 AND r.file_bytes=?3",
                    params![media_id, sha256, file_bytes],
                    |r| Ok((r.get(0)?, r.get(1)?, from_json(r,2)?)),
                ).optional()?;
                if let Some((reference, object_key, evidence)) = import
                    && valid_registered_media_ref(&reference)
                    && *relative_path == local_media_path(&reference, evidence.format)
                {
                    return Ok(StoredPreviewSource::Ready {
                        locator: StoredPreviewLocator::ManagedImport { relative_path: relative_path.clone(), object_key },
                        sha256, file_bytes, media_revision, project_revision: None,
                    });
                }
            }
            if let (Some(recording), Some(relative_path)) = (recording, managed) {
                let published = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_file_intent
                     WHERE destination_key=?1 AND kind='recording_segment' AND state='published'
                       AND expected_sha256=?2 AND expected_bytes=?3
                       AND json_extract(publication_json,'$.publication.metadata.media_id')=?4
                       AND json_extract(publication_json,'$.publication.recording_id')=?5)",
                    params![relative_path, sha256, file_bytes, media_id, recording],
                    |r| r.get::<_, bool>(0),
                )?;
                if published {
                    return Ok(StoredPreviewSource::Ready {
                        locator: StoredPreviewLocator::Recording { relative_path },
                        sha256,
                        file_bytes,
                        media_revision,
                        project_revision: None,
                    });
                }
            }
            Ok(StoredPreviewSource::Unavailable)
        })
    }
}
