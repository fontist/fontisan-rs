//! Fontspector parity wave 23: `googlefonts/font_names`, the Google Fonts
//! Axis Registry fvar checks, and the checks whose context the per-font audit
//! does not carry (shaping test suites, shaperglot language shaping, remote
//! version comparison, and repository filename/directory context).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::audit::ruby::{check_error, fixed, float_to_s, need};
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::Font;

// ── Google Fonts Axis Registry data ────────────────────────────────────────

const AXIS_REGISTRY_TSV: &str = include_str!("data/axis_registry.tsv");

#[derive(Clone, Debug)]
struct Fallback {
    name: String,
    value: f64,
}

#[derive(Clone, Debug)]
struct AxisEntry {
    tag: String,
    display_name: String,
    min: f64,
    max: f64,
    default: f64,
    fallback: Vec<Fallback>,
}

static AXIS_REGISTRY: LazyLock<Vec<AxisEntry>> = LazyLock::new(|| {
    let mut axes: Vec<AxisEntry> = AXIS_REGISTRY_TSV
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split('\t');
            let tag = fields.next().expect("tag").to_string();
            let display_name = fields.next().expect("display_name").to_string();
            let min: f64 = fields.next().expect("min").parse().expect("min");
            let max: f64 = fields.next().expect("max").parse().expect("max");
            let default: f64 = fields.next().expect("default").parse().expect("default");
            let fallback = fields
                .next()
                .unwrap_or("")
                .split('|')
                .filter(|entry| !entry.is_empty())
                .map(|entry| {
                    let (name, value) = entry.split_once('=').expect("fallback entry");
                    Fallback {
                        name: name.to_string(),
                        value: value.parse().expect("fallback value"),
                    }
                })
                .collect();
            AxisEntry {
                tag,
                display_name,
                min,
                max,
                default,
                fallback,
            }
        })
        .collect();
    axes.sort_by(|a, b| a.tag.cmp(&b.tag));
    axes
});

fn axis_registry_get(tag: &str) -> Option<&'static AxisEntry> {
    AXIS_REGISTRY.iter().find(|axis| axis.tag == tag)
}

fn axis_registry_get_fallback(name: &str) -> Option<(&'static str, &'static Fallback)> {
    for axis in AXIS_REGISTRY.iter() {
        if let Some(fallback) = axis.fallback.iter().find(|f| f.name == name) {
            return Some((axis.tag.as_str(), fallback));
        }
    }
    None
}

fn axis_registry_fallback_for_value(tag: &str, value: f64) -> Option<&'static Fallback> {
    axis_registry_get(tag)?
        .fallback
        .iter()
        .find(|f| f.value == value)
}

fn axis_order() -> Vec<&'static str> {
    let mut tags: Vec<&'static str> = AXIS_REGISTRY
        .iter()
        .map(|axis| axis.tag.as_str())
        .filter(|tag| !tag.is_empty() && tag.chars().all(|c| c.is_ascii_uppercase()))
        .collect();
    tags.sort_unstable();
    tags.extend(["opsz", "wdth", "wght", "ital", "slnt"]);
    tags
}

/// Ruby `format_number`: integral floats print as integers.
fn format_number(v: f64) -> String {
    if v == (v as i64) as f64 {
        (v as i64).to_string()
    } else {
        float_to_s(v)
    }
}

fn err(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Error, message).at(loc)
}

fn warn(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Warning, message).at(loc)
}

#[derive(Clone, Debug)]
struct FontAxis {
    tag: String,
    default: f64,
}

fn font_axes(font: &Font<'_>) -> Result<Vec<FontAxis>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    Ok(fvar
        .axes
        .iter()
        .map(|axis| FontAxis {
            tag: axis.tag.clone(),
            default: fixed(axis.default_value_raw),
        })
        .collect())
}

// ── googlefonts/axisregistry/fvar_axis_defaults ────────────────────────────

pub fn googlefonts_axisregistry_fvar_axis_defaults(
    font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    const CODE: &str = "googlefonts/axisregistry/fvar_axis_defaults";
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for axis in &fvar.axes {
        let tag = axis.tag.as_str();
        let Some(entry) = axis_registry_get(tag) else {
            continue;
        };
        let default = fixed(axis.default_value_raw);
        let fallbacks: Vec<f64> = entry.fallback.iter().map(|f| f.value).collect();
        if fallbacks.contains(&default) {
            continue;
        }
        let names = fallbacks
            .iter()
            .map(|&value| format_number(value))
            .collect::<Vec<_>>()
            .join(", ");
        issues.push(err(
            CODE,
            format!(
                "The defaul value {tag}:{} is not registered as an axis fallback name on the Google Axis Registry.\n\tYou should consider suggesting the addition of this value to the registry or adopted one of the existing fallback names for this axis:\n\t{names}",
                format_number(default)
            ),
            &format!("fvar.axes.{tag}"),
        ));
    }
    Ok(issues)
}

// ── googlefonts/axisregistry/fvar_axis_ranges ──────────────────────────────

pub fn googlefonts_axisregistry_fvar_axis_ranges(
    font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    const CODE: &str = "googlefonts/axisregistry/fvar_axis_ranges";
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for axis in &fvar.axes {
        let tag = axis.tag.as_str();
        let Some(entry) = axis_registry_get(tag) else {
            continue;
        };
        let minimum = fixed(axis.min_value_raw);
        if minimum < entry.min {
            issues.push(err(
                CODE,
                format!(
                    "The '{tag}' ({}) axis minimum value {} is below the Google Fonts Axis Registry minimum of {}.",
                    entry.display_name,
                    format_number(minimum),
                    format_number(entry.min)
                ),
                &format!("fvar.axes.{tag}"),
            ));
        }
        let maximum = fixed(axis.max_value_raw);
        if maximum > entry.max {
            issues.push(err(
                CODE,
                format!(
                    "The '{tag}' ({}) axis maximum value {} exceeds the Google Fonts Axis Registry maximum of {}.",
                    entry.display_name,
                    format_number(maximum),
                    format_number(entry.max)
                ),
                &format!("fvar.axes.{tag}"),
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/font_names: name table model and expected names ────────────

const STATIC_STYLE_NAMES: [&str; 18] = [
    "Thin",
    "ExtraLight",
    "Light",
    "Regular",
    "Medium",
    "SemiBold",
    "Bold",
    "ExtraBold",
    "Black",
    "Thin Italic",
    "ExtraLight Italic",
    "Light Italic",
    "Italic",
    "Medium Italic",
    "SemiBold Italic",
    "Bold Italic",
    "ExtraBold Italic",
    "Black Italic",
];

fn gf_api_weight_name(weight: u16) -> &'static str {
    match weight {
        100 => "Thin",
        200 => "ExtraLight",
        250 => "Thin",
        275 => "ExtraLight",
        300 => "Light",
        400 => "Regular",
        500 => "Medium",
        600 => "SemiBold",
        700 => "Bold",
        800 => "ExtraBold",
        900 => "Black",
        _ => "bad value",
    }
}

#[derive(Clone, Debug)]
struct NameEntry {
    platform_id: u16,
    encoding_id: u16,
    language_id: u16,
    name_id: u16,
    string: String,
}

fn name_entries(font: &Font<'_>) -> Result<Vec<NameEntry>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    Ok(name
        .records
        .iter()
        .map(|rec| NameEntry {
            platform_id: rec.platform_id,
            encoding_id: rec.encoding_id,
            language_id: rec.language_id,
            name_id: rec.name_id,
            string: name.decode(rec).unwrap_or_default(),
        })
        .collect())
}

fn name_language_class(rec: &NameEntry) -> u8 {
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

fn english_or_first(records: &[NameEntry], name_id: u16) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_rank: i32 = -1;
    let matched: Vec<&NameEntry> = records
        .iter()
        .filter(|rec| rec.name_id == name_id)
        .collect();
    for (index, rec) in matched.iter().enumerate() {
        let lang = name_language_class(rec);
        if lang == 0 {
            return Some(rec.string.clone());
        }
        let rank = match lang {
            1 => 2,
            2 => 1,
            _ if index == 0 => 0,
            _ => continue,
        };
        if rank > best_rank {
            best_rank = rank;
            best = Some(rec.string.clone());
        }
    }
    best
}

fn best_name(records: &[NameEntry], ids: &[u16]) -> Option<String> {
    for &name_id in ids {
        if let Some(value) = english_or_first(records, name_id) {
            return Some(value);
        }
    }
    None
}

fn rewrite_or_insert(records: &mut Vec<NameEntry>, name_id: u16, string: &str) {
    if let Some(existing) = records.iter_mut().find(|rec| {
        rec.name_id == name_id
            && rec.platform_id == 3
            && rec.encoding_id == 1
            && rec.language_id == 0x0409
    }) {
        existing.string = string.to_string();
    } else {
        records.push(NameEntry {
            platform_id: 3,
            encoding_id: 1,
            language_id: 0x0409,
            name_id,
            string: string.to_string(),
        });
    }
}

fn static_v1_names(family_name: &str, style_name: &str) -> (String, String) {
    let (v1_tokens, non_weight): (Vec<&str>, Vec<&str>) = style_name
        .split_whitespace()
        .partition(|token| STATIC_STYLE_NAMES.contains(token));
    let mut new_family: Vec<&str> = Vec::new();
    for token in family_name.split_whitespace() {
        if non_weight.contains(&token) || new_family.contains(&token) {
            continue;
        }
        new_family.push(token);
    }
    new_family.extend(non_weight.iter().copied());
    let new_family = new_family.join(" ");
    let style = v1_tokens
        .join(" ")
        .replace("Regular Italic", "Italic")
        .trim()
        .to_string();
    let style = if style.is_empty() {
        "Regular".to_string()
    } else {
        style
    };
    (new_family, style)
}

struct NameParticle {
    name: Option<String>,
    elided: bool,
}

fn name_particles(font_axes: &[FontAxis]) -> HashMap<String, NameParticle> {
    let mut particles = HashMap::new();
    for axis in font_axes {
        let particle = if axis.tag == "opsz" {
            NameParticle {
                name: Some(format!("{}pt", format_number(axis.default))),
                elided: true,
            }
        } else if let Some(fallback) = axis_registry_fallback_for_value(&axis.tag, axis.default) {
            let entry = axis_registry_get(&axis.tag).expect("axis with fallback is registered");
            let elided = fallback.value == entry.default
                && !["Regular", "Italic", "14pt"].contains(&fallback.name.as_str());
            NameParticle {
                name: Some(fallback.name.clone()),
                elided,
            }
        } else {
            NameParticle {
                name: None,
                elided: true,
            }
        };
        particles.insert(axis.tag.clone(), particle);
    }
    particles
}

fn name_table_fallbacks<'a>(
    family_name: &'a str,
    subfamily_name: &'a str,
    font_axes: &[FontAxis],
) -> Vec<(&'a str, &'static str, &'static Fallback)> {
    let axis_tags: HashSet<&str> = font_axes.iter().map(|axis| axis.tag.as_str()).collect();
    let mut out = Vec::new();
    let tokens = family_name
        .split_whitespace()
        .skip(1)
        .chain(subfamily_name.split_whitespace());
    for token in tokens {
        if let Some((tag, fallback)) = axis_registry_get_fallback(token) {
            if !axis_tags.contains(tag) {
                out.push((token, tag, fallback));
            }
        }
    }
    out
}

fn vf_style_name(family_name: &str, subfamily_name: &str, axes: &[FontAxis]) -> String {
    let particles = name_particles(axes);
    let mut relevant: Vec<String> = Vec::new();
    for tag in axis_order() {
        if let Some(particle) = particles.get(tag) {
            if !particle.elided {
                if let Some(name) = &particle.name {
                    relevant.push(name.clone());
                }
            }
        }
    }
    let family_tokens: HashSet<&str> = family_name.split_whitespace().collect();
    let font_styles: Vec<String> = name_table_fallbacks(family_name, subfamily_name, axes)
        .into_iter()
        .map(|(_, _, fallback)| fallback.name.clone())
        .filter(|name| !family_tokens.contains(name.as_str()))
        .filter(|name| !relevant.contains(name))
        .collect();
    relevant.extend(font_styles);
    relevant.join(" ").replace("Regular Italic", "Italic")
}

fn build_static_name_table(
    mut records: Vec<NameEntry>,
    family_name: &str,
    style_name: &str,
) -> Vec<NameEntry> {
    let full_name = format!("{family_name} {style_name}");
    let ps_name = format!("{family_name}-{style_name}").replace(' ', "");
    let removable: &[u16] = if ["Italic", "Bold Italic", "Bold", "Regular"].contains(&style_name) {
        rewrite_or_insert(&mut records, 1, family_name);
        rewrite_or_insert(&mut records, 2, style_name);
        rewrite_or_insert(&mut records, 4, &full_name);
        rewrite_or_insert(&mut records, 6, &ps_name);
        &[16, 17, 21, 22]
    } else {
        let style_tokens: Vec<&str> = style_name.split_whitespace().collect();
        let mut new_family_tokens: Vec<&str> = family_name.split_whitespace().collect();
        let is_italic = style_tokens.contains(&"Italic");
        let additional: Vec<&str> = style_tokens
            .iter()
            .copied()
            .filter(|token| {
                *token != "Regular" && *token != "Italic" && !new_family_tokens.contains(token)
            })
            .collect();
        new_family_tokens.extend(additional);
        let new_family_name = new_family_tokens.join(" ");
        let new_style_name = if is_italic { "Italic" } else { "Regular" };
        rewrite_or_insert(&mut records, 1, &new_family_name);
        rewrite_or_insert(&mut records, 2, new_style_name);
        rewrite_or_insert(&mut records, 4, &full_name);
        rewrite_or_insert(&mut records, 6, &ps_name);
        rewrite_or_insert(&mut records, 16, family_name);
        rewrite_or_insert(&mut records, 17, style_name);
        &[21, 22]
    };
    for &name_id in removable {
        if let Some(index) = records.iter().position(|rec| {
            rec.name_id == name_id
                && rec.platform_id == 3
                && rec.encoding_id == 1
                && rec.language_id == 0x0409
        }) {
            records.remove(index);
        }
    }
    records
}

fn stat_name_ids(font: &Font<'_>) -> HashSet<u16> {
    let mut ids = HashSet::new();
    if let Ok(Some(stat)) = font.stat() {
        for axis in &stat.design_axes {
            ids.insert(axis.name_id);
        }
        for value in &stat.axis_values {
            match value {
                crate::sfnt::AxisValue::Fixed { value_name_id, .. } => {
                    ids.insert(*value_name_id);
                }
                crate::sfnt::AxisValue::Multi { value_name_id, .. } => {
                    ids.insert(*value_name_id);
                }
                crate::sfnt::AxisValue::Unsupported { .. } => {}
            }
        }
    }
    ids
}

fn remove_fvar_instance_records(
    records: &mut Vec<NameEntry>,
    font: &Font<'_>,
) -> Result<(), CheckError> {
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(());
    };
    let stat_ids = stat_name_ids(font);
    for instance in &fvar.instances {
        let name_id = instance.name_id;
        if name_id != 2 && name_id != 17 && !stat_ids.contains(&name_id) {
            records.retain(|rec| rec.name_id != name_id);
        }
        if let Some(ps_name_id) = instance.postscript_name_id {
            if ps_name_id != 6 {
                records.retain(|rec| rec.name_id != ps_name_id);
            }
        }
    }
    Ok(())
}

fn build_expected_names(
    font: &Font<'_>,
    original: &[NameEntry],
) -> Result<HashMap<u16, Option<String>>, CheckError> {
    let family = best_name(original, &[21, 16, 1]);
    let subfamily = best_name(original, &[22, 17, 2]);
    let family_name = family.unwrap_or_else(|| "Unknown".to_string());
    let subfamily_name = subfamily.unwrap_or_else(|| "Regular".to_string());
    let mut records: Vec<NameEntry> = original
        .iter()
        .filter(|rec| rec.platform_id != 1)
        .cloned()
        .collect();
    if font.has_table("fvar") {
        let axes = font_axes(font)?;
        let style_name = vf_style_name(&family_name, &subfamily_name, &axes);
        records = build_static_name_table(records, &family_name, &style_name);
        remove_fvar_instance_records(&mut records, font)?;
    } else {
        let (family_v1, style_v1) = static_v1_names(&family_name, &subfamily_name);
        records = build_static_name_table(records, &family_v1, &style_v1);
    }
    records.sort_by(|a, b| {
        (
            a.platform_id,
            a.encoding_id,
            a.language_id,
            a.name_id,
            a.string.as_str(),
        )
            .cmp(&(
                b.platform_id,
                b.encoding_id,
                b.language_id,
                b.name_id,
                b.string.as_str(),
            ))
    });
    let mut expected = HashMap::new();
    for name_id in [1u16, 2, 4, 6, 16, 17] {
        expected.insert(name_id, english_or_first(&records, name_id));
    }
    Ok(expected)
}

fn edit_distance(left: &str, right: &str) -> usize {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let deletion = previous[j + 1] + 1;
            let insertion = current[j] + 1;
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = deletion.min(insertion).min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn maybe_typo(name: &str) -> Option<&'static str> {
    let mut closest: Option<&'static str> = None;
    let mut min_distance = usize::MAX;
    for static_name in STATIC_STYLE_NAMES {
        let distance = edit_distance(name, static_name);
        if distance < min_distance {
            min_distance = distance;
            closest = Some(static_name);
        }
    }
    if min_distance <= 4 { closest } else { None }
}

fn markdown_table(rows: &[Vec<String>]) -> String {
    let columns = rows.first().map_or(0, |row| row.len());
    let mut widths = vec![0usize; columns];
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    let format_row = |cells: &[String]| -> String {
        let mut line = String::from("|");
        for (index, cell) in cells.iter().enumerate() {
            let pad = widths[index] - cell.chars().count();
            line.push(' ');
            line.push_str(cell);
            line.push_str(&" ".repeat(pad + 1));
            line.push('|');
        }
        line
    };
    let mut lines = vec![format_row(&rows[0])];
    let separator = widths
        .iter()
        .map(|width| "-".repeat(width + 2))
        .collect::<Vec<_>>()
        .join("|");
    lines.push(format!("|{separator}|"));
    for row in &rows[1..] {
        lines.push(format_row(row));
    }
    lines.join("\n")
}

fn static_style_issues(subfamily_name: &str, weight_class: u16) -> Vec<Issue> {
    const CODE: &str = "googlefonts/font_names";
    if subfamily_name.to_lowercase() == "regular italic" {
        return vec![err(
            CODE,
            "Subfamily name should be 'Italic' not 'Regular Italic'",
            "name.nameID.2",
        )];
    }
    if weight_class != 400 {
        let expected_style = gf_api_weight_name(weight_class);
        return vec![err(
            CODE,
            format!(
                "Unsupported style name '{subfamily_name}' for static font. OS/2 usWeightClass is {weight_class}, so suggested style name is '{expected_style}'."
            ),
            "name.nameID.2",
        )];
    }
    let message = if let Some(closest) = maybe_typo(subfamily_name) {
        format!(
            "Unsupported style name '{subfamily_name}' for static font. Did you mean '{closest}'?"
        )
    } else {
        format!(
            "Unsupported style name {subfamily_name} for static font. Expected one of {STATIC_STYLE_NAMES:?}, got '{subfamily_name}'."
        )
    };
    vec![err(CODE, message, "name.nameID.2")]
}

// ── googlefonts/font_names ─────────────────────────────────────────────────

pub fn googlefonts_font_names(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    const CODE: &str = "googlefonts/font_names";
    const MORF_MESSAGE: &str = "Font has a Morph axis. This check only works on fonts that have a wght axis. Since users can define their own stylenames for Morph families, please manually check that the family works on major platforms. You can use Agu Display as a reference.";
    if font.has_table("fvar") {
        if let Some(fvar) = font.fvar().map_err(check_error)? {
            if fvar.axes.iter().any(|axis| axis.tag == "MORF") {
                return Ok(vec![warn(CODE, MORF_MESSAGE, "fvar.axes.MORF")]);
            }
        }
    }
    let records = name_entries(font)?;
    if !font.has_table("fvar") {
        let os2 = need(font.os2(), "us_weight_class")?;
        let subfamily = best_name(&records, &[22, 17, 2]).unwrap_or_else(|| "Regular".to_string());
        if !STATIC_STYLE_NAMES.contains(&subfamily.as_str()) {
            return Ok(static_style_issues(&subfamily, os2.us_weight_class));
        }
    }
    let expected_names = build_expected_names(font, &records)?;
    let name_ids: [(u16, &str); 6] = [
        (1, "Family Name"),
        (2, "Subfamily Name"),
        (4, "Full Name"),
        (6, "Postscript Name"),
        (16, "Typographic Family Name"),
        (17, "Typographic Subfamily Name"),
    ];
    let mut rows: Vec<Vec<String>> = vec![vec!["Name".into(), "Current".into(), "Expected".into()]];
    let mut issues = Vec::new();
    let mut ok = true;
    for (name_id, label) in name_ids {
        let current = english_or_first(&records, name_id).unwrap_or_else(|| "N/A".to_string());
        let expected = expected_names
            .get(&name_id)
            .cloned()
            .flatten()
            .unwrap_or_else(|| "N/A".to_string());
        if name_id == 4
            && expected.contains(" Regular")
            && current == expected.replace(" Regular", "")
        {
            issues.push(warn(
                CODE,
                "Regular missing from full name",
                "name.nameID.4",
            ));
        }
        if current != expected {
            rows.push(vec![
                label.to_string(),
                format!("**{current}**"),
                format!("**{expected}**"),
            ]);
            ok = false;
        } else {
            rows.push(vec![label.to_string(), current, expected]);
        }
    }
    if !ok {
        issues.push(err(
            CODE,
            format!("Font names are incorrect:\n\n{}", markdown_table(&rows)),
            "name",
        ));
    }
    Ok(issues)
}

// ── Context-dependent checks skipped by the per-font audit ─────────────────

// Shaping test suites are configured in Fontspector's configuration file
// (`shaping.test_directory`); the per-font fontisan audit has no shaping test
// configuration, so Fontspector skips this check and no issues are reported.
pub fn shaping_forbidden(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// Shaping test suites are configured in Fontspector's configuration file
// (`shaping.test_directory`); the per-font fontisan audit has no shaping test
// configuration, so Fontspector skips this check and no issues are reported.
pub fn shaping_regression(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// Language shaping needs the external shaperglot engine, Google Fonts
// glyphset/language data and HarfBuzz shaping for every language, which the
// per-font fontisan audit does not carry, so no issues are reported.
pub fn googlefonts_glyphsets_shape_languages(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// Comparing the local version against the latest Google Fonts release requires
// network access to the remote styles; the audit runs offline, so no issues
// are reported.
pub fn googlefonts_version_bump(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// Checking the repository directory name against NameID 1 needs the font's
// filename and parent directory; the per-font audit has no file path context
// (the Rust engine loads fonts from bytes), so no issues are reported.
pub fn googlefonts_repo_dirname_matches_nameid_1(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// Checking the filename against the canonical "<familyname>-<stylename>.ttf"
// form needs the font's filename and extension; the per-font audit has no file
// path context (the Rust engine loads fonts from bytes), so no issues are
// reported.
pub fn googlefonts_canonical_filename(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::types::CheckFn;

    fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0];
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0u8; 6]);
        let mut off = 12 + 16 * tables.len();
        for (tag, data) in tables {
            out.extend(*tag);
            out.extend(0u32.to_be_bytes());
            out.extend((off as u32).to_be_bytes());
            out.extend((data.len() as u32).to_be_bytes());
            off += data.len();
        }
        for (_, data) in tables {
            out.extend(data);
        }
        out
    }

    fn os2_table(weight: u16) -> Vec<u8> {
        let mut data = vec![0u8; 78];
        data[4..6].copy_from_slice(&weight.to_be_bytes());
        data
    }

    fn name_table(records: &[(u16, u16, u16, u16, &str)]) -> Vec<u8> {
        let mut storage = Vec::new();
        let mut recs = Vec::new();
        for &(platform, encoding, lang, id, text) in records {
            let bytes: Vec<u8> = if platform == 3 || platform == 0 {
                text.encode_utf16()
                    .flat_map(|unit| unit.to_be_bytes())
                    .collect()
            } else {
                text.bytes().collect()
            };
            let offset = storage.len() as u16;
            let length = bytes.len() as u16;
            storage.extend_from_slice(&bytes);
            recs.push((platform, encoding, lang, id, length, offset));
        }
        let mut data = Vec::new();
        data.extend(0u16.to_be_bytes());
        data.extend((recs.len() as u16).to_be_bytes());
        data.extend((6 + 12 * recs.len() as u16).to_be_bytes());
        for (platform, encoding, lang, id, length, offset) in recs {
            data.extend(platform.to_be_bytes());
            data.extend(encoding.to_be_bytes());
            data.extend(lang.to_be_bytes());
            data.extend(id.to_be_bytes());
            data.extend(length.to_be_bytes());
            data.extend(offset.to_be_bytes());
        }
        data.extend(storage);
        data
    }

    fn fvar_table(axes: &[(&str, f64, f64, f64)]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend(1u16.to_be_bytes());
        data.extend(0u16.to_be_bytes());
        data.extend(16u16.to_be_bytes());
        data.extend(0u16.to_be_bytes());
        data.extend((axes.len() as u16).to_be_bytes());
        data.extend(20u16.to_be_bytes());
        data.extend(0u16.to_be_bytes());
        data.extend(0u16.to_be_bytes());
        for &(tag, min, default, max) in axes {
            data.extend(tag.as_bytes());
            data.extend(((min * 65536.0) as i32).to_be_bytes());
            data.extend(((default * 65536.0) as i32).to_be_bytes());
            data.extend(((max * 65536.0) as i32).to_be_bytes());
            data.extend(0u16.to_be_bytes());
            data.extend(256u16.to_be_bytes());
        }
        data
    }

    fn run(bytes: &[u8], check: CheckFn) -> Vec<Issue> {
        let font = Font::from_bytes(bytes).unwrap();
        check(&font).unwrap()
    }

    #[test]
    fn axisregistry_defaults_and_ranges_match_fontspector() {
        let static_font = sfnt(&[(b"OS/2", os2_table(400))]);
        assert!(run(&static_font, googlefonts_axisregistry_fvar_axis_defaults).is_empty());
        assert!(run(&static_font, googlefonts_axisregistry_fvar_axis_ranges).is_empty());

        let good = sfnt(&[(
            b"fvar",
            fvar_table(&[("wght", 100.0, 400.0, 900.0), ("opsz", 6.0, 14.0, 144.0)]),
        )]);
        assert!(run(&good, googlefonts_axisregistry_fvar_axis_defaults).is_empty());
        assert!(run(&good, googlefonts_axisregistry_fvar_axis_ranges).is_empty());

        let bad = sfnt(&[(
            b"fvar",
            fvar_table(&[("wght", 100.0, 450.0, 1100.0), ("opsz", 0.0, 0.0, 144.0)]),
        )]);
        let issues = run(&bad, googlefonts_axisregistry_fvar_axis_defaults);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].severity, Severity::Error);
        assert_eq!(issues[0].location.as_deref(), Some("fvar.axes.wght"));
        assert_eq!(
            issues[0].message,
            "The defaul value wght:450 is not registered as an axis fallback name on the Google Axis Registry.\n\tYou should consider suggesting the addition of this value to the registry or adopted one of the existing fallback names for this axis:\n\t100, 200, 300, 400, 500, 600, 700, 800, 900"
        );
        assert_eq!(issues[1].location.as_deref(), Some("fvar.axes.opsz"));
        assert!(issues[1].message.starts_with("The defaul value opsz:0 "));
        assert!(issues[1].message.ends_with(
            "6, 7, 8, 9, 10, 11, 12, 14, 16, 17, 18, 20, 24, 28, 36, 48, 60, 72, 96, 120, 144"
        ));

        let issues = run(&bad, googlefonts_axisregistry_fvar_axis_ranges);
        assert_eq!(
            issues
                .iter()
                .map(|i| (i.location.as_deref(), i.message.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    Some("fvar.axes.wght"),
                    "The 'wght' (Weight) axis maximum value 1100 exceeds the Google Fonts Axis Registry maximum of 1000."
                ),
                (
                    Some("fvar.axes.opsz"),
                    "The 'opsz' (Optical Size) axis minimum value 0 is below the Google Fonts Axis Registry minimum of 5."
                ),
            ]
        );
    }

    #[test]
    fn font_names_reports_lacks_regular_and_bad_names() {
        let name = name_table(&[
            (3, 1, 0x0409, 1, "Test TTF"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "Test TTF"),
            (3, 1, 0x0409, 6, "TestTTF-Regular"),
        ]);
        let bytes = sfnt(&[(b"OS/2", os2_table(400)), (b"name", name)]);
        let issues = run(&bytes, googlefonts_font_names);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].severity, Severity::Warning);
        assert_eq!(issues[0].location.as_deref(), Some("name.nameID.4"));
        assert_eq!(issues[0].message, "Regular missing from full name");
        assert_eq!(issues[1].severity, Severity::Error);
        assert_eq!(issues[1].location.as_deref(), Some("name"));
        assert_eq!(
            issues[1].message,
            "Font names are incorrect:\n\n| Name                       | Current         | Expected             |\n|----------------------------|-----------------|----------------------|\n| Family Name                | Test TTF        | Test TTF             |\n| Subfamily Name             | Regular         | Regular              |\n| Full Name                  | **Test TTF**    | **Test TTF Regular** |\n| Postscript Name            | TestTTF-Regular | TestTTF-Regular      |\n| Typographic Family Name    | N/A             | N/A                  |\n| Typographic Subfamily Name | N/A             | N/A                  |"
        );
    }

    #[test]
    fn font_names_static_style_rules_and_morf() {
        let name_for = |subfamily: &str| {
            name_table(&[
                (3, 1, 0x0409, 1, "Xyz"),
                (3, 1, 0x0409, 2, subfamily),
                (3, 1, 0x0409, 4, "Xyz Regular"),
                (3, 1, 0x0409, 6, "Xyz-Regular"),
            ])
        };
        let regular_italic = sfnt(&[
            (b"OS/2", os2_table(400)),
            (b"name", name_for("Regular Italic")),
        ]);
        let issues = run(&regular_italic, googlefonts_font_names);
        assert_eq!(
            issues[0].message,
            "Subfamily name should be 'Italic' not 'Regular Italic'"
        );

        let weight_suggestion = sfnt(&[(b"OS/2", os2_table(800)), (b"name", name_for("XBold"))]);
        let issues = run(&weight_suggestion, googlefonts_font_names);
        assert_eq!(
            issues[0].message,
            "Unsupported style name 'XBold' for static font. OS/2 usWeightClass is 800, so suggested style name is 'ExtraBold'."
        );

        let typo = sfnt(&[(b"OS/2", os2_table(400)), (b"name", name_for("Boldd"))]);
        let issues = run(&typo, googlefonts_font_names);
        assert_eq!(
            issues[0].message,
            "Unsupported style name 'Boldd' for static font. Did you mean 'Bold'?"
        );

        let morf = sfnt(&[
            (b"OS/2", os2_table(400)),
            (b"name", name_for("Regular")),
            (b"fvar", fvar_table(&[("MORF", 0.0, 0.0, 1.0)])),
        ]);
        let issues = run(&morf, googlefonts_font_names);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, Severity::Warning);
        assert_eq!(issues[0].location.as_deref(), Some("fvar.axes.MORF"));
        assert!(issues[0].message.starts_with("Font has a Morph axis."));
    }

    #[test]
    fn font_names_static_expected_names_pass() {
        let name = name_table(&[
            (3, 1, 0x0409, 1, "Cabin"),
            (3, 1, 0x0409, 2, "Bold"),
            (3, 1, 0x0409, 4, "Cabin Bold"),
            (3, 1, 0x0409, 6, "Cabin-Bold"),
        ]);
        let bytes = sfnt(&[(b"OS/2", os2_table(700)), (b"name", name)]);
        assert!(run(&bytes, googlefonts_font_names).is_empty());
    }

    #[test]
    fn context_dependent_checks_are_empty() {
        let bytes = sfnt(&[
            (b"OS/2", os2_table(400)),
            (
                b"name",
                name_table(&[(3, 1, 0x0409, 1, "Test TTF"), (3, 1, 0x0409, 2, "Regular")]),
            ),
        ]);
        for check in [
            shaping_forbidden as CheckFn,
            shaping_regression,
            googlefonts_glyphsets_shape_languages,
            googlefonts_version_bump,
            googlefonts_repo_dirname_matches_nameid_1,
            googlefonts_canonical_filename,
        ] {
            assert!(run(&bytes, check).is_empty());
        }
    }
}
