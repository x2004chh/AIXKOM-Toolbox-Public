use num_bigint::BigUint;
use regex::Regex;
use std::sync::LazyLock;

use qc_types::*;
const PRECISION: &str = "商品 ID 可能已丢失精度，请从抖店按文本重新导出，或粘贴后台完整商品 ID。";
static FLOAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[+\d.]+[eE][+-]?\d+|\d+\.\d+)$").unwrap());
pub fn identifier(raw: &str, kind: &str, label: &str) -> Result<String, String> {
    let mut v = trim(raw).trim_start_matches('\'');
    if kind == "text"
        && let Some(s) = v
            .strip_prefix("=\"")
            .and_then(|s| s.strip_suffix('"'))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        v = s;
    }
    let precision = || format!("ValueError: {label}：{PRECISION}");
    if kind == "formula" || FLOAT.is_match(v) {
        return Err(precision());
    }
    if v.is_empty() || v.starts_with('0') || !v.bytes().all(|b| b.is_ascii_digit()) {
        return invalid(&format!("{label}缺少完整数字商品 ID。"));
    }
    if kind == "numeric" && v.len() > 15 {
        if v.len() > 4300 {
            return invalid(&format!(
                "Exceeds the limit (4300 digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
                v.len()
            ));
        }
        let n = BigUint::parse_bytes(v.as_bytes(), 10).expect("validated decimal");
        if v.trim_end_matches('0').len() <= 15 || n.bits() - n.trailing_zeros().unwrap_or(0) <= 53 {
            return Err(precision());
        }
    }
    Ok(v.to_owned())
}
