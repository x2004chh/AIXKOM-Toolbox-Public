use crate::*;

impl LiveclipService {
    pub fn task_history_rows(&self) -> TaskResult<Vec<TaskHistoryRow>> {
        self.store.task_history_rows()
    }

    pub fn tasks(&self, filter: &TaskFilter, after: Option<&str>) -> TaskResult<TaskPage> {
        self.store.tasks(filter, after)
    }

    pub fn review_details(&self, review_id: &str) -> TaskResult<ReviewDetails> {
        self.store.review_details(review_id)
    }

    pub fn project_work(&self, project_id: &str) -> TaskResult<ProjectWork> {
        self.store.project_work(project_id)
    }

    pub fn media_metadata(&self, media_id: &str) -> TaskResult<MediaMetadata> {
        self.store.media_metadata(media_id)
    }

    pub fn rename_project(
        &self,
        command: &RevisionRequest,
        project_id: &str,
        display_name: &str,
    ) -> TaskResult<ProjectView> {
        self.mutate(|now| {
            self.store
                .rename_project(command, project_id, display_name, now)
        })
    }

    pub fn rename_media(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        display_name: &str,
    ) -> TaskResult<MediaMetadataReceipt> {
        self.mutate(|now| {
            self.store
                .rename_media(command, media_id, display_name, now)
        })
    }

    pub fn add_product_mark(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        text: &str,
        at_ms: u64,
    ) -> TaskResult<MediaMetadataReceipt> {
        self.mutate(|now| {
            self.store
                .add_product_mark(command, media_id, text, at_ms, now)
        })
    }

    pub fn delete_product_mark(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        mark_id: &str,
    ) -> TaskResult<MediaMetadataReceipt> {
        self.mutate(|now| {
            self.store
                .delete_product_mark(command, media_id, mark_id, now)
        })
    }
}
