//! udfkit: write DVD-Video and Blu-ray disc images.
//!
//! A port of the Python package `udfkit` (the released one) that writes the
//! same bytes for the same input and date:
//!
//! * [`dvd::write_image`]: a DVD-Video image (UDF 1.02 + ISO 9660 "bridge"),
//!   its VIDEO_TS files placed where their IFO files say.
//! * [`bluray::write_image`]: a Blu-ray image (UDF 2.50 with a metadata
//!   partition).
//! * [`info::volume_names`]: the volume names an image carries.
//! * [`manifest::write_manifest`] and [`manifest::verify`]: a SHA-256
//!   manifest beside an image, and the image read back against it.
//!
//! Standard library only.

pub mod bluray;
pub mod cli;
pub mod contract;
pub mod date;
pub mod dvd;
pub mod error;
pub mod info;
pub mod json;
pub mod manifest;
pub mod paths;
pub mod pystr;
pub mod sha256;
pub mod udf;
mod unicode_tables;

pub use date::Date;
pub use error::{Error, UdfError};
pub use pystr::PyStr;

/// The version, the same as the Python package's.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
