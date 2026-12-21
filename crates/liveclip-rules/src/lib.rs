#![forbid(unsafe_code)]
mod engine;
mod legacy;
mod pack;
mod timing;
pub use engine::*;
pub use legacy::*;
pub use pack::*;
pub use timing::*;

use liveclip_service::{ErrorCode, TaskError};
fn invalid(message: impl ToString) -> TaskError {
    TaskError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        retryable: false,
        retry_at_ms: None,
    }
}

fn folded(s: &str) -> String {
    icu_normalizer::ComposingNormalizer::new_nfkc()
        .normalize(s)
        .to_lowercase()
}
const SAFE: u64 = (1 << 53) - 1;
