ALTER TABLE live_media ADD COLUMN display_name TEXT NOT NULL DEFAULT '';
ALTER TABLE live_media ADD COLUMN metadata_revision INTEGER NOT NULL DEFAULT 1
    CHECK (metadata_revision BETWEEN 1 AND 9007199254740991);
ALTER TABLE live_media ADD COLUMN product_marks_json TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(product_marks_json) AND json_type(product_marks_json) = 'array');

ALTER TABLE live_review ADD COLUMN source_task_id TEXT DEFAULT NULL REFERENCES live_task(task_id);

-- Checked drafts retain their provenance even when the event feed was pruned.
WITH sources AS (
    SELECT json_extract(checkpoint_json, '$.position.review_id') AS review_id,
           json_extract(input_json, '$.payload.task_id') AS source_task_id
    FROM live_task
    WHERE kind = 'rules' AND state = 'succeeded'
      AND json_extract(input_json, '$.operation') = 'review_create'
      AND json_extract(checkpoint_json, '$.version') = 1
    UNION
    SELECT json_extract(payload_json, '$.review_id'), task_id
    FROM live_event WHERE kind = 'review_created'
)
UPDATE live_review
SET source_task_id = (
    SELECT min(s.source_task_id) FROM sources s JOIN live_task t ON t.task_id = s.source_task_id
    WHERE s.review_id = live_review.review_id
    HAVING count(*) = 1
);
