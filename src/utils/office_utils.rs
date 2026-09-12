// Legacy re-export wrapper for backward compatibility.
// Office format detection and pure Rust extraction have been split into:
// - office_format.rs : OfficeFormat enum and detection helpers
// - office_extract.rs: pure Rust text/image extraction
pub use crate::utils::office_extract::*;
pub use crate::utils::office_format::*;
