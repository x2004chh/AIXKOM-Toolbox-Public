#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
pub fn candidate_eligibility(person: &Value) -> RuleResult {
    if !person.is_object() {
        return Err(format!(
            "AttributeError: '{}' object has no attribute 'get'",
            python_type(person)
        ));
    }
    let flags = ["authorized", "eligible", "occupied", "limited"].map(|k| person[k].as_bool());
    if matches!(
        flags,
        [Some(false), ..] | [_, Some(false), ..] | [_, _, Some(true), _] | [_, _, _, Some(true)]
    ) || truthy(&person["reasons"])
    {
        Ok(json!(false))
    } else if flags == [Some(true), Some(true), Some(false), Some(false)] {
        Ok(json!(true))
    } else {
        Ok(Value::Null)
    }
}
