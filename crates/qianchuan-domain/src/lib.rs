//! Offline Qianchuan business rules.
#![forbid(unsafe_code)]
pub use qc_archive::*;
pub use qc_claims::*;
pub use qc_eligibility::*;
pub use qc_groups::*;
pub use qc_names as names;
pub use qc_offline::*;
pub use qc_products as products;
pub use qc_progress as progress;
pub use qc_text::*;
pub use qc_types::*;
pub mod evidence {
    pub use qc_identifier::identifier;
    pub use qc_member::member;
    pub use qc_offline::compare;
    pub use qc_repair::{checks, repair_request};
}
pub use qc_excel as excel;
pub use qc_lookup as lookup;
pub use qc_reconcile as reconcile;
pub use qc_relations as relations;
pub mod api_claims;
pub mod ports;
pub use qc_registry as registry;
pub use qc_roster as roster;
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    #[test]
    fn preserves_identifiers() {
        assert_eq!(product_code(&json!(" ００1 ")), "００1");
        assert_eq!(header("\u{feff} 商 品 _ ID"), "商品id");
        assert!(scope(&json!("0123")).is_err());
    }
    #[test]
    fn incomplete_authorization() {
        assert_eq!(
            candidate_eligibility(&json!({"eligible":1})),
            Ok(Value::Null)
        );
        assert_eq!(
            overlap(&json!({"a":"A"}), &json!(["A", "a"])),
            Ok(json!(["原提交记录的抖音号待核实"]))
        );
    }
}
