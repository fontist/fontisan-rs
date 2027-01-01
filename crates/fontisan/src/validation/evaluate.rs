//! Requirement evaluation: one evaluator per [`RequirementKind`]. Messages and
//! severities are mirrored by the Ruby implementation (the audit goldens pin
//! them). See `docs/validation.md`.
use super::model::{ModelValue, table_field};
use super::profile::{RelOp, Requirement, RequirementKind};
use crate::audit::{CheckError, Issue};
use crate::sfnt::{Font, OutlineKind};
use regex::Regex;

pub fn evaluate(font: &Font<'_>, req: &Requirement) -> Result<Vec<Issue>, CheckError> {
    match &req.kind {
        RequirementKind::TablesRequired { tables } => Ok(tables
            .iter()
            .filter(|tag| !font.has_edition5_table(tag))
            .map(|tag| {
                Issue::new(
                    &req.id,
                    req.severity,
                    format!("Required table '{tag}' is missing"),
                )
                .at(tag.as_str())
            })
            .collect()),
        RequirementKind::FieldOneOf {
            table,
            field,
            values,
        } => {
            let Some(v) = int_for(font, table, field)? else {
                return Ok(vec![]);
            };
            if values.contains(&v) {
                return Ok(vec![]);
            }
            let list = values
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let loc = format!("{table}.{field}");
            Ok(raise(
                req,
                format!("{loc} is {v} but must be one of: {list}"),
                &loc,
            ))
        }
        RequirementKind::FieldRange {
            table,
            field,
            min,
            max,
            abs,
        } => {
            let Some(raw) = int_for(font, table, field)? else {
                return Ok(vec![]);
            };
            let v = if *abs { raw.abs() } else { raw };
            if min.is_none_or(|lo| v >= lo) && max.is_none_or(|hi| v <= hi) {
                return Ok(vec![]);
            }
            let bound = match (min, max) {
                (Some(lo), Some(hi)) => format!("must be between {lo} and {hi}"),
                (Some(lo), None) => format!("must be >= {lo}"),
                (None, Some(hi)) => format!("must be <= {hi}"),
                (None, None) => unreachable!("profile parser requires min or max"),
            };
            let loc = format!("{table}.{field}");
            Ok(raise(req, format!("{loc} is {v} but {bound}"), &loc))
        }
        RequirementKind::FieldRelation { left, op, right } => {
            let (lt, lf) = split_path(left);
            let (rt, rf) = split_path(right);
            let Some(lv) = int_for(font, lt, lf)? else {
                return Ok(vec![]);
            };
            let Some(rv) = int_for(font, rt, rf)? else {
                return Ok(vec![]);
            };
            let ok = match op {
                RelOp::Lt => lv < rv,
                RelOp::Le => lv <= rv,
                RelOp::Gt => lv > rv,
                RelOp::Ge => lv >= rv,
                RelOp::Eq => lv == rv,
                RelOp::Ne => lv != rv,
            };
            if ok {
                return Ok(vec![]);
            }
            Ok(raise(
                req,
                format!("{left} ({lv}) must be {} {right} ({rv})", op.as_str()),
                left,
            ))
        }
        RequirementKind::FieldAnyNonzero { table, fields } => {
            let Some(values) = values_of(font, table, fields)? else {
                return Ok(vec![]);
            };
            if values.iter().any(|v| v.is_nonzero()) {
                return Ok(vec![]);
            }
            let list = field_list(table, fields);
            Ok(raise(
                req,
                format!("At least one of {list} must be non-zero"),
                table,
            ))
        }
        RequirementKind::FieldAllNonzero { table, fields } => {
            let Some(values) = values_of(font, table, fields)? else {
                return Ok(vec![]);
            };
            if values.iter().all(|v| v.is_nonzero()) {
                return Ok(vec![]);
            }
            let list = field_list(table, fields);
            Ok(raise(req, format!("All of {list} must be non-zero"), table))
        }
        RequirementKind::FieldNonempty { table, field } => {
            if !font.has_edition5_table(table) {
                return Ok(vec![]);
            }
            let Some(v) = table_field(font, table, field)? else {
                return Ok(vec![]);
            };
            if v.is_nonempty() {
                return Ok(vec![]);
            }
            let loc = format!("{table}.{field}");
            Ok(raise(req, format!("{loc} is empty"), &loc))
        }
        RequirementKind::NameRecord {
            platform_id,
            encoding_id,
            language_id,
        } => {
            let Some(name) = name_of(font)? else {
                return Ok(vec![]);
            };
            let found = name.records.iter().any(|r| {
                i64::from(r.platform_id) == *platform_id
                    && i64::from(r.encoding_id) == *encoding_id
                    && i64::from(r.language_id) == *language_id
            });
            if found {
                return Ok(vec![]);
            }
            Ok(raise(
                req,
                format!(
                    "name table has no record with platform {platform_id}, encoding {encoding_id}, language {language_id}"
                ),
                "name",
            ))
        }
        RequirementKind::NameValue { name_id, pattern } => {
            let Some(name) = name_of(font)? else {
                return Ok(vec![]);
            };
            let Ok(id) = u16::try_from(*name_id) else {
                return Err(CheckError::new(
                    "ArgumentError",
                    format!("name record id {name_id} is out of range"),
                ));
            };
            let loc = format!("name.{name_id}");
            let Some(value) = name.english_name(id).filter(|s| !s.is_empty()) else {
                return Ok(raise(
                    req,
                    format!("name record {name_id} is missing or empty"),
                    &loc,
                ));
            };
            if let Some(p) = pattern {
                let re = Regex::new(p).map_err(|e| {
                    CheckError::new("ArgumentError", format!("invalid pattern `{p}`: {e}"))
                })?;
                if !re.is_match(&value) {
                    return Ok(raise(
                        req,
                        format!("name record {name_id} \"{value}\" does not match {p}"),
                        &loc,
                    ));
                }
            }
            Ok(vec![])
        }
        RequirementKind::CmapUnicodeMapping => {
            let Some(mappings) = mappings_of(font)? else {
                return Ok(vec![]);
            };
            if mappings.is_empty() {
                return Ok(raise(
                    req,
                    "cmap table has no Unicode mapping".to_string(),
                    "cmap",
                ));
            }
            Ok(vec![])
        }
        RequirementKind::CmapBmpCoverage => {
            let Some(mappings) = mappings_of(font)? else {
                return Ok(vec![]);
            };
            if mappings.iter().any(|(cp, _)| *cp <= 0xFFFF) {
                return Ok(vec![]);
            }
            Ok(raise(
                req,
                "cmap table has no BMP coverage".to_string(),
                "cmap",
            ))
        }
        RequirementKind::CmapFormat4 => {
            let Some(formats) = cmap_formats_of(font)? else {
                return Ok(vec![]);
            };
            // A 5th-edition DMAP carries the full Unicode repertoire with
            // format 12 (and format 15 UVS) subtables; format 4 is optional
            // there.
            let dmap_unicode =
                font.has_table("DMAP") && formats.iter().any(|f| matches!(f, 12 | 13));
            if formats.contains(&4) || dmap_unicode {
                return Ok(vec![]);
            }
            Ok(raise(
                req,
                "cmap table has no format 4 subtable".to_string(),
                "cmap",
            ))
        }
        RequirementKind::CmapGlyphIndices => {
            let Some(mappings) = mappings_of(font)? else {
                return Ok(vec![]);
            };
            if !font.has_edition5_table("maxp") {
                return Ok(vec![]);
            }
            let Some(glyphs) = font.glyph_count().map_err(to_check)? else {
                return Ok(vec![]);
            };
            let n = i64::from(glyphs);
            for (cp, gid) in mappings {
                if i64::from(gid) >= n {
                    return Ok(raise(
                        req,
                        format!("cmap maps U+{cp:04X} to glyph {gid} but maxp.num_glyphs is {n}"),
                        "cmap",
                    ));
                }
            }
            Ok(vec![])
        }
        RequirementKind::GlyfAccessible => {
            let outlines = match glyf_read(font)? {
                GlyfRead::Outlines(o) => o,
                GlyfRead::Skip => return Ok(vec![]),
                GlyfRead::Unreadable => return Ok(unreadable_glyf(req)),
            };
            for gid in 0..outlines.count() {
                if outlines.glyf_header(gid).is_err() || outlines.decode_points(gid).is_err() {
                    return Ok(raise(req, format!("glyph {gid} is not accessible"), "glyf"));
                }
            }
            Ok(vec![])
        }
        RequirementKind::GlyfNoClipping => {
            let outlines = match glyf_read(font)? {
                GlyfRead::Outlines(o) => o,
                GlyfRead::Skip => return Ok(vec![]),
                GlyfRead::Unreadable => return Ok(unreadable_glyf(req)),
            };
            if !font.has_table("head") {
                return Ok(vec![]);
            }
            let Some(head) = font.head().map_err(to_check)? else {
                return Ok(vec![]);
            };
            for gid in 0..outlines.count() {
                match outlines.glyf_header(gid) {
                    Ok(None) => {}
                    Ok(Some(h)) => {
                        let inside = h.x_min >= head.x_min
                            && h.y_min >= head.y_min
                            && h.x_max <= head.x_max
                            && h.y_max <= head.y_max;
                        if !inside {
                            return Ok(raise(
                                req,
                                format!(
                                    "glyph {gid} bounding box ({}, {}, {}, {}) is outside the head bounding box ({}, {}, {}, {})",
                                    h.x_min,
                                    h.y_min,
                                    h.x_max,
                                    h.y_max,
                                    head.x_min,
                                    head.y_min,
                                    head.x_max,
                                    head.y_max
                                ),
                                "glyf",
                            ));
                        }
                    }
                    Err(_) => return Ok(unreadable_glyf(req)),
                }
            }
            Ok(vec![])
        }
        RequirementKind::GlyfValidContours => {
            let outlines = match glyf_read(font)? {
                GlyfRead::Outlines(o) => o,
                GlyfRead::Skip => return Ok(vec![]),
                GlyfRead::Unreadable => return Ok(unreadable_glyf(req)),
            };
            for gid in 0..outlines.count() {
                match outlines.glyf_header(gid) {
                    Ok(None) => {}
                    Ok(Some(h)) => {
                        if h.num_contours < -1 {
                            return Ok(raise(
                                req,
                                format!(
                                    "glyph {gid} has invalid numberOfContours {}",
                                    h.num_contours
                                ),
                                "glyf",
                            ));
                        }
                    }
                    Err(_) => return Ok(unreadable_glyf(req)),
                }
            }
            Ok(vec![])
        }
        RequirementKind::Check { check } => {
            let f = crate::audit::check_by_code(check).ok_or_else(|| {
                CheckError::new("ArgumentError", format!("unknown check `{check}`"))
            })?;
            f(font)
        }
    }
}

fn raise(req: &Requirement, message: String, location: &str) -> Vec<Issue> {
    vec![Issue::new(&req.id, req.severity, message).at(location)]
}

fn unreadable_glyf(req: &Requirement) -> Vec<Issue> {
    raise(req, "glyf table cannot be read".to_string(), "glyf")
}

fn to_check(e: crate::sfnt::Error) -> CheckError {
    CheckError::new(e.class.ruby_name(), e.message)
}

fn split_path(path: &str) -> (&str, &str) {
    path.split_once('.')
        .expect("the profile parser validates table.field paths")
}

fn field_list(table: &str, fields: &[String]) -> String {
    fields
        .iter()
        .map(|f| format!("{table}.{f}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The integer value of `table.field`; `Ok(None)` when the table is absent (the
/// rule is skipped) or the field does not exist for this table version.
fn int_for(font: &Font<'_>, table: &str, field: &str) -> Result<Option<i64>, CheckError> {
    if !font.has_edition5_table(table) {
        return Ok(None);
    }
    match table_field(font, table, field)? {
        None => Ok(None),
        Some(ModelValue::Int(v)) => Ok(Some(v)),
        Some(_) => Err(CheckError::new(
            "ArgumentError",
            format!("model field {table}.{field} is not an integer"),
        )),
    }
}

/// Every listed field's value; `Ok(None)` when the table is absent or any
/// field is absent for this table version (the rule is skipped).
fn values_of(
    font: &Font<'_>,
    table: &str,
    fields: &[String],
) -> Result<Option<Vec<ModelValue>>, CheckError> {
    if !font.has_edition5_table(table) {
        return Ok(None);
    }
    let mut values = Vec::with_capacity(fields.len());
    for f in fields {
        match table_field(font, table, f)? {
            Some(v) => values.push(v),
            None => return Ok(None),
        }
    }
    Ok(Some(values))
}

fn name_of(font: &Font<'_>) -> Result<Option<crate::sfnt::Name>, CheckError> {
    if !font.has_table("name") {
        return Ok(None);
    }
    font.name().map_err(to_check)
}

fn cmap_of(font: &Font<'_>) -> Result<Option<crate::sfnt::Cmap>, CheckError> {
    if !font.has_table("cmap") {
        return Ok(None);
    }
    font.cmap().map_err(to_check)
}

/// The effective mappings: `DMAP`-before-`cmap` when a DMAP table is present
/// (5th edition), else the legacy `cmap` path.
fn mappings_of(font: &Font<'_>) -> Result<Option<Vec<(u32, u32)>>, CheckError> {
    if font.has_table("DMAP") {
        return font.effective_mappings().map(Some).map_err(to_check);
    }
    Ok(cmap_of(font)?.map(|c| c.mappings()))
}

fn cmap_formats_of(font: &Font<'_>) -> Result<Option<Vec<u16>>, CheckError> {
    if font.has_table("DMAP") {
        return font.effective_cmap_formats().map(Some).map_err(to_check);
    }
    Ok(cmap_of(font)?.map(|c| c.subtable_formats()))
}

/// The glyf outlines a requirement reads, or why it cannot: `Skip` when the
/// font has no glyf outlines (or no loca to read them through), `Unreadable`
/// when the glyf/loca/head tables fail to parse. An `ArgumentError` (e.g. the
/// loading mode gated the table) stays a fatal error.
enum GlyfRead<'a> {
    Outlines(crate::sfnt::Outlines<'a>),
    Skip,
    Unreadable,
}

fn glyf_read<'a>(font: &'a Font<'_>) -> Result<GlyfRead<'a>, CheckError> {
    if !font.has_edition5_table("glyf") {
        return Ok(GlyfRead::Skip);
    }
    match font.outlines() {
        Ok(Some(o)) if o.kind == OutlineKind::Glyf => Ok(GlyfRead::Outlines(o)),
        Ok(_) => Ok(GlyfRead::Skip),
        Err(e) if e.class == crate::sfnt::ErrorClass::Argument => Err(to_check(e)),
        Err(_) => Ok(GlyfRead::Unreadable),
    }
}
