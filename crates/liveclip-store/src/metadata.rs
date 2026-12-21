use crate::{
    db::*,
    management::{expect_revision, mutation, project},
    queue::missing,
    *,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductMark {
    pub mark_id: String,
    pub text: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadata {
    pub media_id: String,
    pub display_name: String,
    pub revision: u64,
    pub product_marks: Vec<ProductMark>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadataReceipt {
    pub media_id: String,
    pub revision: u64,
    pub mark_id: Option<String>,
}

impl LiveclipStore {
    pub fn media_metadata(&self, media_id: &str) -> TaskResult<MediaMetadata> {
        self.read(|tx| media_metadata(tx, media_id))
    }

    pub fn rename_project(
        &self,
        command: &RevisionRequest,
        project_id: &str,
        display_name: &str,
        now: i64,
    ) -> TaskResult<ProjectView> {
        validate_display_text(display_name)?;
        self.write(|tx| {
            mutation(tx, command, TaskKind::Import, "project_rename", &(project_id, display_name), now, || {
                let current = project(tx, project_id)?;
                expect_revision(command, current.revision)?;
                tx.execute(
                    "UPDATE live_project SET display_name=?2,revision=?3,updated_at_ms=max(updated_at_ms,?4)
                     WHERE project_id=?1",
                    params![project_id, display_name.trim(), next_counter(current.revision)?, now],
                )?;
                project(tx, project_id)
            })
        })
    }

    pub fn rename_media(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        display_name: &str,
        now: i64,
    ) -> TaskResult<MediaMetadataReceipt> {
        validate_display_text(display_name)?;
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Import,
                "media_rename",
                &(media_id, display_name),
                now,
                || {
                    let current = media_metadata(tx, media_id)?;
                    expect_revision(command, current.revision)?;
                    let revision = next_counter(current.revision)?;
                    tx.execute(
                    "UPDATE live_media SET display_name=?2,metadata_revision=?3 WHERE media_id=?1",
                    params![media_id, display_name.trim(), revision],
                )?;
                    Ok(MediaMetadataReceipt {
                        media_id: media_id.into(),
                        revision,
                        mark_id: None,
                    })
                },
            )
        })
    }

    pub fn add_product_mark(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        text: &str,
        at_ms: u64,
        now: i64,
    ) -> TaskResult<MediaMetadataReceipt> {
        validate_display_text(text)?;
        if at_ms > MAX_SAFE_SEQUENCE {
            return Err(invalid("product mark time is out of range"));
        }
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Import,
                "product_mark_added",
                &(media_id, text, at_ms),
                now,
                || {
                    let mut current = media_metadata(tx, media_id)?;
                    expect_revision(command, current.revision)?;
                    let duration: Option<u64> = tx.query_row(
                        "SELECT duration_ms FROM live_media WHERE media_id=?1",
                        [media_id],
                        |row| row.get(0),
                    )?;
                    if duration.is_some_and(|end| at_ms >= end) {
                        return Err(invalid("product mark lies outside the media timeline"));
                    }
                    let mark_id = random_id(tx)?;
                    current.product_marks.push(ProductMark {
                        mark_id: mark_id.clone(),
                        text: text.trim().into(),
                        at_ms,
                    });
                    save_marks(tx, &current, mark_id)
                },
            )
        })
    }

    pub fn delete_product_mark(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        mark_id: &str,
        now: i64,
    ) -> TaskResult<MediaMetadataReceipt> {
        required_id(mark_id)?;
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Import,
                "product_mark_deleted",
                &(media_id, mark_id),
                now,
                || {
                    let mut current = media_metadata(tx, media_id)?;
                    expect_revision(command, current.revision)?;
                    let index = current
                        .product_marks
                        .iter()
                        .position(|mark| mark.mark_id == mark_id)
                        .ok_or_else(|| missing("product mark"))?;
                    current.product_marks.remove(index);
                    save_marks(tx, &current, mark_id.into())
                },
            )
        })
    }
}

fn validate_display_text(text: &str) -> TaskResult<()> {
    if text.trim().is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
        return Err(invalid("invalid display text"));
    }
    Ok(())
}

fn media_metadata(db: &Connection, media_id: &str) -> TaskResult<MediaMetadata> {
    db.query_row(
        "SELECT display_name,metadata_revision,product_marks_json FROM live_media WHERE media_id=?1",
        [media_id],
        |row| Ok(MediaMetadata {
            media_id: media_id.into(),
            display_name: row.get(0)?,
            revision: row.get(1)?,
            product_marks: from_json(row, 2)?,
        }),
    ).optional()?.ok_or_else(|| missing("media"))
}

fn save_marks(
    db: &Connection,
    metadata: &MediaMetadata,
    mark_id: String,
) -> TaskResult<MediaMetadataReceipt> {
    let revision = next_counter(metadata.revision)?;
    db.execute(
        "UPDATE live_media SET product_marks_json=?2,metadata_revision=?3 WHERE media_id=?1",
        params![metadata.media_id, json(&metadata.product_marks)?, revision],
    )?;
    Ok(MediaMetadataReceipt {
        media_id: metadata.media_id.clone(),
        revision,
        mark_id: Some(mark_id),
    })
}
