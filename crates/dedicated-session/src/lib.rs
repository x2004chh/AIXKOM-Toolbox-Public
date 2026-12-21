//! Dedicated native WebView2 isolation. Runtime audit must pass before session wiring.
#[cfg(all(feature = "test-doubles", not(debug_assertions)))]
compile_error!("test-doubles requires a debug build");

pub mod address;
pub mod native;
#[cfg(feature = "test-doubles")]
pub mod offline;
#[cfg(all(test, feature = "test-doubles"))]
mod reader_tests;
pub mod session;
#[cfg(feature = "test-doubles")]
pub mod test_doubles;
#[cfg(all(test, feature = "test-doubles"))]
mod tests;
