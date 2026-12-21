use super::*;
#[derive(Debug, Clone, Copy)]
pub enum BatchItemStage {
    Skipped,
    NeedsDraft,
    ProductFailed,
    ProductUnavailable,
    ProductNoMatch,
    Submitted,
    PublishedPausePending,
    Published,
}
#[derive(Debug, PartialEq)]
pub struct BatchItemWriteCounts {
    pub changed: usize,
    pub conflict_message: usize,
}
impl BatchWrite<'_> {
    /// The caller records journal.outcome in this same transaction after a change.
    pub fn write_batch_item(
        &self,
        batch: &str,
        tracking: &str,
        stage: BatchItemStage,
        message: &str,
        plan: &str,
        conflict_message: &str,
    ) -> Result<BatchItemWriteCounts> {
        let (stage, previous, guarded) = match stage {
            BatchItemStage::Skipped => (
                "skipped",
                &[
                    "ready",
                    "needs_draft",
                    "product_failed",
                    "delivery_conflict",
                ][..],
                true,
            ),
            BatchItemStage::NeedsDraft => (
                "needs_draft",
                &["ready", "needs_draft", "product_failed"][..],
                true,
            ),
            BatchItemStage::ProductFailed => (
                "product_failed",
                &["ready", "needs_draft", "product_failed"][..],
                true,
            ),
            BatchItemStage::ProductUnavailable => (
                "product_unavailable",
                &[
                    "ready",
                    "needs_draft",
                    "product_failed",
                    "delivery_conflict",
                ][..],
                true,
            ),
            BatchItemStage::ProductNoMatch => (
                "product_no_match",
                &[
                    "ready",
                    "needs_draft",
                    "product_failed",
                    "delivery_conflict",
                ][..],
                true,
            ),
            BatchItemStage::Submitted => ("submitted", &["sending", "submitted"][..], false),
            BatchItemStage::PublishedPausePending => (
                "published_pause_pending",
                &["sending", "submitted", "published_pause_pending"][..],
                false,
            ),
            BatchItemStage::Published => (
                "published",
                &["sending", "submitted", "published_pause_pending"][..],
                false,
            ),
        };
        let slots = vec!["?"; previous.len()].join(",");
        let guard = if guarded {
            " AND plan='' AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='')) AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)"
        } else {
            ""
        };
        let mut args = vec![stage, message, plan, batch, tracking];
        args.extend_from_slice(previous);
        let changed=self.0.execute(&format!("UPDATE qc_workbench_batch_items SET stage=?,message=?,plan=? WHERE batch=? AND name=? AND stage IN ({slots}){guard}"),rusqlite::params_from_iter(args))?;
        let conflict_message = if matches!(stage, "needs_draft" | "product_failed") {
            self.0.execute("UPDATE qc_workbench_batch_items SET message=? WHERE batch=? AND name=? AND stage='delivery_conflict' AND plan=''",params![conflict_message,batch,tracking])?
        } else {
            0
        };
        Ok(BatchItemWriteCounts {
            changed,
            conflict_message,
        })
    }
}
#[derive(Debug, PartialEq)]
pub struct WorkbenchReleaseCounts {
    pub released: bool,
    pub receipts: usize,
    pub names: usize,
    pub preflight: usize,
    pub items: usize,
}
#[derive(Debug, Clone, Copy)]
pub enum ConflictTransition<'a> {
    Skip {
        cancelled_message: &'a str,
    },
    NormalizeLegacy {
        cancelled_message: &'a str,
        message: &'a str,
    },
}
sql_row!(ReleaseEvidence {
    stage,
    plan,
    submitted,
    official_id,
    pause_stage,
    pause_plan
});
impl ReadSnapshot<'_> {
    pub fn preflight(&self, tracking: Option<&str>) -> Result<Option<PreflightRow>> {
        one(
            self.0,
            "SELECT * FROM qc_workbench_preflight WHERE tracking=?",
            params![tracking],
        )
    }
    pub fn batch_receipt_items(&self, batch: &str) -> Result<Vec<BatchReceiptItem>> {
        rows(
            self.0,
            "SELECT i.name AS item_id,i.product AS product_id,COALESCE(n.display,i.name) AS plan_name,g.targets,g.handles,g.kind AS group_kind,g.separate_group,i.stage AS status,i.plan AS plan_id,i.message,n.submitted,n.official_id,p.retried,p.halted,EXISTS(SELECT 1 FROM qc_excluded_products x WHERE x.id=i.product) AS merchant_excluded,EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name) AS has_receipt FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name LEFT JOIN qc_workbench_item_progress p ON p.tracking=i.name AND p.batch=i.batch WHERE i.batch=? ORDER BY i.position,COALESCE(g.ordinal,0),i.rowid",
            params![batch],
        )
    }
    /// Same evidence query as workbench_conflicts; JSON interpretation belongs to the caller.
    pub fn workbench_duplicate_rows(
        &self,
        account: &str,
        product: &str,
        exclude: Option<&str>,
    ) -> Result<WorkbenchCreationEvidence> {
        self.workbench_creation_evidence(account, product, exclude)
    }
}
impl BatchWrite<'_> {
    pub fn insert_plan_name_if_absent(&self, tracking: &str, display: &str) -> Result<usize> {
        Ok(self.0.execute(
            "INSERT OR IGNORE INTO qc_workbench_plan_names(tracking,display) VALUES(?,?)",
            params![tracking, display],
        )?)
    }
    pub fn set_plan_submitted(&self, tracking: &str, submitted: Option<f64>) -> Result<usize> {
        Ok(self.0.execute(
            "UPDATE qc_workbench_plan_names SET submitted=? WHERE tracking=?",
            params![submitted, tracking],
        )?)
    }
    pub fn claim_workbench_creation(
        &self,
        batch: &str,
        tracking: &str,
        stage: &str,
        message: &str,
    ) -> Result<usize> {
        Ok(self.0.execute("UPDATE qc_workbench_batch_items SET stage='sending',message=? WHERE batch=? AND name=? AND stage=? AND plan='' AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name) AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))",params![message,batch,tracking,stage])?)
    }
    pub fn release_workbench_creation(
        &self,
        batch: &str,
        tracking: &str,
        attempted: Option<f64>,
        message: &str,
    ) -> Result<WorkbenchReleaseCounts> {
        let evidence: Option<ReleaseEvidence> = one(
            self.0,
            "SELECT i.stage,i.plan,n.submitted,n.official_id,r.stage AS pause_stage,r.plan AS pause_plan FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name LEFT JOIN qc_workbench_receipts r ON r.name=i.name WHERE i.batch=? AND i.name=?",
            params![batch, tracking],
        )?;
        let mut result = WorkbenchReleaseCounts {
            released: false,
            receipts: 0,
            names: 0,
            preflight: 0,
            items: 0,
        };
        let Some(r) = evidence else { return Ok(result) };
        if !matches!(&r.stage,SqlCell::Text(s) if s=="sending" || s=="submitted")
            || truthy(&r.plan)
            || truthy(&r.official_id)
            || !match attempted {
                None => matches!(r.submitted, SqlCell::Null),
                Some(attempted) => numeric_equal(&r.submitted, attempted),
            }
            || truthy(&r.pause_plan)
            || !matches!(&r.pause_stage, SqlCell::Null)
                && r.pause_stage != SqlCell::Text("waiting".into())
        {
            return Ok(result);
        }
        result.receipts=self.0.execute("DELETE FROM qc_workbench_receipts WHERE name=? AND stage='waiting' AND COALESCE(plan,'')=''",params![tracking])?;
        result.names = self.set_plan_submitted(tracking, None)?;
        result.preflight = self.delete_preflight(tracking)?;
        result.items=self.0.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict',message=? WHERE batch=? AND name=?",params![message,batch,tracking])?;
        result.released = true;
        Ok(result)
    }
    pub fn batch_conflict_transition(
        &self,
        batch: &str,
        owner: &str,
        tracking: &str,
        transition: ConflictTransition<'_>,
    ) -> Result<usize> {
        match transition {
            ConflictTransition::Skip{cancelled_message}=>Ok(self.0.execute("UPDATE qc_workbench_batch_items SET stage='skipped',message='已按选择跳过本款的投放互斥确认。' WHERE batch=? AND account=? AND name=? AND (stage='delivery_conflict' OR (stage='needs_draft' AND message=?)) AND plan='' AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='')) AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)",params![batch,owner,tracking,cancelled_message])?),
            ConflictTransition::NormalizeLegacy{cancelled_message,message}=>Ok(self.0.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict',message=? WHERE batch=? AND name=? AND stage='needs_draft' AND message=? AND plan='' AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='')) AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)",params![message,batch,tracking,cancelled_message])?),
        }
    }
}
impl ReadSnapshot<'_> {
    pub fn batch_receipt_ref(
        &self,
        batch: &str,
        product: &str,
        tracking: &str,
    ) -> Result<Option<BatchReceiptRef>> {
        one(
            self.0,
            r###"SELECT i.name,n.display,n.submitted,n.official_id,f.proof FROM qc_workbench_batch_items i
                    LEFT JOIN qc_workbench_plan_names n ON i.name=n.tracking
                    LEFT JOIN qc_workbench_preflight f ON i.name=f.tracking WHERE i.batch=? AND i.product=? AND i.name=?"###,
            params![batch, product, tracking],
        )
    }
    pub fn journal_draft_products(&self, batch: &str) -> Result<Vec<JournalDraftProduct>> {
        rows(
            self.0,
            r###"SELECT i.product,i.name,i.stage,i.plan,n.official_id,n.submitted,
        g.handles, g.targets, r.name AS receipt FROM qc_workbench_batch_items i
        LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        LEFT JOIN qc_workbench_receipts r ON r.name=i.name WHERE i.batch=?"###,
            params![batch],
        )
    }
    pub fn recheckable_batch_items(
        &self,
        batch: &str,
        account: &str,
        tracking: &str,
        stage: &str,
        message_like: &str,
    ) -> Result<Vec<RecheckItem>> {
        rows(
            self.0,
            r###"SELECT i.name,g.handles FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n
                    ON n.tracking=i.name LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
                    WHERE i.batch=? AND i.account=? AND i.name=? AND i.stage=?
                    AND i.message LIKE ? AND i.plan='' AND n.submitted IS NULL AND COALESCE(n.official_id,'')=''
                    AND NOT EXISTS (SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name)"###,
            params![batch, account, tracking, stage, message_like],
        )
    }
}

impl BatchWrite<'_> {
    pub fn delete_preflight(&self, tracking: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"DELETE FROM qc_workbench_preflight WHERE tracking=?"###,
            params![tracking],
        )?)
    }
    pub fn insert_preflight(&self, tracking: Option<&str>, proof: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT INTO qc_workbench_preflight(tracking,proof) VALUES (?,?)"###,
            params![tracking, proof],
        )?)
    }
    pub fn confirm_workbench_creation(&self, tracking: &str, plan: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_workbench_plan_names SET official_id=? WHERE tracking=?
                         AND submitted IS NOT NULL AND COALESCE(official_id,'') IN ('',?)"###,
            params![plan, tracking, plan],
        )?)
    }
    pub fn normalize_receipt_claim(&self, batch: &str, tracking: &str) -> Result<usize> {
        Ok(self.0.execute(r###"UPDATE qc_workbench_batch_items SET stage='submitted' WHERE batch=? AND name=?
                AND (stage='unknown' OR (stage IN ('ready','needs_draft','product_failed','skipped','delivery_conflict','product_unavailable','product_no_match') AND
                (plan!='' OR EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name
                 AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='')) OR EXISTS(SELECT 1 FROM qc_workbench_receipts r
                 WHERE r.name=qc_workbench_batch_items.name))))"###,params![batch,tracking])?)
    }
}
