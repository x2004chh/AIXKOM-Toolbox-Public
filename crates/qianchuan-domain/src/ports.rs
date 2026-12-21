//! I/O owned by the storage, read-only evidence and receipt adapters.
use crate::products::SheetReader;
use crate::{RuleResult, invalid, valid_id};
use serde_json::Value;

/// R8 loads and saves the normalized records in one advertiser-scoped transaction.
pub trait AccountRegistry {
    fn read_entries(&self, scope: &str) -> RuleResult;
    fn save_entries_and_selection(
        &mut self,
        scope: &str,
        entries: &Value,
        selected: &[String],
    ) -> Result<(), String>;
}
/// R8 performs the conflict check and reservation in the same transaction.
pub trait ClaimStore {
    fn reserve_if_disjoint(
        &mut self,
        advertiser: &str,
        product: &str,
        handles: &[String],
        tracking: &str,
    ) -> RuleResult;
}
/// R9 fetches candidate-list pages from the bound advertiser.
pub trait CandidateReader {
    fn advertiser(&self) -> &str;
    fn accounts(&self, product: &str) -> RuleResult;
}
/// R9/R17 supply an already-bound read-only observation of plans and receipts.
pub trait PlanEvidenceReader {
    fn lookup(&self, advertiser: &str, products: &[String], accounts: &[String]) -> RuleResult;
}
/// R17 inspects the saved plan when the editor reports no changes.
pub trait SavedPlanInspector {
    fn inspect_saved(&self, request: &Value, proof: &Value) -> RuleResult;
}
/// R8 supplies the process creation stamp so recycled PIDs cannot resume a batch.
pub trait WorkerProbe {
    fn process(&self, pid: u32) -> Result<(bool, Option<u64>), String>;
}
pub fn read_products(reader: &impl SheetReader, path: &str) -> RuleResult {
    let sheets = reader.read_sheets(path)?;
    let filename = path.rsplit(['\\', '/']).next().unwrap_or(path);
    crate::products::parse_products_iter(filename, sheets.iter())
}
pub fn read_relations(reader: &impl SheetReader, path: &str, products: &[Value]) -> RuleResult {
    let book = reader.read_sheets(path);
    let filename = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let sheets = book
        .as_ref()
        .map_err(Clone::clone)
        .into_iter()
        .flat_map(|b| b.iter())
        .chain(book.as_ref().err().cloned().map(Err));
    crate::reconcile::reconcile_iter(filename, sheets, products)
}
pub fn read_roster(reader: &impl CandidateReader, owner: &str, product: &str) -> RuleResult {
    if !valid_id(owner, 6) || !valid_id(product, 6) || reader.advertiser() != owner {
        return invalid("API 候选号查询须绑定当前投放户及完整商品 ID。");
    }
    crate::roster::product_roster(&reader.accounts(product)?, owner, product)
}
