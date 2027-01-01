//! `scan`: one row per font face with exactly the fields of Ruby's
//! `Fontisan::Scan` / `Reference.scan` (docs/reference-facade.md, "Scan row"),
//! built from the sfnt model and the `indexability` profile.
//!
//! Every format, including WOFF/WOFF2, Type 1 (PFB/PFA), collections and
//! malformed input, is reproduced, failures included: what fontist would raise
//! is recorded in the row's [`RowErrors`], never raised. [`RowStatus::Unsupported`]
//! remains for callers that still route an unreadable format to Ruby.
use crate::indexability::{self, IndexIssue, IndexabilityReport};
pub use crate::json::Json;
use crate::sfnt::{Error, Font, Format, LoadingMode, Name, Options, detect_format, face_count};
use crate::validation;
use sha2::{Digest, Sha256};

const FONT_FILE_ERROR: &str = "Fontist::Errors::FontFileError";
const INDEXABILITY_ERROR: &str = "Fontist::Errors::FontIndexabilityValidationError";
const NOT_A_COLLECTION_TEXT: &str = "File is not a recognized font collection (TTC/OTC/dfont)";
const RIBBI: [&str; 4] = ["regular", "bold", "italic", "bold italic"];

/// `(key, name id)` of the six name fields, in row order.
const NAME_FIELDS: [(&str, u16); 6] = [
    ("family_name", 1),
    ("full_name", 4),
    ("subfamily_name", 2),
    ("preferred_family", 16),
    ("preferred_subfamily", 17),
    ("postscript_name", 6),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStatus {
    Ok,
    /// Type 1: not read natively; route the file to Ruby.
    Unsupported,
}

/// `{class, message}`: Ruby's `error_info`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrInfo {
    pub class: String,
    pub message: String,
}

/// `{class, message, cause}` with fontist's wrapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowError {
    pub class: String,
    pub message: String,
    pub cause: Option<ErrInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowErrors {
    pub font_file: Option<RowError>,
    pub collection_file: Option<RowError>,
    pub collection_member: Option<ErrInfo>,
}

/// The six name fields, in `NAME_FIELDS` order; empty when the font has no
/// `name` table (Ruby `{}`).
pub type NameMap = Vec<(&'static str, Option<String>)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub family: String,
    pub style: String,
    pub full_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub status: RowStatus,
    pub path: String,
    pub collection_index: Option<usize>,
    pub sha256: Option<String>,
    pub format: Option<String>,
    pub is_collection: bool,
    pub num_faces: usize,
    pub has_fvar: bool,
    pub names: Option<NameMap>,
    pub english_names: Option<NameMap>,
    pub variable_instances: Vec<Instance>,
    pub validation: Option<IndexabilityReport>,
    pub errors: RowErrors,
}

/// Scan a file on disk. A read failure becomes a row, like any other failure.
pub fn scan_path(path: &std::path::Path) -> Vec<Row> {
    let name = path.to_string_lossy().into_owned();
    match std::fs::read(path) {
        Ok(bytes) => scan_bytes(&bytes, &name),
        Err(e) => vec![unreadable_row(&name, &e)],
    }
}

/// Scan font bytes; `path` is the row's `path` as given.
pub fn scan_bytes(bytes: &[u8], path: &str) -> Vec<Row> {
    let format = detect_format(bytes);
    let mut facts = Facts {
        path: path.to_string(),
        sha256: Some(hex(&Sha256::digest(bytes))),
        format: format.map(|f| f.as_str().to_string()),
        is_collection: format.is_some_and(Format::is_collection),
    };
    if matches!(format, Some(Format::Pfa | Format::Pfb)) {
        return vec![type1_row(bytes, &facts, format.unwrap())];
    }
    if !facts.is_collection {
        return vec![face_row(bytes, &facts, None, 1)];
    }
    let count = face_count(bytes).unwrap_or(0);
    if count == 0 {
        return vec![empty_collection_row(bytes, &mut facts)];
    }
    (0..count)
        .map(|i| face_row(bytes, &facts, Some(i), count))
        .collect()
}

struct Facts {
    path: String,
    sha256: Option<String>,
    format: Option<String>,
    is_collection: bool,
}

impl Facts {
    fn base(&self, index: Option<usize>, num_faces: usize) -> Row {
        Row {
            status: RowStatus::Ok,
            path: self.path.clone(),
            collection_index: index,
            sha256: self.sha256.clone(),
            format: self.format.clone(),
            is_collection: self.is_collection,
            num_faces,
            has_fvar: false,
            names: None,
            english_names: None,
            variable_instances: Vec::new(),
            validation: None,
            errors: RowErrors::default(),
        }
    }
}

fn hex(d: &[u8]) -> String {
    use std::fmt::Write;
    d.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unreadable_row(path: &str, e: &std::io::Error) -> Row {
    let (class, message) = match e.kind() {
        std::io::ErrorKind::NotFound => (
            "Errno::ENOENT",
            format!("No such file or directory @ rb_sysopen - {path}"),
        ),
        std::io::ErrorKind::PermissionDenied => (
            "Errno::EACCES",
            format!("Permission denied @ rb_sysopen - {path}"),
        ),
        _ => ("IOError", e.to_string()),
    };
    let info = ErrInfo {
        class: class.into(),
        message,
    };
    let facts = Facts {
        path: path.into(),
        sha256: None,
        format: None,
        is_collection: false,
    };
    let mut row = facts.base(None, 0);
    row.errors.font_file = Some(font_file_error(&info));
    row.errors.collection_file = Some(load_error(&info));
    row
}

fn type1_validation() -> IndexabilityReport {
    // Every indexability requirement calls `has_table?`, which Type1Font
    // does not answer: each becomes a fatal-wrap issue in its own category.
    let issues: Vec<IndexIssue> = validation::profile("indexability")
        .expect("embedded indexability profile is valid")
        .requirements
        .iter()
        .map(|req| IndexIssue {
            severity: "error",
            category: req.id.clone(),
            message: format!(
                "Check {} failed to execute: NoMethodError: undefined method \
                 'has_table?' for an instance of Fontisan::Type1Font",
                req.id
            ),
            location: None,
        })
        .collect();
    let error_summary = issues
        .iter()
        .map(|i| format!("{}: {}", i.category, i.message))
        .collect::<Vec<_>>()
        .join("; ");
    IndexabilityReport {
        valid: false,
        status: "invalid",
        issues,
        error_summary,
    }
}

/// The scan row of a Type 1 file: the container parse decides whether the
/// file loads; a loaded Type1Font then fails every check on `table`.
fn type1_row(bytes: &[u8], facts: &Facts, format: Format) -> Row {
    let mut row = facts.base(None, 1);
    row.errors.collection_file = Some(not_a_collection());
    let parsed = match format {
        Format::Pfb => crate::t1read::parse_pfb_parts(bytes).map(|_| ()),
        _ => crate::t1read::parse_pfa_parts(bytes).map(|_| ()),
    };
    if let Err(e) = parsed {
        row.errors.font_file = Some(font_file_error(&info(&e)));
        return row;
    }
    row.validation = Some(type1_validation());
    let missing_table = ErrInfo {
        class: "NoMethodError".into(),
        message: "undefined method 'table' for an instance of Fontisan::Type1Font".into(),
    };
    row.errors.font_file = Some(font_file_error(&missing_table));
    row
}

// ---- errors ---------------------------------------------------------------

fn info(e: &Error) -> ErrInfo {
    ErrInfo {
        class: e.class.ruby_name().into(),
        message: e.message.clone(),
    }
}

/// Ruby `Exception#inspect`: `#<Class: message>`, or the bare class when the
/// message is empty.
fn inspect(e: &ErrInfo) -> String {
    if e.message.is_empty() {
        e.class.clone()
    } else {
        format!("#<{}: {}>", e.class, e.message)
    }
}

/// `FontFile.raise_font_file_error`.
fn font_file_error(e: &ErrInfo) -> RowError {
    RowError {
        class: FONT_FILE_ERROR.into(),
        message: format!("Font file could not be parsed: {}.", inspect(e)),
        cause: Some(e.clone()),
    }
}

/// `CollectionFile` wraps every non-indexability failure this way.
fn load_error(e: &ErrInfo) -> RowError {
    RowError {
        class: FONT_FILE_ERROR.into(),
        message: format!("Font collection could not be loaded: {}", e.message),
        cause: Some(e.clone()),
    }
}

fn not_a_collection() -> RowError {
    RowError {
        class: FONT_FILE_ERROR.into(),
        message: format!("Font collection could not be loaded: {NOT_A_COLLECTION_TEXT}"),
        cause: Some(ErrInfo {
            class: FONT_FILE_ERROR.into(),
            message: NOT_A_COLLECTION_TEXT.into(),
        }),
    }
}

// ---- rows -----------------------------------------------------------------

fn load(
    bytes: &[u8],
    index: Option<usize>,
    mode: LoadingMode,
    lazy: bool,
) -> Result<Font<'_>, Error> {
    Font::load(bytes, index.unwrap_or(0), Options { mode, lazy })
}

/// A collection without faces has no row to hold what fontist raises for it
/// (the first face cannot be loaded), so it gets one of its own.
fn empty_collection_row(bytes: &[u8], facts: &mut Facts) -> Row {
    let mut row = facts.base(None, 0);
    if let Err(e) = load(bytes, Some(0), LoadingMode::Metadata, true) {
        row.errors.font_file = Some(font_file_error(&info(&e)));
    }
    row.errors.collection_file = first_face_error(bytes);
    row
}

fn face_row(bytes: &[u8], facts: &Facts, index: Option<usize>, num_faces: usize) -> Row {
    let mut row = facts.base(index, num_faces);
    // fontist reads a non-collection, or face 0 of a collection.
    let fontist_face = index.is_none_or(|i| i == 0);
    match load(bytes, index, LoadingMode::Metadata, true) {
        Err(e) => {
            if fontist_face {
                row.errors.font_file = Some(font_file_error(&info(&e)));
            }
        }
        Ok(font) => {
            if let Err(e) = fill_from_face(&mut row, &font, bytes, index) {
                if fontist_face {
                    row.errors.font_file = Some(font_file_error(&info(&e)));
                }
            }
        }
    }
    match index {
        None => row.errors.collection_file = Some(not_a_collection()),
        Some(i) => fill_collection_errors(&mut row, bytes, i),
    }
    row
}

/// FontFile flow: validate -> names (with fallback) -> fvar -> instances.
/// Partial results stay in the row when a later step fails, as in Ruby.
fn fill_from_face(
    row: &mut Row,
    font: &Font<'_>,
    bytes: &[u8],
    index: Option<usize>,
) -> Result<(), Error> {
    row.validation = Some(indexability::validate(font));
    let names = font.name()?;
    let map = names_with_fallback(names.as_ref());
    let family = map.iter().any(|(k, v)| *k == "family_name" && v.is_some());
    row.names = Some(map);
    row.has_fvar = font.has_table("fvar");
    if row.has_fvar && family {
        row.variable_instances = variable_instances(bytes, index);
    }
    Ok(())
}

/// CollectionFile flow: metadata, `lazy: false`, English names only; and the
/// first face's indexability, which gates the whole file.
fn fill_collection_errors(row: &mut Row, bytes: &[u8], index: usize) {
    match load(bytes, Some(index), LoadingMode::Metadata, false) {
        Err(e) => row.errors.collection_member = Some(info(&e)),
        Ok(member) => match member.name() {
            Err(e) => row.errors.collection_member = Some(info(&e)),
            Ok(table) => row.english_names = Some(english_names(table.as_ref())),
        },
    }
    row.errors.collection_file = first_face_error(bytes);
}

fn first_face_error(bytes: &[u8]) -> Option<RowError> {
    match load(bytes, Some(0), LoadingMode::Metadata, true) {
        Err(e) => Some(load_error(&info(&e))),
        Ok(first) => {
            let report = indexability::validate(&first);
            (!report.valid).then(|| RowError {
                class: INDEXABILITY_ERROR.into(),
                message: format!(
                    "Font collection failed indexability validation (first font): {}",
                    report.error_summary
                ),
                cause: None,
            })
        }
    }
}

// ---- names ----------------------------------------------------------------

fn english_names(table: Option<&Name>) -> NameMap {
    match table {
        None => Vec::new(),
        Some(n) => NAME_FIELDS
            .iter()
            .map(|&(k, id)| (k, n.english_name(id)))
            .collect(),
    }
}

fn names_with_fallback(table: Option<&Name>) -> NameMap {
    match table {
        None => Vec::new(),
        Some(n) => NAME_FIELDS
            .iter()
            .map(|&(k, id)| (k, n.english_name(id).or_else(|| any_name(n, id))))
            .collect(),
    }
}

/// fontist's `extract_any_name`: the first record of this id (any platform)
/// that decodes to a non-empty string.
fn any_name(n: &Name, id: u16) -> Option<String> {
    n.records
        .iter()
        .filter(|r| r.name_id == id)
        .find_map(|r| n.decode(r).filter(|s| !s.is_empty()))
}

// ---- variable instances ----------------------------------------------------

/// fvar data is gated out of metadata mode, so this is the second (full) load.
fn variable_instances(bytes: &[u8], index: Option<usize>) -> Vec<Instance> {
    let Ok(font) = load(bytes, index, LoadingMode::Full, true) else {
        return Vec::new();
    };
    instances_of(&font).unwrap_or_default()
}

fn instances_of(font: &Font<'_>) -> Result<Vec<Instance>, Error> {
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(fvar) = font.fvar()? else {
        return Ok(Vec::new());
    };
    let Some(n) = font.name()? else {
        return Ok(Vec::new());
    };
    let Some(base) = n
        .english_name(16)
        .or_else(|| any_name(&n, 16))
        .or_else(|| n.english_name(1))
    else {
        return Ok(Vec::new());
    };
    Ok(fvar
        .instances
        .iter()
        .filter_map(|inst| {
            let style = n
                .english_name(inst.name_id)
                .or_else(|| any_name(&n, inst.name_id))?;
            Some(if RIBBI.contains(&style.to_lowercase().as_str()) {
                Instance {
                    full_name: format!("{base} {style}"),
                    family: base.clone(),
                    style,
                }
            } else {
                let family = format!("{base} {style}");
                Instance {
                    full_name: family.clone(),
                    family,
                    style: "Regular".into(),
                }
            })
        })
        .collect())
}

// ---- JSON ---------------------------------------------------------------------

fn opt_str(s: &Option<String>) -> Json {
    s.as_ref().map_or(Json::Null, |s| Json::Str(s.clone()))
}

fn names_json(n: &Option<NameMap>) -> Json {
    n.as_ref().map_or(Json::Null, |m| {
        Json::Obj(m.iter().map(|(k, v)| (*k, opt_str(v))).collect())
    })
}

fn err_info_json(e: &ErrInfo) -> Json {
    Json::Obj(vec![
        ("class", Json::Str(e.class.clone())),
        ("message", Json::Str(e.message.clone())),
    ])
}

fn row_error_json(e: &RowError) -> Json {
    Json::Obj(vec![
        ("class", Json::Str(e.class.clone())),
        ("message", Json::Str(e.message.clone())),
        ("cause", e.cause.as_ref().map_or(Json::Null, err_info_json)),
    ])
}

fn validation_json(r: &IndexabilityReport) -> Json {
    Json::Obj(vec![
        ("profile", Json::Str("indexability".into())),
        ("valid", Json::Bool(r.valid)),
        ("status", Json::Str(r.status.into())),
        (
            "issues",
            Json::Arr(
                r.issues
                    .iter()
                    .map(|i| {
                        Json::Obj(vec![
                            ("severity", Json::Str(i.severity.into())),
                            ("category", Json::Str(i.category.clone())),
                            ("message", Json::Str(i.message.clone())),
                            ("location", opt_str(&i.location)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("error_summary", Json::Str(r.error_summary.clone())),
    ])
}

impl Row {
    /// The row as the facade's scan row (an unsupported row has only
    /// `status` and the file-level fields).
    pub fn to_json(&self) -> Json {
        let status = Json::Str(
            match self.status {
                RowStatus::Ok => "ok",
                RowStatus::Unsupported => "unsupported",
            }
            .into(),
        );
        Json::Obj(vec![
            ("status", status),
            ("path", Json::Str(self.path.clone())),
            (
                "collection_index",
                self.collection_index
                    .map_or(Json::Null, |i| Json::Int(i as i64)),
            ),
            ("sha256", opt_str(&self.sha256)),
            ("format", opt_str(&self.format)),
            ("is_collection", Json::Bool(self.is_collection)),
            ("num_faces", Json::Int(self.num_faces as i64)),
            ("has_fvar", Json::Bool(self.has_fvar)),
            ("names", names_json(&self.names)),
            ("english_names", names_json(&self.english_names)),
            (
                "variable_instances",
                Json::Arr(
                    self.variable_instances
                        .iter()
                        .map(|i| {
                            Json::Obj(vec![
                                ("family", Json::Str(i.family.clone())),
                                ("style", Json::Str(i.style.clone())),
                                ("full_name", Json::Str(i.full_name.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "validation",
                self.validation.as_ref().map_or(Json::Null, validation_json),
            ),
            (
                "errors",
                Json::Obj(vec![
                    (
                        "font_file",
                        self.errors
                            .font_file
                            .as_ref()
                            .map_or(Json::Null, row_error_json),
                    ),
                    (
                        "collection_file",
                        self.errors
                            .collection_file
                            .as_ref()
                            .map_or(Json::Null, row_error_json),
                    ),
                    (
                        "collection_member",
                        self.errors
                            .collection_member
                            .as_ref()
                            .map_or(Json::Null, err_info_json),
                    ),
                ]),
            ),
        ])
    }
}

/// Extensions `scan` / `audit_dir` pick up in a directory (case-insensitive).
pub const FONT_EXTENSIONS: [&str; 9] = [
    "ttf", "otf", "ttc", "otc", "woff", "woff2", "dfont", "pfb", "pfa",
];

/// Font files under `root`, recursively, sorted by path (byte order). A file
/// `root` yields itself. Directory symlinks are not followed; non-font
/// extensions are skipped; an unreadable directory is skipped, as in Ruby.
pub fn font_files(root: &std::path::Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
        // Ruby's `Dir.glob("**/*")` silently skips a directory it cannot read
        // (and entries it cannot stat); one locked folder must not lose the batch.
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                walk(&path, out)?;
            } else if (kind.is_file() || (kind.is_symlink() && path.is_file()))
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| FONT_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
            {
                out.push(path);
            }
        }
        Ok(())
    }
    if !root.is_dir() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut out = Vec::new();
    walk(root, &mut out)?;
    out.sort();
    Ok(out)
}

/// `scan` over a file or a whole directory: every row of every font file.
pub fn scan_dir(root: &std::path::Path) -> std::io::Result<Vec<Row>> {
    Ok(font_files(root)?
        .iter()
        .flat_map(|p| scan_path(p))
        .collect())
}

// ---- light table-directory scan (`file_face_names` strategy) ----------------

/// Caps on what a (possibly damaged) file can make the light scan read.
const META_MAX_FACES: usize = 256;
const META_MAX_NAME_TABLE: u32 = 1 << 20;
const META_MAX_SMALL_TABLE: u32 = 64 << 10;
const META_MAX_CMAP: u32 = 4 << 20;
/// The tables glyph outlines are drawn from.
const OUTLINE_TABLES: [&[u8; 4]; 4] = [b"glyf", b"CFF ", b"CFF2", b"VARC"];

/// What the light scan reads of one face in a font file: its names, its font
/// menu group, its kind and PANOSE numbers. Only the table directory and the
/// tables that name and classify the face are read (`name`, `OS/2`, `meta`,
/// `post`; `cmap` only when the font declares no language or code page).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaFace {
    /// Face index within the file (collection member index; 0 for a single font).
    pub index: u32,
    /// Typographic family (ID 16) else legacy family (ID 1), English or first.
    pub family: String,
    /// Typographic style (ID 17) else legacy style (ID 2), `"Regular"` when absent.
    pub style: String,
    pub legacy_family: Option<String>,
    pub legacy_style: Option<String>,
    /// Whether the legacy family (ID 1) and typographic family (ID 16) disagree
    /// in a language they share.
    pub legacy_family_split: bool,
    /// WWS family and style names (IDs 21/22) when they differ from `family`/`style`.
    pub wws: Option<(String, String)>,
    pub family_aliases: Vec<String>,
    pub style_aliases: Vec<String>,
    pub full_name: Option<String>,
    pub postscript_name: Option<String>,
    /// Font menu group (Western / CJK) and the native CJK family name.
    pub group: crate::sfnt::FontGroup,
    pub native: Option<String>,
    /// Format, class and PANOSE numbers (no outline fallback: the light scan
    /// does not read outlines).
    pub kind: crate::sfnt::FaceKind,
    /// The font has an `fvar` table (variable font).
    pub variable: bool,
}

impl MetaFace {
    /// The row as a JSON object (the C ABI `OP_SCAN_META` row).
    pub fn to_json(&self) -> Json {
        let string_list = |v: &[String]| Json::Arr(v.iter().cloned().map(Json::Str).collect());
        Json::Obj(vec![
            ("index", Json::Int(i64::from(self.index))),
            ("family", Json::Str(self.family.clone())),
            ("style", Json::Str(self.style.clone())),
            ("legacy_family", opt_str(&self.legacy_family)),
            ("legacy_style", opt_str(&self.legacy_style)),
            ("legacy_family_split", Json::Bool(self.legacy_family_split)),
            (
                "wws",
                self.wws.as_ref().map_or(Json::Null, |(f, s)| {
                    Json::Arr(vec![Json::Str(f.clone()), Json::Str(s.clone())])
                }),
            ),
            ("family_aliases", string_list(&self.family_aliases)),
            ("style_aliases", string_list(&self.style_aliases)),
            ("full_name", opt_str(&self.full_name)),
            ("postscript_name", opt_str(&self.postscript_name)),
            ("group", Json::Str(self.group.as_str().into())),
            ("native", opt_str(&self.native)),
            ("format", Json::Str(self.kind.format.as_str().into())),
            ("class", Json::Str(self.kind.class.as_str().into())),
            (
                "panose",
                Json::Arr(self.kind.panose.iter().map(|b| Json::from(*b)).collect()),
            ),
            ("variable", Json::Bool(self.variable)),
        ])
    }
}

fn be16_at(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn be32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Bounded random-access reads over a file or byte slice.
struct LightReader<R> {
    inner: R,
}

impl<R: std::io::Read + std::io::Seek> LightReader<R> {
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        if len == 0 {
            return Some(Vec::new());
        }
        self.inner.seek(std::io::SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; len];
        self.inner.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

fn read_meta_table<R: std::io::Read + std::io::Seek>(
    reader: &mut LightReader<R>,
    records: &[([u8; 4], u64, u32)],
    tag: &[u8; 4],
    max: u32,
) -> Option<Vec<u8>> {
    let (_, offset, len) = records.iter().find(|(t, _, _)| t == tag)?;
    if *len > max {
        return None;
    }
    reader.read_at(*offset, *len as usize)
}

fn scan_meta_face<R: std::io::Read + std::io::Seek>(
    reader: &mut LightReader<R>,
    index: u32,
    start: u64,
) -> Option<MetaFace> {
    let dir = reader.read_at(start, 12)?;
    if dir.len() < 12 {
        return None;
    }
    let num_tables = usize::from(be16_at(&dir, 4)?);
    let rec_bytes = reader.read_at(start.checked_add(12)?, num_tables.checked_mul(16)?)?;
    let records: Vec<([u8; 4], u64, u32)> = rec_bytes
        .chunks_exact(16)
        .filter_map(|rec| {
            let tag = [rec[0], rec[1], rec[2], rec[3]];
            let offset = u64::from(be32_at(rec, 8)?);
            let len = be32_at(rec, 12)?;
            Some((tag, offset, len))
        })
        .collect();
    // Faces drawn from other tables (Apple's `hvgl`, bitmaps) would draw nothing.
    if !records.iter().any(|(t, _, _)| OUTLINE_TABLES.contains(&t)) {
        return None;
    }
    let name_bytes = read_meta_table(reader, &records, b"name", META_MAX_NAME_TABLE)?;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![(*b"name", name_bytes)];
    if let Some(d) = read_meta_table(reader, &records, b"OS/2", META_MAX_SMALL_TABLE) {
        tables.push((*b"OS/2", d));
    }
    if let Some(d) = read_meta_table(reader, &records, b"meta", META_MAX_SMALL_TABLE) {
        tables.push((*b"meta", d));
    }
    if let Some(d) = read_meta_table(reader, &records, b"post", META_MAX_SMALL_TABLE) {
        tables.push((*b"post", d));
    }
    let mut bytes = crate::sfnt::assemble_for_scan(tables.clone())?;
    let first_names = {
        let font = Font::from_bytes(&bytes).ok()?;
        font.face_names()?
    };
    let need_cmap = {
        let font = Font::from_bytes(&bytes).ok()?;
        crate::sfnt::declared_group(&font, &first_names.family).is_none()
    };
    if need_cmap {
        if let Some(cmap) = read_meta_table(reader, &records, b"cmap", META_MAX_CMAP) {
            tables.push((*b"cmap", cmap));
            bytes = crate::sfnt::assemble_for_scan(tables)?;
        }
    }
    let font = Font::from_bytes(&bytes).ok()?;
    let names = font.face_names()?;
    let group = crate::sfnt::group::classify(&font, &names.family);
    let os2 = font.os2().ok().flatten();
    let panose = os2.as_ref().map_or([0u8; 10], |t| t.panose);
    let ibm = os2
        .as_ref()
        .map_or(0, |t| ((t.s_family_class as u16) >> 8) as u8);
    let fixed = font
        .post()
        .ok()
        .flatten()
        .is_some_and(|p| p.is_fixed_pitch != 0);
    let has = |t: &[u8; 4]| records.iter().any(|(tag, _, _)| tag == t);
    let format = crate::sfnt::kind::format_from_tags(has);
    let kind = crate::sfnt::FaceKind {
        format,
        class: crate::sfnt::kind::classify(&panose, ibm, fixed, &names.family),
        panose,
    };
    let variable = records.iter().any(|(t, _, _)| t == b"fvar");
    Some(MetaFace {
        index,
        family: names.family,
        style: names.style,
        legacy_family: names.legacy_family,
        legacy_style: names.legacy_style,
        legacy_family_split: names.legacy_family_split,
        wws: names.wws,
        family_aliases: names.family_aliases,
        style_aliases: names.style_aliases,
        full_name: names.full_name,
        postscript_name: names.postscript_name,
        group: group.group,
        native: group.native,
        kind,
        variable,
    })
}

fn scan_meta_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut LightReader<R>,
) -> Vec<MetaFace> {
    let Some(head) = reader.read_at(0, 12) else {
        return Vec::new();
    };
    // A collection lists where each face's table directory starts.
    let starts: Vec<u64> = if head.starts_with(b"ttcf") {
        let n = be32_at(&head, 8).unwrap_or(0).min(META_MAX_FACES as u32) as usize;
        let Some(slice) = 4usize
            .checked_mul(n)
            .and_then(|len| reader.read_at(12, len))
        else {
            return Vec::new();
        };
        slice
            .chunks_exact(4)
            .map(|c| u64::from(u32::from_be_bytes([c[0], c[1], c[2], c[3]])))
            .collect()
    } else {
        vec![0]
    };
    starts
        .into_iter()
        .enumerate()
        .filter_map(|(i, start)| scan_meta_face(reader, i as u32, start))
        .collect()
}

/// Light table-directory scan of a font file (the DesignCraft `file_face_names`
/// strategy): the names, font menu group and kind of every face, reading only
/// the table directories and `name`, `OS/2`, `meta`, `post` (and `cmap` when
/// the font declares no language or code page). Caps: 256 faces, 1 MiB `name`,
/// 64 KiB small tables, 4 MiB `cmap`. Faces without an outline table are left
/// out; an unreadable or malformed file yields no faces.
pub fn scan_meta_path(path: &std::path::Path) -> Vec<MetaFace> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    scan_meta_file(file)
}

/// [`scan_meta_path`] over an already opened file.
pub(crate) fn scan_meta_file(file: std::fs::File) -> Vec<MetaFace> {
    let mut reader = LightReader { inner: file };
    scan_meta_reader(&mut reader)
}

/// [`scan_meta_path`] over font bytes already in memory.
pub fn scan_meta_bytes(bytes: &[u8]) -> Vec<MetaFace> {
    let mut reader = LightReader {
        inner: std::io::Cursor::new(bytes),
    };
    scan_meta_reader(&mut reader)
}
