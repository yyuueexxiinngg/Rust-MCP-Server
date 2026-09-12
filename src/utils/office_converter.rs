// Legacy re-export wrapper for backward compatibility.
// Office rendering, extraction, and stats functions have been split into:
// - office_render.rs  : external-tool-dependent rendering (LibreOffice, pdftoppm)
// - office_extract.rs : pure Rust text/image extraction
// - office_stats.rs   : document statistics helpers
pub use crate::utils::office_extract::*;
pub use crate::utils::office_render::*;
pub use crate::utils::office_stats::*;
