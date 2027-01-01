//! Model-path resolution: `table.field` -> [`ModelValue`], read from the loaded
//! face's typed tables. Every generic model requirement evaluates through here;
//! a check never reaches for raw table bytes.
use crate::audit::CheckError;
use crate::sfnt::{Font, Head, HheaProfile, MaxpProfile, Name, Os2, Post};

/// A value read from the typed model by [`table_field`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelValue {
    Int(i64),
    Text(String),
    Bytes(Vec<u8>),
}

impl ModelValue {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            ModelValue::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// True when the value is not zero (a byte list is non-zero when any byte
    /// is non-zero).
    pub fn is_nonzero(&self) -> bool {
        match self {
            ModelValue::Int(v) => *v != 0,
            ModelValue::Text(s) => !s.is_empty(),
            ModelValue::Bytes(b) => b.iter().any(|&x| x != 0),
        }
    }

    pub fn is_nonempty(&self) -> bool {
        match self {
            ModelValue::Int(_) => true,
            ModelValue::Text(s) => !s.is_empty(),
            ModelValue::Bytes(b) => !b.is_empty(),
        }
    }
}

fn unknown(table: &str, field: &str) -> CheckError {
    CheckError::new(
        "ArgumentError",
        format!("unknown model field {table}.{field}"),
    )
}

fn fail(e: crate::sfnt::Error) -> CheckError {
    CheckError::new(e.class.ruby_name(), e.message)
}

/// Resolve `table.field` against the typed model.
///
/// * `Err` — the table failed to parse, or the table/field is unknown (a
///   broken profile: `ArgumentError`).
/// * `Ok(None)` — the field does not exist for this table version (e.g.
///   `maxp.max_points` on a version-0.5 `maxp`).
///
/// The caller decides what an absent table means (model requirements skip a
/// missing table; `tables_required` is the rule that reports it).
pub fn table_field(
    font: &Font<'_>,
    table: &str,
    field: &str,
) -> Result<Option<ModelValue>, CheckError> {
    if !is_known_field(table, field) {
        return Err(match table {
            "head" | "hhea" | "maxp" | "OS/2" | "post" | "name" | "cmap" => unknown(table, field),
            other => CheckError::new("ArgumentError", format!("unknown model table {other}")),
        });
    }
    match table {
        "head" => Ok(font
            .head()
            .map_err(fail)?
            .and_then(|t| head_field(&t, field))),
        "hhea" => Ok(font
            .hhea_profile()
            .map_err(fail)?
            .and_then(|t| hhea_profile_field(&t, field))),
        "maxp" => Ok(font
            .maxp_profile()
            .map_err(fail)?
            .and_then(|t| maxp_profile_field(&t, field))),
        "OS/2" => Ok(font.os2().map_err(fail)?.and_then(|t| os2_field(&t, field))),
        "post" => Ok(font
            .post()
            .map_err(fail)?
            .and_then(|t| post_field(&t, field))),
        "name" => Ok(font
            .name()
            .map_err(fail)?
            .and_then(|t| name_field(&t, field))),
        "cmap" => Ok(font
            .cmap()
            .map_err(fail)?
            .and_then(|t| cmap_field(&t, field))),
        _ => unreachable!("is_known_field accepted only the tables above"),
    }
}

fn int(v: impl Into<i64>) -> Option<ModelValue> {
    Some(ModelValue::Int(v.into()))
}

fn head_field(t: &Head, field: &str) -> Option<ModelValue> {
    match field {
        "version_raw" => int(t.version_raw),
        "magic_number" => int(t.magic_number),
        "units_per_em" => int(t.units_per_em),
        "x_min" => int(t.x_min),
        "y_min" => int(t.y_min),
        "x_max" => int(t.x_max),
        "y_max" => int(t.y_max),
        "index_to_loc_format" => int(t.index_to_loc_format),
        "glyph_data_format" => int(t.glyph_data_format),
        _ => None,
    }
}

fn hhea_profile_field(t: &HheaProfile, field: &str) -> Option<ModelValue> {
    match field {
        "version_raw" => int(t.version_raw),
        "ascent" => int(t.ascent),
        "descent" => int(t.descent),
        "line_gap" => int(t.line_gap),
        "advance_width_max" => int(t.advance_width_max),
        "x_max_extent" => int(t.x_max_extent),
        "number_of_h_metrics" => int(t.number_of_h_metrics),
        _ => None,
    }
}

const MAXP_V1_FIELDS: [&str; 13] = [
    "max_points",
    "max_contours",
    "max_composite_points",
    "max_composite_contours",
    "max_zones",
    "max_twilight_points",
    "max_storage",
    "max_function_defs",
    "max_instruction_defs",
    "max_stack_elements",
    "max_size_of_instructions",
    "max_component_elements",
    "max_component_depth",
];

fn maxp_profile_field(t: &MaxpProfile, field: &str) -> Option<ModelValue> {
    match field {
        "version_raw" => return int(t.version_raw),
        "num_glyphs" => return int(t.num_glyphs),
        _ => {}
    }
    MAXP_V1_FIELDS
        .iter()
        .position(|f| *f == field)
        .map(|i| t.v1.map(|v| ModelValue::Int(i64::from(v[i]))))
        .unwrap_or(None)
}

fn os2_field(t: &Os2, field: &str) -> Option<ModelValue> {
    match field {
        "version" => return int(t.version),
        "x_avg_char_width" => return int(t.x_avg_char_width),
        "us_weight_class" => return int(t.us_weight_class),
        "us_width_class" => return int(t.us_width_class),
        "fs_type" => return int(t.fs_type),
        "s_family_class" => return int(t.s_family_class),
        "panose" => return Some(ModelValue::Bytes(t.panose.to_vec())),
        "ul_unicode_range1" => return int(t.ul_unicode_range[0]),
        "ul_unicode_range2" => return int(t.ul_unicode_range[1]),
        "ul_unicode_range3" => return int(t.ul_unicode_range[2]),
        "ul_unicode_range4" => return int(t.ul_unicode_range[3]),
        "ach_vend_id" => return Some(ModelValue::Bytes(t.ach_vend_id.to_vec())),
        "fs_selection" => return int(t.fs_selection),
        "us_first_char_index" => return int(t.us_first_char_index),
        "us_last_char_index" => return int(t.us_last_char_index),
        "s_typo_ascender" => return int(t.s_typo_ascender),
        "s_typo_descender" => return int(t.s_typo_descender),
        "s_typo_line_gap" => return int(t.s_typo_line_gap),
        "us_win_ascent" => return int(t.us_win_ascent),
        "us_win_descent" => return int(t.us_win_descent),
        _ => {}
    }
    match field {
        "ul_code_page_range1" => t.code_page_range.map(|r| ModelValue::Int(i64::from(r[0]))),
        "ul_code_page_range2" => t.code_page_range.map(|r| ModelValue::Int(i64::from(r[1]))),
        "sx_height" => t.v2.map(|v| ModelValue::Int(i64::from(v[0]))),
        "s_cap_height" => t.v2.map(|v| ModelValue::Int(i64::from(v[1]))),
        "us_default_char" => t.v2.map(|v| ModelValue::Int(i64::from(v[2]))),
        "us_break_char" => t.v2.map(|v| ModelValue::Int(i64::from(v[3]))),
        "us_max_context" => t.v2.map(|v| ModelValue::Int(i64::from(v[4]))),
        "us_lower_optical_point_size" => t
            .optical_point_size
            .map(|v| ModelValue::Int(i64::from(v[0]))),
        "us_upper_optical_point_size" => t
            .optical_point_size
            .map(|v| ModelValue::Int(i64::from(v[1]))),
        _ => None,
    }
}

fn post_field(t: &Post, field: &str) -> Option<ModelValue> {
    match field {
        "version_raw" => int(t.version_raw),
        "italic_angle_raw" => int(t.italic_angle_raw),
        "underline_position" => int(t.underline_position),
        "underline_thickness" => int(t.underline_thickness),
        "is_fixed_pitch" => int(t.is_fixed_pitch),
        "num_glyphs_v2" => t.num_glyphs_v2.map(|v| ModelValue::Int(i64::from(v))),
        _ => None,
    }
}

fn name_field(t: &Name, field: &str) -> Option<ModelValue> {
    match field {
        "format" => int(t.format),
        "record_count" => int(t.record_count),
        "string_offset" => int(t.string_offset),
        _ => None,
    }
}

fn cmap_field(t: &crate::sfnt::Cmap, field: &str) -> Option<ModelValue> {
    match field {
        "version" => int(t.version),
        "num_tables" => int(t.num_tables),
        _ => None,
    }
}

/// Whether `table.field` names a field the model knows (as opposed to one that
/// is merely absent for this table version). Used by [`table_field`] to tell
/// a broken profile from a version-conditional field, and by the profile
/// self-test.
pub fn is_known_field(table: &str, field: &str) -> bool {
    match table {
        "head" => HEAD_FIELDS.contains(&field),
        "hhea" => HHEA_FIELDS.contains(&field),
        "maxp" => {
            field == "version_raw" || field == "num_glyphs" || MAXP_V1_FIELDS.contains(&field)
        }
        "OS/2" => OS2_FIELDS.contains(&field),
        "post" => POST_FIELDS.contains(&field),
        "name" => NAME_FIELDS.contains(&field),
        "cmap" => CMAP_FIELDS.contains(&field),
        _ => false,
    }
}

const HEAD_FIELDS: [&str; 9] = [
    "version_raw",
    "magic_number",
    "units_per_em",
    "x_min",
    "y_min",
    "x_max",
    "y_max",
    "index_to_loc_format",
    "glyph_data_format",
];
const HHEA_FIELDS: [&str; 7] = [
    "version_raw",
    "ascent",
    "descent",
    "line_gap",
    "advance_width_max",
    "x_max_extent",
    "number_of_h_metrics",
];
const OS2_FIELDS: [&str; 29] = [
    "version",
    "x_avg_char_width",
    "us_weight_class",
    "us_width_class",
    "fs_type",
    "s_family_class",
    "panose",
    "ul_unicode_range1",
    "ul_unicode_range2",
    "ul_unicode_range3",
    "ul_unicode_range4",
    "ach_vend_id",
    "fs_selection",
    "us_first_char_index",
    "us_last_char_index",
    "s_typo_ascender",
    "s_typo_descender",
    "s_typo_line_gap",
    "us_win_ascent",
    "us_win_descent",
    "ul_code_page_range1",
    "ul_code_page_range2",
    "sx_height",
    "s_cap_height",
    "us_default_char",
    "us_break_char",
    "us_max_context",
    "us_lower_optical_point_size",
    "us_upper_optical_point_size",
];
const POST_FIELDS: [&str; 6] = [
    "version_raw",
    "italic_angle_raw",
    "underline_position",
    "underline_thickness",
    "is_fixed_pitch",
    "num_glyphs_v2",
];
const NAME_FIELDS: [&str; 3] = ["format", "record_count", "string_offset"];
const CMAP_FIELDS: [&str; 2] = ["version", "num_tables"];
