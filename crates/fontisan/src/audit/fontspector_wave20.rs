//! Fontspector parity wave 20: the OpenType fsSelection/macStyle/italicAngle/
//! slant direction checks, `adobefonts/STAT_strings` and the Google Fonts
//! STAT/axisregistry, compulsory axis values, name ID 25, fvar instances and
//! weightclass checks. Messages, severities, locations and ordering match the
//! Ruby reference implementations.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use crate::audit::ruby::check_error;
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::{
    AxisValue, Contour, Font, GlyphOutline, LoadingMode, Name, Options, Outlines, Point,
};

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

const GF_STATIC_STYLES: [(&str, u16); 18] = [
    ("Thin", 100),
    ("ExtraLight", 200),
    ("Light", 300),
    ("Regular", 400),
    ("Medium", 500),
    ("SemiBold", 600),
    ("Bold", 700),
    ("ExtraBold", 800),
    ("Black", 900),
    ("Thin Italic", 100),
    ("ExtraLight Italic", 200),
    ("Light Italic", 300),
    ("Italic", 400),
    ("Medium Italic", 500),
    ("SemiBold Italic", 600),
    ("Bold Italic", 700),
    ("ExtraBold Italic", 800),
    ("Black Italic", 900),
];

fn error(code: &str, message: impl Into<String>, location: &str) -> Issue {
    Issue::new(code, Severity::Error, message).at(location)
}

fn warning(code: &str, message: impl Into<String>, location: &str) -> Issue {
    Issue::new(code, Severity::Warning, message).at(location)
}

fn info(code: &str, message: impl Into<String>, location: &str) -> Issue {
    Issue::new(code, Severity::Info, message).at(location)
}

// ── numeric helpers ────────────────────────────────────────────────────────

fn fixed_f32(raw: i32) -> f32 {
    (raw as f32) * (1.0f32 / 65_536.0f32)
}

fn quantize_f32(value: f32) -> f32 {
    let raw = (f64::from(value) * 65_536.0).round() as i32;
    fixed_f32(raw)
}

fn normalize_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join("")
}

// ── axis registry data ─────────────────────────────────────────────────────

const AXIS_DATA: &str = include_str!("data/axis_registry.tsv");

#[derive(Clone, Debug)]
struct Fallback {
    name: String,
    value: f32,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct RegistryAxis {
    tag: String,
    display_name: String,
    min: f32,
    max: f32,
    default: f32,
    fallbacks: Vec<Fallback>,
}

static REGISTRY: LazyLock<BTreeMap<String, RegistryAxis>> = LazyLock::new(|| {
    let mut axes = BTreeMap::new();
    for line in AXIS_DATA.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let tag = parts.next().unwrap_or_default().to_string();
        let display_name = parts.next().unwrap_or_default().to_string();
        let min = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        let max = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        let default = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        let fallbacks = parts
            .next()
            .unwrap_or_default()
            .split('|')
            .filter(|entry| !entry.is_empty())
            .filter_map(|entry| {
                let (name, value) = entry.split_once('=')?;
                Some(Fallback {
                    name: name.to_string(),
                    value: value.parse::<f32>().ok()?,
                })
            })
            .collect();
        axes.insert(
            tag.clone(),
            RegistryAxis {
                tag,
                display_name,
                min,
                max,
                default,
                fallbacks,
            },
        );
    }
    axes
});

fn registry_axis(tag: &str) -> Option<&'static RegistryAxis> {
    REGISTRY.get(tag)
}

fn get_fallback(name: &str) -> Option<(String, Fallback)> {
    for axis in REGISTRY.values() {
        if let Some(fallback) = axis.fallbacks.iter().find(|f| f.name == name) {
            return Some((axis.tag.clone(), fallback.clone()));
        }
    }
    None
}

fn registry_fallbacks(axes: &[FontAxisRec]) -> Vec<(String, Vec<Fallback>)> {
    axes.iter()
        .filter_map(|axis| {
            let registry = registry_axis(&axis.tag)?;
            let values = registry
                .fallbacks
                .iter()
                .filter(|fallback| fallback.value >= axis.min && fallback.value <= axis.max)
                .cloned()
                .collect();
            Some((registry.tag.clone(), values))
        })
        .collect()
}

fn name_table_fallbacks(
    family_name: &str,
    subfamily_name: &str,
    axes: &[FontAxisRec],
) -> Vec<(String, Fallback)> {
    let axis_tags: HashSet<&str> = axes.iter().map(|axis| axis.tag.as_str()).collect();
    let tokens: Vec<&str> = family_name
        .split_whitespace()
        .skip(1)
        .chain(subfamily_name.split_whitespace())
        .collect();
    let mut result = Vec::new();
    for token in tokens {
        if let Some((tag, fallback)) = get_fallback(token) {
            if !axis_tags.contains(tag.as_str()) {
                result.push((tag, fallback));
            }
        }
    }
    result
}

fn fallback_for_value(tag: &str, value: f32) -> Option<Fallback> {
    let axis = registry_axis(tag)?;
    axis.fallbacks
        .iter()
        .find(|fallback| fallback.value == value)
        .cloned()
}

fn axis_order() -> Vec<String> {
    let mut tags: Vec<String> = REGISTRY
        .keys()
        .filter(|tag| tag.chars().all(|c| c.is_ascii_uppercase()))
        .cloned()
        .collect();
    tags.sort();
    tags.extend(
        ["opsz", "wdth", "wght", "ital", "slnt"]
            .iter()
            .map(|s| s.to_string()),
    );
    tags
}

#[derive(Clone, Debug)]
struct Particle {
    name: Option<String>,
    value: f32,
    elided: bool,
}

fn name_particles(axes: &[FontAxisRec]) -> Vec<(String, Particle)> {
    let mut particles = Vec::new();
    for axis in axes {
        let particle = if axis.tag == "opsz" {
            Particle {
                name: Some(format!("{}pt", axis.default)),
                value: axis.default,
                elided: true,
            }
        } else if let Some(fallback) = fallback_for_value(&axis.tag, axis.default) {
            let registry = registry_axis(&axis.tag);
            let elided = registry.is_some_and(|r| fallback.value == r.default)
                && !["Regular", "Italic", "14pt"].contains(&fallback.name.as_str());
            Particle {
                name: Some(fallback.name),
                value: axis.default,
                elided,
            }
        } else {
            Particle {
                name: None,
                value: axis.default,
                elided: true,
            }
        };
        particles.push((axis.tag.clone(), particle));
    }
    particles
}

fn particle_get<'a>(particles: &'a [(String, Particle)], tag: &str) -> Option<&'a Particle> {
    particles
        .iter()
        .find(|(particle_tag, _)| particle_tag == tag)
        .map(|(_, particle)| particle)
}

fn linked_value(axis_tag: &str, value: f32) -> Option<f32> {
    match axis_tag {
        "wght" if value == 400.0 => Some(700.0),
        "ital" if value == 0.0 => Some(1.0),
        _ => None,
    }
}

// ── name table model ───────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct NameRec {
    platform_id: u16,
    encoding_id: u16,
    language_id: u16,
    name_id: u16,
    string: String,
}

#[derive(Clone, Debug, Default)]
struct NameTable {
    records: Vec<NameRec>,
}

fn language_rank(platform: u16, language: u16, first: bool) -> Option<i32> {
    if platform == 1 && language <= 151 {
        if language == 0 {
            return Some(2);
        }
        return if first { Some(0) } else { None };
    } else if platform == 3 && language >= 0x0401 {
        if language == 0x0409 {
            return Some(2);
        }
        return if first { Some(0) } else { None };
    }
    Some(1)
}

impl NameTable {
    fn from_name(name: &Name) -> Self {
        let mut records = Vec::new();
        for rec in &name.records {
            if let Some(string) = name.decode(rec) {
                records.push(NameRec {
                    platform_id: rec.platform_id,
                    encoding_id: rec.encoding_id,
                    language_id: rec.language_id,
                    name_id: rec.name_id,
                    string,
                });
            }
        }
        NameTable { records }
    }

    fn rewrite_or_insert(&mut self, name_id: u16, string: &str) {
        let existing = self.records.iter_mut().find(|rec| {
            rec.name_id == name_id
                && rec.platform_id == 3
                && rec.encoding_id == 1
                && rec.language_id == 0x409
        });
        if let Some(rec) = existing {
            rec.string = string.to_string();
        } else {
            self.records.push(NameRec {
                platform_id: 3,
                encoding_id: 1,
                language_id: 0x409,
                name_id,
                string: string.to_string(),
            });
        }
    }

    fn localized_strings(&self, name_id: u16) -> Vec<String> {
        self.records
            .iter()
            .filter(|rec| rec.name_id == name_id)
            .map(|rec| rec.string.clone())
            .collect()
    }

    fn english_or_first(&self, name_id: u16) -> Option<String> {
        let mut best: Option<String> = None;
        let mut best_rank = -1;
        for (index, rec) in self
            .records
            .iter()
            .filter(|rec| rec.name_id == name_id)
            .enumerate()
        {
            if rec.platform_id == 3 && rec.language_id == 0x0409 {
                return Some(rec.string.clone());
            }
            let rank = language_rank(rec.platform_id, rec.language_id, index == 0);
            let Some(rank) = rank else { continue };
            if rank > best_rank {
                best_rank = rank;
                best = Some(rec.string.clone());
            }
        }
        best
    }

    fn best_name(&self, name_ids: &[u16]) -> Option<String> {
        for name_id in name_ids {
            if let Some(value) = self.english_or_first(*name_id) {
                return Some(value);
            }
        }
        None
    }

    fn best_familyname(&self) -> Option<String> {
        self.best_name(&[21, 16, 1])
    }

    fn best_subfamilyname(&self) -> Option<String> {
        self.best_name(&[22, 17, 2])
    }
}

fn name_table(font: &Font<'_>) -> NameTable {
    if !font.has_table("name") {
        return NameTable::default();
    }
    match font.name() {
        Ok(Some(name)) => NameTable::from_name(&name),
        _ => NameTable::default(),
    }
}

fn name_strings(nt: &NameTable, name_id: u16) -> Vec<String> {
    nt.localized_strings(name_id)
}

fn first_name_string(nt: &NameTable, name_id: u16) -> Option<String> {
    nt.localized_strings(name_id).into_iter().next()
}

fn english_or_first_string(nt: &NameTable, name_id: u16) -> Option<String> {
    nt.english_or_first(name_id)
}

// ── Fontspector style helpers (per-font adaptation) ────────────────────────

fn font_is_italic(font: &Font<'_>) -> Option<bool> {
    let os2 = font.os2().ok().flatten()?;
    if os2.fs_selection & 0x0001 != 0 {
        return Some(true);
    }
    let head = font.head().ok().flatten()?;
    if head.mac_style & 0x0002 != 0 {
        return Some(true);
    }
    let nt = name_table(font);
    if name_strings(&nt, 4)
        .iter()
        .any(|s| s.to_lowercase().contains("italic"))
    {
        return Some(true);
    }
    let post = font.post().ok().flatten()?;
    Some(post.italic_angle_raw != 0)
}

fn font_is_bold(font: &Font<'_>) -> Option<bool> {
    let os2 = font.os2().ok().flatten()?;
    if os2.fs_selection & 0x0020 != 0 {
        return Some(true);
    }
    if os2.us_weight_class == 700 {
        return Some(true);
    }
    let head = font.head().ok().flatten()?;
    if head.mac_style & 0x0001 != 0 {
        return Some(true);
    }
    let nt = name_table(font);
    if name_strings(&nt, 2).iter().any(|s| {
        let lower = s.to_lowercase();
        lower == "bold" || lower == "bold italic"
    }) {
        return Some(true);
    }
    if name_strings(&nt, 4).iter().any(|s| {
        s.split_whitespace()
            .any(|token| token.to_lowercase() == "bold")
    }) {
        return Some(true);
    }
    Some(false)
}

fn font_style(font: &Font<'_>) -> Option<String> {
    let fvar = if font.has_table("fvar") {
        font.fvar().ok().flatten()
    } else {
        None
    };
    if let Some(fvar) = fvar {
        let italic = font_is_italic(font).unwrap_or(false);
        let default_wght = fvar
            .axes
            .iter()
            .find(|axis| axis.tag == "wght")
            .map(|axis| fixed_f32(axis.default_value_raw));
        let style = match default_wght == Some(700.0) {
            true => {
                if italic {
                    "BoldItalic"
                } else {
                    "Bold"
                }
            }
            false => {
                if italic {
                    "Italic"
                } else {
                    "Regular"
                }
            }
        };
        return Some(style.to_string());
    }
    let nt = name_table(font);
    if let Some(subfamily) = nt.best_subfamilyname() {
        let part = subfamily.replace(' ', "");
        if STATIC_STYLE_NAMES
            .iter()
            .any(|name| name.replace(' ', "") == part)
        {
            return Some(part);
        }
    }
    let bold = font_is_bold(font)?;
    let italic = font_is_italic(font)?;
    let style = match (bold, italic) {
        (true, true) => "BoldItalic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    };
    Some(style.to_string())
}

// ── Expected font (google-fonts-axisregistry pipeline) ─────────────────────

#[derive(Clone, Debug)]
struct FontAxisRec {
    tag: String,
    min: f32,
    max: f32,
    default: f32,
    #[allow(dead_code)]
    name_id: u16,
}

#[derive(Clone, Debug, PartialEq)]
struct SimpleAxisValue {
    flags: u16,
    value: f32,
    linked_value: Option<f32>,
}

#[derive(Clone, Debug)]
struct ExpectedInstance {
    name: String,
    coords: BTreeMap<String, f32>,
}

struct BuildResult {
    name_table: NameTable,
    weight_class: Option<u16>,
}

static GF_STATIC_SORTED: LazyLock<Vec<(&'static str, u16)>> = LazyLock::new(|| {
    let mut styles = GF_STATIC_STYLES.to_vec();
    styles.sort_by_key(|(name, _)| Reverse(name.len()));
    styles
});

fn gf_static_weight(style_name: &str) -> Option<u16> {
    GF_STATIC_SORTED
        .iter()
        .find(|(name, _)| style_name.contains(name))
        .map(|(_, weight)| *weight)
}

fn font_axes(font: &Font<'_>) -> Result<Vec<FontAxisRec>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    Ok(fvar
        .axes
        .iter()
        .map(|axis| FontAxisRec {
            tag: axis.tag.clone(),
            min: fixed_f32(axis.min_value_raw),
            max: fixed_f32(axis.max_value_raw),
            default: fixed_f32(axis.default_value_raw),
            name_id: axis.name_id,
        })
        .collect())
}

fn build_vf_name_table(original: &NameTable, family_name: &str, axes: &[FontAxisRec]) -> NameTable {
    let style = vf_style_name(original, family_name, axes);
    build_static_name_table(original, family_name, &style)
}

fn vf_style_name(original: &NameTable, family_name: &str, axes: &[FontAxisRec]) -> String {
    let particles = name_particles(axes);
    let mut relevant: Vec<String> = Vec::new();
    for tag in axis_order() {
        if let Some(particle) = particle_get(&particles, &tag) {
            if !particle.elided {
                if let Some(name) = &particle.name {
                    relevant.push(name.clone());
                }
            }
        }
    }
    let family_tokens: HashSet<&str> = family_name.split_whitespace().collect();
    let subfamily = original
        .best_subfamilyname()
        .unwrap_or_else(|| "Regular".to_string());
    for (_tag, fallback) in name_table_fallbacks(family_name, &subfamily, axes) {
        if !family_tokens.contains(fallback.name.as_str()) && !relevant.contains(&fallback.name) {
            relevant.push(fallback.name);
        }
    }
    relevant.join(" ").replace("Regular Italic", "Italic")
}

fn build_static_name_table_v1(
    original: &NameTable,
    family_name: &str,
    style_name: &str,
) -> NameTable {
    let mut v1_tokens: Vec<&str> = Vec::new();
    let mut non_weight: Vec<&str> = Vec::new();
    for token in style_name.split_whitespace() {
        if GF_STATIC_STYLES.iter().any(|(name, _)| *name == token) {
            v1_tokens.push(token);
        } else {
            non_weight.push(token);
        }
    }
    let mut new_family: Vec<&str> = Vec::new();
    for token in family_name.split_whitespace() {
        if non_weight.contains(&token) || new_family.contains(&token) {
            continue;
        }
        new_family.push(token);
    }
    new_family.extend(non_weight.iter().copied());
    let mut tokens = v1_tokens.join(" ").replace("Regular Italic", "Italic");
    tokens = tokens.trim().to_string();
    if tokens.is_empty() {
        tokens = "Regular".to_string();
    }
    build_static_name_table(original, &new_family.join(" "), &tokens)
}

fn build_static_name_table(original: &NameTable, family_name: &str, style_name: &str) -> NameTable {
    let mut table = original.clone();
    table.records.retain(|rec| rec.platform_id != 1);
    let full_name = format!("{family_name} {style_name}");
    let ps_name = format!("{family_name}-{style_name}").replace(' ', "");
    let removed_ids: Vec<u16> =
        if ["Italic", "Bold Italic", "Bold", "Regular"].contains(&style_name) {
            table.rewrite_or_insert(1, family_name);
            table.rewrite_or_insert(2, style_name);
            table.rewrite_or_insert(4, &full_name);
            table.rewrite_or_insert(6, &ps_name);
            vec![16, 17, 21, 22]
        } else {
            let style_tokens: Vec<&str> = style_name.split_whitespace().collect();
            let family_tokens: Vec<&str> = family_name.split_whitespace().collect();
            let italic = style_tokens.contains(&"Italic");
            let additional: Vec<&str> = style_tokens
                .iter()
                .copied()
                .filter(|token| {
                    *token != "Regular" && *token != "Italic" && !family_tokens.contains(token)
                })
                .collect();
            let new_family: Vec<&str> = family_tokens
                .iter()
                .copied()
                .chain(additional.iter().copied())
                .collect();
            let new_style = if italic { "Italic" } else { "Regular" };
            table.rewrite_or_insert(1, &new_family.join(" "));
            table.rewrite_or_insert(2, new_style);
            table.rewrite_or_insert(4, &full_name);
            table.rewrite_or_insert(6, &ps_name);
            table.rewrite_or_insert(16, family_name);
            table.rewrite_or_insert(17, style_name);
            vec![21, 22]
        };
    let mut to_delete: Vec<usize> = Vec::new();
    for name_id in removed_ids {
        if let Some(index) = table.records.iter().position(|rec| {
            rec.name_id == name_id
                && rec.platform_id == 3
                && rec.encoding_id == 1
                && rec.language_id == 0x409
        }) {
            to_delete.push(index);
        }
    }
    to_delete.sort_unstable();
    for index in to_delete.into_iter().rev() {
        table.records.remove(index);
    }
    table
}

fn expected_build_name_table(font: &Font<'_>) -> Result<BuildResult, CheckError> {
    let original = name_table(font);
    let family_name = original
        .best_familyname()
        .unwrap_or_else(|| "Unknown".to_string());
    let style_name = original
        .best_subfamilyname()
        .unwrap_or_else(|| "Regular".to_string());
    let axes = font_axes(font)?;
    let nt = if font.has_table("fvar") {
        build_vf_name_table(&original, &family_name, &axes)
    } else {
        build_static_name_table_v1(&original, &family_name, &style_name)
    };
    let weight = gf_static_weight(&style_name)
        .or_else(|| font.os2().ok().flatten().map(|os2| os2.us_weight_class));
    Ok(BuildResult {
        name_table: nt,
        weight_class: weight,
    })
}

fn build_fvar_instances(nt: &NameTable, axes: &[FontAxisRec]) -> Vec<ExpectedInstance> {
    let style_name = nt
        .best_subfamilyname()
        .unwrap_or_else(|| "Regular".to_string());
    let particles = name_particles(axes);
    let mut axis_defaults: HashMap<String, f32> = HashMap::new();
    for (tag, particle) in &particles {
        axis_defaults.insert(tag.clone(), particle.value);
    }
    let italic_style = style_name.contains("Italic");
    let roman_and_italic =
        particle_get(&particles, "ital").is_some() || particle_get(&particles, "slnt").is_some();
    let mut fallbacks: BTreeMap<String, Vec<Fallback>> =
        registry_fallbacks(axes).into_iter().collect();
    if particle_get(&particles, "wght").is_none() {
        let wght = registry_axis("wght")
            .map(|axis| {
                axis.fallbacks
                    .iter()
                    .filter(|f| f.value == 400.0)
                    .take(1)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        fallbacks.insert("wght".to_string(), wght);
    }
    let wght_fallbacks = fallbacks.get("wght").cloned().unwrap_or_default();
    let min_ital = axes
        .iter()
        .find(|axis| axis.tag == "ital")
        .map(|axis| axis.min);
    let min_slnt = axes
        .iter()
        .find(|axis| axis.tag == "slnt")
        .map(|axis| axis.min);
    let italic_runs: Vec<bool> = if roman_and_italic {
        vec![false, true]
    } else if italic_style {
        vec![true]
    } else {
        vec![false]
    };
    let mut instances = Vec::new();
    for italic in italic_runs {
        for fallback in &wght_fallbacks {
            let mut name = fallback.name.clone();
            if italic {
                name.push_str(" Italic");
            }
            let name = name.replace("Regular Italic", "Italic");
            let mut coords = axis_defaults.clone();
            if particle_get(&particles, "wght").is_some() {
                coords.insert("wght".to_string(), fallback.value);
            }
            if italic {
                if let Some(min) = min_ital {
                    coords.insert("ital".to_string(), min);
                } else if let Some(min) = min_slnt {
                    coords.insert("slnt".to_string(), min);
                }
            }
            let mut values = BTreeMap::new();
            for axis in axes {
                let value = coords.get(&axis.tag).copied().unwrap_or(axis.default);
                values.insert(axis.tag.clone(), quantize_f32(value));
            }
            instances.push(ExpectedInstance {
                name,
                coords: values,
            });
        }
    }
    instances
}

fn build_stat_expected(
    nt: &NameTable,
    axes: &[FontAxisRec],
) -> BTreeMap<(String, String), SimpleAxisValue> {
    let family_name = nt
        .best_familyname()
        .unwrap_or_else(|| "New Font".to_string());
    let subfamily = nt
        .best_subfamilyname()
        .unwrap_or_else(|| "Regular".to_string());
    let fallbacks_in_fvar = registry_fallbacks(axes);
    let fallbacks_in_names = name_table_fallbacks(&family_name, &subfamily, axes);
    let mut records: Vec<String> = Vec::new();
    let mut values: HashMap<String, Vec<(String, SimpleAxisValue)>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (tag, fallbacks) in &fallbacks_in_fvar {
        let Some(registry_axis) = registry_axis(tag) else {
            continue;
        };
        seen.insert(tag.clone());
        records.push(tag.clone());
        let fallback_values: Vec<f32> = fallbacks.iter().map(|f| f.value).collect();
        for fallback in fallbacks {
            let flags = if fallback.value == registry_axis.default {
                0x2
            } else {
                0
            };
            let linked =
                linked_value(tag, fallback.value).filter(|value| fallback_values.contains(value));
            values.entry(tag.clone()).or_default().push((
                fallback.name.clone(),
                SimpleAxisValue {
                    flags,
                    value: quantize_f32(fallback.value),
                    linked_value: linked.map(quantize_f32),
                },
            ));
        }
    }
    for (tag, fallback) in &fallbacks_in_names {
        if seen.contains(tag) {
            continue;
        }
        seen.insert(tag.clone());
        records.push(tag.clone());
        let linked = linked_value(tag, fallback.value);
        values.entry(tag.clone()).or_default().push((
            fallback.name.clone(),
            SimpleAxisValue {
                flags: 0,
                value: quantize_f32(fallback.value),
                linked_value: linked.map(quantize_f32),
            },
        ));
    }
    let mut result = BTreeMap::new();
    for tag in records {
        if let Some(tag_values) = values.get(&tag) {
            for (name, value) in tag_values {
                result.insert((tag.clone(), name.clone()), value.clone());
            }
        }
    }
    result
}

fn stat_axis_values_current(
    font: &Font<'_>,
    nt: &NameTable,
    axes_to_check: &[&str],
) -> Option<BTreeMap<(String, String), SimpleAxisValue>> {
    if !font.has_table("STAT") {
        return None;
    }
    let stat = font.stat().ok().flatten()?;
    let axis_tags: Vec<String> = stat
        .design_axes
        .iter()
        .map(|axis| axis.tag.clone())
        .collect();
    let mut result = BTreeMap::new();
    for value in &stat.axis_values {
        if let AxisValue::Fixed {
            format,
            axis_index,
            flags,
            value_name_id,
            values,
        } = value
        {
            let Some(name) = first_name_string(nt, *value_name_id) else {
                continue;
            };
            let Some(axis) = axis_tags.get(*axis_index as usize) else {
                continue;
            };
            if !axes_to_check.contains(&axis.as_str()) {
                continue;
            }
            let raw = values.first().map(|(_, raw)| *raw).unwrap_or(0);
            let linked = if *format == 3 {
                values.get(1).map(|(_, raw)| fixed_f32(*raw))
            } else {
                None
            };
            result.insert(
                (axis.clone(), name),
                SimpleAxisValue {
                    flags: *flags,
                    value: fixed_f32(raw),
                    linked_value: linked,
                },
            );
        }
    }
    Some(result)
}

const AXES_TO_CHECK: [&str; 10] = [
    "CASL", "CRSV", "FILL", "FLAR", "MONO", "SOFT", "VOLM", "wdth", "wght", "WONK",
];

// ── markdown table (tabled Style::markdown) ────────────────────────────────

fn markdown_table(header: &[&str], rows: &[Vec<String>]) -> String {
    let columns = header.len();
    let mut widths = vec![0usize; columns];
    for (index, cell) in header.iter().enumerate() {
        widths[index] = cell.chars().count();
    }
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            if index < columns {
                let width = cell.chars().count();
                if width > widths[index] {
                    widths[index] = width;
                }
            }
        }
    }
    let format_row = |cells: &[String]| -> String {
        let padded: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let width = widths.get(index).copied().unwrap_or(0);
                let len = cell.chars().count();
                format!("{cell}{}", " ".repeat(width.saturating_sub(len)))
            })
            .collect();
        format!("| {} |", padded.join(" | "))
    };
    let header_cells: Vec<String> = header.iter().map(|cell| cell.to_string()).collect();
    let separator = format!(
        "|{}|",
        widths
            .iter()
            .map(|width| "-".repeat(width + 2))
            .collect::<Vec<_>>()
            .join("|")
    );
    let mut lines = vec![format_row(&header_cells), separator];
    for row in rows {
        lines.push(format_row(row));
    }
    lines.join("\n")
}

// ── outline geometry (read-fonts path walker + kurbo intersection) ─────────

#[derive(Clone, Copy, Debug)]
struct Pt {
    x: f32,
    y: f32,
    on: bool,
}

#[derive(Clone, Copy, Debug)]
enum Cmd {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

fn midpoint(a: Pt, b: Pt) -> Pt {
    Pt {
        x: ((f64::from(a.x) + f64::from(b.x)) / 2.0) as f32,
        y: ((f64::from(a.y) + f64::from(b.y)) / 2.0) as f32,
        on: false,
    }
}

enum PendingState {
    Empty,
    Quad(Pt),
    Cubic(Pt),
    TwoCubics(Pt, Pt),
}

fn emit_point(state: &mut PendingState, point: Pt, cubic: bool, commands: &mut Vec<Cmd>) -> bool {
    let kind = if point.on {
        0u8
    } else if cubic {
        2
    } else {
        1
    };
    match *state {
        PendingState::Empty => {
            if kind == 1 {
                *state = PendingState::Quad(point);
            } else if kind == 2 {
                *state = PendingState::Cubic(point);
            } else {
                commands.push(Cmd::Line(point.x, point.y));
            }
            true
        }
        PendingState::Quad(control) => {
            if kind == 1 {
                let implied = midpoint(control, point);
                commands.push(Cmd::Quad(control.x, control.y, implied.x, implied.y));
                *state = PendingState::Quad(point);
                true
            } else if kind == 2 {
                false
            } else {
                commands.push(Cmd::Quad(control.x, control.y, point.x, point.y));
                *state = PendingState::Empty;
                true
            }
        }
        PendingState::Cubic(control) => {
            if kind == 2 {
                *state = PendingState::TwoCubics(control, point);
                true
            } else {
                false
            }
        }
        PendingState::TwoCubics(c0, c1) => {
            if kind == 1 {
                false
            } else if kind == 2 {
                let implied = midpoint(c1, point);
                commands.push(Cmd::Curve(c0.x, c0.y, c1.x, c1.y, implied.x, implied.y));
                *state = PendingState::Cubic(point);
                true
            } else {
                commands.push(Cmd::Curve(c0.x, c0.y, c1.x, c1.y, point.x, point.y));
                *state = PendingState::Empty;
                true
            }
        }
    }
}

fn contour_commands(contour: &Contour) -> Vec<Cmd> {
    if contour.points.is_empty() {
        return Vec::new();
    }
    let cubic = contour.cubic;
    let points: Vec<Pt> = contour
        .points
        .iter()
        .map(|point: &Point| Pt {
            x: point.x as f32,
            y: point.y as f32,
            on: point.on_curve,
        })
        .collect();
    let len = points.len();
    let first = points[0];
    let (start, base, count) = if first.on {
        (first, 1usize, len - 1)
    } else {
        let last = points[len - 1];
        if last.on {
            (last, 0usize, len - 1)
        } else {
            (midpoint(last, first), 0usize, len)
        }
    };
    let mut commands = vec![Cmd::Move(start.x, start.y)];
    let mut state = PendingState::Empty;
    for offset in 0..count {
        let point = points[(base + offset) % len];
        if !emit_point(&mut state, point, cubic, &mut commands) {
            return Vec::new();
        }
    }
    if !matches!(state, PendingState::Empty) {
        let start_on = Pt {
            x: start.x,
            y: start.y,
            on: true,
        };
        if !emit_point(&mut state, start_on, cubic, &mut commands) {
            return Vec::new();
        }
    }
    commands.push(Cmd::Close);
    commands
}

fn outline_commands(outline: &GlyphOutline) -> Vec<Cmd> {
    let mut commands = Vec::new();
    for contour in &outline.contours {
        commands.extend(contour_commands(contour));
    }
    commands
}

#[derive(Clone, Copy, Debug)]
enum Seg {
    Line {
        p0: (f64, f64),
        p1: (f64, f64),
    },
    Quad {
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
    },
    Cubic {
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
        p3: (f64, f64),
    },
}

fn segments(commands: &[Cmd]) -> Vec<Seg> {
    let mut result = Vec::new();
    let mut current = (0.0f64, 0.0f64);
    let mut start = (0.0f64, 0.0f64);
    for command in commands {
        match command {
            Cmd::Move(x, y) => {
                start = (f64::from(*x), f64::from(*y));
                current = start;
            }
            Cmd::Line(x, y) => {
                let point = (f64::from(*x), f64::from(*y));
                result.push(Seg::Line {
                    p0: current,
                    p1: point,
                });
                current = point;
            }
            Cmd::Quad(cx, cy, x, y) => {
                let control = (f64::from(*cx), f64::from(*cy));
                let point = (f64::from(*x), f64::from(*y));
                result.push(Seg::Quad {
                    p0: current,
                    p1: control,
                    p2: point,
                });
                current = point;
            }
            Cmd::Curve(c1x, c1y, c2x, c2y, x, y) => {
                let c1 = (f64::from(*c1x), f64::from(*c1y));
                let c2 = (f64::from(*c2x), f64::from(*c2y));
                let point = (f64::from(*x), f64::from(*y));
                result.push(Seg::Cubic {
                    p0: current,
                    p1: c1,
                    p2: c2,
                    p3: point,
                });
                current = point;
            }
            Cmd::Close => {
                if current != start {
                    result.push(Seg::Line {
                        p0: current,
                        p1: start,
                    });
                }
            }
        }
    }
    result
}

fn x_delta(commands: &[Cmd]) -> f32 {
    let mut highest: Option<(f32, f32)> = None;
    let mut lowest: Option<(f32, f32)> = None;
    let mut update = |x: f32, y: f32| {
        if highest.is_none_or(|(_, hy)| y > hy) {
            highest = Some((x, y));
        }
        if lowest.is_none_or(|(_, ly)| y < ly) {
            lowest = Some((x, y));
        }
    };
    for command in commands {
        match command {
            Cmd::Move(x, y) | Cmd::Line(x, y) => update(*x, *y),
            Cmd::Quad(cx, cy, x, y) => {
                update(*cx, *cy);
                update(*x, *y);
            }
            Cmd::Curve(c1x, c1y, c2x, c2y, x, y) => {
                update(*c1x, *c1y);
                update(*c2x, *c2y);
                update(*x, *y);
            }
            Cmd::Close => {}
        }
    }
    match (highest, lowest) {
        (Some((hx, _)), Some((lx, _))) => (f64::from(hx) - f64::from(lx)) as f32,
        _ => 0.0,
    }
}

const EPSILON: f64 = 1e-9;

fn solve_quadratic(c0: f64, c1: f64, c2: f64) -> Vec<f64> {
    let mut result = Vec::new();
    let sc0 = c0 / c2;
    let sc1 = c1 / c2;
    if !(sc0.is_finite() && sc1.is_finite()) {
        let root = -c0 / c1;
        if root.is_finite() {
            result.push(root);
        } else if c0 == 0.0 && c1 == 0.0 {
            result.push(0.0);
        }
        return result;
    }
    let arg = sc1 * sc1 - 4.0 * sc0;
    let root1 = if !arg.is_finite() {
        -sc1
    } else if arg < 0.0 {
        return result;
    } else if arg == 0.0 {
        result.push(-0.5 * sc1);
        return result;
    } else {
        -0.5 * (sc1 + arg.sqrt().copysign(sc1))
    };
    let root2 = sc0 / root1;
    if root2.is_finite() {
        if root2 > root1 {
            result.push(root1);
            result.push(root2);
        } else {
            result.push(root2);
            result.push(root1);
        }
    } else {
        result.push(root1);
    }
    result
}

fn solve_cubic(c0: f64, c1: f64, c2: f64, c3: f64) -> Vec<f64> {
    let mut result = Vec::new();
    let c3_recip = 1.0 / c3;
    let onethird = 1.0 / 3.0;
    let scaled_c2 = c2 * (onethird * c3_recip);
    let scaled_c1 = c1 * (onethird * c3_recip);
    let scaled_c0 = c0 * c3_recip;
    if !(scaled_c0.is_finite() && scaled_c1.is_finite() && scaled_c2.is_finite()) {
        return solve_quadratic(c0, c1, c2);
    }
    let (c0, c1, c2) = (scaled_c0, scaled_c1, scaled_c2);
    let d0 = (-c2) * c2 + c1;
    let d1 = (-c1) * c2 + c0;
    let d2 = c2 * c0 - c1 * c1;
    let d = 4.0 * d0 * d2 - d1 * d1;
    let de = (-2.0 * c2) * d0 + d1;
    if d < 0.0 {
        let sq = (-0.25 * d).sqrt();
        let r = -0.5 * de;
        let t1 = (r + sq).cbrt() + (r - sq).cbrt();
        result.push(t1 - c2);
    } else if d == 0.0 {
        let t1 = (-d0).sqrt().copysign(de);
        result.push(t1 - c2);
        result.push(-2.0 * t1 - c2);
    } else {
        let th = d.sqrt().atan2(-de) * onethird;
        let (th_sin, th_cos) = th.sin_cos();
        let r0 = th_cos;
        let ss3 = th_sin * 3.0f64.sqrt();
        let r1 = 0.5 * (-th_cos + ss3);
        let r2 = 0.5 * (-th_cos - ss3);
        let t = 2.0 * (-d0).sqrt();
        result.push(t * r0 - c2);
        result.push(t * r1 - c2);
        result.push(t * r2 - c2);
    }
    result
}

fn segment_x_intersection(segment: &Seg, line_y: f64, x0: f64, x1: f64) -> Option<f64> {
    let dx = x1 - x0;
    let dy = 0.0f64;
    match *segment {
        Seg::Line { p0, p1 } => {
            let (lx0, ly0) = p0;
            let (lx1, ly1) = p1;
            let det = dx * (ly1 - ly0) - dy * (lx1 - lx0);
            if det.abs() < EPSILON {
                return None;
            }
            let t = (dx * (line_y - ly0) - dy * (x0 - lx0)) / det;
            if !(-EPSILON..=1.0 + EPSILON).contains(&t) {
                return None;
            }
            let u = ((lx0 - x0) * (ly1 - ly0) - (ly0 - line_y) * (lx1 - lx0)) / det;
            if !(0.0..=1.0).contains(&u) {
                return None;
            }
            Some(x0 + u * dx)
        }
        Seg::Quad { p0, p1, p2 } => {
            let (x_minus, y_minus) = p0;
            let (cx, cy) = p1;
            let (x_plus, y_plus) = p2;
            let px0 = x_minus;
            let px1 = 2.0 * cx - 2.0 * x_minus;
            let px2 = x_plus - 2.0 * cx + x_minus;
            let py0 = y_minus;
            let py1 = 2.0 * cy - 2.0 * y_minus;
            let py2 = y_plus - 2.0 * cy + y_minus;
            let c0 = dy * (px0 - x0) - dx * (py0 - line_y);
            let c1 = dy * px1 - dx * py1;
            let c2 = dy * px2 - dx * py2;
            let invlen2 = 1.0 / (dx * dx + dy * dy);
            for t in solve_quadratic(c0, c1, c2) {
                if !(-EPSILON..=1.0 + EPSILON).contains(&t) {
                    continue;
                }
                let x = px0 + t * px1 + t * t * px2;
                let y = py0 + t * py1 + t * t * py2;
                let u = ((x - x0) * dx + (y - line_y) * dy) * invlen2;
                if (0.0..=1.0).contains(&u) {
                    return Some(x0 + u * dx);
                }
            }
            None
        }
        Seg::Cubic { p0, p1, p2, p3 } => {
            let (x0c, y0c) = p0;
            let (c1x, c1y) = p1;
            let (c2x, c2y) = p2;
            let (x3, y3) = p3;
            let px0 = x0c;
            let px1 = 3.0 * c1x - 3.0 * x0c;
            let px2 = 3.0 * c2x - 6.0 * c1x + 3.0 * x0c;
            let px3 = x3 - 3.0 * c2x + 3.0 * c1x - x0c;
            let py0 = y0c;
            let py1 = 3.0 * c1y - 3.0 * y0c;
            let py2 = 3.0 * c2y - 6.0 * c1y + 3.0 * y0c;
            let py3 = y3 - 3.0 * c2y + 3.0 * c1y - y0c;
            let c0 = dy * (px0 - x0) - dx * (py0 - line_y);
            let c1 = dy * px1 - dx * py1;
            let c2 = dy * px2 - dx * py2;
            let c3 = dy * px3 - dx * py3;
            let invlen2 = 1.0 / (dx * dx + dy * dy);
            for t in solve_cubic(c0, c1, c2, c3) {
                if !(-EPSILON..=1.0 + EPSILON).contains(&t) {
                    continue;
                }
                let x = px0 + t * px1 + t * t * px2 + t * t * t * px3;
                let y = py0 + t * py1 + t * t * py2 + t * t * t * py3;
                let u = ((x - x0) * dx + (y - line_y) * dy) * invlen2;
                if (0.0..=1.0).contains(&u) {
                    return Some(x0 + u * dx);
                }
            }
            None
        }
    }
}

fn x_leftmost_intersection(segs: &[Seg], y: f32, xmin: f32, xmax: f32) -> Option<f32> {
    let mut y_adjust: f32 = 0.0;
    while y_adjust < 20.0 {
        let line_y = ((f64::from(y) + f64::from(y_adjust)) as f32) as f64;
        let x0 = ((f64::from(xmin) - 100.0) as f32) as f64;
        let x1 = ((f64::from(xmax) + 100.0) as f32) as f64;
        for segment in segs {
            if let Some(x) = segment_x_intersection(segment, line_y, x0, x1) {
                return Some(x as f32);
            }
        }
        y_adjust = (f64::from(y_adjust) + 2.0) as f32;
    }
    None
}

fn bounds_of_outline(outline: &GlyphOutline) -> Option<[f32; 4]> {
    let mut points = outline
        .contours
        .iter()
        .flat_map(|contour| contour.points.iter());
    let first = points.next()?;
    let mut xmin = first.x as f32;
    let mut xmax = xmin;
    let mut ymin = first.y as f32;
    let mut ymax = ymin;
    for point in points {
        let x = point.x as f32;
        let y = point.y as f32;
        if x < xmin {
            xmin = x;
        }
        if x > xmax {
            xmax = x;
        }
        if y < ymin {
            ymin = y;
        }
        if y > ymax {
            ymax = y;
        }
    }
    Some([xmin, ymin, xmax, ymax])
}

fn italic_angle_from_outline(outline: &GlyphOutline) -> Option<f32> {
    let commands = outline_commands(outline);
    let segs = segments(&commands);
    let bounds = bounds_of_outline(outline)?;
    if segs.is_empty() {
        return None;
    }
    let [x_min, y_min, x_max, y_max] = bounds;
    let span = (f64::from(y_max) - f64::from(y_min)) as f32;
    let inner_bottom = (f64::from(span) * f64::from(0.2f32)) as f32;
    let y_bottom = (f64::from(y_min) + f64::from(inner_bottom)) as f32;
    let inner_top = (f64::from(span) * f64::from(0.8f32)) as f32;
    let y_top = (f64::from(y_min) + f64::from(inner_top)) as f32;
    let bottom = x_leftmost_intersection(&segs, y_bottom, x_min, x_max)?;
    let top = x_leftmost_intersection(&segs, y_top, x_min, x_max)?;
    let x_d = (f64::from(top) - f64::from(bottom)) as f32;
    let y_d = (f64::from(y_top) - f64::from(y_bottom)) as f32;
    let atan = (f64::from(x_d).atan2(f64::from(y_d))) as f32;
    let degrees = (180.0f64 / std::f64::consts::PI) as f32;
    let angle = (f64::from(atan) * f64::from(degrees)) as f32;
    Some(-angle)
}

// ── glyph name (synthesised) ───────────────────────────────────────────────

fn glyph_name_synthesised(font: &Font<'_>, gid: u32) -> String {
    let num_glyphs = font
        .maxp()
        .ok()
        .flatten()
        .map(|maxp| u32::from(maxp.num_glyphs))
        .unwrap_or(0);
    if gid >= num_glyphs {
        return format!("glyph{gid}");
    }
    if let Ok(Some(post)) = font.post() {
        let names = post.glyph_names_raw();
        if !names.is_empty() {
            if let Some(bytes) = names.get(gid as usize) {
                if !bytes.is_empty() && bytes.iter().all(|b| *b < 0x80) {
                    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(63)]);
                    if !text.is_empty() {
                        return text.into_owned();
                    }
                }
            } else {
                return format!("glyph{gid}");
            }
        }
    }
    if font.has_table("CFF ") {
        if let Ok(Some(cff)) = font.cff() {
            if let Some(names) = cff.charset_glyph_names(0) {
                if let Some(Some(name)) = names.get(gid as usize) {
                    if !name.is_empty() && name.is_ascii() {
                        let cut = &name.as_bytes()[..name.len().min(63)];
                        if let Ok(text) = std::str::from_utf8(cut) {
                            if !text.is_empty() {
                                return text.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    format!("glyph{gid}")
}

// ── opentype/fsselection ───────────────────────────────────────────────────

pub fn opentype_fsselection(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "opentype/fsselection";
    if !font.has_table("OS/2") || !font.has_table("head") {
        return Ok(Vec::new());
    }
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let Some(head) = font.head().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let Some(style) = font_style(font) else {
        return Ok(Vec::new());
    };
    let flags = os2.fs_selection;
    let bold_seen = flags & 0x0020 != 0;
    let italic_seen = flags & 0x0001 != 0;
    let regular_seen = flags & 0x0040 != 0;
    let bold_expected = style == "Bold" || style == "BoldItalic";
    let italic_expected = style.contains("Italic");
    let regular_expected = !bold_expected && !italic_expected;
    let mut issues = Vec::new();
    for (seen, expected, label) in [
        (bold_seen, bold_expected, "Bold"),
        (italic_seen, italic_expected, "Italic"),
        (regular_seen, regular_expected, "Regular"),
    ] {
        if seen != expected {
            issues.push(error(
                code,
                format!("fsSelection {label} flag {seen} does not match font style {style}"),
                "OS/2.fsSelection",
            ));
        }
    }
    let mac = head.mac_style;
    let mac_bold = mac & 0x0001 != 0;
    let mac_italic = mac & 0x0002 != 0;
    for (seen, mac_flag, label) in [
        (bold_seen, mac_bold, "Bold"),
        (italic_seen, mac_italic, "Italic"),
    ] {
        if seen != mac_flag {
            issues.push(error(
                code,
                format!("fsSelection {label} flag {seen} does not match macStyle {mac_flag} flag"),
                "OS/2.fsSelection",
            ));
        }
    }
    Ok(issues)
}

// ── opentype/mac_style ─────────────────────────────────────────────────────

pub fn opentype_mac_style(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "opentype/mac_style";
    if !font.has_table("head") {
        return Ok(Vec::new());
    }
    let Some(head) = font.head().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let Some(style) = font_style(font) else {
        return Ok(Vec::new());
    };
    let bold = style == "Bold" || style == "BoldItalic";
    let italic = style.contains("Italic");
    let bits = head.mac_style;
    let bold_flag = bits & 0x0001 != 0;
    let italic_flag = bits & 0x0002 != 0;
    let mut issues = Vec::new();
    if bold_flag != bold {
        issues.push(error(
            code,
            format!("macStyle bold flag {bold_flag} does not match font style {style}"),
            "head.macStyle",
        ));
    }
    if italic_flag != italic {
        issues.push(error(
            code,
            format!("macStyle italic flag {italic_flag} does not match font style {italic}"),
            "head.macStyle",
        ));
    }
    Ok(issues)
}

// ── opentype/italic_angle ──────────────────────────────────────────────────

fn outline_for_glyph(outlines: Option<&Outlines<'_>>, gid: u32) -> Option<GlyphOutline> {
    let outlines = outlines?;
    match outlines.decode_points(gid as usize) {
        Ok(Some(outline)) if outline.contours.iter().any(|c| !c.points.is_empty()) => Some(outline),
        _ => None,
    }
}

fn outline_is_zero_bounds(bounds: [f32; 4]) -> bool {
    bounds.iter().all(|value| *value == 0.0)
}

pub fn opentype_italic_angle(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "opentype/italic_angle";
    if !font.has_table("post") {
        return Ok(Vec::new());
    }
    let Some(post) = font.post().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let value = fixed_f32(post.italic_angle_raw);
    let mappings: HashMap<u32, u32> = if font.has_table("cmap") {
        match font.cmap().map_err(check_error)? {
            Some(cmap) => cmap.mappings().into_iter().collect(),
            None => HashMap::new(),
        }
    } else {
        HashMap::new()
    };
    let gids: Vec<u32> = [0x7cu32, 0x5b, 0x48, 0x49]
        .iter()
        .filter_map(|cp| mappings.get(cp).copied())
        .collect();
    let outlines = font.outlines().ok().flatten();
    let decoded: Vec<Option<GlyphOutline>> = gids
        .iter()
        .map(|gid| outline_for_glyph(outlines.as_ref(), *gid))
        .collect();
    let bad_gids: Vec<u32> = gids
        .iter()
        .zip(&decoded)
        .filter(|(_, outline)| outline.is_none())
        .map(|(gid, _)| *gid)
        .collect();

    let mut calculated: Option<f32> = None;
    for outline in decoded.iter().flatten() {
        let Some(bounds) = bounds_of_outline(outline) else {
            continue;
        };
        if outline_is_zero_bounds(bounds) {
            continue;
        }
        if let Some(angle) = italic_angle_from_outline(outline) {
            calculated = Some(angle);
            break;
        }
    }

    let mut issues = Vec::new();
    match calculated {
        Some(calculated) => {
            if calculated < 0.1 && value > 0.0 {
                issues.push(warning(
                    code,
                    format!(
                        "The value of post.italicAngle is positive, which is likely a mistake and should become negative for right-leaning Italics.\npost.italicAngle: {value}\nangle calculated from outlines: {calculated:.1}"
                    ),
                    "post.italicAngle",
                ));
            }
            if calculated > 0.1 && value < 0.0 {
                issues.push(warning(
                    code,
                    format!(
                        "The value of post.italicAngle is negative, which is likely a mistake and should become positive for left-leaning Italics.\npost.italicAngle: {value}\nangle calculated from outlines: {calculated:.1}"
                    ),
                    "post.italicAngle",
                ));
            }
        }
        None => {
            if value > 0.0 {
                issues.push(warning(
                    code,
                    "The value of post.italicAngle is positive, which is likely a mistake and should become negative for right-leaning Italics. If this font is left-leaning, ignore this warning",
                    "post.italicAngle",
                ));
            }
        }
    }
    if value.abs() > 90.0 {
        issues.push(error(
            code,
            "The value of post.italicAngle is over 90°, which is surely a mistake.",
            "post.italicAngle",
        ));
    }
    if value.abs() > 30.0 {
        issues.push(warning(
            code,
            format!(
                "The value of post.italicAngle ({value}) is very high (over -30° or 30°, and should be confirmed."
            ),
            "post.italicAngle",
        ));
    } else if value.abs() > 20.0 {
        issues.push(warning(
            code,
            format!(
                "The value of post.italicAngle ({value}) seem very high (over -20° or 20°, and should be confirmed."
            ),
            "post.italicAngle",
        ));
    }
    if let Some(style) = font_style(font) {
        if style.contains("Italic") {
            if value == 0.0 {
                issues.push(error(
                    code,
                    "Font is italic, so post.italicAngle should be non-zero.",
                    "post.italicAngle",
                ));
            }
        } else if value != 0.0 {
            issues.push(error(
                code,
                "Font is not italic, so post.italicAngle should equal to zero.",
                "post.italicAngle",
            ));
        }
    }
    if !bad_gids.is_empty() {
        let names: Vec<String> = bad_gids
            .iter()
            .map(|gid| glyph_name_synthesised(font, *gid))
            .collect();
        let mut bullets: Vec<String> = names
            .iter()
            .take(9)
            .map(|name| format!("* {name}"))
            .collect();
        let remainder = names.len().saturating_sub(9);
        if remainder > 0 {
            bullets.push(format!("... and {remainder} others"));
        }
        issues.push(warning(
            code,
            format!(
                "The following glyphs were present but did not contain any outlines:\n\n{}",
                bullets.join("\n")
            ),
            "post.italicAngle",
        ));
    }
    Ok(issues)
}

// ── opentype/slant_direction ───────────────────────────────────────────────

fn x_delta_at(font: &Font<'_>, gid: u32, slnt: f32) -> Option<f32> {
    let coords: [([u8; 4], f64); 1] = [(*b"slnt", f64::from(slnt))];
    let bytes = crate::instance::instance(font.sfnt_bytes(), &coords).ok()?;
    let instance = Font::load(
        &bytes,
        0,
        Options {
            mode: LoadingMode::Full,
            lazy: false,
        },
    )
    .ok()?;
    let outlines = instance.outlines().ok().flatten()?;
    let outline = outline_for_glyph(Some(&outlines), gid)?;
    let commands = outline_commands(&outline);
    Some(x_delta(&commands))
}

pub fn opentype_slant_direction(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "opentype/slant_direction";
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let Some(slnt) = fvar.axes.iter().find(|axis| axis.tag == "slnt") else {
        return Ok(Vec::new());
    };
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let mappings: HashMap<u32, u32> = cmap.mappings().into_iter().collect();
    let Some(&h_gid) = mappings.get(&0x48) else {
        return Ok(Vec::new());
    };
    let slnt_min = fixed_f32(slnt.min_value_raw);
    let slnt_max = fixed_f32(slnt.max_value_raw);
    let (Some(min_delta), Some(max_delta)) = (
        x_delta_at(font, h_gid, slnt_min),
        x_delta_at(font, h_gid, slnt_max),
    ) else {
        return Ok(Vec::new());
    };
    if min_delta > max_delta {
        return Ok(Vec::new());
    }
    Ok(vec![error(
        code,
        "The right-leaning glyphs have a positive 'slnt' axis value, which is likely a mistake. It needs to be negative to lean rightwards.",
        "fvar.axes.slnt",
    )])
}

// ── adobefonts/STAT_strings ────────────────────────────────────────────────

pub fn adobefonts_stat_strings(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "adobefonts/STAT_strings";
    if !font.has_table("STAT") {
        return Ok(Vec::new());
    }
    let Some(stat) = font.stat().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let axes: Vec<String> = stat
        .design_axes
        .iter()
        .map(|axis| axis.tag.clone())
        .collect();
    let ital_pos = axes.iter().position(|tag| tag == "ital");
    let slnt_pos = axes.iter().position(|tag| tag == "slnt");
    let mut name_ids: BTreeSet<u16> = BTreeSet::new();
    for value in &stat.axis_values {
        match value {
            AxisValue::Fixed {
                axis_index,
                value_name_id,
                ..
            } => {
                let index = Some(*axis_index as usize);
                if index != ital_pos && index != slnt_pos {
                    name_ids.insert(*value_name_id);
                }
            }
            AxisValue::Multi {
                value_name_id,
                axis_values,
                ..
            } => {
                for (axis_index, _) in axis_values {
                    let index = Some(*axis_index as usize);
                    if index != ital_pos && index != slnt_pos {
                        name_ids.insert(*value_name_id);
                    }
                }
            }
            AxisValue::Unsupported { .. } => {}
        }
    }
    let nt = name_table(font);
    let mut problems: Vec<String> = name_ids
        .into_iter()
        .filter(|name_id| {
            name_strings(&nt, *name_id)
                .iter()
                .any(|string| string.to_lowercase().contains("italic"))
        })
        .map(|name_id| name_id.to_string())
        .collect();
    problems.sort();
    if problems.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![error(
        code,
        format!(
            "The following AxisValue entries on the STAT table should not contain \"Italic\": {}",
            problems.join(", ")
        ),
        "STAT.axisValues",
    )])
}

// ── googlefonts/STAT/axisregistry ──────────────────────────────────────────

fn process_axis(
    issues: &mut Vec<Issue>,
    nt: &NameTable,
    axes: &[String],
    axis_index: u16,
    axis_value: f32,
    name_id: u16,
) -> Result<(), CheckError> {
    let code = "googlefonts/STAT/axisregistry";
    let Some(axis) = axes.get(axis_index as usize) else {
        return Err(CheckError::new(
            "RuntimeError",
            "Axis not found in STAT table",
        ));
    };
    if axis == "MORF" {
        return Ok(());
    }
    let Some(entry) = registry_axis(axis) else {
        return Ok(());
    };
    let Some(name_entry) = first_name_string(nt, name_id) else {
        return Err(CheckError::new(
            "RuntimeError",
            "Name reference in STAT table not found in name table",
        ));
    };
    let normalized = normalize_name(&name_entry);
    let mut expected: Vec<(String, f32)> = Vec::new();
    for fallback in &entry.fallbacks {
        let key = normalize_name(&fallback.name);
        if let Some(existing) = expected.iter_mut().find(|(existing, _)| *existing == key) {
            existing.1 = fallback.value;
        } else {
            expected.push((key, fallback.value));
        }
    }
    if let Some((_, expected_value)) = expected.iter().find(|(key, _)| *key == normalized) {
        let expected_value = *expected_value;
        if axis_value != expected_value {
            issues.push(error(
                code,
                format!(
                    "Axis Value for '{axis}':'{name_entry}' is expected to be '{expected_value}' but this font has '{axis_value}'."
                ),
                "STAT.axisValues",
            ));
        }
    } else {
        let expected_names = expected
            .iter()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>()
            .join(", ");
        issues.push(error(
            code,
            format!(
                "On the font variation axis '{axis}', the name '{name_entry}' is not among the expected ones ({expected_names}) according to the Google Fonts Axis Registry."
            ),
            "STAT.axisValues",
        ));
    }
    Ok(())
}

pub fn googlefonts_stat_axisregistry(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "googlefonts/STAT/axisregistry";
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let missing_stat = || vec![error(code, "Font is missing STAT table.", "STAT")];
    let Some(stat) = font.stat().ok().flatten() else {
        return Ok(missing_stat());
    };
    if stat.axis_value_count == 0 || stat.axis_value_offsets == 0 {
        return Ok(vec![error(
            code,
            "STAT table is missing Axis Value Records",
            "STAT.axisValues",
        )]);
    }
    let axes: Vec<String> = stat
        .design_axes
        .iter()
        .map(|axis| axis.tag.clone())
        .collect();
    let nt = name_table(font);
    let mut issues = Vec::new();
    let mut format4_entries = false;
    for value in &stat.axis_values {
        match value {
            AxisValue::Multi {
                value_name_id,
                axis_values,
                ..
            } => {
                let mut coords = Vec::new();
                for (axis_index, raw) in axis_values {
                    let Some(axis) = axes.get(*axis_index as usize) else {
                        return Err(CheckError::new(
                            "RuntimeError",
                            "Axis not found in STAT table",
                        ));
                    };
                    coords.push(format!("{axis}:{}", f64::from(*raw) / 65_536.0));
                }
                let coords = coords.join(", ");
                let Some(name) = first_name_string(&nt, *value_name_id) else {
                    return Err(CheckError::new(
                        "RuntimeError",
                        "Name reference in STAT table not found in name table",
                    ));
                };
                format4_entries = true;
                issues.push(info(
                    code,
                    format!("'{name}' at ({coords})"),
                    "STAT.axisValues",
                ));
            }
            AxisValue::Fixed {
                format,
                axis_index,
                value_name_id,
                values,
                ..
            } if (1..=3).contains(format) => {
                let raw = values.first().map(|(_, raw)| *raw).unwrap_or(0);
                process_axis(
                    &mut issues,
                    &nt,
                    &axes,
                    *axis_index,
                    fixed_f32(raw),
                    *value_name_id,
                )?;
            }
            AxisValue::Fixed { .. } => {}
            AxisValue::Unsupported { .. } => {}
        }
    }
    if format4_entries {
        issues.push(info(
            code,
            "The GF Axis Registry does not currently contain fallback names for the combination of values for more than a single axis, which is what these 'format 4' entries are designed to describe, so this check will ignore them for now.",
            "STAT.axisValues",
        ));
    }
    Ok(issues)
}

// ── googlefonts/STAT/compulsory_axis_values ────────────────────────────────

fn value_or_na(value: Option<&SimpleAxisValue>) -> String {
    match value {
        Some(entry) => format!("{}", entry.value),
        None => "N/A".to_string(),
    }
}

fn linked_or_na(value: Option<&SimpleAxisValue>) -> String {
    match value.and_then(|entry| entry.linked_value) {
        Some(linked) => format!("{linked}"),
        None => "N/A".to_string(),
    }
}

pub fn googlefonts_stat_compulsory_axis_values(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "googlefonts/STAT/compulsory_axis_values";
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let axes = font_axes(font)?;
    let nt = name_table(font);
    let Some(current) = stat_axis_values_current(font, &nt, &AXES_TO_CHECK) else {
        return Ok(Vec::new());
    };
    let build = expected_build_name_table(font)?;
    let expected: BTreeMap<(String, String), SimpleAxisValue> =
        build_stat_expected(&build.name_table, &axes)
            .into_iter()
            .filter(|((axis, _), _)| AXES_TO_CHECK.contains(&axis.as_str()))
            .collect();
    let keys: BTreeSet<(String, String)> = current.keys().chain(expected.keys()).cloned().collect();
    let rows: Vec<Vec<String>> = keys
        .iter()
        .map(|(axis, name)| {
            let current_value = current.get(&(axis.clone(), name.clone()));
            let expected_value = expected.get(&(axis.clone(), name.clone()));
            vec![
                name.clone(),
                axis.clone(),
                value_or_na(current_value),
                value_or_na(expected_value),
                current_value
                    .map(|value| value.flags.to_string())
                    .unwrap_or_else(|| "N/A".to_string()),
                expected_value
                    .map(|value| value.flags.to_string())
                    .unwrap_or_else(|| "N/A".to_string()),
                linked_or_na(current_value),
                linked_or_na(expected_value),
            ]
        })
        .collect();
    let missing_italic_av = !rows.iter().any(|row| row[0].contains("Italic"));
    let fvar = font.fvar().map_err(check_error)?;
    let is_italic = fvar
        .map(|fvar| fvar.axes.iter().any(|axis| axis.tag == "ital"))
        .unwrap_or(false);
    let mut issues = Vec::new();
    if is_italic && missing_italic_av {
        issues.push(error(code, "Italic Axis Value missing.", "STAT.axisValues"));
    }
    if current != expected {
        let header = [
            "Name",
            "Axis",
            "Current Value",
            "Expected Value",
            "Current Flags",
            "Expected Flags",
            "Current Linked Value",
            "Expected Linked Value",
        ];
        let table = markdown_table(&header, &rows);
        issues.push(error(
            code,
            format!("Compulsory STAT Axis Values are incorrect:\n\n{table}\n\n"),
            "STAT.axisValues",
        ));
    }
    Ok(issues)
}

// ── googlefonts/metadata/valid_nameid25 ────────────────────────────────────

pub fn googlefonts_metadata_valid_nameid25(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "googlefonts/metadata/valid_nameid25";
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(style) = font_style(font) else {
        return Ok(Vec::new());
    };
    if !style.contains("Italic") {
        return Ok(Vec::new());
    }
    let nt = name_table(font);
    let mut issues = Vec::new();
    for name in name_strings(&nt, 25) {
        if !name.ends_with("Italic") {
            issues.push(error(
                code,
                "Name ID 25 must end with \"Italic\" for Italic fonts.",
                "name.nameID.25",
            ));
        }
        if name.contains(' ') {
            issues.push(error(
                code,
                "Name ID 25 must not contain spaces.",
                "name.nameID.25",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/fvar_instances ─────────────────────────────────────────────

struct OrderedMap<V> {
    entries: Vec<(String, V)>,
    index: HashMap<String, usize>,
}

impl<V> OrderedMap<V> {
    fn new() -> Self {
        OrderedMap {
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn insert(&mut self, key: String, value: V) {
        if let Some(&position) = self.index.get(&key) {
            self.entries[position].1 = value;
        } else {
            self.index.insert(key.clone(), self.entries.len());
            self.entries.push((key, value));
        }
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(key, _)| key)
    }

    fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.index
            .get(key)
            .map(|&position| &self.entries[position].1)
    }

    fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }
}

fn format_coords(coords: &BTreeMap<String, f32>) -> String {
    coords
        .iter()
        .map(|(tag, value)| format!("{tag}={value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn googlefonts_fvar_instances(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let code = "googlefonts/fvar_instances";
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let axes = font_axes(font)?;
    if axes.iter().any(|axis| axis.tag == "MORF") {
        return Ok(Vec::new());
    }
    let nt = name_table(font);
    let mut current: OrderedMap<BTreeMap<String, f32>> = OrderedMap::new();
    for instance in &fvar.instances {
        let name =
            english_or_first_string(&nt, instance.name_id).unwrap_or_else(|| "Unnamed".to_string());
        let mut coords = BTreeMap::new();
        for (index, raw) in instance.coordinates_raw.iter().enumerate() {
            if let Some(axis) = axes.get(index) {
                coords.insert(axis.tag.clone(), fixed_f32(*raw));
            }
        }
        current.insert(name, coords);
    }
    let build = expected_build_name_table(font)?;
    let expected_list = build_fvar_instances(&build.name_table, &axes);
    let mut expected: OrderedMap<BTreeMap<String, f32>> = OrderedMap::new();
    for instance in expected_list {
        expected.insert(instance.name, instance.coords);
    }

    let mut done: HashSet<String> = HashSet::new();
    struct Row {
        name: String,
        current: Option<String>,
        expected: Option<String>,
    }
    let mut rows: Vec<Row> = Vec::new();
    for name in current.keys().chain(expected.keys()) {
        if !done.insert(name.clone()) {
            continue;
        }
        rows.push(Row {
            name: name.clone(),
            current: current.get(name).map(format_coords),
            expected: expected.get(name).map(format_coords),
        });
    }
    rows.sort_by(|a, b| a.expected.cmp(&b.expected));

    let expected_names: Vec<String> = expected.keys().cloned().collect();
    let current_names: Vec<String> = current.keys().cloned().collect();
    let missing_names: Vec<&String> = expected_names
        .iter()
        .filter(|name| !current.contains_key(name))
        .collect();
    let new_names: Vec<&String> = current_names
        .iter()
        .filter(|name| !expected.contains_key(name))
        .collect();
    let same_names: Vec<&String> = current_names
        .iter()
        .filter(|name| expected.contains_key(name))
        .collect();
    let wght_wrong = expected.values().all(|coords| coords.contains_key("wght"))
        && same_names.iter().any(|name| {
            let current_coords = current.get(name).expect("same name is in current");
            let expected_coords = expected.get(name).expect("same name is in expected");
            current_coords.get("wght") != expected_coords.get("wght")
        });

    let md_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.name.clone(),
                row.current.clone().unwrap_or_else(|| "N/A".to_string()),
                row.expected.clone().unwrap_or_else(|| "N/A".to_string()),
            ]
        })
        .collect();
    let table = markdown_table(&["Name", "current", "expected"], &md_rows);
    if wght_wrong || !missing_names.is_empty() || !new_names.is_empty() {
        let mut hints = Vec::new();
        if !missing_names.is_empty() {
            hints.push("- Add missing instances");
        }
        if !new_names.is_empty() {
            hints.push("- Delete additional instances");
        }
        if wght_wrong {
            hints.push("- wght coordinates are wrong for some instances");
        }
        Ok(vec![error(
            code,
            format!(
                "fvar instances are incorrect:\n\n{}\n\n{table}\n\n",
                hints.join("\n")
            ),
            "fvar.instances",
        )])
    } else if same_names.iter().any(|name| {
        let current_coords = current.get(name);
        let expected_coords = expected.get(name);
        current_coords != expected_coords
    }) {
        Ok(vec![warning(
            code,
            format!(
                "fvar instance coordinates for non-wght axes are not the same as the fvar defaults. This may be intentional so please check with the font author:\n\n{table}\n\n"
            ),
            "fvar.instances",
        )])
    } else {
        Ok(Vec::new())
    }
}

// ── googlefonts/weightclass ────────────────────────────────────────────────

fn weight_mismatch(style_name: &str, expected: u16, value: u16) -> Issue {
    error(
        "googlefonts/weightclass",
        format!(
            "Best SubFamily name is '{style_name}'. Expected OS/2 usWeightClass is {expected}, got {value}."
        ),
        "OS/2.usWeightClass",
    )
}

pub fn googlefonts_weightclass(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("OS/2") {
        return Ok(Vec::new());
    }
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(Vec::new());
    };
    let value = os2.us_weight_class;
    let build = expected_build_name_table(font)?;
    let Some(expected) = build.weight_class else {
        return Ok(Vec::new());
    };
    let nt = name_table(font);
    let style_name = nt
        .best_subfamilyname()
        .unwrap_or_else(|| "Regular".to_string());
    let is_variable = font.has_table("fvar");
    let is_true_type = font.has_table("glyf");
    let mut issues = Vec::new();
    if is_variable {
        if value != expected {
            issues.push(weight_mismatch(&style_name, expected, value));
        }
    } else if style_name.contains("Thin") {
        if is_true_type && ![100, 250].contains(&value) {
            issues.push(weight_mismatch(&style_name, expected, value));
        }
        if !is_true_type && value != 250 {
            issues.push(weight_mismatch(&style_name, 250, value));
        }
    } else if style_name.contains("ExtraLight") {
        if is_true_type && ![200, 275].contains(&value) {
            issues.push(weight_mismatch(&style_name, expected, value));
        }
        if !is_true_type && value != 275 {
            issues.push(weight_mismatch(&style_name, 275, value));
        }
    } else if value != expected {
        issues.push(weight_mismatch(&style_name, expected, value));
    }
    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_registry_data_parses() {
        let wght = registry_axis("wght").expect("wght registered");
        assert_eq!(wght.display_name, "Weight");
        assert_eq!((wght.min, wght.max, wght.default), (1.0, 1000.0, 400.0));
        assert_eq!(wght.fallbacks.len(), 9);
        assert_eq!(wght.fallbacks[0].name, "Thin");
        assert_eq!(wght.fallbacks[0].value, 100.0);
        assert!(registry_axis("opsz").is_some());
        assert!(axis_order().last().is_some_and(|t| t == "slnt"));
    }

    #[test]
    fn fallback_lookup_is_tag_order() {
        let (tag, fallback) = get_fallback("Regular").expect("Regular fallback");
        assert_eq!(tag, "wght");
        assert_eq!(fallback.value, 400.0);
        let (tag, fallback) = get_fallback("Italic").expect("Italic fallback");
        assert_eq!(tag, "ital");
        assert_eq!(fallback.value, 1.0);
        assert!(get_fallback("NotAName").is_none());
    }

    #[test]
    fn name_particles_defaults() {
        let axes = vec![
            FontAxisRec {
                tag: "wght".into(),
                min: 100.0,
                max: 900.0,
                default: 400.0,
                name_id: 0,
            },
            FontAxisRec {
                tag: "opsz".into(),
                min: 5.0,
                max: 1200.0,
                default: 14.0,
                name_id: 0,
            },
        ];
        let particles = name_particles(&axes);
        let wght = particle_get(&particles, "wght").unwrap();
        assert_eq!(wght.name.as_deref(), Some("Regular"));
        assert!(!wght.elided);
        let opsz = particle_get(&particles, "opsz").unwrap();
        assert_eq!(opsz.name.as_deref(), Some("14pt"));
        assert!(opsz.elided);
    }

    #[test]
    fn markdown_table_matches_tabled_style() {
        let table = markdown_table(
            &["Name", "value"],
            &[vec!["Thin".to_string(), "100".to_string()]],
        );
        assert_eq!(
            table,
            "| Name | value |\n|------|-------|\n| Thin | 100   |"
        );
    }

    #[test]
    fn fixed_helpers_round_trip() {
        assert_eq!(fixed_f32(400 * 65536), 400.0);
        assert_eq!(fixed_f32(87 * 65536 + 32768), 87.5);
        assert_eq!(quantize_f32(87.5), 87.5);
    }

    #[test]
    fn italic_angle_matches_expected_styles_on_seed_font() {
        let bytes = include_bytes!("../../../../fuzz/seeds/capped-MonaSansVFwdthwghtopszital.ttf");
        let font = Font::load(bytes, 0, Options::default()).unwrap();
        // Mona Sans VF has no slnt axis.
        assert!(opentype_slant_direction(&font).unwrap().is_empty());
    }
}
