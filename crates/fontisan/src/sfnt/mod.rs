//! The sfnt core and metadata model (card 1c): table directory, TTC/OTC, and
//! head, hhea, maxp, OS/2, post, name and cmap, with the loading modes and the
//! Ruby reference's lazy failure points. [`Font::from_bytes`] is the entry the
//! WOFF/WOFF2 decoders (1e) feed with decoded sfnt bytes.
mod cmap;
mod cursor;
mod error;
mod font;
mod layout;
mod outlines;
mod standard_names;
pub(crate) mod standard_strings;
pub(crate) mod tables;
mod variations;
pub(crate) mod woff2_view;

pub use cmap::Cmap;
pub use error::{Error, ErrorClass};
pub use font::{
    Font, Format, LoadingMode, METADATA_TABLES, Options, TableEntry, TableSummary, detect_format,
    face_count,
};
pub use layout::{FeatureTable, LayoutTable, Tag};
pub use outlines::{
    CffState, Contour, GlyfHeader, GlyphDigests, GlyphOutline, OutlineKind, OutlineSummary,
    Outlines, Point, outline_hashes,
};
pub use tables::{Head, Hhea, Maxp, Name, NameRecord, Os2, Post, Snapshot, Value};
pub use variations::{
    Avar, AxisValue, DigestFailure, Fvar, FvarAxis, FvarInstance, GvarDigest, HvarDigest,
    IvsDigest, MapDigest, MvarDigest, MvarRecord, StatAxis, StatDigest,
};
pub use woff2_view::Woff2Header;

/// Single-font WOFF2 to the sfnt Ruby's `Woff2Font` lays out in memory; the
/// parity tests use it to compare WOFF2 output table by table.
#[doc(hidden)]
pub fn woff2_to_sfnt(data: &[u8]) -> Result<Vec<u8>, Error> {
    woff2_view::single(data)
}
