use super::*;
impl ReadSnapshot<'_> {
    pub fn legacy_batch_has_groups(&self, batch: &str) -> Result<bool> {
        exists(
            self.0,
            "SELECT 1 FROM qc_workbench_batch_items i JOIN qc_workbench_item_groups g ON g.tracking=i.name WHERE i.batch=? LIMIT 1",
            params![batch],
        )
    }
    pub fn legacy_batch_has_duplicate_products(&self, batch: &str) -> Result<bool> {
        exists(
            self.0,
            "SELECT 1 FROM qc_workbench_batch_items WHERE batch=? GROUP BY product HAVING COUNT(*)>1 LIMIT 1",
            params![batch],
        )
    }
}
impl ReadSnapshot<'_> {
    pub fn legacy_batch_meta(&self, batch: &str) -> Result<Option<LegacyBatchMeta>> {
        one(
            self.0,
            r###"SELECT account,started,config FROM qc_workbench_batches WHERE batch=?"###,
            params![batch],
        )
    }
    pub fn legacy_live_rows(
        &self,
        owner: &str,
        batch: &str,
        ready_message: &str,
    ) -> Result<Vec<LegacyLiveRow>> {
        rows(
            self.0,
            r###"SELECT i.product,i.name FROM qc_workbench_batch_items i
        JOIN qc_workbench_batches b ON b.batch=i.batch
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        WHERE i.batch=? AND i.account=? AND i.stage='ready' AND i.message=? AND i.plan=''
        AND n.submitted IS NULL AND COALESCE(n.official_id,'')='' AND NOT EXISTS
            (SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name)
        AND NOT EXISTS (SELECT 1 FROM qc_workbench_batch_items newer JOIN qc_workbench_batches nb ON nb.batch=newer.batch
            WHERE newer.account=i.account AND newer.product=i.product AND newer.batch!=b.batch AND nb.created>=b.created AND
            (newer.plan!='' OR newer.stage IN ('product_unavailable','product_no_match','sending','submitted',
                'unknown','published','published_pause_pending','paused') OR
                (newer.stage='skipped' AND newer.message LIKE '已核实本款所选号不可用。%') OR EXISTS
                (SELECT 1 FROM qc_workbench_plan_names sn WHERE sn.tracking=newer.name AND
                    (sn.submitted IS NOT NULL OR COALESCE(sn.official_id,'')!='')) OR EXISTS
                (SELECT 1 FROM qc_workbench_receipts sr WHERE sr.name=newer.name)))"###,
            params![batch, owner, ready_message],
        )
    }
    pub fn recent_legacy_batches(
        &self,
        owner: &str,
        after: f64,
        at: f64,
    ) -> Result<Vec<LegacyBatchStamp>> {
        rows(
            self.0,
            r###"SELECT batch,created FROM qc_workbench_batches WHERE account=? AND started=1
                             AND created>? AND created<=? ORDER BY created DESC"###,
            params![owner, after, at],
        )
    }
}
