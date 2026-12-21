//! Standalone rendering and export primitives for the AIXKOM batch watermark tool.

mod batch;
mod files;
mod jpeg;
mod pixels;
mod text;

pub use aixkom_watermark_core::*;
// Keep the shared renderer helpers crate-private at the original API boundary.
#[allow(hidden_glob_reexports)]
use aixkom_watermark_core::{python_trim, rotation_matrix};

pub use batch::*;
pub use files::*;
pub use pixels::{RenderedLayer, apply_watermark, prepare_image, render_layer, thumbnail};
pub use text::{prepare_text, prepare_text_at_size};

pub(crate) fn io_error(
    operation: &'static str,
    path: &std::path::Path,
    source: std::io::Error,
) -> Error {
    Error::Io {
        operation,
        path: path.to_owned(),
        source,
    }
}
