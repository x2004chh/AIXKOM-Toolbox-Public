use super::*;
#[derive(Debug, PartialEq)]
pub struct RememberCounts {
    pub relation: usize,
    pub edits: usize,
}
#[derive(Debug, PartialEq)]
pub struct EditCandidates {
    pub uncertain: Option<ExistingEditRow>,
    pub prepared: Option<ExistingEditRow>,
}
impl ReadSnapshot<'_> {
    pub fn existing_edit_candidates(&self, key: GroupKey<'_>) -> Result<EditCandidates> {
        let uncertain = one(
            self.0,
            "SELECT * FROM qc_existing_edits WHERE advertiser=? AND product=? AND target=? COLLATE NOCASE AND stage IN ('sending','unknown') ORDER BY rowid DESC LIMIT 1",
            params![key.advertiser, key.product, key.target],
        )?;
        let prepared = one(
            self.0,
            "SELECT * FROM qc_existing_edits WHERE advertiser=? AND product=? AND target=? AND stage='prepared' ORDER BY rowid DESC LIMIT 1",
            params![key.advertiser, key.product, key.target],
        )?;
        Ok(EditCandidates {
            uncertain,
            prepared,
        })
    }
}
impl BatchWrite<'_> {
    pub fn remember_relation(
        &self,
        row: &RelationCheckRow,
        covered: bool,
    ) -> Result<RememberCounts> {
        let relation=self.0.execute("INSERT INTO qc_existing_relation_checks VALUES(?,?,?,?,?,?) ON CONFLICT(advertiser,product,target) DO UPDATE SET captured=excluded.captured,options=excluded.options,reason=excluded.reason WHERE excluded.captured>qc_existing_relation_checks.captured OR (excluded.captured=qc_existing_relation_checks.captured AND excluded.options='[]')",params![row.advertiser,row.product,row.target,row.captured,row.options,row.reason])?;
        let edits = if relation > 0 && covered {
            self.0.execute("UPDATE qc_existing_edits SET stage='review',message=? WHERE advertiser=? AND product=? AND target=? AND stage='prepared'",params![row.reason,row.advertiser,row.product,row.target])?
        } else {
            0
        };
        Ok(RememberCounts { relation, edits })
    }
}
impl ReadSnapshot<'_> {
    pub fn relation_check(&self, key: GroupKey<'_>) -> Result<Option<RelationCheckRow>> {
        one(
            self.0,
            r###"SELECT * FROM qc_existing_relation_checks WHERE advertiser=? AND product=? AND target=?"###,
            params![key.advertiser, key.product, key.target],
        )
    }
    pub fn existing_edit(&self, ticket: Option<&str>) -> Result<Option<ExistingEditRow>> {
        one(
            self.0,
            r###"SELECT * FROM qc_existing_edits WHERE ticket=?"###,
            params![ticket],
        )
    }
    pub fn latest_existing_edit(&self) -> Result<Option<ExistingEditRow>> {
        one(
            self.0,
            r###"SELECT * FROM qc_existing_edits
                ORDER BY CASE WHEN stage IN ('sending','unknown') THEN 0 WHEN stage='prepared' THEN 1 ELSE 2 END,
                rowid DESC LIMIT 1"###,
            [],
        )
    }
}

impl BatchWrite<'_> {
    pub fn set_existing_edit_stage(
        &self,
        ticket: &str,
        stage: &str,
        message: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_existing_edits SET stage=?,message=? WHERE ticket=?"###,
            params![stage, message, ticket],
        )?)
    }
    pub fn invalidate_prepared_edits(&self, key: GroupKey<'_>, message: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_existing_edits SET stage='review',message=? WHERE advertiser=?
                            AND product=? AND target=? AND stage='prepared'"###,
            params![message, key.advertiser, key.product, key.target],
        )?)
    }
    pub fn record_positive_relation(
        &self,
        key: GroupKey<'_>,
        captured: f64,
        reason: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(r###"INSERT INTO qc_existing_relation_checks VALUES(?,?,?,?,'[]',?)
                        ON CONFLICT(advertiser,product,target) DO UPDATE SET captured=excluded.captured,
                        options='[]',reason=excluded.reason WHERE excluded.captured>=qc_existing_relation_checks.captured"###,params![key.advertiser,key.product,key.target,captured,reason])?)
    }
    pub fn claim_existing_edit(&self, ticket: &str, message: &str) -> Result<usize> {
        Ok(self.0.execute(r###"UPDATE qc_existing_edits SET stage='sending',message=? WHERE ticket=? AND stage='prepared'"###,params![message,ticket])?)
    }
    pub fn message_prepared_edit(&self, ticket: &str, message: &str) -> Result<usize> {
        Ok(self.0.execute(
            r###"UPDATE qc_existing_edits SET message=? WHERE ticket=? AND stage='prepared'"###,
            params![message, ticket],
        )?)
    }
}
impl BatchWrite<'_> {
    pub fn insert_existing_edit(&self, row: &ExistingEditRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT INTO qc_existing_edits VALUES (?,?,?,?,?,?,?,?)"###,
            params![
                &row.ticket,
                &row.advertiser,
                &row.product,
                &row.target,
                &row.request,
                &row.proof,
                &row.stage,
                &row.message
            ],
        )?)
    }
}
