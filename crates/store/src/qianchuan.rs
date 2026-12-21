use super::{Error, ReadSnapshot, Result, Store};
use rusqlite::{OptionalExtension, params_from_iter, types::Value as SqlValue};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchTable {
    Batch,
    Item,
    PlanName,
    ItemGroup,
    ItemProgress,
    Archive,
    RosterObservation,
    RosterAttempt,
    RosterApiHold,
    ExcludedProduct,
    ProductStyle,
}

#[derive(Debug, Clone, Copy)]
pub struct Column {
    pub name: &'static str,
    pub kind: ColumnKind,
    pub primary_key: bool,
    pub nullable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Text,
    Integer,
    Real,
    Object,
    Array,
}

impl BatchTable {
    pub const ALL: &[Self] = &[
        Self::Batch,
        Self::Item,
        Self::PlanName,
        Self::ItemGroup,
        Self::ItemProgress,
        Self::Archive,
        Self::RosterObservation,
        Self::RosterAttempt,
        Self::RosterApiHold,
        Self::ExcludedProduct,
        Self::ProductStyle,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Batch => "qc_workbench_batches",
            Self::Item => "qc_workbench_batch_items",
            Self::PlanName => "qc_workbench_plan_names",
            Self::ItemGroup => "qc_workbench_item_groups",
            Self::ItemProgress => "qc_workbench_item_progress",
            Self::Archive => "qc_batch_archive",
            Self::RosterObservation => "qc_roster_observations",
            Self::RosterAttempt => "qc_roster_attempts",
            Self::RosterApiHold => "qc_roster_api_hold",
            Self::ExcludedProduct => "qc_excluded_products",
            Self::ProductStyle => "qc_product_styles",
        }
    }

    pub fn columns(self) -> &'static [Column] {
        use ColumnKind::*;
        match self {
            Self::Batch => {
                const {
                    &[
                        column("batch", Text, true, false),
                        column("account", Text, false, false),
                        column("config", Object, false, false),
                        column("created", Real, false, false),
                        column("started", Integer, false, false),
                    ]
                }
            }
            Self::Item => {
                const {
                    &[
                        column("batch", Text, false, false),
                        column("position", Integer, false, false),
                        column("account", Text, false, false),
                        column("product", Text, false, false),
                        column("name", Text, true, false),
                        column("stage", Text, false, false),
                        column("plan", Text, false, false),
                        column("message", Text, false, false),
                    ]
                }
            }
            Self::PlanName => {
                const {
                    &[
                        column("tracking", Text, true, false),
                        column("display", Text, false, false),
                        column("submitted", Real, false, true),
                        column("official_id", Text, false, true),
                    ]
                }
            }
            Self::ItemGroup => {
                const {
                    &[
                        column("tracking", Text, true, false),
                        column("targets", Array, false, false),
                        column("handles", Array, false, false),
                        column("kind", Text, false, false),
                        column("separate_group", Integer, false, false),
                        column("ordinal", Integer, false, false),
                        column("base_name", Text, false, true),
                    ]
                }
            }
            Self::ItemProgress => {
                const {
                    &[
                        column("tracking", Text, true, false),
                        column("batch", Text, false, false),
                        column("retried", Integer, false, false),
                        column("halted", Integer, false, false),
                    ]
                }
            }
            Self::Archive => {
                const {
                    &[
                        column("account", Text, true, false),
                        column("batch", Text, true, false),
                        column("value", Object, false, false),
                    ]
                }
            }
            Self::RosterObservation => {
                const {
                    &[
                        column("owner", Text, true, false),
                        column("product", Text, true, false),
                        column("observed", Real, false, false),
                        column("scope", Array, false, false),
                        column("data", Object, false, false),
                    ]
                }
            }
            Self::RosterAttempt => {
                const {
                    &[
                        column("owner", Text, true, false),
                        column("product", Text, true, false),
                        column("scope", Array, true, false),
                        column("observed", Real, false, false),
                        column("retry_at", Real, false, false),
                        column("data", Object, false, false),
                    ]
                }
            }
            Self::RosterApiHold => {
                const {
                    &[
                        column("owner", Text, true, false),
                        column("kind", Text, false, false),
                        column("reason", Text, false, false),
                        column("retry_at", Real, false, false),
                    ]
                }
            }
            Self::ExcludedProduct => {
                const {
                    &[
                        column("id", Text, true, true),
                        column("name", Text, false, false),
                        column("product_code", Text, false, false),
                    ]
                }
            }
            Self::ProductStyle => {
                const {
                    &[
                        column("product", Text, true, true),
                        column("code", Text, false, false),
                        column("issue", Text, false, false),
                        column("checked_at", Integer, false, false),
                        column("correction", Text, false, false),
                    ]
                }
            }
        }
    }

    fn names(self) -> String {
        self.columns()
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>()
            .join(",")
    }

    fn keys(self) -> impl Iterator<Item = &'static Column> {
        self.columns().iter().filter(|c| c.primary_key)
    }

    fn predicate(self) -> String {
        self.keys()
            .map(|c| format!("{}=?", c.name))
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn key_values(self, key: &[Value]) -> Result<Vec<SqlValue>> {
        if key.len() != self.keys().count() {
            return Err(Error::Invalid("invalid batch key"));
        }
        self.keys().zip(key).map(|(c, v)| encode(c, v)).collect()
    }
}

const fn column(name: &'static str, kind: ColumnKind, primary_key: bool, nullable: bool) -> Column {
    Column {
        name,
        kind,
        primary_key,
        nullable,
    }
}

pub enum BatchChange<'a> {
    Upsert(BatchTable, &'a Map<String, Value>),
    Delete(BatchTable, &'a [Value]),
}

impl Store {
    /// Apply storage-only changes in one transaction. Status and payloads are supplied by the caller.
    pub fn update_batch(&self, changes: &[BatchChange<'_>]) -> Result<()> {
        self.batch_transaction(|tx| tx.apply(changes))
    }

    /// Use for read-modify-write of an archive or journal through an IMMEDIATE transaction.
    pub fn batch_transaction<T>(
        &self,
        action: impl FnOnce(&BatchWrite<'_>) -> Result<T>,
    ) -> Result<T> {
        self.write(|tx| action(&BatchWrite(tx)))
    }
}

pub struct BatchWrite<'a>(pub(crate) &'a rusqlite::Connection);

impl BatchWrite<'_> {
    pub fn read(&self) -> ReadSnapshot<'_> {
        ReadSnapshot(self.0)
    }

    pub fn apply(&self, changes: &[BatchChange<'_>]) -> Result<()> {
        for change in changes {
            match *change {
                BatchChange::Upsert(table, row) => self.upsert(table, row)?,
                BatchChange::Delete(table, key) => {
                    let sql = format!("DELETE FROM {} WHERE {}", table.name(), table.predicate());
                    self.0
                        .execute(&sql, params_from_iter(table.key_values(key)?))?;
                }
            }
        }
        Ok(())
    }

    fn upsert(&self, table: BatchTable, row: &Map<String, Value>) -> Result<()> {
        let columns = table.columns();
        if row.len() != columns.len() {
            return Err(Error::Invalid("invalid batch columns"));
        }
        let mut values = Vec::with_capacity(columns.len());
        for column in columns {
            let value = row
                .get(column.name)
                .ok_or(Error::Invalid("missing batch field"))?;
            values.push(encode(column, value)?);
        }
        let marks = vec!["?"; columns.len()].join(",");
        let keys = table.keys().map(|c| c.name).collect::<Vec<_>>().join(",");
        let updates = columns
            .iter()
            .filter(|c| !c.primary_key)
            .map(|c| format!("{0}=excluded.{0}", c.name))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "INSERT INTO {} ({}) VALUES ({marks}) ON CONFLICT({keys}) DO UPDATE SET {updates}",
            table.name(),
            table.names()
        );
        self.0.execute(&sql, params_from_iter(values))?;
        Ok(())
    }
}

impl ReadSnapshot<'_> {
    /// All batch metadata, including unstarted and archived batches, in insertion-aware order.
    /// Business selection and archive filtering belong to the caller.
    pub fn workbench_batches_recent_first(
        &self,
        account: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>> {
        let table = BatchTable::Batch;
        let sql = format!(
            "SELECT {} FROM qc_workbench_batches{} ORDER BY created DESC,rowid DESC",
            table.names(),
            if account.is_some() {
                " WHERE account=?"
            } else {
                ""
            },
        );
        let mut stmt = self.0.prepare(&sql)?;
        let mut rows = if let Some(account) = account {
            stmt.query([account])?
        } else {
            stmt.query([])?
        };
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(
                table
                    .columns()
                    .iter()
                    .enumerate()
                    .map(|(index, column)| {
                        Ok((column.name.to_owned(), decode(column, row.get(index)?)?))
                    })
                    .collect::<Result<_>>()?,
            );
        }
        Ok(result)
    }

    pub fn batch_row(
        &self,
        table: BatchTable,
        key: &[Value],
    ) -> Result<Option<Map<String, Value>>> {
        let data = self
            .0
            .query_row(
                &format!(
                    "SELECT {} FROM {} WHERE {}",
                    table.names(),
                    table.name(),
                    table.predicate()
                ),
                params_from_iter(table.key_values(key)?),
                |row| {
                    (0..table.columns().len())
                        .map(|index| row.get(index))
                        .collect::<rusqlite::Result<Vec<SqlValue>>>()
                },
            )
            .optional()?;
        data.map(|values| {
            table
                .columns()
                .iter()
                .zip(values)
                .map(|(c, v)| Ok((c.name.to_owned(), decode(c, v)?)))
                .collect()
        })
        .transpose()
    }

    pub fn batch_keys(&self, table: BatchTable) -> Result<Vec<Vec<Value>>> {
        let keys = table.keys().map(|c| c.name).collect::<Vec<_>>().join(",");
        let mut stmt = self.0.prepare(&format!(
            "SELECT {keys} FROM {} ORDER BY {keys}",
            table.name()
        ))?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(
                table
                    .keys()
                    .enumerate()
                    .map(|(index, c)| decode(c, row.get(index)?))
                    .collect::<Result<_>>()?,
            );
        }
        Ok(result)
    }
}

fn encode(c: &Column, value: &Value) -> Result<SqlValue> {
    use ColumnKind::*;
    if value.is_null() && c.nullable {
        return Ok(SqlValue::Null);
    }
    match c.kind {
        Text => value.as_str().map(|v| SqlValue::Text(v.into())),
        Integer => value.as_i64().map(SqlValue::Integer),
        Real => value.as_f64().map(SqlValue::Real),
        Object if value.is_object() => Some(SqlValue::Text(serde_json::to_string(value)?)),
        Array if value.is_array() => Some(SqlValue::Text(serde_json::to_string(value)?)),
        _ => None,
    }
    .ok_or(Error::Invalid("invalid batch field type"))
}

pub fn decode(c: &Column, value: SqlValue) -> Result<Value> {
    use ColumnKind::*;
    match (c.kind, value) {
        (_, SqlValue::Null) if c.nullable => Ok(Value::Null),
        (Text, SqlValue::Text(value)) => Ok(value.into()),
        (Integer, SqlValue::Integer(value)) => Ok(value.into()),
        (Real, SqlValue::Integer(value)) => Ok(value.into()),
        (Real, SqlValue::Real(value)) if value.is_finite() => Ok(value.into()),
        (Object | Array, SqlValue::Text(raw)) => {
            let value: Value = serde_json::from_str(&raw)?;
            if (c.kind == Object && value.is_object()) || (c.kind == Array && value.is_array()) {
                return Ok(value);
            }
            Err(Error::Invalid("invalid batch JSON type"))
        }
        _ => Err(Error::Invalid("invalid batch stored type")),
    }
}
