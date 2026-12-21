//! Pure interpretation of R8d API creation evidence, matching creation_claims.api_conflicts.
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub fn conflicts(
    rows: &[Value],
    selected: &Value,
    verified_prior_ids: Option<&[String]>,
) -> Result<Value, String> {
    let wanted = crate::handles(selected);
    let mut conflicts = BTreeSet::new();
    for row in rows {
        let handles: Value = row["handles"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(json!([]));
        if !crate::truthy(&crate::handles(&handles))
            && crate::truthy(&row["plan"])
            && matches!(
                row["stage"].as_str(),
                Some("created" | "paused" | "pause_pending")
            )
            && verified_prior_ids.is_none_or(|ids| {
                row["plan"]
                    .as_str()
                    .is_some_and(|p| ids.iter().any(|id| id == p))
            })
        {
            continue;
        }
        for value in crate::overlap(&wanted, &handles)?
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(s) = value.as_str() {
                conflicts.insert(s.to_owned());
            }
        }
    }
    Ok(json!(conflicts.into_iter().collect::<Vec<_>>()))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_mapping_only_waives_a_settled_verified_prior() {
        let old = json!({"plan":"100005","stage":"created","handles":null});
        let selected = json!(["Sample1"]);
        assert_eq!(
            conflicts(std::slice::from_ref(&old), &selected, None).unwrap(),
            json!([])
        );
        assert_eq!(
            conflicts(&[old], &selected, Some(&[])).unwrap(),
            json!(["原提交记录的抖音号待核实"])
        );
        assert_eq!(
            conflicts(
                &[json!({"stage":"pending","handles":"[\"sample1\"]"})],
                &selected,
                None
            )
            .unwrap(),
            json!(["Sample1"])
        );
    }
}
