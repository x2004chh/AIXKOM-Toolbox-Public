//! Closed SQL ports for the original Qianchuan service ledgers.
use crate::{BatchWrite, Error, ReadSnapshot, Result};
pub use api::*;
pub use batch::*;
pub use receipts::*;
pub use repairs::*;
pub use roi::*;
pub use rusqlite::types::Value as SqlCell;
use rusqlite::{Connection, OptionalExtension, Params, Row, params};
trait SqlRow: Sized {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self>;
}
fn rows<T: SqlRow>(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<T>> {
    Ok(db
        .prepare(sql)?
        .query_map(args, T::from_row)?
        .collect::<rusqlite::Result<_>>()?)
}
fn one<T: SqlRow>(db: &Connection, sql: &str, args: impl Params) -> Result<Option<T>> {
    Ok(db.query_row(sql, args, T::from_row).optional()?)
}
fn exists(db: &Connection, sql: &str, args: impl Params) -> Result<bool> {
    Ok(db.query_row(sql, args, |_| Ok(())).optional()?.is_some())
}
macro_rules! sql_row {
    ($name:ident { $($field:ident),+ }) => {
        #[derive(Debug, Clone, PartialEq)] pub struct $name { $(pub $field: SqlCell),+ }
        impl SqlRow for $name {
            fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> { Ok(Self { $($field: row.get(stringify!($field))?),+ }) }
        }
        #[cfg(test)]
        impl crate::service_store::tests::Evidence for $name {
            fn evidence(&self)->serde_json::Value {serde_json::json!({$(stringify!($field):crate::service_store::tests::cell_json(&self.$field)),+})}
        }
    };
}
#[derive(Debug, Clone, Copy)]
pub struct RoiKey<'a> {
    pub account: Option<&'a str>,
    pub plan: Option<&'a str>,
}
#[derive(Debug, Clone, Copy)]
pub struct GroupKey<'a> {
    pub advertiser: &'a str,
    pub product: &'a str,
    pub target: &'a str,
}
#[derive(Debug, Clone, Copy)]
pub enum ApiKey<'a> {
    Legacy {
        account: Option<&'a str>,
        product: Option<&'a str>,
        name: &'a str,
    },
    Group {
        account: &'a str,
        product: &'a str,
        actors: &'a str,
        name: &'a str,
    },
}
impl<'a> ApiKey<'a> {
    fn parts(
        self,
    ) -> (
        &'static str,
        Option<&'a str>,
        Option<&'a str>,
        &'a str,
        &'a str,
    ) {
        match self {
            Self::Legacy {
                account,
                product,
                name,
            } => ("qc_creations", account, product, "", name),
            Self::Group {
                account,
                product,
                actors,
                name,
            } => (
                "qc_api_plan_groups",
                Some(account),
                Some(product),
                actors,
                name,
            ),
        }
    }
}
pub(crate) fn check_v6_names(db: &Connection) -> Result<()> {
    for name in V6_NAMES {
        if exists(
            db,
            "SELECT 1 FROM sqlite_schema WHERE name=? COLLATE NOCASE",
            [name],
        )? {
            return Err(Error::Invalid("v6 schema name already occupied"));
        }
    }
    Ok(())
}
pub(crate) const V6_NAMES: &[&str] = &[
    "qc_creations",
    "qc_creation_history",
    "qc_api_plan_groups",
    "qc_api_creation_scopes",
    "qc_roi",
    "qc_workbench_roi",
    "qc_workbench_roi_tickets",
    "qc_existing_edits",
    "qc_existing_relation_checks",
    "qc_workbench_receipts",
    "qc_workbench_preflight",
    "qc_existing_inflight",
];
sql_row!(CreationRow {
    account,
    product,
    name,
    plan,
    stage,
    pause
});
sql_row!(CreationHistoryRow {
    account,
    product,
    name,
    plan,
    stage,
    pause
});
sql_row!(ApiPlanGroupRow {
    account,
    product,
    actors,
    name,
    plan,
    stage,
    pause
});
sql_row!(ApiScopeRow {
    account,
    product,
    actors,
    name,
    plan,
    handles
});
sql_row!(RoiRow {
    account,
    plan,
    changed,
    seen
});
sql_row!(WorkbenchRoiRow { plan, changed });
sql_row!(RoiTicketRow {
    ticket,
    account,
    plan,
    before_value,
    target,
    state,
    message
});
sql_row!(ExistingEditRow {
    ticket,
    advertiser,
    product,
    target,
    request,
    proof,
    stage,
    message
});
sql_row!(RelationCheckRow {
    advertiser,
    product,
    target,
    captured,
    options,
    reason
});
sql_row!(ReceiptRow {
    account,
    product,
    name,
    authors,
    created,
    plan,
    stage,
    message
});
sql_row!(PreflightRow { tracking, proof });
sql_row!(WorkbenchEvidenceRow {
    config,
    handles,
    targets
});
sql_row!(ApiScopeEvidence {
    plan,
    stage,
    handles
});
sql_row!(PendingPause { product, name });
sql_row!(ReceiptStatusRow {
    account_id,
    product_id,
    plan_name,
    authors,
    plan_id,
    status,
    message
});
sql_row!(ReceiptDisplay { display });
sql_row!(PendingReceipt {
    account,
    product,
    name,
    authors,
    created,
    plan,
    stage,
    message,
    display,
    official_id,
    submitted,
    batch,
    batch_plan,
    proof
});
sql_row!(BatchReceiptRef {
    name,
    display,
    submitted,
    official_id,
    proof
});
sql_row!(JournalDraftProduct {
    product,
    name,
    stage,
    plan,
    official_id,
    submitted,
    handles,
    targets,
    receipt
});
sql_row!(LegacyBatchMeta {
    account,
    started,
    config
});
sql_row!(LegacyLiveRow { product, name });
sql_row!(LegacyBatchStamp { batch, created });
sql_row!(RecheckItem { name, handles });
sql_row!(BatchReceiptItem {
    item_id,
    product_id,
    plan_name,
    targets,
    handles,
    group_kind,
    separate_group,
    status,
    plan_id,
    message,
    submitted,
    official_id,
    retried,
    halted,
    merchant_excluded,
    has_receipt
});

fn truthy(value: &SqlCell) -> bool {
    match value {
        SqlCell::Null => false,
        SqlCell::Integer(n) => *n != 0,
        SqlCell::Real(n) => *n != 0.0,
        SqlCell::Text(s) => !s.is_empty(),
        SqlCell::Blob(b) => !b.is_empty(),
    }
}
fn numeric_equal(value: &SqlCell, n: f64) -> bool {
    match value {
        SqlCell::Integer(v) => *v as f64 == n,
        SqlCell::Real(v) => *v == n,
        _ => false,
    }
}

mod api;
mod batch;
mod legacy;
mod receipts;
mod repairs;
mod roi;
#[cfg(test)]
mod tests;
