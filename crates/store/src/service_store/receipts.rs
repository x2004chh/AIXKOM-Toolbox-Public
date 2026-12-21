use super::*;
sql_row!(ReceiptInsert {
    account,
    product,
    name,
    authors,
    created,
    stage,
    message
});
#[derive(Debug, Clone, Copy)]
pub struct ReceiptIdentity<'a> {
    pub account: &'a str,
    pub product: &'a str,
    pub name: &'a str,
    pub authors: &'a str,
}
impl ReadSnapshot<'_> {
    pub fn reusable_loose_receipt(
        &self,
        account: &str,
        product: &str,
        display: &str,
        authors: &str,
    ) -> Result<Option<ReceiptRow>> {
        one(
            self.0,
            "SELECT r.* FROM qc_workbench_receipts r JOIN qc_workbench_plan_names n ON n.tracking=r.name LEFT JOIN qc_workbench_batch_items i ON i.name=r.name WHERE r.account=? AND r.product=? AND n.display=? AND r.authors=? AND r.stage='waiting' AND r.plan IS NULL AND i.batch IS NULL",
            params![account, product, display, authors],
        )
    }
    pub fn receipt_matches(&self, key: &ReceiptIdentity<'_>) -> Result<bool> {
        exists(
            self.0,
            "SELECT 1 FROM qc_workbench_receipts WHERE account=? AND product=? AND name=? AND authors=?",
            params![key.account, key.product, key.name, key.authors],
        )
    }
    pub fn has_pending_receipt(&self, account: Option<&str>) -> Result<bool> {
        exists(
            self.0,
            "SELECT 1 FROM qc_workbench_receipts WHERE stage!='paused' AND (? IS NULL OR account=?) LIMIT 1",
            params![account, account],
        )
    }
    pub fn receipt_plan_used(&self, account: &str, plan: &str, except: &str) -> Result<bool> {
        exists(
            self.0,
            "SELECT 1 FROM qc_workbench_receipts WHERE account=? AND plan=? AND name!=?",
            params![account, plan, except],
        )
    }
    pub fn receipt_by_name(&self, name: &str) -> Result<Option<ReceiptRow>> {
        one(
            self.0,
            "SELECT * FROM qc_workbench_receipts WHERE name=?",
            params![name],
        )
    }
}
impl BatchWrite<'_> {
    pub fn insert_receipt(&self, row: &ReceiptInsert) -> Result<usize> {
        Ok(self.0.execute("INSERT OR IGNORE INTO qc_workbench_receipts(account,product,name,authors,created,stage,message) VALUES(?,?,?,?,?,?,?)",params![row.account,row.product,row.name,row.authors,row.created,row.stage,row.message])?)
    }
}
impl ReadSnapshot<'_> {
    pub fn receipt_status(&self) -> Result<Vec<ReceiptStatusRow>> {
        rows(
            self.0,
            r###"SELECT account AS account_id,product AS product_id,COALESCE(n.display,r.name) AS plan_name,authors,
                        COALESCE(plan,'') AS plan_id,stage AS status,message
                        FROM qc_workbench_receipts r LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name
                        ORDER BY r.created DESC"###,
            [],
        )
    }
    pub fn receipt_for_pause(
        &self,
        account: &str,
        name: &str,
        plan: &str,
    ) -> Result<Option<ReceiptDisplay>> {
        one(
            self.0,
            r###"SELECT COALESCE(n.display,r.name) AS display FROM qc_workbench_receipts r
                          LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE account=? AND r.name=?
                          AND plan=? AND stage='needs_confirmation'"###,
            params![account, name, plan],
        )
    }
    pub fn pending_receipts(&self, account: &str) -> Result<Vec<PendingReceipt>> {
        rows(
            self.0,
            r###"SELECT r.*,n.display,n.official_id,n.submitted,i.batch,i.plan AS batch_plan,f.proof FROM qc_workbench_receipts r
                               LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name
                               LEFT JOIN qc_workbench_batch_items i ON i.name=r.name
                               LEFT JOIN qc_workbench_preflight f ON f.tracking=r.name
                               WHERE r.account=? AND r.stage!='paused' ORDER BY r.created"###,
            params![account],
        )
    }
}

impl BatchWrite<'_> {
    pub fn touch_receipt(&self, name: &str, created: f64) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_workbench_receipts SET created=? WHERE name=?"###,
            params![created, name],
        )?)
    }
    pub fn update_receipt(
        &self,
        name: &str,
        plan: Option<&str>,
        stage: &str,
        message: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_workbench_receipts SET plan=?,stage=?,message=?
                          WHERE name=? AND (plan IS NULL OR plan=?) AND stage!='paused'
                          AND (stage!='pause_requested' OR ? IN ('pause_requested','paused'))"###,
            params![plan, stage, message, name, plan, stage],
        )?)
    }
    pub fn claim_receipt_pause(
        &self,
        name: &str,
        plan: &str,
        expected_stage: &str,
        message: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(r###"UPDATE qc_workbench_receipts SET plan=?,stage='pause_requested',message=?
                                            WHERE name=? AND stage=? AND (plan IS NULL OR plan=?)"###,params![plan,message,name,expected_stage,plan])?)
    }
    pub fn message_unpaused_receipt(&self, name: &str, message: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_workbench_receipts SET message=? WHERE name=? AND stage!='paused'"###,
            params![message, name],
        )?)
    }
}
