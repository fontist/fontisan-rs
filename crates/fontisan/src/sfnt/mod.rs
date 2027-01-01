//! The sfnt core and metadata model (card 1c): table directory, TTC/OTC, and
//! head, hhea, maxp, OS/2, post, name and cmap, with the loading modes and the
//! Ruby reference's lazy failure points. [`Font::from_bytes`] is the entry the
//! WOFF/WOFF2 decoders (1e) feed with decoded sfnt bytes.
mod assemble;
pub(crate) mod cff;
pub(crate) mod cmap;
mod colr;
mod cpal;
mod cursor;
pub mod edition5;
mod error;
pub mod facts;
pub mod features;
mod font;
mod gdef;
pub mod group;
mod hints;
mod hmtx;
pub mod kind;
mod layout;
pub mod metrics;
pub mod names;
mod outlines;
mod prep;
pub mod psname;
pub mod shape;
pub(crate) mod standard_names;
pub(crate) mod standard_strings;
mod stat;
pub(crate) mod tables;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod variations;
pub(crate) mod woff2_view;

pub use cff::{Cff, CffDict, CffNumber, CffValue};
pub use cmap::{Cmap, CmapAudit, CmapAuditHeader, CmapEncodingRecord, CmapGroup, CmapSubtable};
pub use colr::{
    Affine2x3, ClipBox, ClipList, ClipRecord, ColorLine, ColorStop, Colr, ColrBaseGlyphPaintRecord,
    ColrBaseGlyphRecord, ColrIssue, ColrIssueKind, ColrLayerRecord, CompositeMode,
    DeltaSetIndexMap, Extend, FOREGROUND_COLOR, NO_VARIATION_INDEX, Paint, PaintKind, VarAffine2x3,
    VarColorLine, VarColorStop, f2dot14_to_f64, fixed_to_f64,
};
pub use cpal::{Cpal, CpalColor};
pub use edition5::{
    Affine, Condition, Dmap, DmapFormat15, Edition5Features, Edition5Issue, GvarExtended,
    GvarGlyphHeaderExtended, HheaExtended, HheaProfile, HmtxProfile, LongVerMetric, MaxpExtended,
    MaxpProfile, MultiItemVariationStore, UvsLookup, UvsMapping24, UvsSelectorRecord, VarTransform,
    Varc, VarcComponent, VarcCoverage, VheaExtended, VheaLegacy, VheaProfile, VmtxProfile,
};
pub use error::{Error, ErrorClass};
pub use facts::face_facts_json;
pub use features::{FontFeatures, font_features};
pub use font::{
    Font, Format, LoadingMode, METADATA_TABLES, Options, TableEntry, TableSummary, detect_format,
    face_count,
};
pub use gdef::{
    AttachList, AttachPoint, CaretValue, ClassDef, Coverage, Gdef, LigCaretList, LigGlyph,
    MarkGlyphSets,
};
pub use group::{
    FontGroup, GroupInfo, covered_group, declared_group, group_of_language, group_of_tag,
};
pub use hints::{Cvt, Fpgm};
pub use hmtx::{Hmtx, LongHorMetric};
pub use kind::{FaceKind, FontClass, FontFormat, panose_distance, read_kind};
pub use layout::{
    FeatureList, FeatureRecord, FeatureTable, LangSys, LangSysRecord, LayoutTable, Lookup,
    LookupList, LookupRecord, Script, ScriptList, ScriptRecord, Tag,
};
pub use metrics::{EmBoxSource, LineMetrics};
pub use names::{
    FaceNames, FaceTraits, MAX_NAME_CHARS, base_style, face_traits, norm, norm_chars, same_style,
    style_italic, style_weight,
};
pub(crate) use outlines::{Cff2RegionAxis, Cff2VarStore, parse_cff2};
pub use outlines::{
    CffState, Contour, GlyfComponent, GlyfComposite, GlyfHeader, GlyphDigests, GlyphOutline,
    OutlineHashes, OutlineKind, OutlineSummary, Outlines, Point, outline_hashes,
    outline_hashes_for,
};
pub(crate) use outlines::{cff2_hint_data, glyf_slices};
pub use prep::Prep;
pub use psname::instance_postscript_name;
pub use shape::{
    DEFAULT_FEATURES, FeatureSetting, RangedFeature, ShapeContext, ShapeError, ShapeGlyphInput,
    ShapeLimit, ShapeLimits, ShapeOptions, ShapeResult, ShapeTableInfo, ShapedGlyph, TextGlyph,
    feature, features_in, is_rtl, joined_at, joins_next, joins_prev, shape_bytes, shape_text,
    shape_text_vertical, shape_text_vertical_with_options, shape_text_with_options,
};
pub use stat::Stat;
pub use tables::{Head, Hhea, Maxp, Name, NameRecord, Os2, Post, Snapshot, Value};
pub use variations::{
    Avar, Avar2, AxisValue, DigestFailure, Fvar, FvarAxis, FvarInstance, GvarDigest, HvarDigest,
    ItemVariationData, ItemVariationStore, IvsDigest, MapDigest, MvarDigest, MvarRecord, StatAxis,
    StatDigest,
};
pub use woff2_view::Woff2Header;

/// Assemble a plain sfnt (0x00010000) from `(tag, data)` tables; used by the
/// light table-directory scan to read only the tables it needs as a `Font`.
pub(crate) fn assemble_for_scan(tables: Vec<([u8; 4], Vec<u8>)>) -> Option<Vec<u8>> {
    assemble::assemble(*b"\x00\x01\x00\x00", tables)
}

/// Single-font WOFF2 to the sfnt Ruby's `Woff2Font` lays out in memory; the
/// parity tests use it to compare WOFF2 output table by table.
#[doc(hidden)]
pub fn woff2_to_sfnt(data: &[u8]) -> Result<Vec<u8>, Error> {
    woff2_view::single(data)
}
