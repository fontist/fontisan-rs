//! Fontspector parity wave 22 checks.
//!
//! * `googlefonts/cjk_vertical_metrics`
//! * `googlefonts/cjk_vertical_metrics_regressions` (network/remote history:
//!   Fontspector skips without `skip_network`; the offline audit returns `[]`)
//! * `googlefonts/vertical_metrics_regressions` (same network skip)
//! * `soft_dotted`
//! * `googlefonts/render_own_name`

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::audit::ruby::{check_error, need};
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::shape::ShapeOptions;
use crate::sfnt::{Font, Name, NameRecord};

const CJK_VERTICAL_METRICS: &str = "googlefonts/cjk_vertical_metrics";
const RENDER_OWN_NAME: &str = "googlefonts/render_own_name";

fn err(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Error, message).at(loc)
}

fn info(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Info, message).at(loc)
}

// ── shared: CJK detection, cmap, name lookup ───────────────────────────────

const CJK_RANGES: [(u32, u32); 20] = [
    (0x1100, 0x11FF),
    (0x3040, 0x309F),
    (0x30A0, 0x30FF),
    (0x31F0, 0x31FF),
    (0x3100, 0x312F),
    (0x31A0, 0x31BF),
    (0x3130, 0x318F),
    (0x3200, 0x32FF),
    (0x3300, 0x33FF),
    (0xAC00, 0xD7AF),
    (0x4E00, 0x9FFF),
    (0x2E80, 0x2EFF),
    (0x2F00, 0x2FDF),
    (0x2FF0, 0x2FFF),
    (0x3400, 0x4DBF),
    (0x20000, 0x2A6DF),
    (0x3190, 0x319F),
    (0x31C0, 0x31EF),
    (0xF900, 0xFAFF),
    (0x2F800, 0x2FA1F),
];

fn is_cjk(cp: u32) -> bool {
    CJK_RANGES.iter().any(|(lo, hi)| (*lo..=*hi).contains(&cp))
}

fn cjk_font(font: &Font<'_>) -> bool {
    let Ok(Some(cmap)) = font.cmap() else {
        return false;
    };
    cmap.codepoints()
        .into_iter()
        .filter(|cp| is_cjk(*cp))
        .count()
        > 150
}

fn cmap_map(font: &Font<'_>) -> Result<HashMap<u32, u32>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(HashMap::new());
    };
    Ok(cmap.mappings().into_iter().collect())
}

fn name_language_class(rec: &NameRecord) -> u8 {
    let lang = rec.language_id;
    if lang >= 0x8000 {
        return 3;
    }
    match rec.platform_id {
        3 => {
            if lang == 0x0409 {
                0
            } else if lang < 0x0401 {
                2
            } else {
                3
            }
        }
        1 => {
            if lang > 151 {
                2
            } else if lang == 0 {
                1
            } else {
                3
            }
        }
        _ => 2,
    }
}

fn name_english_or_first(name: &Name, name_id: u16) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_rank: i32 = -1;
    let matched: Vec<&NameRecord> = name
        .records
        .iter()
        .filter(|r| r.name_id == name_id)
        .collect();
    for (i, rec) in matched.iter().enumerate() {
        let lang = name_language_class(rec);
        let string = name.decode(rec).unwrap_or_default();
        if lang == 0 {
            return Some(string);
        }
        let rank = match lang {
            1 => 2,
            2 => 1,
            _ if i == 0 => 0,
            _ => continue,
        };
        if rank > best_rank {
            best_rank = rank;
            best = Some(string);
        }
    }
    best
}

fn best_familyname(font: &Font<'_>) -> Result<Option<String>, CheckError> {
    if !font.has_table("name") {
        return Ok(None);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(None);
    };
    for id in [21u16, 16, 1] {
        if let Some(value) = name_english_or_first(&name, id) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

// ── googlefonts/render_own_name ────────────────────────────────────────────

pub fn googlefonts_render_own_name(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let family = name
        .as_ref()
        .and_then(|n| name_english_or_first(n, 1))
        .ok_or_else(|| CheckError::new("RuntimeError", "Family name not found"))?;
    let mapped = cmap_map(font)?;
    let missing: Vec<char> = family
        .chars()
        .filter(|c| !mapped.contains_key(&(*c as u32)))
        .collect();
    if missing.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        RENDER_OWN_NAME,
        format!(".notdef glyphs were found when attempting to render {family}"),
        "name.nameID.1",
    )])
}

// ── googlefonts/cjk_vertical_metrics ───────────────────────────────────────

fn close_enough(a: f32, tolerance: f32, expected: f32) -> bool {
    (a - expected).abs() <= tolerance
}

#[derive(Debug, Clone, Copy, Default)]
struct CjkMetrics {
    h_icfb: Option<f32>,
    h_icft: Option<f32>,
    h_ideo: Option<f32>,
    h_idtp: Option<f32>,
    h_romn: Option<f32>,
    v_icfb: Option<f32>,
    v_icft: Option<f32>,
    v_ideo: Option<f32>,
    v_idtp: Option<f32>,
    v_romn: Option<f32>,
}

impl CjkMetrics {
    /// `CjkMetrics::from_bounds`: bounds entries are `[x_min, y_min, x_max, y_max]`.
    fn from_bounds(bounds: &[[f32; 4]], upem: f32, average_width: f32) -> Self {
        let n = bounds.len() as f32;
        let bbox_y_average = bounds.iter().map(|b| (b[3] + b[1]) / 2.0).sum::<f32>() / n;
        let h_idtp = bbox_y_average + upem / 2.0;
        let h_ideo = bbox_y_average - upem / 2.0;
        let average_top = bounds.iter().map(|b| b[3]).sum::<f32>() / n;
        let average_bottom = bounds.iter().map(|b| b[1]).sum::<f32>() / n;
        let average_left = bounds.iter().map(|b| b[0]).sum::<f32>() / n;
        let average_right = bounds.iter().map(|b| b[2]).sum::<f32>() / n;
        CjkMetrics {
            h_icfb: Some(average_bottom),
            h_icft: Some(average_top),
            h_ideo: Some(h_ideo),
            h_idtp: Some(h_idtp),
            h_romn: Some(0.0),
            v_icfb: Some(average_left),
            v_icft: Some(average_right),
            v_ideo: Some(0.0),
            v_idtp: Some(average_width),
            v_romn: Some(-h_ideo),
        }
    }
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(d: &[u8], o: usize) -> Option<i16> {
    u16_at(d, o).map(|v| v as i16)
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// A BASE coordinate: formats 1-3 all carry the int16 at offset 2.
fn base_coord(data: &[u8]) -> Option<i16> {
    if data.len() < 4 {
        return None;
    }
    i16_at(data, 2)
}

type BaselineCoordinates = BTreeMap<[u8; 4], i16>;

/// The `(default_baseline, tag -> coordinate)` pair of one BaseScript.
type BaseScript = ([u8; 4], BaselineCoordinates);

fn parse_base_script(
    script_list: &[u8],
    record_offset: u16,
    tags: &[[u8; 4]],
) -> Result<BaseScript, CheckError> {
    let fail = |msg: &str| CheckError::new("RuntimeError", msg.to_string());
    let Some(script) = script_list.get(usize::from(record_offset)..) else {
        return Err(fail("BASE table must have base values"));
    };
    let values_off = u16_at(script, 0).unwrap_or(0);
    if values_off == 0 {
        return Err(fail("BASE table must have base values"));
    }
    let Some(values) = script.get(usize::from(values_off)..) else {
        return Err(fail("BASE table must have base values"));
    };
    let default_index = usize::from(u16_at(values, 0).unwrap_or(0));
    let Some(default_baseline) = tags.get(default_index).copied() else {
        return Err(fail("BASE table must have a default baseline"));
    };
    let coord_count = usize::from(u16_at(values, 2).unwrap_or(0));
    let mut collection = BTreeMap::new();
    for (i, tag) in tags.iter().enumerate() {
        if i >= coord_count {
            break;
        }
        let Some(off) = u16_at(values, 4 + i * 2).map(usize::from) else {
            break;
        };
        let Some(coord) = values.get(off..).and_then(base_coord) else {
            continue;
        };
        collection.insert(*tag, coord);
    }
    Ok((default_baseline, collection))
}

/// `SimpleCjkBaseTable`: one axis per horizontal script, keyed and iterated in
/// sorted script-tag order (Fontspector iterates a HashMap, which is
/// nondeterministic; the sorted order is the deterministic equivalent).
#[derive(Debug, Default)]
struct SimpleCjkBaseTable(BTreeMap<[u8; 4], ([u8; 4], CjkMetrics)>);

impl SimpleCjkBaseTable {
    fn from_base(data: &[u8]) -> Result<Self, CheckError> {
        let fail = |msg: &str| CheckError::new("RuntimeError", msg.to_string());
        if data.len() < 8 {
            return Err(fail("BASE table must have a horizontal axis"));
        }
        let horiz_off = usize::from(u16_at(data, 4).unwrap_or(0));
        if horiz_off == 0 {
            return Err(fail("BASE table must have a horizontal axis"));
        }
        let Some(horiz) = data.get(horiz_off..) else {
            return Err(fail("BASE table must have a horizontal axis"));
        };
        let read_axis = |axis: &[u8], missing_tags: &str, missing_axis: &str| {
            let tag_list_off = usize::from(u16_at(axis, 0).unwrap_or(0));
            if tag_list_off == 0 {
                return Err(fail(missing_tags));
            }
            let Some(tag_list) = axis.get(tag_list_off..) else {
                return Err(fail(missing_tags));
            };
            let tag_count = usize::from(u16_at(tag_list, 0).unwrap_or(0));
            let mut tags: Vec<[u8; 4]> = Vec::with_capacity(tag_count);
            for i in 0..tag_count {
                let Some(raw) = tag_list.get(2 + i * 4..2 + i * 4 + 4) else {
                    break;
                };
                tags.push([raw[0], raw[1], raw[2], raw[3]]);
            }
            let script_list_off = usize::from(u16_at(axis, 2).unwrap_or(0));
            if script_list_off == 0 {
                return Err(fail(missing_axis));
            }
            let Some(script_list) = axis.get(script_list_off..) else {
                return Err(fail(missing_axis));
            };
            let record_count = usize::from(u16_at(script_list, 0).unwrap_or(0));
            let mut records: Vec<([u8; 4], u16)> = Vec::with_capacity(record_count);
            for i in 0..record_count {
                let Some(raw) = script_list.get(2 + i * 6..2 + i * 6 + 6) else {
                    break;
                };
                records.push((
                    [raw[0], raw[1], raw[2], raw[3]],
                    u16::from_be_bytes([raw[4], raw[5]]),
                ));
            }
            let mut out: BTreeMap<[u8; 4], BaseScript> = BTreeMap::new();
            for (script_tag, offset) in records {
                out.insert(script_tag, parse_base_script(script_list, offset, &tags)?);
            }
            Ok(out)
        };

        let horizontal = read_axis(
            horiz,
            "BASE table must have a horizontal tag list",
            "BASE table must have a horizontal script list",
        )?;

        let vert_off = usize::from(u16_at(data, 6).unwrap_or(0));
        if vert_off == 0 {
            return Err(fail("BASE table must have a vertical axis"));
        }
        let Some(vert) = data.get(vert_off..) else {
            return Err(fail("BASE table must have a vertical axis"));
        };
        let vertical = read_axis(
            vert,
            "BASE table must have a vertical tag list",
            "BASE table must have a vertical script list",
        )?;

        let tag = |s: &[u8; 4]| *s;
        let mut table = BTreeMap::new();
        for (script_tag, (default_baseline, collection)) in horizontal {
            let v = vertical.get(&script_tag).map(|(_, c)| c);
            let get = |c: &BTreeMap<[u8; 4], i16>, t: &[u8; 4]| c.get(t).map(|v| f32::from(*v));
            let metrics = CjkMetrics {
                h_icfb: get(&collection, &tag(b"icfb")),
                h_icft: get(&collection, &tag(b"icft")),
                h_ideo: get(&collection, &tag(b"ideo")),
                h_idtp: get(&collection, &tag(b"idtp")),
                h_romn: get(&collection, &tag(b"romn")),
                v_icfb: v.and_then(|c| get(c, &tag(b"icfb"))),
                v_icft: v.and_then(|c| get(c, &tag(b"icft"))),
                v_ideo: v.and_then(|c| get(c, &tag(b"ideo"))),
                v_idtp: v.and_then(|c| get(c, &tag(b"idtp"))),
                v_romn: v.and_then(|c| get(c, &tag(b"romn"))),
            };
            table.insert(script_tag, (default_baseline, metrics));
        }
        Ok(SimpleCjkBaseTable(table))
    }

    fn get_any_metrics(&self) -> Option<CjkMetrics> {
        // Fontspector returns the first script's metrics (they should be the
        // same for all scripts); sorted first tag is the deterministic pick.
        self.0.values().next().map(|(_, m)| *m)
    }
}

fn cjk_script(script_tag: &[u8; 4]) -> bool {
    script_tag == b"hani"
        || script_tag == b"jpan"
        || script_tag == b"kore"
        || script_tag == b"bopo"
        || script_tag == b"hira"
        || script_tag == b"hang"
        || script_tag == b"jamo"
        || script_tag == b"hant"
        || script_tag == b"kana"
        || script_tag == b"DFLT"
}

fn tag_string(tag: &[u8; 4]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

#[allow(clippy::too_many_arguments)]
fn validate_metric(
    problems: &mut Vec<Issue>,
    script_tag: &[u8; 4],
    expected_value: f32,
    actual_value: Option<f32>,
    upem: f32,
    tag_name: &str,
) {
    let label = tag_name.replace('-', " ");
    let script = tag_string(script_tag);
    if let Some(value) = actual_value {
        if !close_enough(value, 0.05 * upem, expected_value) {
            problems.push(err(
                CJK_VERTICAL_METRICS,
                format!(
                    "{label} for script {script} is {:.0}; it should be {:.0} within 5% of upem",
                    value, expected_value
                ),
                "BASE",
            ));
        }
    } else {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!("{label} for script {script} should be present"),
            "BASE",
        ));
    }
}

impl SimpleCjkBaseTable {
    #[allow(clippy::unwrap_used)]
    fn validate(
        &self,
        problems: &mut Vec<Issue>,
        computed_bounds: &CjkMetrics,
        average_width: f32,
        upem: f32,
    ) {
        let font_is_square = (average_width - upem).abs() / upem < 0.01;
        for (script_tag, (default_baseline, metrics)) in &self.0 {
            let expected_default: &[u8; 4] = if cjk_script(script_tag) {
                b"ideo"
            } else {
                b"romn"
            };
            if default_baseline != expected_default {
                problems.push(err(
                    CJK_VERTICAL_METRICS,
                    format!(
                        "Default baseline for script {} should be {}, but is {}",
                        tag_string(script_tag),
                        tag_string(expected_default),
                        tag_string(default_baseline)
                    ),
                    "BASE",
                ));
            }
            validate_metric(
                problems,
                script_tag,
                computed_bounds.h_icfb.unwrap(),
                metrics.h_icfb,
                upem,
                "horizontal-icfb",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.h_icft.unwrap(),
                metrics.h_icft,
                upem,
                "horizontal-icft",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.h_ideo.unwrap(),
                metrics.h_ideo,
                upem,
                "horizontal-ideo",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.h_romn.unwrap(),
                metrics.h_romn,
                upem,
                "horizontal-romn",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.v_icfb.unwrap(),
                metrics.v_icfb,
                upem,
                "vertical-icfb",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.v_icft.unwrap(),
                metrics.v_icft,
                upem,
                "vertical-icft",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.v_ideo.unwrap(),
                metrics.v_ideo,
                upem,
                "vertical-ideo",
            );
            validate_metric(
                problems,
                script_tag,
                computed_bounds.v_romn.unwrap(),
                metrics.v_romn,
                upem,
                "vertical-romn",
            );
            if !font_is_square {
                validate_metric(
                    problems,
                    script_tag,
                    computed_bounds.h_idtp.unwrap(),
                    metrics.h_idtp,
                    upem,
                    "horizontal-idtp",
                );
                validate_metric(
                    problems,
                    script_tag,
                    computed_bounds.v_idtp.unwrap(),
                    metrics.v_idtp,
                    upem,
                    "vertical-idtp",
                );
            }
        }
    }
}

/// Rust `f32 as i32` (saturating, NaN to 0) as the table column prints it.
fn f32_as_i32(v: f32) -> i32 {
    v as i32
}

fn display_opt(v: Option<f32>) -> String {
    match v {
        Some(x) => x.to_string(),
        None => "N/A".to_string(),
    }
}

fn computed_col(v: Option<f32>) -> String {
    match v {
        Some(x) => f32_as_i32(x).to_string(),
        None => "N/A".to_string(),
    }
}

/// The `tabled` `Style::markdown` rendering of the comparison columns.
fn render_markdown_table(columns: &[Vec<String>]) -> String {
    let ncols = columns.len();
    let nrows = columns.first().map_or(0, Vec::len);
    let widths: Vec<usize> = columns
        .iter()
        .map(|c| c.iter().map(|s| s.chars().count()).max().unwrap_or(0))
        .collect();
    let mut lines: Vec<String> = Vec::new();
    for row in 0..nrows {
        let cells: Vec<String> = (0..ncols)
            .map(|c| {
                let cell = columns[c].get(row).cloned().unwrap_or_default();
                let pad = widths[c].saturating_sub(cell.chars().count());
                format!("{cell}{}", " ".repeat(pad))
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
        if row == 0 {
            let sep: Vec<String> = widths.iter().map(|w| "-".repeat(w + 2)).collect();
            lines.push(format!("|{}|", sep.join("|")));
        }
    }
    lines.join("\n")
}

fn comparison_base_table(computed: &CjkMetrics, actual: Option<&CjkMetrics>) -> String {
    let labels = [
        "Baseline",
        "Horizontal icfb",
        "Horizontal icft",
        "Horizontal ideo",
        "Horizontal idtp",
        "Horizontal romn",
        "Vertical icfb",
        "Vertical icft",
        "Vertical ideo",
        "Vertical idtp",
        "Vertical romn",
    ];
    let mut first: Vec<String> = labels.iter().map(|s| (*s).to_string()).collect();
    first.truncate(11);
    let mut columns = vec![first];
    columns.push(vec![
        "Computed".to_string(),
        computed_col(computed.h_icfb),
        computed_col(computed.h_icft),
        computed_col(computed.h_ideo),
        computed_col(computed.h_idtp),
        computed_col(computed.h_romn),
        computed_col(computed.v_icfb),
        computed_col(computed.v_icft),
        computed_col(computed.v_ideo),
        computed_col(computed.v_idtp),
        computed_col(computed.v_romn),
    ]);
    if let Some(b) = actual {
        columns.push(vec![
            "BASE table".to_string(),
            display_opt(b.h_icfb),
            display_opt(b.h_icft),
            display_opt(b.h_ideo),
            display_opt(b.h_idtp),
            display_opt(b.h_romn),
            display_opt(b.v_icfb),
            display_opt(b.v_icft),
            display_opt(b.v_ideo),
            display_opt(b.v_idtp),
            display_opt(b.v_romn),
        ]);
    }
    render_markdown_table(&columns)
}

fn cjk_glyphs(map: &HashMap<u32, u32>) -> Vec<u32> {
    let mut cps: Vec<u32> = map.keys().copied().filter(|cp| is_cjk(*cp)).collect();
    cps.sort_unstable();
    let mut gids: Vec<u32> = cps
        .iter()
        .filter(|cp| {
            // Han/Kanji only: kana, enclosed characters, etc. may be taller
            // than the ideographic bounding box.
            let cp = **cp;
            (0x4E00..0x9FFF).contains(&cp)
                || (0x3400..0x4DBF).contains(&cp)
                || (0x20000..0x2A6DF).contains(&cp)
        })
        .filter_map(|cp| map.get(cp).copied())
        .collect();
    if gids.is_empty() {
        // Maybe just a Korean or Kana font?
        gids = cps
            .iter()
            .filter(|cp| {
                let cp = **cp;
                (0xAC00..=0xD7AF).contains(&cp)
                    || (0x3040..=0x30FF).contains(&cp)
                    || (0xFF00..=0xFFEF).contains(&cp)
            })
            .filter_map(|cp| map.get(cp).copied())
            .collect();
    }
    gids
}

/// Glyph bounding boxes as `skrifa`'s unscaled `glyph_metrics.bounds`:
/// glyf header bbox for static glyf fonts (empty glyph: all zeros), and the
/// outline control bounds for CFF/CFF2 or variable (`gvar`) fonts.
struct BoundsReader<'a> {
    outline_mode: bool,
    outlines: Option<crate::sfnt::Outlines<'a>>,
}

impl<'a> BoundsReader<'a> {
    fn new(font: &'a Font<'_>) -> Self {
        let outline_mode =
            font.has_table("gvar") || font.has_table("CFF ") || font.has_table("CFF2");
        let outlines = font.outlines().ok().flatten();
        BoundsReader {
            outline_mode,
            outlines,
        }
    }

    fn bounds(&self, gid: u32) -> Option<[f32; 4]> {
        let outlines = self.outlines.as_ref()?;
        if self.outline_mode {
            let outline = outlines.decode_points(gid as usize).ok().flatten()?;
            let mut seen = false;
            let (mut xmin, mut ymin, mut xmax, mut ymax) = (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            );
            for point in outline.contours.iter().flat_map(|c| c.points.iter()) {
                seen = true;
                let (x, y) = (point.x as f32, point.y as f32);
                xmin = xmin.min(x);
                ymin = ymin.min(y);
                xmax = xmax.max(x);
                ymax = ymax.max(y);
            }
            if !seen {
                return None;
            }
            Some([xmin, ymin, xmax, ymax])
        } else {
            match outlines.glyf_header(gid as usize) {
                Ok(Some(h)) => Some([
                    f32::from(h.x_min),
                    f32::from(h.y_min),
                    f32::from(h.x_max),
                    f32::from(h.y_max),
                ]),
                // Empty glyphs have an empty (all-zero) bounding box.
                Ok(None) => Some([0.0, 0.0, 0.0, 0.0]),
                Err(_) => None,
            }
        }
    }
}

/// The right-hand glyph ids of the GSUB subtables of the `vert` and `vrt2`
/// features (`GetSubstitutionMap` in Fontspector).
fn vertical_glyphs(font: &Font<'_>) -> BTreeSet<u32> {
    let mut verts = BTreeSet::new();
    let Some(data) = font.table_data("GSUB").filter(|d| !d.is_empty()) else {
        return verts;
    };
    if data.len() < 10 || u16_at(data, 0) != Some(1) {
        return verts;
    }
    let feature_list_off = usize::from(u16_at(data, 6).unwrap_or(0));
    let lookup_list_off = usize::from(u16_at(data, 8).unwrap_or(0));
    if feature_list_off == 0 || lookup_list_off == 0 {
        return verts;
    }
    let Some(feature_list) = data.get(feature_list_off..) else {
        return verts;
    };
    let feature_count = usize::from(u16_at(feature_list, 0).unwrap_or(0));
    let mut lookup_indices: BTreeSet<u16> = BTreeSet::new();
    for i in 0..feature_count {
        let Some(rec) = feature_list.get(2 + i * 6..2 + i * 6 + 6) else {
            break;
        };
        let tag = &rec[0..4];
        if tag != b"vert" && tag != b"vrt2" {
            continue;
        }
        let off = usize::from(u16::from_be_bytes([rec[4], rec[5]]));
        let Some(feature) = feature_list.get(off..) else {
            continue;
        };
        let n = usize::from(u16_at(feature, 2).unwrap_or(0));
        for j in 0..n {
            if let Some(idx) = u16_at(feature, 4 + j * 2) {
                lookup_indices.insert(idx);
            }
        }
    }
    let Some(lookup_list) = data.get(lookup_list_off..) else {
        return verts;
    };
    let lookup_count = usize::from(u16_at(lookup_list, 0).unwrap_or(0));
    for index in lookup_indices {
        let idx = usize::from(index);
        if idx >= lookup_count {
            continue;
        }
        let Some(rec_off) = u16_at(lookup_list, 2 + idx * 2) else {
            continue;
        };
        let Some(lookup) = lookup_list.get(usize::from(rec_off)..) else {
            continue;
        };
        let lookup_type = u16_at(lookup, 0).unwrap_or(0);
        let sub_count = usize::from(u16_at(lookup, 4).unwrap_or(0));
        for s in 0..sub_count {
            let Some(off) = u16_at(lookup, 6 + s * 2) else {
                break;
            };
            let Some(raw) = lookup.get(usize::from(off)..) else {
                continue;
            };
            let (sub_type, sub) = if lookup_type == 7 {
                if u16_at(raw, 0) != Some(1) {
                    continue;
                }
                let Some(ext_type) = u16_at(raw, 2) else {
                    continue;
                };
                let Some(ext_off) = u32_at(raw, 4).map(|v| v as usize) else {
                    continue;
                };
                let Some(actual) = raw.get(ext_off..) else {
                    continue;
                };
                (ext_type, actual)
            } else {
                (lookup_type, raw)
            };
            collect_substitutions(sub_type, sub, &mut verts);
        }
    }
    verts
}

fn collect_substitutions(sub_type: u16, sub: &[u8], out: &mut BTreeSet<u32>) {
    if sub.len() < 6 {
        return;
    }
    let cov_off = usize::from(u16_at(sub, 2).unwrap_or(0));
    let Some(cov) = sub.get(cov_off..) else {
        return;
    };
    let covered = coverage_glyphs(cov);
    match sub_type {
        1 => {
            let format = u16_at(sub, 0).unwrap_or(0);
            match format {
                1 => {
                    let delta = i16_at(sub, 4).unwrap_or(0) as i32;
                    for g in covered {
                        out.insert(((i32::from(g) + delta) & 0xFFFF) as u32);
                    }
                }
                2 => {
                    let count = usize::from(u16_at(sub, 4).unwrap_or(0));
                    for (i, g) in covered.into_iter().enumerate() {
                        if i >= count {
                            break;
                        }
                        if let Some(v) = u16_at(sub, 6 + i * 2) {
                            let _ = g;
                            out.insert(u32::from(v));
                        }
                    }
                }
                _ => {}
            }
        }
        2 => {
            if u16_at(sub, 0) != Some(1) {
                return;
            }
            let seq_count = usize::from(u16_at(sub, 4).unwrap_or(0));
            for i in 0..seq_count.min(covered.len()) {
                let Some(seq_off) = u16_at(sub, 6 + i * 2).map(usize::from) else {
                    continue;
                };
                if seq_off == 0 {
                    continue;
                }
                let Some(seq) = sub.get(seq_off..) else {
                    continue;
                };
                let n = usize::from(u16_at(seq, 0).unwrap_or(0));
                for j in 0..n {
                    if let Some(v) = u16_at(seq, 2 + j * 2) {
                        out.insert(u32::from(v));
                    }
                }
            }
        }
        3 => {
            if u16_at(sub, 0) != Some(1) {
                return;
            }
            let set_count = usize::from(u16_at(sub, 4).unwrap_or(0));
            for i in 0..set_count.min(covered.len()) {
                let Some(set_off) = u16_at(sub, 6 + i * 2).map(usize::from) else {
                    continue;
                };
                let Some(set) = sub.get(set_off..) else {
                    continue;
                };
                let n = usize::from(u16_at(set, 0).unwrap_or(0));
                for j in 0..n {
                    if let Some(v) = u16_at(set, 2 + j * 2) {
                        out.insert(u32::from(v));
                    }
                }
            }
        }
        4 => {
            if u16_at(sub, 0) != Some(1) {
                return;
            }
            let set_count = usize::from(u16_at(sub, 4).unwrap_or(0));
            for i in 0..set_count.min(covered.len()) {
                let Some(set_off) = u16_at(sub, 6 + i * 2).map(usize::from) else {
                    continue;
                };
                let Some(set) = sub.get(set_off..) else {
                    continue;
                };
                let lig_count = usize::from(u16_at(set, 0).unwrap_or(0));
                for j in 0..lig_count {
                    let Some(lig_off) = u16_at(set, 2 + j * 2).map(usize::from) else {
                        continue;
                    };
                    if let Some(lig_glyph) = set.get(lig_off..).and_then(|l| u16_at(l, 0)) {
                        out.insert(u32::from(lig_glyph));
                    }
                }
            }
        }
        8 => {
            if u16_at(sub, 0) != Some(1) {
                return;
            }
            let mut p = 4usize;
            let Some(bt_count) = u16_at(sub, p).map(usize::from) else {
                return;
            };
            p += 2 + bt_count * 2;
            let Some(la_count) = u16_at(sub, p).map(usize::from) else {
                return;
            };
            p += 2 + la_count * 2;
            let sub_count = usize::from(u16_at(sub, p).unwrap_or(0));
            for i in 0..sub_count.min(covered.len()) {
                if let Some(v) = u16_at(sub, p + 2 + i * 2) {
                    out.insert(u32::from(v));
                }
            }
        }
        _ => {}
    }
}

/// Every glyph id in a Coverage table (format 1 or 2, sorted).
fn coverage_glyphs(cov: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    match u16_at(cov, 0) {
        Some(1) => {
            let count = usize::from(u16_at(cov, 2).unwrap_or(0));
            for i in 0..count {
                if let Some(g) = u16_at(cov, 4 + i * 2) {
                    out.push(g);
                }
            }
        }
        Some(2) => {
            let count = usize::from(u16_at(cov, 2).unwrap_or(0));
            for i in 0..count {
                let at = 4 + i * 6;
                let (Some(start), Some(end)) = (u16_at(cov, at), u16_at(cov, at + 2)) else {
                    break;
                };
                if end < start {
                    continue;
                }
                for g in start..=end {
                    out.push(g);
                }
            }
        }
        _ => {}
    }
    out
}

pub fn googlefonts_cjk_vertical_metrics(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let family_name = best_familyname(font)?
        .ok_or_else(|| CheckError::new("RuntimeError", "Font lacks a family name"))?;
    let _ = family_name;
    // Offline audit: Fontspector's `already-onboarded` skip runs only when
    // network lookups are enabled.
    if !cjk_font(font) {
        return Ok(vec![]);
    }
    let head = need(font.head(), "units_per_em")?;
    let os2 = need(font.os2(), "s_typo_ascender")?;
    let hhea = need(font.hhea(), "ascent")?;
    let map = cmap_map(font)?;

    let glyphs = cjk_glyphs(&map);
    if glyphs.is_empty() {
        return Ok(vec![]);
    }

    let actual_base = if font.has_table("BASE") {
        let data = font
            .table_data("BASE")
            .ok_or_else(|| CheckError::new("RuntimeError", "BASE table must be readable"))?;
        Some(SimpleCjkBaseTable::from_base(data)?)
    } else {
        None
    };
    let actual_bounds = actual_base.as_ref().and_then(|b| b.get_any_metrics());

    // compute_bounds
    let upem = f32::from(head.units_per_em);
    let maxp = need(font.maxp(), "num_glyphs")?;
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let average_width = {
        let sum = glyphs
            .iter()
            .map(|&gid| hmtx.advance_width(gid).map(f32::from).unwrap_or(upem))
            .sum::<f32>();
        sum / glyphs.len() as f32
    };
    let reader = BoundsReader::new(font);
    let bounds: Vec<[f32; 4]> = glyphs
        .iter()
        .filter_map(|&gid| reader.bounds(gid))
        .collect();
    let computed_bounds = CjkMetrics::from_bounds(&bounds, upem, average_width);

    let mut problems: Vec<Issue> = Vec::new();
    problems.push(info(
        CJK_VERTICAL_METRICS,
        format!(
            "Computed BASE table entries: \n\n{}",
            comparison_base_table(&computed_bounds, actual_bounds.as_ref())
        ),
        "BASE",
    ));

    // OS/2.fsSelection bit 7 (Use_Typo_Metrics) should be set.
    if os2.fs_selection & 0x0080 == 0 {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            "OS/2 fsSelection bit 7 must be enabled",
            "OS/2.fsSelection",
        ));
    }

    let os2_typo_ascender = i32::from(os2.s_typo_ascender);
    let os2_typo_descender = i32::from(os2.s_typo_descender);
    let os2_typo_linegap = i32::from(os2.s_typo_line_gap);
    let hhea_ascent = i32::from(hhea.ascent);
    let hhea_descent = i32::from(hhea.descent);
    let hhea_linegap = i32::from(hhea.line_gap);
    let os2_win_ascent = i32::from(os2.us_win_ascent);
    let os2_win_descent = i32::from(os2.us_win_descent);

    let expected_os2_ascender = actual_bounds
        .as_ref()
        .and_then(|b| b.h_idtp)
        .unwrap_or_else(|| computed_bounds.h_idtp.unwrap_or(0.0))
        + 0.075 * upem;
    if !close_enough(
        os2_typo_ascender as f32,
        0.025 * upem,
        expected_os2_ascender,
    ) {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!(
                "OS/2.sTypoAscender is {}; it should be between {:.0} and {:.0}",
                os2.s_typo_ascender,
                expected_os2_ascender - 0.025 * upem,
                expected_os2_ascender + 0.025 * upem
            ),
            "OS/2.sTypoAscender",
        ));
    }

    let expected_os2_descender = actual_bounds
        .as_ref()
        .and_then(|b| b.h_ideo)
        .unwrap_or_else(|| computed_bounds.h_ideo.unwrap_or(0.0))
        - 0.075 * upem;
    if !close_enough(
        os2_typo_descender as f32,
        0.025 * upem,
        expected_os2_descender,
    ) {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!(
                "OS/2.sTypoDescender is {}; it should be between {:.0} and {:.0}",
                os2.s_typo_descender,
                expected_os2_descender - 0.025 * upem,
                expected_os2_descender + 0.025 * upem
            ),
            "OS/2.sTypoDescender",
        ));
    }

    if os2_typo_linegap != 0 {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!("OS/2.sTypoLineGap is {os2_typo_linegap}; it should be 0"),
            "OS/2.sTypoLineGap",
        ));
    }

    if hhea_linegap != 0 {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!("hhea.lineGap is {hhea_linegap}; it should be 0"),
            "hhea.lineGap",
        ));
    }

    // usWinAscent / usWinDescent from the glyph bounds, excluding vertical
    // glyphs (GSUB vert/vrt2 outputs).
    let verts = vertical_glyphs(font);
    let num_glyphs = usize::from(maxp.num_glyphs);
    let all_bboxes: Vec<(f32, f32)> = (0..num_glyphs as u32)
        .filter(|gid| !verts.contains(gid))
        .filter_map(|gid| reader.bounds(gid))
        .map(|b| (b[3], b[1]))
        .collect();
    if let Some(bbox_ymax) = all_bboxes.iter().map(|(mx, _)| *mx).max_by(f32::total_cmp) {
        if os2_win_ascent as f32 != bbox_ymax {
            problems.push(err(
                CJK_VERTICAL_METRICS,
                format!(
                    "OS/2.usWinAscent is {}; it should be {}",
                    os2.us_win_ascent, bbox_ymax
                ),
                "OS/2.usWinAscent",
            ));
        }
    }
    if let Some(bbox_ymin) = all_bboxes.iter().map(|(_, mn)| *mn).min_by(f32::total_cmp) {
        if os2_win_descent as f32 != bbox_ymin.abs() {
            problems.push(err(
                CJK_VERTICAL_METRICS,
                format!(
                    "OS/2.usWinDescent is {}; it should be {}",
                    os2.us_win_descent,
                    bbox_ymin.abs()
                ),
                "OS/2.usWinDescent",
            ));
        }
    }

    if hhea_ascent != os2_typo_ascender {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            "hhea.ascent must match OS/2.sTypoAscender",
            "hhea.ascent",
        ));
    }
    if hhea_descent.unsigned_abs() != os2_typo_descender.unsigned_abs() {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            "hhea.descent must match absolute value of OS/2.sTypoDescender",
            "hhea.descent",
        ));
    }

    let font_is_square = (average_width - upem).abs() / upem < 0.01;
    if let Some(base) = actual_base {
        base.validate(&mut problems, &computed_bounds, average_width, upem);
    } else {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            format!(
                "A BASE table with correct icfb/icft/ideo/romn{} baselines should be present",
                if font_is_square { "" } else { " and idtp" }
            ),
            "BASE",
        ));
    }

    if !font.has_table("vmtx") {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            "A vmtx table should be present",
            "vmtx",
        ));
    }
    if !font.has_table("vhea") {
        problems.push(err(
            CJK_VERTICAL_METRICS,
            "A vhea table should be present",
            "vhea",
        ));
    }

    Ok(problems)
}

// ── network-context regression checks ─────────────────────────────────────

/// Fontspector skips `googlefonts/cjk_vertical_metrics_regressions` when
/// network access is disabled (`skip_network`) and otherwise compares the
/// font's vertical metrics against the family's Regular style fetched from
/// the Google Fonts API. The fontisan audit is offline and per-font, with no
/// remote history context, so the check skips without issues.
pub fn googlefonts_cjk_vertical_metrics_regressions(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

/// Fontspector skips `googlefonts/vertical_metrics_regressions` when network
/// access is disabled (`skip_network`) and otherwise compares the font's
/// vertical metrics against the family's Regular style fetched from the
/// Google Fonts API. The fontisan audit is offline and per-font, with no
/// remote history context, so the check skips without issues.
pub fn googlefonts_vertical_metrics_regressions(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// ── soft_dotted ───────────────────────────────────────────────────────────

const SOFT_DOTTED_CHARS: [char; 47] = [
    '\u{0069}',
    '\u{2148}',
    '\u{1D422}',
    '\u{1D456}',
    '\u{1D48A}',
    '\u{1D4BE}',
    '\u{1D4F2}',
    '\u{1D526}',
    '\u{1D55A}',
    '\u{1D58E}',
    '\u{1D5C2}',
    '\u{1D5F6}',
    '\u{1D62A}',
    '\u{1D65E}',
    '\u{1D692}',
    '\u{2071}',
    '\u{1D62}',
    '\u{012F}',
    '\u{1ECB}',
    '\u{1E2D}',
    '\u{0268}',
    '\u{1DA4}',
    '\u{1DF1A}',
    '\u{1D96}',
    '\u{006A}',
    '\u{2149}',
    '\u{1D423}',
    '\u{1D457}',
    '\u{1D48B}',
    '\u{1D4BF}',
    '\u{1D4F3}',
    '\u{1D527}',
    '\u{1D55B}',
    '\u{1D58F}',
    '\u{1D5C3}',
    '\u{1D5F7}',
    '\u{1D62B}',
    '\u{1D65F}',
    '\u{1D693}',
    '\u{02B2}',
    '\u{2C7C}',
    '\u{0249}',
    '\u{029D}',
    '\u{1DA8}',
    '\u{03F3}',
    '\u{0456}',
    '\u{0458}',
];

const ORTHO_SOFT_DOTTED_STRINGS: [&str; 48] = [
    "i\u{030B}",
    "i\u{030D}",
    "i\u{1DC6}",
    "i\u{1DC7}",
    "i\u{0313}",
    "i\u{030A}",
    "i\u{0310}",
    "\u{0268}\u{0301}",
    "\u{0268}\u{0300}",
    "\u{0268}\u{0302}",
    "\u{0268}\u{030B}",
    "\u{0268}\u{030F}",
    "\u{0268}\u{030C}",
    "\u{0268}\u{0304}",
    "\u{0268}\u{0303}",
    "\u{0268}\u{0308}",
    "\u{0268}\u{0327}\u{0301}",
    "\u{0268}\u{0327}\u{0300}",
    "\u{0268}\u{0327}\u{0302}",
    "\u{0268}\u{0327}\u{030C}",
    "\u{0268}\u{0331}\u{0301}",
    "\u{0268}\u{0331}\u{0300}",
    "\u{0268}\u{0331}\u{0308}",
    "\u{012F}\u{0301}",
    "\u{012F}\u{0300}",
    "\u{012F}\u{0302}",
    "\u{012F}\u{0304}",
    "\u{012F}\u{0304}\u{0301}",
    "\u{012F}\u{0304}\u{0300}",
    "\u{012F}\u{0304}\u{0302}",
    "\u{012F}\u{0304}\u{030C}",
    "\u{012F}\u{0303}",
    "\u{012F}\u{030C}",
    "\u{1ECB}\u{0301}",
    "\u{1ECB}\u{0300}",
    "\u{1ECB}\u{0302}",
    "\u{1ECB}\u{0304}",
    "\u{1ECB}\u{0303}",
    "\u{1E2D}\u{0301}",
    "\u{1E2D}\u{0300}",
    "\u{1E2D}\u{0304}",
    "j\u{0301}",
    "j\u{0300}",
    "j\u{0304}",
    "j\u{0311}",
    "j\u{0303}",
    "j\u{0308}",
    "\u{0456}\u{0301}",
];

/// Codepoints in the combining-diacritical-mark / Cyrillic blocks with
/// canonical combining class Above (230): `MARK_ABOVE`.
const MARK_ABOVE: &[u32] = &[
    0x0300, 0x0301, 0x0302, 0x0303, 0x0304, 0x0305, 0x0306, 0x0307, 0x0308, 0x0309, 0x030A, 0x030B,
    0x030C, 0x030D, 0x030E, 0x030F, 0x0310, 0x0311, 0x0312, 0x0313, 0x0314, 0x033D, 0x033E, 0x033F,
    0x0340, 0x0341, 0x0342, 0x0343, 0x0344, 0x0346, 0x034A, 0x034B, 0x034C, 0x0350, 0x0351, 0x0352,
    0x0357, 0x035B, 0x0363, 0x0364, 0x0365, 0x0366, 0x0367, 0x0368, 0x0369, 0x036A, 0x036B, 0x036C,
    0x036D, 0x036E, 0x036F, 0x0483, 0x0484, 0x0485, 0x0486, 0x0487, 0x1AB0, 0x1AB1, 0x1AB2, 0x1AB3,
    0x1AB4, 0x1ABB, 0x1ABC, 0x1AC1, 0x1AC2, 0x1AC5, 0x1AC6, 0x1AC7, 0x1AC8, 0x1AC9, 0x1ACB, 0x1ACC,
    0x1ACD, 0x1ACE, 0x1DC0, 0x1DC1, 0x1DC3, 0x1DC4, 0x1DC5, 0x1DC6, 0x1DC7, 0x1DC8, 0x1DC9, 0x1DCB,
    0x1DCC, 0x1DD1, 0x1DD2, 0x1DD3, 0x1DD4, 0x1DD5, 0x1DD6, 0x1DD7, 0x1DD8, 0x1DD9, 0x1DDA, 0x1DDB,
    0x1DDC, 0x1DDD, 0x1DDE, 0x1DDF, 0x1DE0, 0x1DE1, 0x1DE2, 0x1DE3, 0x1DE4, 0x1DE5, 0x1DE6, 0x1DE7,
    0x1DE8, 0x1DE9, 0x1DEA, 0x1DEB, 0x1DEC, 0x1DED, 0x1DEE, 0x1DEF, 0x1DF0, 0x1DF1, 0x1DF2, 0x1DF3,
    0x1DF4, 0x1DF5, 0x1DFB, 0x1DFE, 0x20D0, 0x20D1, 0x20D4, 0x20D5, 0x20D6, 0x20D7, 0x20DB, 0x20DC,
    0x20E1, 0x20E7, 0x20E9, 0x20F0, 0x2DE0, 0x2DE1, 0x2DE2, 0x2DE3, 0x2DE4, 0x2DE5, 0x2DE6, 0x2DE7,
    0x2DE8, 0x2DE9, 0x2DEA, 0x2DEB, 0x2DEC, 0x2DED, 0x2DEE, 0x2DEF, 0x2DF0, 0x2DF1, 0x2DF2, 0x2DF3,
    0x2DF4, 0x2DF5, 0x2DF6, 0x2DF7, 0x2DF8, 0x2DF9, 0x2DFA, 0x2DFB, 0x2DFC, 0x2DFD, 0x2DFE, 0x2DFF,
    0xA66F, 0xA674, 0xA675, 0xA676, 0xA677, 0xA678, 0xA679, 0xA67A, 0xA67B, 0xA67C, 0xA67D, 0xA69E,
    0xA69F, 0x1E08F,
];

/// Codepoints in the four Combining Diacritical Marks blocks with canonical
/// combining class < Above (230): `MARK_NON_ABOVE`.
const MARK_NON_ABOVE: &[u32] = &[
    0x0316, 0x0317, 0x0318, 0x0319, 0x031B, 0x031C, 0x031D, 0x031E, 0x031F, 0x0320, 0x0321, 0x0322,
    0x0323, 0x0324, 0x0325, 0x0326, 0x0327, 0x0328, 0x0329, 0x032A, 0x032B, 0x032C, 0x032D, 0x032E,
    0x032F, 0x0330, 0x0331, 0x0332, 0x0333, 0x0334, 0x0335, 0x0336, 0x0337, 0x0338, 0x0339, 0x033A,
    0x033B, 0x033C, 0x0347, 0x0348, 0x0349, 0x034D, 0x034E, 0x034F, 0x0353, 0x0354, 0x0355, 0x0356,
    0x0359, 0x035A, 0x1AB5, 0x1AB6, 0x1AB7, 0x1AB8, 0x1AB9, 0x1ABA, 0x1ABD, 0x1ABE, 0x1ABF, 0x1AC0,
    0x1AC3, 0x1AC4, 0x1ACA, 0x1ACF, 0x1AD0, 0x1AD1, 0x1AD2, 0x1AD3, 0x1AD4, 0x1AD5, 0x1AD6, 0x1AD7,
    0x1AD8, 0x1AD9, 0x1ADA, 0x1ADB, 0x1ADC, 0x1ADD, 0x1ADE, 0x1ADF, 0x1AE0, 0x1AE1, 0x1AE2, 0x1AE3,
    0x1AE4, 0x1AE5, 0x1AE6, 0x1AE7, 0x1AE8, 0x1AE9, 0x1AEA, 0x1AEB, 0x1AEC, 0x1AED, 0x1AEE, 0x1AEF,
    0x1AF0, 0x1AF1, 0x1AF2, 0x1AF3, 0x1AF4, 0x1AF5, 0x1AF6, 0x1AF7, 0x1AF8, 0x1AF9, 0x1AFA, 0x1AFB,
    0x1AFC, 0x1AFD, 0x1AFE, 0x1AFF, 0x1DC2, 0x1DCA, 0x1DCE, 0x1DCF, 0x1DD0, 0x1DF7, 0x1DF8, 0x1DF9,
    0x1DFA, 0x1DFD, 0x1DFF, 0x20D2, 0x20D3, 0x20D8, 0x20D9, 0x20DA, 0x20DD, 0x20DE, 0x20DF, 0x20E0,
    0x20E2, 0x20E3, 0x20E4, 0x20E5, 0x20E6, 0x20E8, 0x20EA, 0x20EB, 0x20EC, 0x20ED, 0x20EE, 0x20EF,
    0x20F1, 0x20F2, 0x20F3, 0x20F4, 0x20F5, 0x20F6, 0x20F7, 0x20F8, 0x20F9, 0x20FA, 0x20FB, 0x20FC,
    0x20FD, 0x20FE, 0x20FF,
];

/// Canonical combining class for every block codepoint with ccc != 0.
const CCC_NONZERO: &[(u32, u8)] = &[
    (0x0300, 230),
    (0x0301, 230),
    (0x0302, 230),
    (0x0303, 230),
    (0x0304, 230),
    (0x0305, 230),
    (0x0306, 230),
    (0x0307, 230),
    (0x0308, 230),
    (0x0309, 230),
    (0x030A, 230),
    (0x030B, 230),
    (0x030C, 230),
    (0x030D, 230),
    (0x030E, 230),
    (0x030F, 230),
    (0x0310, 230),
    (0x0311, 230),
    (0x0312, 230),
    (0x0313, 230),
    (0x0314, 230),
    (0x0315, 232),
    (0x0316, 220),
    (0x0317, 220),
    (0x0318, 220),
    (0x0319, 220),
    (0x031A, 232),
    (0x031B, 216),
    (0x031C, 220),
    (0x031D, 220),
    (0x031E, 220),
    (0x031F, 220),
    (0x0320, 220),
    (0x0321, 202),
    (0x0322, 202),
    (0x0323, 220),
    (0x0324, 220),
    (0x0325, 220),
    (0x0326, 220),
    (0x0327, 202),
    (0x0328, 202),
    (0x0329, 220),
    (0x032A, 220),
    (0x032B, 220),
    (0x032C, 220),
    (0x032D, 220),
    (0x032E, 220),
    (0x032F, 220),
    (0x0330, 220),
    (0x0331, 220),
    (0x0332, 220),
    (0x0333, 220),
    (0x0334, 1),
    (0x0335, 1),
    (0x0336, 1),
    (0x0337, 1),
    (0x0338, 1),
    (0x0339, 220),
    (0x033A, 220),
    (0x033B, 220),
    (0x033C, 220),
    (0x033D, 230),
    (0x033E, 230),
    (0x033F, 230),
    (0x0340, 230),
    (0x0341, 230),
    (0x0342, 230),
    (0x0343, 230),
    (0x0344, 230),
    (0x0345, 240),
    (0x0346, 230),
    (0x0347, 220),
    (0x0348, 220),
    (0x0349, 220),
    (0x034A, 230),
    (0x034B, 230),
    (0x034C, 230),
    (0x034D, 220),
    (0x034E, 220),
    (0x0350, 230),
    (0x0351, 230),
    (0x0352, 230),
    (0x0353, 220),
    (0x0354, 220),
    (0x0355, 220),
    (0x0356, 220),
    (0x0357, 230),
    (0x0358, 232),
    (0x0359, 220),
    (0x035A, 220),
    (0x035B, 230),
    (0x035C, 233),
    (0x035D, 234),
    (0x035E, 234),
    (0x035F, 233),
    (0x0360, 234),
    (0x0361, 234),
    (0x0362, 233),
    (0x0363, 230),
    (0x0364, 230),
    (0x0365, 230),
    (0x0366, 230),
    (0x0367, 230),
    (0x0368, 230),
    (0x0369, 230),
    (0x036A, 230),
    (0x036B, 230),
    (0x036C, 230),
    (0x036D, 230),
    (0x036E, 230),
    (0x036F, 230),
    (0x0483, 230),
    (0x0484, 230),
    (0x0485, 230),
    (0x0486, 230),
    (0x0487, 230),
    (0x1AB0, 230),
    (0x1AB1, 230),
    (0x1AB2, 230),
    (0x1AB3, 230),
    (0x1AB4, 230),
    (0x1AB5, 220),
    (0x1AB6, 220),
    (0x1AB7, 220),
    (0x1AB8, 220),
    (0x1AB9, 220),
    (0x1ABA, 220),
    (0x1ABB, 230),
    (0x1ABC, 230),
    (0x1ABD, 220),
    (0x1ABF, 220),
    (0x1AC0, 220),
    (0x1AC1, 230),
    (0x1AC2, 230),
    (0x1AC3, 220),
    (0x1AC4, 220),
    (0x1AC5, 230),
    (0x1AC6, 230),
    (0x1AC7, 230),
    (0x1AC8, 230),
    (0x1AC9, 230),
    (0x1ACA, 220),
    (0x1ACB, 230),
    (0x1ACC, 230),
    (0x1ACD, 230),
    (0x1ACE, 230),
    (0x1DC0, 230),
    (0x1DC1, 230),
    (0x1DC2, 220),
    (0x1DC3, 230),
    (0x1DC4, 230),
    (0x1DC5, 230),
    (0x1DC6, 230),
    (0x1DC7, 230),
    (0x1DC8, 230),
    (0x1DC9, 230),
    (0x1DCA, 220),
    (0x1DCB, 230),
    (0x1DCC, 230),
    (0x1DCD, 234),
    (0x1DCE, 214),
    (0x1DCF, 220),
    (0x1DD0, 202),
    (0x1DD1, 230),
    (0x1DD2, 230),
    (0x1DD3, 230),
    (0x1DD4, 230),
    (0x1DD5, 230),
    (0x1DD6, 230),
    (0x1DD7, 230),
    (0x1DD8, 230),
    (0x1DD9, 230),
    (0x1DDA, 230),
    (0x1DDB, 230),
    (0x1DDC, 230),
    (0x1DDD, 230),
    (0x1DDE, 230),
    (0x1DDF, 230),
    (0x1DE0, 230),
    (0x1DE1, 230),
    (0x1DE2, 230),
    (0x1DE3, 230),
    (0x1DE4, 230),
    (0x1DE5, 230),
    (0x1DE6, 230),
    (0x1DE7, 230),
    (0x1DE8, 230),
    (0x1DE9, 230),
    (0x1DEA, 230),
    (0x1DEB, 230),
    (0x1DEC, 230),
    (0x1DED, 230),
    (0x1DEE, 230),
    (0x1DEF, 230),
    (0x1DF0, 230),
    (0x1DF1, 230),
    (0x1DF2, 230),
    (0x1DF3, 230),
    (0x1DF4, 230),
    (0x1DF5, 230),
    (0x1DF6, 232),
    (0x1DF7, 228),
    (0x1DF8, 228),
    (0x1DF9, 220),
    (0x1DFA, 218),
    (0x1DFB, 230),
    (0x1DFC, 233),
    (0x1DFD, 220),
    (0x1DFE, 230),
    (0x1DFF, 220),
    (0x20D0, 230),
    (0x20D1, 230),
    (0x20D2, 1),
    (0x20D3, 1),
    (0x20D4, 230),
    (0x20D5, 230),
    (0x20D6, 230),
    (0x20D7, 230),
    (0x20D8, 1),
    (0x20D9, 1),
    (0x20DA, 1),
    (0x20DB, 230),
    (0x20DC, 230),
    (0x20E1, 230),
    (0x20E5, 1),
    (0x20E6, 1),
    (0x20E7, 230),
    (0x20E8, 220),
    (0x20E9, 230),
    (0x20EA, 1),
    (0x20EB, 1),
    (0x20EC, 220),
    (0x20ED, 220),
    (0x20EE, 220),
    (0x20EF, 220),
    (0x20F0, 230),
    (0x2DE0, 230),
    (0x2DE1, 230),
    (0x2DE2, 230),
    (0x2DE3, 230),
    (0x2DE4, 230),
    (0x2DE5, 230),
    (0x2DE6, 230),
    (0x2DE7, 230),
    (0x2DE8, 230),
    (0x2DE9, 230),
    (0x2DEA, 230),
    (0x2DEB, 230),
    (0x2DEC, 230),
    (0x2DED, 230),
    (0x2DEE, 230),
    (0x2DEF, 230),
    (0x2DF0, 230),
    (0x2DF1, 230),
    (0x2DF2, 230),
    (0x2DF3, 230),
    (0x2DF4, 230),
    (0x2DF5, 230),
    (0x2DF6, 230),
    (0x2DF7, 230),
    (0x2DF8, 230),
    (0x2DF9, 230),
    (0x2DFA, 230),
    (0x2DFB, 230),
    (0x2DFC, 230),
    (0x2DFD, 230),
    (0x2DFE, 230),
    (0x2DFF, 230),
    (0xA66F, 230),
    (0xA674, 230),
    (0xA675, 230),
    (0xA676, 230),
    (0xA677, 230),
    (0xA678, 230),
    (0xA679, 230),
    (0xA67A, 230),
    (0xA67B, 230),
    (0xA67C, 230),
    (0xA67D, 230),
    (0xA69E, 230),
    (0xA69F, 230),
    (0x1E08F, 230),
];

/// Canonical decomposition (`unicode::decompose` parts) for the marks and
/// soft-dotted bases that have one; every part is the final decomposition.
const DECOMPOSITIONS: &[(u32, &[u32])] = &[
    (0x012F, &[0x0069, 0x0328]),
    (0x0340, &[0x0300]),
    (0x0341, &[0x0301]),
    (0x0343, &[0x0313]),
    (0x0344, &[0x0308, 0x0301]),
    (0x1E2D, &[0x0069, 0x0330]),
    (0x1ECB, &[0x0069, 0x0323]),
];

/// Canonical composition pairs (`unicode::compose(a, b)`), for soft-dotted
/// bases and their composed forms with every mark in MARK_ABOVE/MARK_NON_ABOVE.
const COMPOSITIONS: &[(u32, u32, u32)] = &[
    (0x0069, 0x0300, 0x00EC),
    (0x0069, 0x0301, 0x00ED),
    (0x0069, 0x0302, 0x00EE),
    (0x0069, 0x0303, 0x0129),
    (0x0069, 0x0304, 0x012B),
    (0x0069, 0x0306, 0x012D),
    (0x0069, 0x0308, 0x00EF),
    (0x0069, 0x0309, 0x1EC9),
    (0x0069, 0x030C, 0x01D0),
    (0x0069, 0x030F, 0x0209),
    (0x0069, 0x0311, 0x020B),
    (0x0069, 0x0323, 0x1ECB),
    (0x0069, 0x0328, 0x012F),
    (0x0069, 0x0330, 0x1E2D),
    (0x006A, 0x0302, 0x0135),
    (0x006A, 0x030C, 0x01F0),
    (0x00EF, 0x0301, 0x1E2F),
    (0x0456, 0x0308, 0x0457),
];

fn ccc(cp: u32) -> u8 {
    CCC_NONZERO
        .binary_search_by_key(&cp, |&(c, _)| c)
        .map(|i| CCC_NONZERO[i].1)
        .unwrap_or(0)
}

fn is_mark_cp(cp: u32) -> bool {
    MARK_ABOVE.binary_search(&cp).is_ok() || MARK_NON_ABOVE.binary_search(&cp).is_ok()
}

fn decomposition(cp: u32) -> Option<&'static [u32]> {
    DECOMPOSITIONS
        .binary_search_by_key(&cp, |&(c, _)| c)
        .ok()
        .map(|i| DECOMPOSITIONS[i].1)
}

fn compose_pair(a: u32, b: u32) -> Option<u32> {
    COMPOSITIONS
        .binary_search_by(|&(x, y, _)| (x, y).cmp(&(a, b)))
        .ok()
        .map(|i| COMPOSITIONS[i].2)
}

/// HarfBuzz's `hb_ot_shape_normalize` (COMPOSED_DIACRITICS mode) for the
/// one-base-plus-marks strings this check shapes: canonical decomposition of
/// the base/marks (only when every part has a glyph), mark reordering by
/// canonical combining class and recomposition when the composed character
/// has a glyph. Returns the resulting glyph ids.
fn normalize_text(text: &str, map: &HashMap<u32, u32>) -> Vec<u32> {
    let mut buf: Vec<(u32, u32)> = Vec::new();
    for ch in text.chars() {
        let cp = ch as u32;
        // `decompose_current_character(shortest=false)`: a mapped character is
        // still decomposed when its canonical decomposition is fully mapped.
        if let Some(parts) = decomposition(cp) {
            if parts.iter().all(|p| map.contains_key(p)) {
                for p in parts {
                    buf.push((*p, map[p]));
                }
                continue;
            }
        }
        let gid = map.get(&cp).copied().unwrap_or(0);
        buf.push((cp, gid));
    }
    // Reorder: stable sort of runs of non-zero combining class by class.
    let mut i = 0;
    while i < buf.len() {
        if ccc(buf[i].0) == 0 {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < buf.len() && ccc(buf[end].0) != 0 {
            end += 1;
        }
        buf[i..end].sort_by_key(|&(cp, _)| ccc(cp));
        i = end + 1;
    }
    // Recompose.
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(buf.len());
    let mut starter = 0usize;
    let mut iter = buf.into_iter();
    match iter.next() {
        Some(first) => out.push(first),
        None => return vec![],
    }
    for (cp, gid) in iter {
        let cur_ccc = ccc(cp);
        let prev_ccc = ccc(out.last().map(|&(c, _)| c).unwrap_or(0));
        if is_mark_cp(cp) && (starter == out.len() - 1 || prev_ccc < cur_ccc) {
            let a = out[starter].0;
            if let Some(composed) = compose_pair(a, cp) {
                if let Some(&cgid) = map.get(&composed) {
                    out[starter] = (composed, cgid);
                    continue;
                }
            }
        }
        out.push((cp, gid));
        if cur_ccc == 0 {
            starter = out.len() - 1;
        }
    }
    out.into_iter().map(|(_, gid)| gid).collect()
}

fn contour_count(font: &Font<'_>, map: &HashMap<u32, u32>, cp: u32) -> usize {
    let Some(&gid) = map.get(&cp) else {
        return 0;
    };
    let Ok(Some(outlines)) = font.outlines() else {
        return 0;
    };
    match outlines.decode_points(gid as usize) {
        Ok(Some(o)) => o.contours.len(),
        _ => 0,
    }
}

fn bullet_list(items: &[String]) -> String {
    let mut lines: Vec<String> = items.iter().take(9).map(|i| format!("* {i}")).collect();
    if items.len() > 9 {
        lines.push(format!("... and {} others", items.len() - 9));
    }
    lines.join("\n")
}

pub fn soft_dotted(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let map = cmap_map(font)?;
    let mut cps: Vec<u32> = map.keys().copied().collect();
    cps.sort_unstable();
    let soft_chars: Vec<char> = cps
        .iter()
        .filter_map(|&cp| char::from_u32(cp))
        .filter(|c| SOFT_DOTTED_CHARS.contains(c))
        .collect();
    let mark_above: Vec<char> = cps
        .iter()
        .filter(|&&cp| MARK_ABOVE.binary_search(&cp).is_ok())
        .filter_map(|&cp| char::from_u32(cp))
        .collect();
    let mark_non_above: Vec<char> = cps
        .iter()
        .filter(|&&cp| MARK_NON_ABOVE.binary_search(&cp).is_ok())
        .filter_map(|&cp| char::from_u32(cp))
        .collect();
    if soft_chars.is_empty() || mark_above.is_empty() {
        return Ok(vec![]);
    }
    let i_paths = contour_count(font, &map, 'i' as u32);
    let capi_paths = contour_count(font, &map, 'I' as u32);
    let dotlessi_paths = contour_count(font, &map, '\u{0131}' as u32);
    if i_paths == capi_paths || i_paths == dotlessi_paths {
        return Ok(vec![]);
    }

    // Fontspector also loops over soft + non_above + above strings, but for
    // those it compares the shaped output `"[a|b|c]"` against `"a|b|c"` (no
    // brackets), which can never be equal, so only soft + above strings can
    // ever be reported. The deterministic iteration order is sorted
    // codepoints (Fontspector's HashSet order is random).
    let _ = &mark_non_above;
    let mut fail_strings: Vec<String> = Vec::new();
    let mut warn_strings: Vec<String> = Vec::new();
    for soft in &soft_chars {
        for above in &mark_above {
            let text: String = [*soft, *above].iter().collect();
            let nominal = [
                *map.get(&(*soft as u32)).unwrap_or(&0),
                *map.get(&(*above as u32)).unwrap_or(&0),
            ];
            let normalized = normalize_text(&text, &map);
            let shaped: Vec<u32> = font
                .shape(&normalized, &ShapeOptions::new().with_script(*b"latn"))
                .map(|r| r.glyphs.iter().map(|g| u32::from(g.glyph_id)).collect())
                .map_err(|e| CheckError::new("RuntimeError", format!("shaping failed: {e}")))?;
            if shaped == nominal {
                if ORTHO_SOFT_DOTTED_STRINGS.contains(&text.as_str()) {
                    fail_strings.push(text);
                } else {
                    warn_strings.push(text);
                }
            }
        }
    }
    let mut message = String::new();
    if !fail_strings.is_empty() {
        message.push_str(&format!(
            "The dot of soft dotted characters used in orthographies _must_ disappear in the following strings:\n\n{}",
            bullet_list(&fail_strings)
        ));
    }
    if !warn_strings.is_empty() {
        message.push_str(&format!(
            "The dot of soft dotted characters _should_ disappear in other cases, for example:\n\n{}",
            bullet_list(&warn_strings)
        ));
    }
    if message.is_empty() {
        Ok(vec![])
    } else {
        Ok(vec![Issue::new("soft_dotted", Severity::Warning, message)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_for_binary_search() {
        assert!(MARK_ABOVE.windows(2).all(|w| w[0] < w[1]));
        assert!(MARK_NON_ABOVE.windows(2).all(|w| w[0] < w[1]));
        assert!(CCC_NONZERO.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(
            COMPOSITIONS
                .windows(2)
                .all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1))
        );
        assert!(DECOMPOSITIONS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn normalize_composes_i_acute() {
        let mut map: HashMap<u32, u32> = HashMap::new();
        map.insert(0x69, 10);
        map.insert(0x301, 11);
        map.insert(0xED, 12);
        assert_eq!(normalize_text("i\u{301}", &map), vec![12]);
        map.remove(&0xED);
        assert_eq!(normalize_text("i\u{301}", &map), vec![10, 11]);
    }

    #[test]
    fn normalize_decomposes_and_recomposes_when_parts_mapped() {
        let mut map: HashMap<u32, u32> = HashMap::new();
        map.insert(0x1ECB, 20); // ị
        map.insert(0x69, 10); // i
        map.insert(0x323, 21); // dot below
        map.insert(0x301, 11); // acute
        // ị + acute: ị decomposes to i + dotbelow (both mapped), then
        // recomposes back to ị; i + acute has no precomposed glyph here.
        assert_eq!(normalize_text("\u{1ECB}\u{301}", &map), vec![20, 11]);
    }

    #[test]
    fn normalize_decomposes_marks_when_parts_mapped() {
        let mut map: HashMap<u32, u32> = HashMap::new();
        map.insert(0x69, 10);
        map.insert(0x308, 30);
        map.insert(0x301, 11);
        // U+0344 decomposes into U+0308 U+0301; the composed U+00EF is not
        // mapped, so the two marks stay separate.
        assert_eq!(normalize_text("i\u{344}", &map), vec![10, 30, 11]);
        // With both parts unmapped the original mark glyph is kept.
        let mut only_i = HashMap::new();
        only_i.insert(0x69, 10);
        only_i.insert(0x344, 40);
        assert_eq!(normalize_text("i\u{344}", &only_i), vec![10, 40]);
    }

    #[test]
    fn render_table_matches_tabled_markdown() {
        let computed = CjkMetrics {
            h_icfb: Some(-40.0),
            h_icft: Some(850.0),
            h_ideo: Some(-500.0),
            h_idtp: Some(500.0),
            h_romn: Some(0.0),
            v_icfb: Some(0.0),
            v_icft: Some(1000.0),
            v_ideo: Some(0.0),
            v_idtp: Some(1000.0),
            v_romn: Some(500.0),
        };
        let actual = CjkMetrics {
            h_icfb: Some(-39.5),
            ..computed
        };
        let table = comparison_base_table(&computed, Some(&actual));
        let expected = "| Baseline        | Computed | BASE table |\n\
|-----------------|----------|------------|\n\
| Horizontal icfb | -40      | -39.5      |\n\
| Horizontal icft | 850      | 850        |\n\
| Horizontal ideo | -500     | -500       |\n\
| Horizontal idtp | 500      | 500        |\n\
| Horizontal romn | 0        | 0          |\n\
| Vertical icfb   | 0        | 0          |\n\
| Vertical icft   | 1000     | 1000       |\n\
| Vertical ideo   | 0        | 0          |\n\
| Vertical idtp   | 1000     | 1000       |\n\
| Vertical romn   | 500      | 500        |";
        assert_eq!(table, expected);
    }

    #[test]
    fn bullet_list_truncates_after_nine() {
        let items: Vec<String> = (0..11).map(|i| format!("x{i}")).collect();
        let list = bullet_list(&items);
        assert!(list.starts_with("* x0\n* x1"));
        assert!(list.ends_with("* x8\n... and 2 others"));
        let few: Vec<String> = vec!["a".to_string(), "b".to_string()];
        assert_eq!(bullet_list(&few), "* a\n* b");
    }
}
