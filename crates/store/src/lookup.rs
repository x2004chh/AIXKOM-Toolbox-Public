//! SQL primitives only. Callers own validation, JSON serialization and lookup rules.
use crate::{BatchWrite, ReadSnapshot, Result};
use rusqlite::{OptionalExtension, params, types::Value};

#[derive(Debug, PartialEq, Eq)]
pub struct ExcludedProduct {
    pub id: Option<String>,
    pub name: String,
    pub product_code: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ProductStyle {
    pub product: Option<String>,
    pub code: String,
    pub issue: String,
    pub checked_at: i64,
    pub correction: String,
}

/// SQLite JSON projections retain NULL, number and string types without coercion.
#[derive(Debug, PartialEq)]
pub struct OtherCatalog {
    pub account: String,
    pub label: Value,
    pub updated_at: Value,
    pub count: Option<i64>,
}

impl BatchWrite<'_> {
    /// Uses SQLite REPLACE, including its delete/insert and nullable-key semantics.
    pub fn replace_preference(
        &self,
        account: Option<&str>,
        name: Option<&str>,
        value: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(
            "INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)",
            params![account, name, value],
        )?)
    }

    pub fn insert_excluded(
        &self,
        id: Option<&str>,
        name: &str,
        product_code: &str,
    ) -> Result<usize> {
        Ok(self.0.execute(
            "INSERT OR IGNORE INTO qc_excluded_products VALUES(?,?,?)",
            params![id, name, product_code],
        )?)
    }

    pub fn delete_excluded(&self, id: Option<&str>) -> Result<usize> {
        Ok(self
            .0
            .execute("DELETE FROM qc_excluded_products WHERE id=?", [id])?)
    }

    pub fn observe_style(
        &self,
        product: Option<&str>,
        code: &str,
        issue: &str,
        checked_at: i64,
    ) -> Result<usize> {
        Ok(self.0.execute("INSERT INTO qc_product_styles(product,code,issue,checked_at) VALUES(?,?,?,?)
            ON CONFLICT(product) DO UPDATE SET code=excluded.code, issue=excluded.issue, checked_at=excluded.checked_at
            WHERE excluded.checked_at>=qc_product_styles.checked_at", params![product,code,issue,checked_at])?)
    }

    pub fn correct_style(&self, product: Option<&str>, correction: &str) -> Result<usize> {
        Ok(self.0.execute(
            "INSERT INTO qc_product_styles(product,correction) VALUES(?,?)
            ON CONFLICT(product) DO UPDATE SET correction=excluded.correction",
            params![product, correction],
        )?)
    }
}

impl ReadSnapshot<'_> {
    /// Equality deliberately uses =, so a NULL key never matches a NULL parameter.
    pub fn preference(&self, account: Option<&str>, name: Option<&str>) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT value FROM qc_preferences WHERE account=? AND name=?",
                params![account, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn excluded_ids(&self) -> Result<Vec<Option<String>>> {
        Ok(self
            .0
            .prepare("SELECT id FROM qc_excluded_products")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn excluded_products(&self) -> Result<Vec<ExcludedProduct>> {
        Ok(self
            .0
            .prepare("SELECT id,name,product_code FROM qc_excluded_products ORDER BY id")?
            .query_map([], |r| {
                Ok(ExcludedProduct {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    product_code: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Raw JSON input mirrors json_each, including SQLite errors for malformed JSON.
    pub fn product_styles(&self, ids_json: &str) -> Result<Vec<ProductStyle>> {
        Ok(self
            .0
            .prepare(
                "SELECT * FROM qc_product_styles WHERE product IN (SELECT value FROM json_each(?))",
            )?
            .query_map([ids_json], |r| {
                Ok(ProductStyle {
                    product: r.get(0)?,
                    code: r.get(1)?,
                    issue: r.get(2)?,
                    checked_at: r.get(3)?,
                    correction: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Returns every SQL row, including zero/NULL counts; UI filtering belongs to rules.
    pub fn other_catalogs(&self, scope: Option<&str>) -> Result<Vec<OtherCatalog>> {
        Ok(self
            .0
            .prepare(
                "SELECT account, json_extract(value,'$.label'), json_extract(value,'$.updated_at'),
            json_array_length(value,'$.items') FROM qc_preferences
            WHERE name='catalog' AND account LIKE 'lookup:%' AND account!=? ORDER BY 3 DESC",
            )?
            .query_map([scope], |r| {
                Ok(OtherCatalog {
                    account: r.get(0)?,
                    label: r.get(1)?,
                    updated_at: r.get(2)?,
                    count: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn latest_review(&self) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT value FROM qc_preferences WHERE name='last_review' AND account LIKE 'lookup:%'
            ORDER BY json_extract(value,'$.at') DESC LIMIT 1", [], |r| r.get(0)).optional()?)
    }
}

#[cfg(test)]
mod tests;
