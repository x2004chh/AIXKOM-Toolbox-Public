use super::*;
#[derive(Debug, PartialEq)]
pub struct ApiDeleteCounts {
    pub creations: usize,
    pub groups: usize,
}
#[derive(Debug, PartialEq)]
pub struct ApiArchiveCounts {
    pub archived: usize,
    pub deleted: usize,
}
#[derive(Debug, PartialEq)]
pub struct ApiScopeCounts {
    pub replaced: usize,
    pub removed_pending: usize,
}
#[derive(Debug, PartialEq)]
pub struct ApiReleaseCounts {
    pub released: usize,
    pub scopes: usize,
    pub restored: usize,
}
#[derive(Debug, PartialEq)]
pub struct WorkbenchCreationEvidence {
    pub items: Vec<WorkbenchEvidenceRow>,
    pub loose_authors: Vec<SqlCell>,
}
#[derive(Debug, PartialEq)]
pub struct UnresolvedRow {
    pub product: SqlCell,
}
impl SqlRow for UnresolvedRow {
    fn from_row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self { product: r.get(0)? })
    }
}

impl ReadSnapshot<'_> {
    pub fn creations(&self, account: Option<&str>) -> Result<Vec<CreationRow>> {
        rows(
            self.0,
            "SELECT * FROM qc_creations WHERE account=?",
            params![account],
        )
    }
    pub fn api_plan_groups(&self, account: Option<&str>) -> Result<Vec<ApiPlanGroupRow>> {
        rows(
            self.0,
            "SELECT * FROM qc_api_plan_groups WHERE account=?",
            params![account],
        )
    }
    pub fn api_creation(
        &self,
        account: Option<&str>,
        product: Option<&str>,
    ) -> Result<Option<CreationRow>> {
        one(
            self.0,
            "SELECT * FROM qc_creations WHERE account=? AND product=?",
            params![account, product],
        )
    }
    pub fn creation_history(
        &self,
        account: Option<&str>,
        product: Option<&str>,
    ) -> Result<Vec<CreationHistoryRow>> {
        rows(
            self.0,
            "SELECT * FROM qc_creation_history WHERE account=? AND product=?",
            params![account, product],
        )
    }
    pub fn api_group_actors(&self, account: &str, product: &str) -> Result<Vec<SqlCell>> {
        Ok(self
            .0
            .prepare("SELECT actors FROM qc_api_plan_groups WHERE account=? AND product=?")?
            .query_map(params![account, product], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn api_scope(&self, key: ApiKey<'_>, plan: &str) -> Result<Option<ApiScopeRow>> {
        let (_, account, product, actors, name) = key.parts();
        one(
            self.0,
            "SELECT * FROM qc_api_creation_scopes WHERE account=? AND product=? AND actors=? AND name=? AND plan=?",
            params![account, product, actors, name, plan],
        )
    }
    pub fn api_creation_matches(&self, key: ApiKey<'_>, plan: &str) -> Result<bool> {
        let (table, account, product, actors, name) = key.parts();
        if matches!(key, ApiKey::Group { .. }) {
            exists(
                self.0,
                &format!(
                    "SELECT 1 FROM {table} WHERE account=? AND product=? AND name=? AND actors=? AND plan=?"
                ),
                params![account, product, name, actors, plan],
            )
        } else {
            exists(
                self.0,
                &format!(
                    "SELECT 1 FROM {table} WHERE account=? AND product=? AND name=? AND plan=?"
                ),
                params![account, product, name, plan],
            )
        }
    }
    pub fn pending_api_pause(&self, account: &str, plan: &str) -> Result<Option<PendingPause>> {
        one(
            self.0,
            "SELECT product,name FROM qc_creations WHERE account=? AND plan=? AND stage='pause_pending' UNION ALL SELECT product,name FROM qc_api_plan_groups WHERE account=? AND plan=? AND stage='pause_pending'",
            params![account, plan, account, plan],
        )
    }
    pub fn api_creation_evidence(
        &self,
        account: &str,
        product: &str,
    ) -> Result<Vec<ApiScopeEvidence>> {
        rows(
            self.0,
            "SELECT c.plan,c.stage,s.handles FROM (SELECT account,product,'' AS actors,name,plan,stage FROM qc_creations WHERE account=? AND product=? UNION ALL SELECT account,product,actors,name,plan,stage FROM qc_api_plan_groups WHERE account=? AND product=?) c LEFT JOIN qc_api_creation_scopes s ON s.account=c.account AND s.product=c.product AND s.actors=c.actors AND s.name=c.name AND s.plan=COALESCE(c.plan,'')",
            params![account, product, account, product],
        )
    }
    pub fn workbench_creation_evidence(
        &self,
        account: &str,
        product: &str,
        exclude: Option<&str>,
    ) -> Result<WorkbenchCreationEvidence> {
        let items = rows(
            self.0,
            "SELECT b.config,g.handles,g.targets FROM qc_workbench_batch_items i JOIN qc_workbench_batches b ON i.batch=b.batch LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name WHERE i.account=? AND i.product=? AND (? IS NULL OR i.name!=?) AND (i.plan!='' OR n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='' OR EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name) OR i.stage IN ('sending','submitted','unknown','published','published_pause_pending','paused'))",
            params![account, product, exclude, exclude],
        )?;
        let loose_authors=self.0.prepare("SELECT r.authors FROM qc_workbench_receipts r LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE r.account=? AND r.product=? AND NOT EXISTS(SELECT 1 FROM qc_workbench_batch_items i WHERE i.name=r.name) AND (COALESCE(r.plan,'')!='' OR COALESCE(n.official_id,'')!='' OR n.submitted IS NOT NULL)")?.query_map(params![account,product],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(WorkbenchCreationEvidence {
            items,
            loose_authors,
        })
    }
    pub fn unresolved_creation_rows(&self, account: &str) -> Result<Vec<UnresolvedRow>> {
        let mut found = rows(
            self.0,
            "SELECT DISTINCT i.product FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name WHERE i.account=? AND i.stage NOT IN ('published','paused') AND (i.stage IN ('sending','submitted','unknown','published_pause_pending') OR i.plan!='' OR n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='' OR EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name))",
            params![account],
        )?;
        found.extend(rows(self.0,"SELECT r.product FROM qc_workbench_receipts r LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE r.account=? AND r.stage!='paused' AND NOT EXISTS(SELECT 1 FROM qc_workbench_batch_items i WHERE i.name=r.name) AND (COALESCE(r.plan,'')!='' OR COALESCE(n.official_id,'')!='' OR n.submitted IS NOT NULL)",params![account])?);
        for table in ["qc_creations", "qc_api_plan_groups"] {
            found.extend(rows(self.0,&format!("SELECT product FROM {table} WHERE account=? AND stage NOT IN ('created','paused')"),params![account])?);
        }
        Ok(found)
    }
}
impl BatchWrite<'_> {
    pub fn delete_api_plan(
        &self,
        account: Option<&str>,
        plan: Option<&str>,
    ) -> Result<ApiDeleteCounts> {
        Ok(ApiDeleteCounts {
            creations: self.0.execute(
                "DELETE FROM qc_creations WHERE account=? AND plan=?",
                params![account, plan],
            )?,
            groups: self.0.execute(
                "DELETE FROM qc_api_plan_groups WHERE account=? AND plan=?",
                params![account, plan],
            )?,
        })
    }
    pub fn archive_api_creation(
        &self,
        account: &str,
        product: &str,
        prior: &str,
    ) -> Result<ApiArchiveCounts> {
        let archived=self.0.execute("INSERT OR IGNORE INTO qc_creation_history SELECT * FROM qc_creations WHERE account=? AND product=? AND plan=? AND stage IN ('created','paused')",params![account,product,prior])?;
        let deleted=self.0.execute("DELETE FROM qc_creations WHERE account=? AND product=? AND plan=? AND stage IN ('created','paused')",params![account,product,prior])?;
        Ok(ApiArchiveCounts { archived, deleted })
    }
    pub fn replace_api_scope(&self, row: &ApiScopeRow) -> Result<ApiScopeCounts> {
        let replaced = self.0.execute(
            "INSERT OR REPLACE INTO qc_api_creation_scopes VALUES (?,?,?,?,?,?)",
            params![
                row.account,
                row.product,
                row.actors,
                row.name,
                row.plan,
                row.handles
            ],
        )?;
        let removed_pending = if truthy(&row.plan) {
            self.0.execute("DELETE FROM qc_api_creation_scopes WHERE account=? AND product=? AND actors=? AND name=? AND plan=''",params![row.account,row.product,row.actors,row.name])?
        } else {
            0
        };
        Ok(ApiScopeCounts {
            replaced,
            removed_pending,
        })
    }
    pub fn confirm_api_creation(
        &self,
        key: ApiKey<'_>,
        plan: &str,
        from_inventory: bool,
    ) -> Result<usize> {
        let (table, account, product, actors, name) = key.parts();
        let stage = if from_inventory {
            "stage='pending'"
        } else {
            "stage IN ('pending','pending_named')"
        };
        if matches!(key, ApiKey::Group { .. }) {
            Ok(self.0.execute(&format!("UPDATE {table} SET plan=?,stage=CASE WHEN pause=1 THEN 'pause_pending' ELSE 'created' END WHERE account=? AND product=? AND name=? AND actors=? AND plan IS NULL AND {stage}"),params![plan,account,product,name,actors])?)
        } else {
            Ok(self.0.execute(&format!("UPDATE {table} SET plan=?,stage=CASE WHEN pause=1 THEN 'pause_pending' ELSE 'created' END WHERE account=? AND product=? AND name=? AND plan IS NULL AND {stage}"),params![plan,account,product,name])?)
        }
    }
    pub fn release_api_creation(
        &self,
        key: ApiKey<'_>,
        prior: Option<&str>,
    ) -> Result<ApiReleaseCounts> {
        let (table, account, product, actors, name) = key.parts();
        let released = if matches!(key, ApiKey::Group { .. }) {
            self.0.execute(&format!("DELETE FROM {table} WHERE account=? AND product=? AND name=? AND actors=? AND plan IS NULL AND stage IN ('pending','pending_named')"),params![account,product,name,actors])?
        } else {
            self.0.execute(&format!("DELETE FROM {table} WHERE account=? AND product=? AND name=? AND plan IS NULL AND stage IN ('pending','pending_named')"),params![account,product,name])?
        };
        let mut result = ApiReleaseCounts {
            released,
            scopes: 0,
            restored: 0,
        };
        if released > 0 {
            result.scopes=self.0.execute("DELETE FROM qc_api_creation_scopes WHERE account=? AND product=? AND actors=? AND name=? AND plan=''",params![account,product,actors,name])?;
            if !matches!(key, ApiKey::Group { .. })
                && let Some(prior) = prior.filter(|p| !p.is_empty())
            {
                result.restored=self.0.execute("INSERT OR IGNORE INTO qc_creations SELECT * FROM qc_creation_history WHERE account=? AND product=? AND plan=?",params![account,product,prior])?;
            }
        }
        Ok(result)
    }
    pub fn pause_api_plan(&self, account: &str, plan: &str) -> Result<ApiDeleteCounts> {
        Ok(ApiDeleteCounts {
            creations: self.0.execute(
                "UPDATE qc_creations SET stage='paused' WHERE account=? AND plan=?",
                params![account, plan],
            )?,
            groups: self.0.execute(
                "UPDATE qc_api_plan_groups SET stage='paused' WHERE account=? AND plan=?",
                params![account, plan],
            )?,
        })
    }
}
impl BatchWrite<'_> {
    pub fn insert_api_creation(&self, row: &CreationRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT OR IGNORE INTO qc_creations VALUES (?,?,?,?,?,?)"###,
            params![
                &row.account,
                &row.product,
                &row.name,
                &row.plan,
                &row.stage,
                &row.pause
            ],
        )?)
    }
    pub fn insert_api_group(&self, row: &ApiPlanGroupRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT INTO qc_api_plan_groups VALUES (?,?,?,?,?,?,?)"###,
            params![
                &row.account,
                &row.product,
                &row.actors,
                &row.name,
                &row.plan,
                &row.stage,
                &row.pause
            ],
        )?)
    }
}
