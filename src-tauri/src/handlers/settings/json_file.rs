//! Preserve insertion order and the exponent spelling of Python's json.dumps.
use serde::{Serialize, Serializer, ser::Error};
use serde_json::{Value, value::RawValue};

pub(super) struct PythonJson<'a>(pub &'a Value);

impl Serialize for PythonJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Array(items) => serializer.collect_seq(items.iter().map(PythonJson)),
            Value::Object(fields) => {
                serializer.collect_map(fields.iter().map(|(k, v)| (k, PythonJson(v))))
            }
            Value::Number(number) if number.is_f64() => {
                let text = format!("{:?}", number.as_f64().unwrap());
                let literal = if let Some((mantissa, exponent)) = text.split_once('e') {
                    let exponent: i32 = exponent.parse().map_err(S::Error::custom)?;
                    format!("{mantissa}e{exponent:+03}")
                } else {
                    text
                };
                RawValue::from_string(literal)
                    .map_err(S::Error::custom)?
                    .serialize(serializer)
            }
            other => other.serialize(serializer),
        }
    }
}

#[cfg(test)]
#[test]
fn float_literals_match_python_in_nested_containers() {
    let value = serde_json::json!({"values":[1e-5,1e20,0.0001,1.0,-0.0]});
    assert_eq!(
        serde_json::to_string(&PythonJson(&value)).unwrap(),
        r#"{"values":[1e-05,1e+20,0.0001,1.0,-0.0]}"#
    );
}

#[cfg(test)]
#[test]
fn webview_number_literals_match_python_after_bridge_decode() {
    let value = serde_json::from_str(r#"{"v":[0.00001,100000000000000000000,1e+21]}"#).unwrap();
    assert_eq!(
        serde_json::to_string(&PythonJson(&value)).unwrap(),
        r#"{"v":[1e-05,100000000000000000000,1e+21]}"#
    );
}
