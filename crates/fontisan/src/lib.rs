//! fontisan: pure-Rust font engine.
//!
//! [`sfnt`] is the font model (card 1c); later cards add outlines, layout,
//! audit and conversion. The crate also carries the C ABI scaffolding every
//! entry point will use, behind the `ffi` feature.
#![doc = include_str!("../README.md")]
#![cfg_attr(not(feature = "ffi"), forbid(unsafe_code))]
#![cfg_attr(feature = "ffi", deny(unsafe_code))]

pub mod audit;
mod cffread;
pub mod convert;
pub mod dfont;
mod error_kind;
pub mod hints;
pub use error_kind::ErrorKind;
pub mod ift;
pub mod indexability;
pub mod instance;
pub mod json;
pub mod read;
pub mod scan;
pub mod sfnt;
pub use sfnt::{
    FeatureSetting, ShapeError, ShapeGlyphInput, ShapeLimit, ShapeLimits, ShapeOptions,
    ShapeResult, ShapeTableInfo, ShapedGlyph, face_facts_json, shape_bytes,
};
pub mod subset;
mod t1;
mod t1read;
mod t2interp;
mod type1_data;
pub mod validation;

#[cfg(feature = "ffi")]
pub mod ffi;

/// Crate version, for diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub mod woff;
