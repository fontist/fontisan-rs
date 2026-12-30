//! Fontspector parity wave 21: `suspicious_sidebearings`, `tabular_kerning`,
//! `hinting_impact`, `freetype_rasterizer`, `interpolation_issues` and
//! `varfont/duplexed_axis_reflow`.
//!
//! Every helper reads raw table bytes exactly as the Ruby
//! `Fontisan::Audit::Wave21Support` module does, so both engines run the same
//! algorithm and produce identical issues (message, severity, location and
//! order).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::audit::ruby::float_to_s;
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::Font;

// ── binary readers ─────────────────────────────────────────────────────────

fn bytes_at(data: &[u8], off: usize, len: usize) -> Option<&[u8]> {
    let end = off.checked_add(len)?;
    if end > data.len() {
        None
    } else {
        Some(&data[off..end])
    }
}

fn u8_at(data: &[u8], off: usize) -> Option<u8> {
    data.get(off).copied()
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    let b = bytes_at(data, off, 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(data: &[u8], off: usize) -> Option<i16> {
    let b = bytes_at(data, off, 2)?;
    Some(i16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let b = bytes_at(data, off, 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn i32_at(data: &[u8], off: usize) -> Option<i32> {
    let b = bytes_at(data, off, 4)?;
    Some(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn popcount(value: u32) -> u32 {
    let mut count = 0;
    let mut x = value;
    while x > 0 {
        count += x & 1;
        x >>= 1;
    }
    count
}

fn tag_string(raw: &[u8]) -> String {
    raw.iter()
        .map(|&byte| {
            if (0x20..=0x7E).contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("{{0x{byte:02X}}}")
            }
        })
        .collect()
}

fn table_data<'a>(font: &'a Font<'_>, tag: &str) -> Option<&'a [u8]> {
    if !font.has_table(tag) {
        return None;
    }
    font.table_data(tag)
}

// ── formatting ─────────────────────────────────────────────────────────────

fn format_number(value: f64) -> String {
    if value == (value as i64) as f64 {
        (value as i64).to_string()
    } else {
        float_to_s(value)
    }
}

fn format_fixed(value: f64, scale: i64) -> (bool, u64, u64) {
    let scaled = (value * scale as f64).round() as i64;
    let negative = scaled < 0;
    let magnitude = scaled.unsigned_abs();
    let scale = scale as u64;
    (negative, magnitude / scale, magnitude % scale)
}

fn format_2(value: f64) -> String {
    let (negative, whole, fraction) = format_fixed(value, 100);
    format!(
        "{}{}.{:02}",
        if negative { "-" } else { "" },
        whole,
        fraction
    )
}

fn format_1(value: f64) -> String {
    let (negative, whole, fraction) = format_fixed(value, 10);
    format!("{}{}.{}", if negative { "-" } else { "" }, whole, fraction)
}

fn bullet_list(items: &[String]) -> String {
    let first: Vec<String> = items
        .iter()
        .take(9)
        .map(|item| format!("* {item}"))
        .collect();
    let mut lines = first;
    let remainder = items.len().saturating_sub(lines.len());
    if remainder > 0 {
        lines.push(format!("... and {remainder} others"));
    }
    lines.join("\n")
}

// ── glyph names (skrifa's GlyphNames, matching the Ruby GlyphNames table) ──

const POST_V1: u32 = 0x0001_0000;
const POST_V2: u32 = 0x0002_0000;

fn truncate63(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let cut = &bytes[..bytes.len().min(63)];
    match std::str::from_utf8(cut) {
        Ok(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    }
}

fn normalize_post_name(name: Option<String>) -> Option<String> {
    let name = name?;
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    truncate63(&name)
}

fn post_lookup_name(post: &crate::sfnt::Post, gid: usize) -> Option<String> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(gid)
            .map(|s| (*s).to_string());
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if gid >= num_names {
        return None;
    }
    let data = &post.remaining_data;
    let index_bytes = data.get(gid * 2..gid * 2 + 2)?;
    let index = usize::from(u16::from_be_bytes([index_bytes[0], index_bytes[1]]));
    if index < 258 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(index)
            .map(|s| (*s).to_string());
    }
    let target = index - 258;
    let mut pos = num_names * 2;
    for _ in 0..target {
        let len = usize::from(*data.get(pos)?);
        pos = pos.checked_add(1 + len)?;
        if pos > data.len() {
            return None;
        }
    }
    let len = usize::from(*data.get(pos)?);
    let bytes = data.get(pos + 1..pos + 1 + len)?;
    if !bytes.is_ascii() {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn post_glyph_names(post: &crate::sfnt::Post) -> Option<(Vec<Option<String>>, Vec<u32>)> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        let names: Vec<Option<String>> = crate::sfnt::standard_names::STANDARD_NAMES
            .iter()
            .map(|s| Some((*s).to_string()))
            .collect();
        let named: Vec<u32> = (0..names.len() as u32).collect();
        return Some((names, named));
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if num_names == 0 {
        return None;
    }
    let mut names = Vec::with_capacity(num_names);
    let mut named = Vec::new();
    for gid in 0..num_names {
        let raw_name = post_lookup_name(post, gid);
        if raw_name.is_some() {
            named.push(gid as u32);
        }
        names.push(normalize_post_name(raw_name));
    }
    Some((names, named))
}

enum GlyphNameSource {
    Names(Vec<Option<String>>),
    Synthesized,
}

struct GlyphNameTable {
    source: GlyphNameSource,
    num_glyphs: u32,
}

impl GlyphNameTable {
    fn new(font: &Font<'_>) -> Self {
        let num_glyphs = font
            .maxp()
            .ok()
            .flatten()
            .map(|m| u32::from(m.num_glyphs))
            .unwrap_or(0);
        if let Ok(Some(post)) = font.post() {
            if let Some((names, _named)) = post_glyph_names(&post) {
                return Self {
                    source: GlyphNameSource::Names(names),
                    num_glyphs,
                };
            }
        }
        if font.has_table("CFF ") {
            if let Ok(Some(cff)) = font.cff() {
                if let Some(raw_names) = cff.charset_glyph_names(0) {
                    let names: Vec<Option<String>> = raw_names
                        .into_iter()
                        .map(|name| {
                            let name = name?;
                            if name.is_empty() {
                                None
                            } else {
                                truncate63(&name)
                            }
                        })
                        .collect();
                    return Self {
                        source: GlyphNameSource::Names(names),
                        num_glyphs,
                    };
                }
            }
        }
        Self {
            source: GlyphNameSource::Synthesized,
            num_glyphs,
        }
    }

    fn name_or_glyph(&self, gid: u32) -> String {
        if gid >= self.num_glyphs {
            return format!("glyph{gid}");
        }
        if let GlyphNameSource::Names(names) = &self.source {
            if let Some(Some(name)) = names.get(gid as usize) {
                return name.clone();
            }
        }
        format!("glyph{gid}")
    }
}

fn glyph_name(font: &Font<'_>, gid: u32) -> String {
    let num_glyphs = font
        .maxp()
        .ok()
        .flatten()
        .map(|m| u32::from(m.num_glyphs))
        .unwrap_or(0);
    if gid >= num_glyphs {
        return format!("glyph{gid}");
    }
    if let Ok(Some(post)) = font.post() {
        let raw = post.version_raw as u32;
        let has_names = if raw == POST_V1 {
            true
        } else if raw == POST_V2 {
            post.num_glyphs_v2.unwrap_or(0) > 0
        } else {
            false
        };
        if has_names {
            return normalize_post_name(post_lookup_name(&post, gid as usize))
                .unwrap_or_else(|| format!("glyph{gid}"));
        }
    }
    GlyphNameTable::new(font).name_or_glyph(gid)
}

// ── fvar / avar ────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Axis {
    tag: String,
    min: f64,
    default: f64,
    max: f64,
}

#[derive(Clone, Debug)]
struct Fvar {
    axes: Vec<Axis>,
    instances: Vec<Vec<f64>>,
}

#[derive(Clone, Debug)]
struct Avar {
    major: u16,
    segments: Vec<Vec<(f64, f64)>>,
    v2_store: bool,
}

fn parse_fvar(data: Option<&[u8]>) -> Option<Fvar> {
    let data = data?;
    if data.len() < 16 {
        return None;
    }
    let axes_offset = usize::from(u16_at(data, 4)?);
    let axis_count = usize::from(u16_at(data, 8)?);
    let axis_size = usize::from(u16_at(data, 10)?);
    let instance_count = usize::from(u16_at(data, 12)?);
    let instance_size = usize::from(u16_at(data, 14)?);
    if axis_size < 16 {
        return None;
    }
    let mut axes = Vec::with_capacity(axis_count);
    for i in 0..axis_count {
        let base = axes_offset + i * axis_size;
        let raw_tag = bytes_at(data, base, 4)?;
        let min = i32_at(data, base + 4)?;
        let default = i32_at(data, base + 8)?;
        let max = i32_at(data, base + 12)?;
        axes.push(Axis {
            tag: tag_string(raw_tag),
            min: f64::from(min) / 65_536.0,
            default: f64::from(default) / 65_536.0,
            max: f64::from(max) / 65_536.0,
        });
    }
    let mut instances = Vec::new();
    let inst_base = axes_offset + axis_count * axis_size;
    for i in 0..instance_count {
        let base = inst_base + i * instance_size;
        if base + 4 > data.len() {
            continue;
        }
        let mut coords = Vec::with_capacity(axis_count);
        for a in 0..axis_count {
            let Some(value) = i32_at(data, base + 4 + a * 4) else {
                break;
            };
            coords.push(f64::from(value) / 65_536.0);
        }
        if coords.len() == axis_count {
            instances.push(coords);
        }
    }
    Some(Fvar { axes, instances })
}

fn parse_avar(data: Option<&[u8]>) -> Option<Avar> {
    let data = data?;
    if data.len() < 8 {
        return None;
    }
    let major = u16_at(data, 0)?;
    let axis_count = usize::from(u16_at(data, 6)?);
    if major >= 2 {
        let store_offset = u32_at(data, 8);
        return Some(Avar {
            major,
            segments: Vec::new(),
            v2_store: store_offset.is_some_and(|v| v > 0),
        });
    }
    let mut pos = 8usize;
    let mut segments = Vec::with_capacity(axis_count);
    for _ in 0..axis_count {
        let count = usize::from(u16_at(data, pos)?);
        pos += 2;
        let mut pairs = Vec::with_capacity(count);
        for _ in 0..count {
            let from = i16_at(data, pos)?;
            let to = i16_at(data, pos + 2)?;
            pairs.push((f64::from(from) / 16_384.0, f64::from(to) / 16_384.0));
            pos += 4;
        }
        segments.push(pairs);
    }
    Some(Avar {
        major,
        segments,
        v2_store: false,
    })
}

fn apply_avar(segments: &[(f64, f64)], value: f64) -> f64 {
    if segments.is_empty() {
        return value;
    }
    if segments.len() == 1 {
        return value - segments[0].0 + segments[0].1;
    }
    let first = segments[0];
    let last = segments[segments.len() - 1];
    if value <= first.0 {
        return value - first.0 + first.1;
    }
    if value >= last.0 {
        return value - last.0 + last.1;
    }
    let mut index = 0usize;
    while index + 1 < segments.len() && segments[index + 1].0 < value {
        index += 1;
    }
    let (x0, y0) = segments[index];
    let (x1, y1) = segments[index + 1];
    if value == x0 || x1 == x0 {
        return y0;
    }
    if value == x1 {
        return y1;
    }
    y0 + ((value - x0) * (y1 - y0)) / (x1 - x0)
}

fn inverse_avar(segments: &[(f64, f64)], value: f64) -> f64 {
    if segments.is_empty() {
        return value;
    }
    if segments.len() == 1 {
        return value - segments[0].1 + segments[0].0;
    }
    let first = segments[0];
    let last = segments[segments.len() - 1];
    if value <= first.1 {
        return value - first.1 + first.0;
    }
    if value >= last.1 {
        return value - last.1 + last.0;
    }
    let mut index = 0usize;
    while index + 1 < segments.len() && segments[index + 1].1 < value {
        index += 1;
    }
    let x0 = segments[index].1;
    let y0 = segments[index].0;
    let x1 = segments[index + 1].1;
    let y1 = segments[index + 1].0;
    if value == x0 || x1 == x0 {
        return y0;
    }
    if value == x1 {
        return y1;
    }
    y0 + ((value - x0) * (y1 - y0)) / (x1 - x0)
}

fn normalize_user(axes: &[Axis], avar: Option<&Avar>, coords: &[f64]) -> Vec<f64> {
    axes.iter()
        .enumerate()
        .map(|(index, axis)| {
            let value = coords.get(index).copied().unwrap_or(0.0);
            let normalized = if value < axis.default {
                if axis.default > axis.min {
                    (value - axis.default) / (axis.default - axis.min)
                } else {
                    0.0
                }
            } else if value > axis.default {
                if axis.max > axis.default {
                    (value - axis.default) / (axis.max - axis.default)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let normalized = normalized.clamp(-1.0, 1.0);
            if let Some(avar) = avar {
                if avar.major == 1 {
                    if let Some(segments) = avar.segments.get(index) {
                        return apply_avar(segments, normalized);
                    }
                }
            }
            normalized
        })
        .collect()
}

fn denormalize(axes: &[Axis], avar: Option<&Avar>, norm: &[f64]) -> Vec<f64> {
    axes.iter()
        .enumerate()
        .map(|(index, axis)| {
            let mut value = norm.get(index).copied().unwrap_or(0.0);
            if let Some(avar) = avar {
                if avar.major == 1 {
                    if let Some(segments) = avar.segments.get(index) {
                        value = inverse_avar(segments, value);
                    }
                }
            }
            if value < 0.0 {
                axis.default + (value * (axis.default - axis.min))
            } else if value > 0.0 {
                axis.default + (value * (axis.max - axis.default))
            } else {
                axis.default
            }
        })
        .collect()
}

// ── ItemVariationStore / HVAR ──────────────────────────────────────────────

#[derive(Clone, Debug)]
struct RegionAxis {
    start: f64,
    peak: f64,
    finish: f64,
}

#[derive(Clone, Debug)]
struct VarData {
    item_count: usize,
    word_count: usize,
    long_words: bool,
    region_indices: Vec<usize>,
    rows: Vec<u8>,
    row_size: usize,
}

#[derive(Clone, Debug)]
struct VarStore {
    regions: Vec<Vec<RegionAxis>>,
    datas: Vec<VarData>,
}

fn parse_var_store(data: Option<&[u8]>, offset: usize) -> Option<VarStore> {
    let data = data?;
    if u16_at(data, offset)? != 1 {
        return None;
    }
    let region_list_offset = u32_at(data, offset + 2)? as usize;
    let data_count = usize::from(u16_at(data, offset + 6)?);
    let mut data_offsets = Vec::with_capacity(data_count);
    for i in 0..data_count {
        data_offsets.push(u32_at(data, offset + 8 + i * 4)? as usize);
    }
    let region_abs = offset + region_list_offset;
    let axis_count = usize::from(u16_at(data, region_abs)?);
    let region_count = usize::from(u16_at(data, region_abs + 2)?);
    let mut regions = Vec::with_capacity(region_count);
    for r in 0..region_count {
        let base = region_abs + 4 + r * axis_count * 6;
        let mut region = Vec::with_capacity(axis_count);
        for a in 0..axis_count {
            let at = base + a * 6;
            let start = i16_at(data, at)?;
            let peak = i16_at(data, at + 2)?;
            let finish = i16_at(data, at + 4)?;
            region.push(RegionAxis {
                start: f64::from(start) / 16_384.0,
                peak: f64::from(peak) / 16_384.0,
                finish: f64::from(finish) / 16_384.0,
            });
        }
        regions.push(region);
    }
    let mut datas = Vec::with_capacity(data_offsets.len());
    for relative in data_offsets {
        let abs = offset + relative;
        let item_count = usize::from(u16_at(data, abs)?);
        let word_field = u16_at(data, abs + 2)?;
        let region_index_count = usize::from(u16_at(data, abs + 4)?);
        let index_bytes = bytes_at(data, abs + 6, region_index_count * 2)?;
        let region_indices: Vec<usize> = index_bytes
            .chunks_exact(2)
            .map(|c| usize::from(u16::from_be_bytes([c[0], c[1]])))
            .collect();
        let long_words = word_field & 0x8000 != 0;
        let word_count = usize::from(word_field & 0x7FFF);
        if word_count > region_index_count {
            return None;
        }
        let big = if long_words { 4 } else { 2 };
        let small = if long_words { 2 } else { 1 };
        let row_size = word_count * big + (region_index_count - word_count) * small;
        let rows_start = abs + 6 + region_index_count * 2;
        let rows = bytes_at(data, rows_start, item_count * row_size)?.to_vec();
        datas.push(VarData {
            item_count,
            word_count,
            long_words,
            region_indices,
            rows,
            row_size,
        });
    }
    Some(VarStore { regions, datas })
}

fn region_scalar(region: &[RegionAxis], coords: &[f64]) -> f64 {
    let mut scalar = 1.0f64;
    for (index, axis) in region.iter().enumerate() {
        let peak = axis.peak;
        let lower = axis.start;
        let upper = axis.finish;
        if peak == 0.0 || lower > peak || peak > upper {
            continue;
        }
        if lower < 0.0 && upper > 0.0 {
            continue;
        }
        let value = coords.get(index).copied().unwrap_or(0.0);
        if value == peak {
            continue;
        }
        if value <= lower || upper <= value {
            return 0.0;
        }
        scalar *= if value < peak {
            (value - lower) / (peak - lower)
        } else {
            (upper - value) / (upper - peak)
        };
    }
    scalar
}

fn var_data_row_values(store: &VarStore, outer: usize, inner: usize) -> Option<Vec<i32>> {
    let data = store.datas.get(outer)?;
    if inner >= data.item_count {
        return None;
    }
    let row = bytes_at(&data.rows, inner * data.row_size, data.row_size)?;
    let count = data.region_indices.len();
    let words = data.word_count.min(count);
    let mut values = Vec::with_capacity(count);
    let mut pos = 0usize;
    if data.long_words {
        for _ in 0..words {
            values.push(i32_at(row, pos)?);
            pos += 4;
        }
        for k in 0..(count - words) {
            values.push(i32::from(i16_at(row, pos + k * 2)?));
        }
    } else {
        for _ in 0..words {
            values.push(i32::from(i16_at(row, pos)?));
            pos += 2;
        }
        for k in 0..(count - words) {
            let byte = *row.get(pos + k)?;
            values.push(if byte >= 128 {
                i32::from(byte) - 256
            } else {
                i32::from(byte)
            });
        }
    }
    Some(values)
}

fn store_delta(store: &VarStore, outer: usize, inner: usize, coords: &[f64]) -> f64 {
    if coords.is_empty() {
        return 0.0;
    }
    let Some(values) = var_data_row_values(store, outer, inner) else {
        return 0.0;
    };
    let data = &store.datas[outer];
    let mut total = 0.0f64;
    for (index, value) in values.iter().enumerate() {
        let Some(&region_index) = data.region_indices.get(index) else {
            continue;
        };
        let Some(region) = store.regions.get(region_index) else {
            continue;
        };
        total += f64::from(*value) * region_scalar(region, coords);
    }
    total
}

fn delta_index(data: &[u8], map_offset: u32, gid: u32) -> Option<(usize, usize)> {
    if map_offset == 0 {
        return Some((0, gid as usize));
    }
    let off = map_offset as usize;
    let format_version = u8_at(data, off)?;
    let (count, pos) = match format_version {
        0 => (usize::from(u16_at(data, off + 2)?), off + 4),
        1 => (u32_at(data, off + 2)? as usize, off + 6),
        _ => return None,
    };
    if count == 0 {
        return Some((((gid >> 16) & 0xFFFF) as usize, (gid & 0xFFFF) as usize));
    }
    let entry_format = u8_at(data, off + 1)?;
    let bit_count = (entry_format & 0x0F) + 1;
    let size = usize::from(((entry_format & 0x30) >> 4) + 1);
    if size > 4 {
        return None;
    }
    let entry_index = (gid as usize).min(count - 1);
    let raw = bytes_at(data, pos + entry_index * size, size)?;
    let mut entry: u32 = 0;
    for &byte in raw {
        entry = (entry << 8) | u32::from(byte);
    }
    let outer = (entry >> bit_count) as usize;
    let inner = (entry & ((1u32 << bit_count) - 1)) as usize;
    Some((outer, inner))
}

struct Hvar<'a> {
    data: &'a [u8],
    store: VarStore,
    advance_map_offset: u32,
    lsb_map_offset: u32,
}

fn parse_hvar(data: Option<&[u8]>) -> Option<Hvar<'_>> {
    let data = data?;
    if data.len() < 20 {
        return None;
    }
    let store_offset = u32_at(data, 4)? as usize;
    let store = parse_var_store(Some(data), store_offset)?;
    Some(Hvar {
        data,
        store,
        advance_map_offset: u32_at(data, 8).unwrap_or(0),
        lsb_map_offset: u32_at(data, 12).unwrap_or(0),
    })
}

impl Hvar<'_> {
    fn advance_delta(&self, gid: u32, coords: &[f64]) -> f64 {
        if coords.is_empty() {
            return 0.0;
        }
        let (outer, inner) =
            delta_index(self.data, self.advance_map_offset, gid).unwrap_or((0, gid as usize));
        store_delta(&self.store, outer, inner, coords)
    }

    fn lsb_delta(&self, gid: u32, coords: &[f64]) -> f64 {
        if coords.is_empty() || self.lsb_map_offset == 0 {
            return 0.0;
        }
        let Some((outer, inner)) = delta_index(self.data, self.lsb_map_offset, gid) else {
            return 0.0;
        };
        store_delta(&self.store, outer, inner, coords)
    }

    fn region_peaks(&self) -> Vec<Vec<f64>> {
        self.store
            .regions
            .iter()
            .map(|region| region.iter().map(|axis| axis.peak).collect())
            .collect()
    }

    fn advance_delta_int(&self, gid: u32, coords: &[f64]) -> i64 {
        (self.advance_delta(gid, coords) + 0.5).floor() as i64
    }

    fn lsb_delta_int(&self, gid: u32, coords: &[f64]) -> i64 {
        (self.lsb_delta(gid, coords) + 0.5).floor() as i64
    }
}

// ── glyf / loca / hmtx ─────────────────────────────────────────────────────

fn hmtx_metrics(font: &Font<'_>) -> Option<Vec<(u16, i16)>> {
    let maxp = table_data(font, "maxp")?;
    let hhea = table_data(font, "hhea")?;
    let hmtx = table_data(font, "hmtx")?;
    let num_glyphs = usize::from(u16_at(maxp, 4)?);
    let number_of_h_metrics = usize::from(u16_at(hhea, 34)?);
    if number_of_h_metrics < 1 || number_of_h_metrics > num_glyphs {
        return None;
    }
    let last_advance = u16_at(hmtx, (number_of_h_metrics - 1) * 4)?;
    let mut out = Vec::with_capacity(num_glyphs);
    for gid in 0..num_glyphs {
        let (advance, lsb) = if gid < number_of_h_metrics {
            (u16_at(hmtx, gid * 4)?, i16_at(hmtx, gid * 4 + 2)?)
        } else {
            (
                last_advance,
                i16_at(
                    hmtx,
                    number_of_h_metrics * 4 + (gid - number_of_h_metrics) * 2,
                )?,
            )
        };
        out.push((advance, lsb));
    }
    Some(out)
}

fn loca_offsets(font: &Font<'_>) -> Option<Vec<usize>> {
    let maxp = table_data(font, "maxp")?;
    let head = table_data(font, "head")?;
    let loca = table_data(font, "loca")?;
    let num_glyphs = usize::from(u16_at(maxp, 4)?);
    let loc_format = i16_at(head, 50)?;
    let long = loc_format != 0;
    let size = if long { 4 } else { 2 };
    if loca.len() < (num_glyphs + 1) * size {
        return None;
    }
    let mut offsets = Vec::with_capacity(num_glyphs + 1);
    for i in 0..=num_glyphs {
        let value = if long {
            u32_at(loca, i * 4)? as usize
        } else {
            usize::from(u16_at(loca, i * 2)?) * 2
        };
        offsets.push(value);
    }
    Some(offsets)
}

fn glyf_slices<'a>(font: &'a Font<'_>) -> Option<Vec<Option<&'a [u8]>>> {
    let glyf = table_data(font, "glyf")?;
    let offsets = loca_offsets(font)?;
    let count = offsets.len().checked_sub(1)?;
    let mut out = Vec::with_capacity(count);
    for gid in 0..count {
        let start = offsets[gid];
        let finish = offsets[gid + 1];
        if finish <= start || finish > glyf.len() {
            out.push(None);
        } else {
            out.push(Some(&glyf[start..finish]));
        }
    }
    Some(out)
}

struct OutlineInfo {
    simple: bool,
    instructions: usize,
    point_count: usize,
}

fn outline_info(slice: &[u8]) -> Option<OutlineInfo> {
    if slice.is_empty() {
        return None;
    }
    let outline = crate::instance::outline::Outline::parse(slice).ok()?;
    let simple = !outline.is_composite();
    let point_count = if simple {
        outline.end_pts.last().map(|v| v + 1).unwrap_or(0)
    } else {
        outline.components.len()
    };
    let instructions = if simple {
        let contours = i16_at(slice, 0)?;
        if contours < 0 {
            0
        } else {
            let n = contours as usize;
            let at = 10 + n * 2;
            let ilen = usize::from(u16_at(slice, at)?);
            let start = at + 2;
            if start + ilen > slice.len() {
                return None;
            }
            ilen
        }
    } else {
        0
    };
    Some(OutlineInfo {
        simple,
        instructions,
        point_count,
    })
}

// ── OpenType layout (GSUB / GPOS) ──────────────────────────────────────────

fn feature_records(data: Option<&[u8]>) -> Vec<([u8; 4], u16)> {
    let Some(data) = data else {
        return Vec::new();
    };
    if data.len() < 10 {
        return Vec::new();
    }
    let Some(fl_off) = u16_at(data, 6).map(usize::from) else {
        return Vec::new();
    };
    if fl_off == 0 {
        return Vec::new();
    }
    let Some(count) = u16_at(data, fl_off).map(usize::from) else {
        return Vec::new();
    };
    let Some(raw) = bytes_at(data, fl_off + 2, count * 6) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * 6;
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&raw[base..base + 4]);
        out.push((tag, u16::from_be_bytes([raw[base + 4], raw[base + 5]])));
    }
    out
}

fn has_feature(data: Option<&[u8]>, tag: &[u8; 4]) -> bool {
    feature_records(data)
        .iter()
        .any(|(record_tag, _offset)| record_tag == tag)
}

fn feature_lookup_indices(data: &[u8], feature_offset: u16) -> Vec<u16> {
    let Some(fl_off) = u16_at(data, 6).map(usize::from) else {
        return Vec::new();
    };
    let abs = fl_off + usize::from(feature_offset);
    let Some(count) = u16_at(data, abs + 2).map(usize::from) else {
        return Vec::new();
    };
    let Some(raw) = bytes_at(data, abs + 4, count * 2) else {
        return Vec::new();
    };
    raw.chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect()
}

struct TnumInfo {
    present: bool,
    lookups: Vec<u16>,
}

fn gsub_tnum(data: Option<&[u8]>) -> TnumInfo {
    let Some(data) = data else {
        return TnumInfo {
            present: false,
            lookups: Vec::new(),
        };
    };
    let records = feature_records(Some(data));
    let mut present = false;
    let mut lookups = Vec::new();
    for (tag, offset) in records {
        if tag == *b"tnum" {
            present = true;
            lookups.extend(feature_lookup_indices(data, offset));
        }
    }
    TnumInfo { present, lookups }
}

fn lookup_offsets(data: &[u8], lookup_list_offset: u16) -> Option<Vec<u16>> {
    if lookup_list_offset == 0 {
        return None;
    }
    let off = usize::from(lookup_list_offset);
    let count = usize::from(u16_at(data, off)?);
    let raw = bytes_at(data, off + 2, count * 2)?;
    Some(
        raw.chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect(),
    )
}

struct Lookup {
    abs: usize,
    lookup_type: u16,
    offsets: Vec<u16>,
}

fn parse_lookup(data: &[u8], list_abs: usize, lookup_offset: u16) -> Option<Lookup> {
    let abs = list_abs + usize::from(lookup_offset);
    let lookup_type = u16_at(data, abs)?;
    let _flag = u16_at(data, abs + 2)?;
    let count = usize::from(u16_at(data, abs + 4)?);
    let raw = bytes_at(data, abs + 6, count * 2)?;
    let offsets = raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    Some(Lookup {
        abs,
        lookup_type,
        offsets,
    })
}

fn subtable_targets(data: &[u8], lookup: &Lookup, extension_type: u16) -> Vec<(u16, usize)> {
    let mut out = Vec::new();
    for &offset in &lookup.offsets {
        let sub_abs = lookup.abs + usize::from(offset);
        let mut actual_type = lookup.lookup_type;
        let mut target_abs = sub_abs;
        if lookup.lookup_type == extension_type {
            let Some(format_version) = u16_at(data, sub_abs) else {
                continue;
            };
            let Some(ext_type) = u16_at(data, sub_abs + 2) else {
                continue;
            };
            let Some(ext_offset) = u32_at(data, sub_abs + 4) else {
                continue;
            };
            if format_version != 1 {
                continue;
            }
            actual_type = ext_type;
            target_abs = sub_abs + ext_offset as usize;
        }
        out.push((actual_type, target_abs));
    }
    out
}

fn coverage_glyphs(data: &[u8], abs: usize) -> Vec<u32> {
    let Some(format_version) = u16_at(data, abs) else {
        return Vec::new();
    };
    let Some(count) = u16_at(data, abs + 2).map(usize::from) else {
        return Vec::new();
    };
    match format_version {
        1 => {
            let Some(raw) = bytes_at(data, abs + 4, count * 2) else {
                return Vec::new();
            };
            raw.chunks_exact(2)
                .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
                .collect()
        }
        2 => {
            let Some(raw) = bytes_at(data, abs + 4, count * 6) else {
                return Vec::new();
            };
            let mut glyphs = Vec::new();
            for i in 0..count {
                let base = i * 6;
                let start_gid = u16::from_be_bytes([raw[base], raw[base + 1]]);
                let end_gid = u16::from_be_bytes([raw[base + 2], raw[base + 3]]);
                if start_gid > end_gid {
                    continue;
                }
                for gid in start_gid..=end_gid {
                    glyphs.push(u32::from(gid));
                }
            }
            glyphs
        }
        _ => Vec::new(),
    }
}

fn class_def_map(data: &[u8], abs: usize) -> HashMap<u32, u16> {
    let mut map = HashMap::new();
    let Some(format_version) = u16_at(data, abs) else {
        return map;
    };
    if format_version == 1 {
        let Some(start_gid) = u16_at(data, abs + 2) else {
            return map;
        };
        let Some(count) = u16_at(data, abs + 4).map(usize::from) else {
            return map;
        };
        let Some(raw) = bytes_at(data, abs + 6, count * 2) else {
            return map;
        };
        for i in 0..count {
            let cls = u16::from_be_bytes([raw[i * 2], raw[i * 2 + 1]]);
            if cls != 0 {
                map.insert(u32::from(start_gid) + i as u32, cls);
            }
        }
    } else if format_version == 2 {
        let Some(count) = u16_at(data, abs + 2).map(usize::from) else {
            return map;
        };
        let Some(raw) = bytes_at(data, abs + 4, count * 6) else {
            return map;
        };
        for i in 0..count {
            let base = i * 6;
            let start_gid = u16::from_be_bytes([raw[base], raw[base + 1]]);
            let end_gid = u16::from_be_bytes([raw[base + 2], raw[base + 3]]);
            let cls = u16::from_be_bytes([raw[base + 4], raw[base + 5]]);
            if cls == 0 || start_gid > end_gid {
                continue;
            }
            for gid in start_gid..=end_gid {
                map.insert(u32::from(gid), cls);
            }
        }
    }
    map
}

fn value_record_size(format: u16) -> usize {
    popcount(u32::from(format & 0xFF)) as usize * 2
}

fn x_advance_offset(format: u16) -> Option<usize> {
    if format & 0x0004 == 0 {
        return None;
    }
    let mut offset = 0usize;
    if format & 0x0001 != 0 {
        offset += 2;
    }
    if format & 0x0002 != 0 {
        offset += 2;
    }
    Some(offset)
}

fn x_adv_device_offset(format: u16) -> Option<usize> {
    if format & 0x0040 == 0 {
        return None;
    }
    let mut offset = 0usize;
    for bit in [0x0001u16, 0x0002, 0x0004, 0x0008, 0x0010, 0x0020] {
        if format & bit != 0 {
            offset += 2;
        }
    }
    Some(offset)
}

enum Kernel {
    Format1 {
        pairs: Vec<(u32, u32)>,
        devices: Vec<(u32, u32, usize)>,
    },
    Format2 {
        class1: HashMap<u32, u16>,
        class2: HashMap<u32, u16>,
        matrix: HashSet<(u16, u16)>,
        device_cells: HashMap<(u16, u16), usize>,
        c1_count: u16,
        c2_count: u16,
    },
}

fn gpos_kernels(data: Option<&[u8]>) -> Vec<Kernel> {
    let Some(data) = data else {
        return Vec::new();
    };
    if data.len() < 10 {
        return Vec::new();
    }
    let Some(lookup_list_offset) = u16_at(data, 8) else {
        return Vec::new();
    };
    let Some(offsets) = lookup_offsets(data, lookup_list_offset) else {
        return Vec::new();
    };
    let mut kernels = Vec::new();
    for lookup_offset in offsets {
        let Some(lookup) = parse_lookup(data, usize::from(lookup_list_offset), lookup_offset)
        else {
            continue;
        };
        for (kind, abs) in subtable_targets(data, &lookup, 9) {
            if kind != 2 {
                continue;
            }
            if let Some(kernel) = pair_pos_kernel(data, abs) {
                kernels.push(kernel);
            }
        }
    }
    kernels
}

fn pair_pos_kernel(data: &[u8], sub_abs: usize) -> Option<Kernel> {
    match u16_at(data, sub_abs)? {
        1 => pair_pos_kernel_1(data, sub_abs),
        2 => pair_pos_kernel_2(data, sub_abs),
        _ => None,
    }
}

fn pair_pos_kernel_1(data: &[u8], sub_abs: usize) -> Option<Kernel> {
    let cov_off = usize::from(u16_at(data, sub_abs + 2)?);
    let vf1 = u16_at(data, sub_abs + 4)?;
    let vf2 = u16_at(data, sub_abs + 6)?;
    let ps_count = usize::from(u16_at(data, sub_abs + 8)?);
    let offsets_raw = bytes_at(data, sub_abs + 10, ps_count * 2)?;
    let cov_glyphs = coverage_glyphs(data, sub_abs + cov_off);
    let ps_offsets: Vec<u16> = offsets_raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let size1 = value_record_size(vf1);
    let size2 = value_record_size(vf2);
    let xoff = x_advance_offset(vf1);
    let doff = x_adv_device_offset(vf1);
    let record_size = 2 + size1 + size2;
    let mut pairs = Vec::new();
    let mut devices = Vec::new();
    let count = cov_glyphs.len().min(ps_offsets.len());
    for i in 0..count {
        let ps_abs = sub_abs + usize::from(ps_offsets[i]);
        let Some(rec_count) = u16_at(data, ps_abs).map(usize::from) else {
            continue;
        };
        let Some(raw) = bytes_at(data, ps_abs + 2, rec_count * record_size) else {
            continue;
        };
        let left = cov_glyphs[i];
        for j in 0..rec_count {
            let base = j * record_size;
            let second = u32::from(u16::from_be_bytes([raw[base], raw[base + 1]]));
            if let Some(xoff) = xoff {
                if let Some(b) = raw.get(base + 2 + xoff..base + 4 + xoff) {
                    let value = i16::from_be_bytes([b[0], b[1]]);
                    if value != 0 {
                        pairs.push((left, second));
                    }
                }
            }
            if let Some(doff) = doff {
                if let Some(b) = raw.get(base + 2 + doff..base + 4 + doff) {
                    let device = u16::from_be_bytes([b[0], b[1]]);
                    if device != 0 {
                        devices.push((left, second, ps_abs + usize::from(device)));
                    }
                }
            }
        }
    }
    Some(Kernel::Format1 { pairs, devices })
}

fn pair_pos_kernel_2(data: &[u8], sub_abs: usize) -> Option<Kernel> {
    let cov_off = usize::from(u16_at(data, sub_abs + 2)?);
    let vf1 = u16_at(data, sub_abs + 4)?;
    let vf2 = u16_at(data, sub_abs + 6)?;
    let cd1_off = usize::from(u16_at(data, sub_abs + 8)?);
    let cd2_off = usize::from(u16_at(data, sub_abs + 10)?);
    let c1_count = u16_at(data, sub_abs + 12)?;
    let c2_count = u16_at(data, sub_abs + 14)?;
    let size1 = value_record_size(vf1);
    let size2 = value_record_size(vf2);
    let record_size = size1 + size2;
    let raw = bytes_at(
        data,
        sub_abs + 16,
        usize::from(c1_count) * usize::from(c2_count) * record_size,
    )?;
    let _ = cov_off;
    let class1 = class_def_map(data, sub_abs + cd1_off);
    let class2 = class_def_map(data, sub_abs + cd2_off);
    let xoff = x_advance_offset(vf1);
    let doff = x_adv_device_offset(vf1);
    let mut matrix = HashSet::new();
    let mut device_cells = HashMap::new();
    for i in 0..usize::from(c1_count) {
        for j in 0..usize::from(c2_count) {
            let base = (i * usize::from(c2_count) + j) * record_size;
            if let Some(xoff) = xoff {
                if let Some(b) = raw.get(base + xoff..base + xoff + 2) {
                    let value = i16::from_be_bytes([b[0], b[1]]);
                    if value != 0 {
                        matrix.insert((i as u16, j as u16));
                    }
                }
            }
            if let Some(doff) = doff {
                if let Some(b) = raw.get(base + doff..base + doff + 2) {
                    let device = u16::from_be_bytes([b[0], b[1]]);
                    if device != 0 {
                        device_cells.insert((i as u16, j as u16), sub_abs + usize::from(device));
                    }
                }
            }
        }
    }
    Some(Kernel::Format2 {
        class1,
        class2,
        matrix,
        device_cells,
        c1_count,
        c2_count,
    })
}

fn kernel_has_kerning(kernel: &Kernel, left: u32, right: u32) -> bool {
    match kernel {
        Kernel::Format1 { pairs, .. } => pairs.iter().any(|&(l, r)| l == left && r == right),
        Kernel::Format2 {
            class1,
            class2,
            matrix,
            ..
        } => {
            let c1 = class1.get(&left).copied().unwrap_or(0);
            let c2 = class2.get(&right).copied().unwrap_or(0);
            c1 != 0 && c2 != 0 && matrix.contains(&(c1, c2))
        }
    }
}

fn gsub_substitutions(data: Option<&[u8]>, lookup_indices: &[u16]) -> Vec<(Vec<u32>, Vec<u32>)> {
    let Some(data) = data else {
        return Vec::new();
    };
    if data.len() < 10 {
        return Vec::new();
    }
    let Some(lookup_list_offset) = u16_at(data, 8) else {
        return Vec::new();
    };
    let Some(offsets) = lookup_offsets(data, lookup_list_offset) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &index in lookup_indices {
        let Some(&lookup_offset) = offsets.get(usize::from(index)) else {
            continue;
        };
        let Some(lookup) = parse_lookup(data, usize::from(lookup_list_offset), lookup_offset)
        else {
            continue;
        };
        for (kind, abs) in subtable_targets(data, &lookup, 7) {
            if kind != 1 {
                continue;
            }
            out.extend(single_substitutions(data, abs));
        }
    }
    out
}

fn single_substitutions(data: &[u8], sub_abs: usize) -> Vec<(Vec<u32>, Vec<u32>)> {
    let Some(format_version) = u16_at(data, sub_abs) else {
        return Vec::new();
    };
    let Some(cov_off) = u16_at(data, sub_abs + 2).map(usize::from) else {
        return Vec::new();
    };
    let glyphs = coverage_glyphs(data, sub_abs + cov_off);
    if format_version == 1 {
        let Some(delta) = i16_at(data, sub_abs + 4) else {
            return Vec::new();
        };
        glyphs
            .into_iter()
            .map(|gid| {
                let rhs = ((gid as i32 + i32::from(delta)) as u16) as u32;
                (vec![gid], vec![rhs])
            })
            .collect()
    } else if format_version == 2 {
        let Some(count) = u16_at(data, sub_abs + 4).map(usize::from) else {
            return Vec::new();
        };
        let Some(raw) = bytes_at(data, sub_abs + 6, count * 2) else {
            return Vec::new();
        };
        let substitutes: Vec<u32> = raw
            .chunks_exact(2)
            .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
            .collect();
        glyphs
            .iter()
            .zip(substitutes.iter())
            .map(|(&lhs, &rhs)| (vec![lhs], vec![rhs]))
            .collect()
    } else {
        Vec::new()
    }
}

// ── symbol categories (Nd, No, Nl, Sm, Sc) ─────────────────────────────────

const SYMBOL_RANGES: &[(u32, u32)] = &[
    (0x24, 0x24),
    (0x2b, 0x2b),
    (0x30, 0x39),
    (0x3c, 0x3e),
    (0x7c, 0x7c),
    (0x7e, 0x7e),
    (0xa2, 0xa5),
    (0xac, 0xac),
    (0xb1, 0xb3),
    (0xb9, 0xb9),
    (0xbc, 0xbe),
    (0xd7, 0xd7),
    (0xf7, 0xf7),
    (0x3f6, 0x3f6),
    (0x58f, 0x58f),
    (0x606, 0x608),
    (0x60b, 0x60b),
    (0x660, 0x669),
    (0x6f0, 0x6f9),
    (0x7c0, 0x7c9),
    (0x7fe, 0x7ff),
    (0x966, 0x96f),
    (0x9e6, 0x9ef),
    (0x9f2, 0x9f9),
    (0x9fb, 0x9fb),
    (0xa66, 0xa6f),
    (0xae6, 0xaef),
    (0xaf1, 0xaf1),
    (0xb66, 0xb6f),
    (0xb72, 0xb77),
    (0xbe6, 0xbf2),
    (0xbf9, 0xbf9),
    (0xc66, 0xc6f),
    (0xc78, 0xc7e),
    (0xce6, 0xcef),
    (0xd58, 0xd5e),
    (0xd66, 0xd78),
    (0xde6, 0xdef),
    (0xe3f, 0xe3f),
    (0xe50, 0xe59),
    (0xed0, 0xed9),
    (0xf20, 0xf33),
    (0x1040, 0x1049),
    (0x1090, 0x1099),
    (0x1369, 0x137c),
    (0x16ee, 0x16f0),
    (0x17db, 0x17db),
    (0x17e0, 0x17e9),
    (0x17f0, 0x17f9),
    (0x1810, 0x1819),
    (0x1946, 0x194f),
    (0x19d0, 0x19da),
    (0x1a80, 0x1a89),
    (0x1a90, 0x1a99),
    (0x1b50, 0x1b59),
    (0x1bb0, 0x1bb9),
    (0x1c40, 0x1c49),
    (0x1c50, 0x1c59),
    (0x2044, 0x2044),
    (0x2052, 0x2052),
    (0x2070, 0x2070),
    (0x2074, 0x207c),
    (0x2080, 0x208c),
    (0x20a0, 0x20bf),
    (0x2118, 0x2118),
    (0x2140, 0x2144),
    (0x214b, 0x214b),
    (0x2150, 0x2182),
    (0x2185, 0x2189),
    (0x2190, 0x2194),
    (0x219a, 0x219b),
    (0x21a0, 0x21a0),
    (0x21a3, 0x21a3),
    (0x21a6, 0x21a6),
    (0x21ae, 0x21ae),
    (0x21ce, 0x21cf),
    (0x21d2, 0x21d2),
    (0x21d4, 0x21d4),
    (0x21f4, 0x22ff),
    (0x2320, 0x2321),
    (0x237c, 0x237c),
    (0x239b, 0x23b3),
    (0x23dc, 0x23e1),
    (0x2460, 0x249b),
    (0x24ea, 0x24ff),
    (0x25b7, 0x25b7),
    (0x25c1, 0x25c1),
    (0x25f8, 0x25ff),
    (0x266f, 0x266f),
    (0x2776, 0x2793),
    (0x27c0, 0x27c4),
    (0x27c7, 0x27e5),
    (0x27f0, 0x27ff),
    (0x2900, 0x2982),
    (0x2999, 0x29d7),
    (0x29dc, 0x29fb),
    (0x29fe, 0x2aff),
    (0x2b30, 0x2b44),
    (0x2b47, 0x2b4c),
    (0x2cfd, 0x2cfd),
    (0x3007, 0x3007),
    (0x3021, 0x3029),
    (0x3038, 0x303a),
    (0x3192, 0x3195),
    (0x3220, 0x3229),
    (0x3248, 0x324f),
    (0x3251, 0x325f),
    (0x3280, 0x3289),
    (0x32b1, 0x32bf),
    (0xa620, 0xa629),
    (0xa6e6, 0xa6ef),
    (0xa830, 0xa835),
    (0xa838, 0xa838),
    (0xa8d0, 0xa8d9),
    (0xa900, 0xa909),
    (0xa9d0, 0xa9d9),
    (0xa9f0, 0xa9f9),
    (0xaa50, 0xaa59),
    (0xabf0, 0xabf9),
    (0xfb29, 0xfb29),
    (0xfdfc, 0xfdfc),
    (0xfe62, 0xfe62),
    (0xfe64, 0xfe66),
    (0xfe69, 0xfe69),
    (0xff04, 0xff04),
    (0xff0b, 0xff0b),
    (0xff10, 0xff19),
    (0xff1c, 0xff1e),
    (0xff5c, 0xff5c),
    (0xff5e, 0xff5e),
    (0xffe0, 0xffe2),
    (0xffe5, 0xffe6),
    (0xffe9, 0xffec),
    (0x10107, 0x10133),
    (0x10140, 0x10178),
    (0x1018a, 0x1018b),
    (0x102e1, 0x102fb),
    (0x10320, 0x10323),
    (0x10341, 0x10341),
    (0x1034a, 0x1034a),
    (0x103d1, 0x103d5),
    (0x104a0, 0x104a9),
    (0x10858, 0x1085f),
    (0x10879, 0x1087f),
    (0x108a7, 0x108af),
    (0x108fb, 0x108ff),
    (0x10916, 0x1091b),
    (0x109bc, 0x109bd),
    (0x109c0, 0x109cf),
    (0x109d2, 0x109ff),
    (0x10a40, 0x10a48),
    (0x10a7d, 0x10a7e),
    (0x10a9d, 0x10a9f),
    (0x10aeb, 0x10aef),
    (0x10b58, 0x10b5f),
    (0x10b78, 0x10b7f),
    (0x10ba9, 0x10baf),
    (0x10cfa, 0x10cff),
    (0x10d30, 0x10d39),
    (0x10e60, 0x10e7e),
    (0x10f1d, 0x10f26),
    (0x10f51, 0x10f54),
    (0x10fc5, 0x10fcb),
    (0x11052, 0x1106f),
    (0x110f0, 0x110f9),
    (0x11136, 0x1113f),
    (0x111d0, 0x111d9),
    (0x111e1, 0x111f4),
    (0x112f0, 0x112f9),
    (0x11450, 0x11459),
    (0x114d0, 0x114d9),
    (0x11650, 0x11659),
    (0x116c0, 0x116c9),
    (0x11730, 0x1173b),
    (0x118e0, 0x118f2),
    (0x11950, 0x11959),
    (0x11c50, 0x11c6c),
    (0x11d50, 0x11d59),
    (0x11da0, 0x11da9),
    (0x11fc0, 0x11fd4),
    (0x11fdd, 0x11fe0),
    (0x12400, 0x1246e),
    (0x16a60, 0x16a69),
    (0x16b50, 0x16b59),
    (0x16b5b, 0x16b61),
    (0x16e80, 0x16e96),
    (0x1d2e0, 0x1d2f3),
    (0x1d360, 0x1d378),
    (0x1d6c1, 0x1d6c1),
    (0x1d6db, 0x1d6db),
    (0x1d6fb, 0x1d6fb),
    (0x1d715, 0x1d715),
    (0x1d735, 0x1d735),
    (0x1d74f, 0x1d74f),
    (0x1d76f, 0x1d76f),
    (0x1d789, 0x1d789),
    (0x1d7a9, 0x1d7a9),
    (0x1d7c3, 0x1d7c3),
    (0x1d7ce, 0x1d7ff),
    (0x1e140, 0x1e149),
    (0x1e2f0, 0x1e2f9),
    (0x1e2ff, 0x1e2ff),
    (0x1e8c7, 0x1e8cf),
    (0x1e950, 0x1e959),
    (0x1ec71, 0x1ecab),
    (0x1ecad, 0x1ecb4),
    (0x1ed01, 0x1ed2d),
    (0x1ed2f, 0x1ed3d),
    (0x1eef0, 0x1eef1),
    (0x1f100, 0x1f10c),
    (0x1fbf0, 0x1fbf9),
];

fn symbol_codepoint(cp: u32) -> bool {
    SYMBOL_RANGES
        .iter()
        .any(|&(low, high)| cp >= low && cp <= high)
}

// ── suspicious_sidebearings ────────────────────────────────────────────────

const Z_SCORE_THRESHOLD: f64 = 10.0;
const MAX_LOCATIONS: usize = 10_000;

fn compare_coords(a: &[f64], b: &[f64]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let order = x.partial_cmp(y).unwrap_or(Ordering::Equal);
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

fn gvar_peaks(
    gvar_data: Option<&[u8]>,
    glyf: Option<&[Option<&[u8]>]>,
    num_glyphs: usize,
    axis_count: usize,
) -> Vec<Vec<f64>> {
    let Some(gvar_data) = gvar_data else {
        return Vec::new();
    };
    let Ok(reader) = crate::instance::gvar::Gvar::new(gvar_data) else {
        return Vec::new();
    };
    let mut peaks = Vec::new();
    for gid in 0..num_glyphs {
        let info = glyf
            .and_then(|slices| slices.get(gid).copied().flatten())
            .and_then(outline_info);
        let Some(info) = info else {
            continue;
        };
        let Ok(tuples) = reader.tuples_for(gid, info.point_count + 4) else {
            continue;
        };
        for tuple in tuples {
            if tuple.peak.len() == axis_count {
                peaks.push(tuple.peak);
            }
        }
    }
    peaks
}

fn interesting_locations(axes: &[Axis], avar: Option<&Avar>, fvar: &Fvar) -> Vec<Vec<f64>> {
    let mut axis_values: Vec<Vec<f64>> = vec![Vec::new(); axes.len()];
    for coords in &fvar.instances {
        for (index, value) in coords.iter().enumerate() {
            if index < axes.len() {
                axis_values[index].push(*value);
            }
        }
    }
    for (index, axis) in axes.iter().enumerate() {
        axis_values[index].push(axis.default);
        axis_values[index].push(axis.min);
        axis_values[index].push(axis.max);
    }
    let lists: Vec<Vec<f64>> = axis_values
        .into_iter()
        .map(|mut values| {
            values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
            values.dedup_by(|a, b| a == b);
            values
        })
        .collect();
    let mut combos: Vec<Vec<f64>> = vec![Vec::new()];
    for values in &lists {
        let mut next = Vec::new();
        for prefix in &combos {
            for value in values {
                let mut combo = prefix.clone();
                combo.push(*value);
                next.push(combo);
            }
        }
        combos = next;
    }
    combos
        .iter()
        .map(|user| normalize_user(axes, avar, user))
        .collect()
}

fn designspace_peaks(
    axes: &[Axis],
    avar: Option<&Avar>,
    fvar: &Fvar,
    gvar_data: Option<&[u8]>,
    hvar: Option<&Hvar<'_>>,
    glyf: Option<&[Option<&[u8]>]>,
    num_glyphs: usize,
) -> Vec<Vec<f64>> {
    let axis_count = axes.len();
    let mut locations: Vec<Vec<f64>> = Vec::new();
    for peak in gvar_peaks(gvar_data, glyf, num_glyphs, axis_count) {
        if peak.len() == axis_count {
            locations.push(peak);
        }
    }
    if let Some(hvar) = hvar {
        for peak in hvar.region_peaks() {
            if peak.len() == axis_count {
                locations.push(peak);
            }
        }
    }
    if locations.is_empty() {
        locations = interesting_locations(axes, avar, fvar);
    }
    locations.push(vec![0.0; axis_count]);
    for coords in &fvar.instances {
        locations.push(normalize_user(axes, avar, coords));
    }
    locations.sort_by(|a, b| compare_coords(a, b));
    locations.dedup_by(|a, b| a == b);
    locations.truncate(MAX_LOCATIONS);
    locations
}

fn describe_location(axes: &[Axis], avar: Option<&Avar>, location: &[f64]) -> String {
    let has_avar2 = avar.is_some_and(|a| a.v2_store);
    let user = denormalize(axes, avar, location);
    let mut parts = Vec::new();
    for (index, &coord) in location.iter().enumerate() {
        let Some(axis) = axes.get(index) else {
            continue;
        };
        if coord == 0.0 {
            continue;
        }
        let value = if has_avar2 {
            coord
        } else {
            user.get(index).copied().unwrap_or(0.0)
        };
        parts.push(format!("{}={}", axis.tag, format_2(value)));
    }
    if parts.is_empty() {
        "the default location".to_string()
    } else if has_avar2 {
        format!("{} (normalized)", parts.join(", "))
    } else {
        parts.join(", ")
    }
}

fn metrics_at(
    hvar: Option<&Hvar<'_>>,
    glyf: Option<&[Option<&[u8]>]>,
    metrics: &[(u16, i16)],
    coords: &[f64],
) -> Vec<[f64; 3]> {
    metrics
        .iter()
        .enumerate()
        .map(|(gid, &(advance, lsb))| {
            let adv_delta = hvar.map_or(0, |h| h.advance_delta_int(gid as u32, coords));
            let lsb_delta = hvar.map_or(0, |h| h.lsb_delta_int(gid as u32, coords));
            let aw = (f64::from(advance) + adv_delta as f64).max(0.0);
            let lsb_value = f64::from(lsb) + lsb_delta as f64;
            let x_max = glyf
                .and_then(|slices| slices.get(gid).copied().flatten())
                .and_then(|slice| {
                    if slice.len() >= 10 {
                        i16_at(slice, 6)
                    } else {
                        None
                    }
                });
            let rsb = match x_max {
                Some(value) => aw - f64::from(value),
                None => aw,
            };
            [lsb_value, rsb, aw]
        })
        .collect()
}

fn detect_outliers(
    measurements: &[Vec<f64>],
    glyph_names: &[String],
    location_names: &[String],
    threshold: f64,
    measurement_name: &str,
    location: &str,
) -> Vec<Issue> {
    let num_locations = location_names.len();
    if num_locations == 0 {
        return Vec::new();
    }
    let mut stats: Vec<(f64, f64)> = Vec::with_capacity(num_locations);
    for index in 0..num_locations {
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for values in measurements {
            if let Some(&value) = values.get(index) {
                sum += value;
                count += 1;
            }
        }
        if count == 0 {
            stats.push((0.0, 0.0));
            continue;
        }
        let mean = sum / count as f64;
        let mut squares = 0.0f64;
        for values in measurements {
            if let Some(&value) = values.get(index) {
                let delta = value - mean;
                squares += delta * delta;
            }
        }
        stats.push((mean, (squares / count as f64).sqrt()));
    }
    let mut issues = Vec::new();
    for (gid, values) in measurements.iter().enumerate() {
        let mut outliers: Vec<(usize, f64)> = Vec::new();
        for (index, &variation) in values.iter().enumerate() {
            let (mean, std_dev) = stats[index];
            let z_score = if std_dev > 0.0 {
                (variation - mean).abs() / std_dev
            } else {
                0.0
            };
            if z_score > threshold {
                outliers.push((index, z_score));
            }
        }
        if outliers.is_empty() {
            continue;
        }
        let max_z = outliers.iter().map(|&(_, z)| z).fold(0.0f64, f64::max);
        let names: Vec<&str> = outliers
            .iter()
            .map(|&(index, _)| location_names[index].as_str())
            .collect();
        let name = glyph_names.get(gid).map(String::as_str).unwrap_or("");
        let message = format!(
            "Glyph {name:?} has suspiciously high variation (z-score {}) in {measurement_name} at locations:\n    {}",
            format_2(max_z),
            names.join("\n    ")
        );
        issues.push(Issue::new("suspicious_sidebearings", Severity::Warning, message).at(location));
    }
    issues
}

/// Port of Fontspector's `suspicious_sidebearings`.
pub fn suspicious_sidebearings(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let Some(fvar) = parse_fvar(table_data(font, "fvar")) else {
        return Ok(Vec::new());
    };
    if fvar.axes.is_empty() {
        return Ok(Vec::new());
    }
    let Some(metrics) = hmtx_metrics(font) else {
        return Ok(Vec::new());
    };
    let axes = &fvar.axes;
    let avar = parse_avar(table_data(font, "avar"));
    let hvar = parse_hvar(table_data(font, "HVAR"));
    let gvar_data = table_data(font, "gvar");
    let glyf = glyf_slices(font);

    let locations = designspace_peaks(
        axes,
        avar.as_ref(),
        &fvar,
        gvar_data,
        hvar.as_ref(),
        glyf.as_deref(),
        metrics.len(),
    );
    if locations.is_empty() {
        return Ok(Vec::new());
    }
    let location_names: Vec<String> = locations
        .iter()
        .map(|location| describe_location(axes, avar.as_ref(), location))
        .collect();
    let glyph_names: Vec<String> = (0..metrics.len())
        .map(|gid| glyph_name(font, gid as u32))
        .collect();
    let location = if font.has_table("gvar") {
        "gvar"
    } else if font.has_table("HVAR") {
        "HVAR"
    } else {
        "fvar"
    };

    let default = metrics_at(
        hvar.as_ref(),
        glyf.as_deref(),
        &metrics,
        &vec![0.0; axes.len()],
    );
    let at_locations: Vec<Vec<[f64; 3]>> = locations
        .iter()
        .map(|coords| metrics_at(hvar.as_ref(), glyf.as_deref(), &metrics, coords))
        .collect();

    let mut issues = Vec::new();
    for (measurement_name, index) in [
        ("left sidebearings", 0usize),
        ("right sidebearings", 1),
        ("advance widths", 2),
    ] {
        let variations: Vec<Vec<f64>> = (0..metrics.len())
            .map(|gid| {
                at_locations
                    .iter()
                    .map(|values| (values[gid][index] - default[gid][index]).abs())
                    .collect()
            })
            .collect();
        issues.extend(detect_outliers(
            &variations,
            &glyph_names,
            &location_names,
            Z_SCORE_THRESHOLD,
            measurement_name,
            location,
        ));
    }
    Ok(issues)
}

// ── tabular_kerning ────────────────────────────────────────────────────────

fn cmap_mappings(font: &Font<'_>) -> Option<Vec<(u32, u32)>> {
    if !font.has_table("cmap") {
        return None;
    }
    match font.cmap() {
        Ok(Some(cmap)) => Some(cmap.mappings()),
        _ => None,
    }
}

/// Port of Fontspector's `tabular_kerning`.
pub fn tabular_kerning(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let gsub = table_data(font, "GSUB");
    let gpos = table_data(font, "GPOS");
    let tnum = gsub_tnum(gsub);
    if !has_feature(gpos, b"kern") {
        return Ok(Vec::new());
    }
    let Some(mut mappings) = cmap_mappings(font) else {
        return Ok(Vec::new());
    };
    mappings.sort_by_key(|(cp, _gid)| *cp);
    let cp_to_gid: HashMap<u32, u32> = mappings.iter().copied().collect();
    let numeral_glyphs: HashSet<u32> = (0x30..=0x39)
        .filter_map(|cp| cp_to_gid.get(&cp).copied())
        .collect();
    if numeral_glyphs.len() < 10 {
        return Ok(Vec::new());
    }
    let mut unicode_per_glyph: HashMap<u32, u32> = HashMap::new();
    for &(cp, gid) in &mappings {
        unicode_per_glyph.insert(gid, cp);
    }

    let (tabular_numerals, tabular_glyphs): (HashSet<u32>, HashSet<u32>) = if tnum.present {
        let mut tabular_numerals = numeral_glyphs.clone();
        let mut tabular_glyphs = HashSet::new();
        for (lhs, rhs) in gsub_substitutions(gsub, &tnum.lookups) {
            for gid in rhs {
                if lhs.len() == 1 && numeral_glyphs.contains(&lhs[0]) {
                    tabular_numerals.remove(&lhs[0]);
                    tabular_numerals.insert(gid);
                } else {
                    tabular_glyphs.insert(gid);
                }
            }
        }
        (tabular_numerals, tabular_glyphs)
    } else {
        let Some(hmtx) = hmtx_metrics(font) else {
            return Ok(Vec::new());
        };
        let number_of_h_metrics = table_data(font, "hhea")
            .and_then(|hhea| u16_at(hhea, 34))
            .map(usize::from);
        let Some(number_of_h_metrics) = number_of_h_metrics else {
            return Ok(Vec::new());
        };
        let widths: HashSet<u16> = numeral_glyphs
            .iter()
            .filter_map(|gid| hmtx.get(*gid as usize).map(|metric| metric.0))
            .collect();
        if widths.len() != 1 {
            (HashSet::new(), HashSet::new())
        } else {
            let tabular_width = *widths.iter().next().unwrap();
            let mut tabular_glyphs = HashSet::new();
            for gid in 0..number_of_h_metrics {
                if numeral_glyphs.contains(&(gid as u32)) {
                    continue;
                }
                let Some(metric) = hmtx.get(gid) else {
                    continue;
                };
                if metric.0 != tabular_width {
                    continue;
                }
                let Some(codepoint) = unicode_per_glyph.get(&(gid as u32)) else {
                    continue;
                };
                if symbol_codepoint(*codepoint) {
                    tabular_glyphs.insert(gid as u32);
                }
            }
            (numeral_glyphs.clone(), tabular_glyphs)
        }
    };
    if tabular_numerals.is_empty() {
        return Ok(Vec::new());
    }
    let kernels = gpos_kernels(gpos);
    if kernels.is_empty() {
        return Ok(Vec::new());
    }

    let mut left_glyphs: Vec<u32> = tabular_glyphs
        .iter()
        .chain(tabular_numerals.iter())
        .copied()
        .collect();
    left_glyphs.sort_unstable();
    left_glyphs.dedup();
    let mut right_glyphs: Vec<u32> = tabular_numerals.iter().copied().collect();
    right_glyphs.sort_unstable();
    let mut names: HashMap<u32, String> = HashMap::new();
    for gid in left_glyphs.iter().chain(right_glyphs.iter()) {
        names.entry(*gid).or_insert_with(|| glyph_name(font, *gid));
    }

    let mut issues = Vec::new();
    for left in &left_glyphs {
        for right in &right_glyphs {
            if !kernels
                .iter()
                .any(|kernel| kernel_has_kerning(kernel, *left, *right))
            {
                continue;
            }
            issues.push(
                Issue::new(
                    "tabular_kerning",
                    Severity::Error,
                    format!("Kerning between {} and {}", names[left], names[right]),
                )
                .at("GPOS.lookups"),
            );
        }
    }
    Ok(issues)
}

// ── hinting_impact ─────────────────────────────────────────────────────────

const HINT_TABLES: [&str; 3] = ["fpgm", "prep", "cvt "];
const INSTRUCTION_SCAN_LIMIT: usize = 100;

fn sfnt_size(font: &Font<'_>) -> usize {
    let mut seen: HashSet<String> = HashSet::new();
    let mut tags: Vec<String> = Vec::new();
    for tag in font.table_names() {
        if seen.insert(tag.clone()) {
            tags.push(tag);
        }
    }
    let payload: usize = tags
        .iter()
        .map(|tag| table_data(font, tag).map_or(0, <[u8]>::len))
        .sum();
    12 + 16 * tags.len() + payload
}

fn removed_glyf_instructions(font: &Font<'_>) -> usize {
    let Some(slices) = glyf_slices(font) else {
        return 0;
    };
    let infos: Vec<OutlineInfo> = slices
        .iter()
        .filter_map(|slice| slice.and_then(outline_info))
        .collect();
    let hinted = infos
        .iter()
        .take(INSTRUCTION_SCAN_LIMIT)
        .any(|info| info.simple && info.instructions > 0);
    if !hinted {
        return 0;
    }
    infos
        .iter()
        .map(|info| if info.simple { info.instructions } else { 0 })
        .sum()
}

/// Port of Fontspector's `hinting_impact`.
pub fn hinting_impact(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !HINT_TABLES.iter().any(|tag| font.has_table(tag)) {
        return Ok(Vec::new());
    }
    let hinted_size = sfnt_size(font);
    let mut removed = 0usize;
    for tag in HINT_TABLES {
        if font.has_table(tag) {
            removed += 16 + table_data(font, tag).map_or(0, <[u8]>::len);
        }
    }
    removed += removed_glyf_instructions(font);
    let dehinted_size = hinted_size.saturating_sub(removed);
    let increase = hinted_size - dehinted_size;
    let change = if dehinted_size == 0 {
        "inf".to_string()
    } else {
        format_1(((hinted_size as f64 / dehinted_size as f64) - 1.0) * 100.0)
    };
    let message = format!(
        "Hinting filesize impact:\n\n |               | Font file     |\n |:------------- | ---------------:|\n | Dehinted Size | {dehinted_size} |\n | Hinted Size   | {hinted_size}   |\n | Increase      | {increase}      |\n | Change        | {change} %  |"
    );
    Ok(vec![
        Issue::new("hinting_impact", Severity::Info, message).at("glyf"),
    ])
}

// ── freetype_rasterizer ────────────────────────────────────────────────────

fn outline_location(font: &Font<'_>) -> Option<&'static str> {
    if font.has_table("glyf") && font.has_table("loca") {
        Some("glyf")
    } else if font.has_table("CFF ") {
        Some("CFF ")
    } else if font.has_table("CFF2") {
        Some("CFF2")
    } else {
        None
    }
}

fn glyph_for_check_codepoint(font: &Font<'_>) -> usize {
    if !font.has_table("cmap") {
        return 0;
    }
    match font.cmap() {
        Ok(Some(cmap)) => cmap
            .mappings()
            .into_iter()
            .find(|(cp, _gid)| *cp == 0x2705)
            .map(|(_cp, gid)| gid as usize)
            .unwrap_or(0),
        _ => 0,
    }
}

fn decode_glyph(font: &Font<'_>) -> Result<(), String> {
    let gid = glyph_for_check_codepoint(font);
    if let Some(num_glyphs) = font.maxp().ok().flatten().map(|m| u32::from(m.num_glyphs)) {
        if gid as u32 >= num_glyphs {
            return Err(format!(
                "glyph_id {gid} exceeds number of glyphs ({num_glyphs})"
            ));
        }
    }
    let outlines = match font.outlines() {
        Ok(Some(outlines)) => outlines,
        Ok(None) => return Ok(()),
        Err(e) => return Err(e.message),
    };
    match outlines.decode_points(gid) {
        Ok(_) => Ok(()),
        Err(e) => Err(e.message),
    }
}

/// Best-effort port of Fontspector's `freetype_rasterizer` without FreeType.
pub fn freetype_rasterizer(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(location) = outline_location(font) else {
        return Ok(Vec::new());
    };
    match decode_glyph(font) {
        Ok(()) => Ok(Vec::new()),
        Err(message) => Ok(vec![
            Issue::new("freetype_rasterizer", Severity::Error, message).at(location),
        ]),
    }
}

// ── interpolation_issues ───────────────────────────────────────────────────

/// Fontspector's `interpolation_issues` runs the external `interpolatable`
/// crate's BezGlyph compatibility suite, which neither engine implements.
/// Both tiers deliberately return no issues (documented parity gap).
pub fn interpolation_issues(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

// ── varfont/duplexed_axis_reflow ───────────────────────────────────────────

const DUPLEXED_AXES: [&str; 2] = ["GRAD", "ROND"];

fn delta_x_at(tuple: &crate::instance::gvar::Tuple, point: usize) -> Option<i32> {
    match &tuple.points {
        None => tuple.dx.get(point).copied(),
        Some(points) => {
            let index = points.iter().position(|&p| p == point)?;
            tuple.dx.get(index).copied()
        }
    }
}

fn position_string(axes: &[Axis], peak: &[f64]) -> String {
    let mut parts = Vec::new();
    for (index, value) in peak.iter().enumerate() {
        let Some(axis) = axes.get(index) else {
            continue;
        };
        parts.push(format!("{}={}", axis.tag, format_number(*value)));
    }
    parts.join(", ")
}

fn glyph_reflow_issues(
    font: &Font<'_>,
    axes: &[Axis],
    axis_indices: &[usize],
    gvar_data: &[u8],
) -> BTreeMap<String, BTreeSet<(u32, String)>> {
    let mut bad_glyphs: BTreeMap<String, BTreeSet<(u32, String)>> = BTreeMap::new();
    let Some(glyf) = glyf_slices(font) else {
        return bad_glyphs;
    };
    let Some(num_glyphs) = table_data(font, "maxp")
        .and_then(|maxp| u16_at(maxp, 4))
        .map(usize::from)
    else {
        return bad_glyphs;
    };
    let Ok(reader) = crate::instance::gvar::Gvar::new(gvar_data) else {
        return bad_glyphs;
    };
    for gid in 0..num_glyphs {
        let info = glyf.get(gid).copied().flatten().and_then(outline_info);
        let Some(info) = info else {
            continue;
        };
        let Ok(tuples) = reader.tuples_for(gid, info.point_count + 4) else {
            continue;
        };
        let hadvance_point = info.point_count + 1;
        for tuple in tuples {
            let affected: Vec<usize> = axis_indices
                .iter()
                .copied()
                .filter(|&index| tuple.peak.get(index).is_some_and(|v| *v != 0.0))
                .collect();
            if affected.is_empty() {
                continue;
            }
            let Some(advance_delta) = delta_x_at(&tuple, hadvance_point) else {
                continue;
            };
            if advance_delta == 0 {
                continue;
            }
            let position = position_string(axes, &tuple.peak);
            for index in affected {
                let Some(axis) = axes.get(index) else {
                    continue;
                };
                bad_glyphs
                    .entry(axis.tag.clone())
                    .or_default()
                    .insert((gid as u32, position.clone()));
            }
        }
    }
    bad_glyphs
}

fn gdef_var_store(data: &[u8]) -> Option<VarStore> {
    if data.len() < 18 {
        return None;
    }
    let major = u16_at(data, 0)?;
    let minor = u16_at(data, 2)?;
    if !(major == 1 && minor >= 3) {
        return None;
    }
    let offset = u32_at(data, 14)?;
    if offset == 0 {
        return None;
    }
    parse_var_store(Some(data), offset as usize)
}

fn variation_device_matches(
    gpos: &[u8],
    store: &VarStore,
    effective_regions: &HashSet<usize>,
    device_abs: usize,
) -> bool {
    if u16_at(gpos, device_abs + 4) != Some(0x8000) {
        return false;
    }
    let Some(outer) = u16_at(gpos, device_abs).map(usize::from) else {
        return false;
    };
    let Some(inner) = u16_at(gpos, device_abs + 2).map(usize::from) else {
        return false;
    };
    let Some(values) = var_data_row_values(store, outer, inner) else {
        return false;
    };
    let Some(data) = store.datas.get(outer) else {
        return false;
    };
    for (index, &value) in values.iter().enumerate() {
        let Some(region_index) = data.region_indices.get(index) else {
            continue;
        };
        if effective_regions.contains(region_index) && value != 0 {
            return true;
        }
    }
    false
}

fn first_variation_kern_pair(
    gpos: &[u8],
    kernels: &[Kernel],
    store: &VarStore,
    effective_regions: &HashSet<usize>,
) -> Option<(u32, u32)> {
    for kernel in kernels {
        match kernel {
            Kernel::Format1 { devices, .. } => {
                for &(left, right, device_abs) in devices {
                    if variation_device_matches(gpos, store, effective_regions, device_abs) {
                        return Some((left, right));
                    }
                }
            }
            Kernel::Format2 {
                class1,
                class2,
                device_cells,
                c1_count,
                c2_count,
                ..
            } => {
                for i in 0..usize::from(*c1_count) {
                    for j in 0..usize::from(*c2_count) {
                        let Some(&device_abs) = device_cells.get(&(i as u16, j as u16)) else {
                            continue;
                        };
                        if !variation_device_matches(gpos, store, effective_regions, device_abs) {
                            continue;
                        }
                        let left = class1
                            .iter()
                            .filter(|(_, cls)| usize::from(**cls) == i)
                            .map(|(gid, _)| *gid)
                            .min();
                        let right = class2
                            .iter()
                            .filter(|(_, cls)| usize::from(**cls) == j)
                            .map(|(gid, _)| *gid)
                            .min();
                        if let (Some(left), Some(right)) = (left, right) {
                            return Some((left, right));
                        }
                    }
                }
            }
        }
    }
    None
}

fn kerning_reflow_issues(font: &Font<'_>, axis_indices: &[usize]) -> Vec<Issue> {
    let Some(gpos) = table_data(font, "GPOS") else {
        return Vec::new();
    };
    let Some(gdef) = table_data(font, "GDEF") else {
        return Vec::new();
    };
    let Some(store) = gdef_var_store(gdef) else {
        return Vec::new();
    };
    let kernels = gpos_kernels(Some(gpos));
    if kernels.is_empty() {
        return Vec::new();
    }
    let mut issues = Vec::new();
    let mut effective_regions: HashSet<usize> = HashSet::new();
    for &index in axis_indices {
        for (region_index, region) in store.regions.iter().enumerate() {
            let Some(axis) = region.get(index) else {
                continue;
            };
            if axis.start != axis.peak || axis.peak != axis.finish {
                effective_regions.insert(region_index);
            }
        }
        if effective_regions.is_empty() {
            continue;
        }
        let Some((left, right)) =
            first_variation_kern_pair(gpos, &kernels, &store, &effective_regions)
        else {
            continue;
        };
        issues.push(
            Issue::new(
                "varfont/duplexed_axis_reflow",
                Severity::Error,
                format!(
                    "Kerning rules cause variation in horizontal advance on a duplexed axis (e.g. {}/{})",
                    glyph_name(font, left),
                    glyph_name(font, right)
                ),
            )
            .at("GPOS.lookups"),
        );
    }
    issues
}

/// Port of Fontspector's `varfont/duplexed_axis_reflow`.
pub fn varfont_duplexed_axis_reflow(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let fvar = parse_fvar(table_data(font, "fvar"));
    let axes = fvar.map(|f| f.axes).unwrap_or_default();
    let axis_indices: Vec<usize> = axes
        .iter()
        .enumerate()
        .filter(|(_index, axis)| DUPLEXED_AXES.contains(&axis.tag.as_str()))
        .map(|(index, _axis)| index)
        .collect();
    if axis_indices.is_empty() {
        return Ok(Vec::new());
    }
    let Some(gvar_data) = table_data(font, "gvar") else {
        return Err(CheckError::new(
            "RuntimeError",
            "Font is not a TrueType variable font (missing gvar table)",
        ));
    };

    let mut issues = Vec::new();
    let bad_glyphs = glyph_reflow_issues(font, &axes, &axis_indices, gvar_data);
    for (tag, entries) in &bad_glyphs {
        let items: Vec<String> = entries
            .iter()
            .map(|(gid, position)| format!("{} at position {position}", glyph_name(font, *gid)))
            .collect();
        issues.push(
            Issue::new(
                "varfont/duplexed_axis_reflow",
                Severity::Error,
                format!(
                    "The following glyphs have variation in horizontal advance due to duplexed axis {tag}:\n{}",
                    bullet_list(&items)
                ),
            )
            .at("gvar"),
        );
    }
    issues.extend(kerning_reflow_issues(font, &axis_indices));
    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sfnt(tables: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let n = tables.len();
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&(n as u16).to_be_bytes());
        out.extend_from_slice(&[0u8; 6]);
        let mut offset = 12 + 16 * n;
        for (tag, data) in tables {
            let mut raw_tag = [b' '; 4];
            let bytes = tag.as_bytes();
            raw_tag[..bytes.len().min(4)].copy_from_slice(&bytes[..bytes.len().min(4)]);
            out.extend_from_slice(&raw_tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len();
        }
        for (_tag, data) in tables {
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn hinting_impact_measures_table_payloads() {
        let fpgm = vec![0u8; 10];
        let head = vec![0u8; 4];
        let sfnt = build_sfnt(&[("fpgm", fpgm), ("head", head)]);
        let font = Font::from_bytes(&sfnt).unwrap();
        let issues = hinting_impact(&font).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, Severity::Info);
        assert!(issues[0].message.contains(" | Dehinted Size | 32 |"));
        assert!(issues[0].message.contains(" | Hinted Size   | 58   |"));
        assert!(issues[0].message.contains(" | Increase      | 26      |"));
    }

    #[test]
    fn reflow_flags_grad_advance_phantom_delta() {
        let mut fvar = Vec::new();
        for v in [1u16, 0, 16, 0, 1, 20, 0, 8] {
            fvar.extend_from_slice(&v.to_be_bytes());
        }
        fvar.extend_from_slice(b"GRAD");
        for v in [0i32, 0, 6_553_600] {
            fvar.extend_from_slice(&v.to_be_bytes());
        }
        for v in [0u16, 256] {
            fvar.extend_from_slice(&v.to_be_bytes());
        }
        let mut gvar = Vec::new();
        for v in [1u16, 0, 1, 0] {
            gvar.extend_from_slice(&v.to_be_bytes());
        }
        gvar.extend_from_slice(&0u32.to_be_bytes());
        for v in [1u16, 1] {
            gvar.extend_from_slice(&v.to_be_bytes());
        }
        gvar.extend_from_slice(&28u32.to_be_bytes());
        for v in [0u32, 22] {
            gvar.extend_from_slice(&v.to_be_bytes());
        }
        for v in [1u16, 10, 12, 0x8000] {
            gvar.extend_from_slice(&v.to_be_bytes());
        }
        gvar.extend_from_slice(&0x4000i16.to_be_bytes());
        gvar.extend_from_slice(&[0x04, 0, 0, 5, 0, 0]);
        gvar.extend_from_slice(&[0x04, 0, 0, 0, 0, 0]);
        let mut glyph = Vec::new();
        glyph.extend_from_slice(&1i16.to_be_bytes());
        for _ in 0..4 {
            glyph.extend_from_slice(&0i16.to_be_bytes());
        }
        glyph.extend_from_slice(&0u16.to_be_bytes());
        glyph.extend_from_slice(&0u16.to_be_bytes());
        glyph.extend_from_slice(&[0x31, 0]);
        let mut head = vec![0u8; 52];
        head.extend_from_slice(&[0, 0]);
        let mut maxp = Vec::new();
        for v in [0u16, 0, 1] {
            maxp.extend_from_slice(&v.to_be_bytes());
        }
        let tables = vec![
            ("maxp", maxp),
            ("head", head),
            ("loca", vec![0, 0, 0, 8]),
            ("glyf", glyph),
            ("fvar", fvar),
            ("gvar", gvar),
        ];
        // loca is short format (head.indexToLocFormat = 0); [0, 8] encodes 0 and 16.
        let sfnt = build_sfnt(&tables);
        let font = Font::from_bytes(&sfnt).unwrap();
        let issues = varfont_duplexed_axis_reflow(&font).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, Severity::Error);
        assert!(issues[0].message.contains("duplexed axis GRAD"));
        assert!(issues[0].message.contains("glyph0 at position GRAD=1"));
    }

    #[test]
    fn formats_fixed_decimals_like_ruby() {
        assert_eq!(format_2(1.006), "1.01");
        assert_eq!(format_2(0.5), "0.50");
        assert_eq!(format_2(-0.5), "-0.50");
        assert_eq!(format_1(39.44), "39.4");
        assert_eq!(format_number(1.0), "1");
        assert_eq!(format_number(0.5), "0.5");
    }

    #[test]
    fn symbol_categories_match_the_unicode_ranges() {
        assert!(symbol_codepoint(0x24)); // $
        assert!(symbol_codepoint(0x30)); // 0
        assert!(symbol_codepoint(0x20AC)); // euro
        assert!(symbol_codepoint(0x2212)); // minus sign
        assert!(!symbol_codepoint(0x41)); // A
        assert!(!symbol_codepoint(0x20)); // space
    }

    #[test]
    fn detect_outliers_reports_z_scores_above_ten() {
        let measurements: Vec<Vec<f64>> = (0..102)
            .map(|gid| vec![if gid == 0 { 100.0 } else { 0.0 }])
            .collect();
        let glyph_names: Vec<String> = (0..102).map(|gid| format!("g{gid}")).collect();
        let issues = detect_outliers(
            &measurements,
            &glyph_names,
            &["wght=900.00".to_string()],
            10.0,
            "advance widths",
            "gvar",
        );
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, Severity::Warning);
        assert!(
            issues[0]
                .message
                .starts_with("Glyph \"g0\" has suspiciously high variation")
        );
        assert!(
            issues[0]
                .message
                .contains("in advance widths at locations:\n    wght=900.00")
        );
    }

    #[test]
    fn tabular_kernel_reads_pair_pos_format_one() {
        let mut subtable = Vec::new();
        for v in [1u16, 12, 0x0004, 0, 1, 18, 1, 1, 11, 1, 1] {
            subtable.extend_from_slice(&v.to_be_bytes());
        }
        subtable.extend_from_slice(&(-50i16).to_be_bytes());
        let mut feature_list = Vec::new();
        feature_list.extend_from_slice(&1u16.to_be_bytes());
        feature_list.extend_from_slice(b"kern");
        feature_list.extend_from_slice(&8u16.to_be_bytes());
        for v in [0u16, 1, 0] {
            feature_list.extend_from_slice(&v.to_be_bytes());
        }
        let mut lookup_list = Vec::new();
        for v in [1u16, 4, 2, 0, 1, 8] {
            lookup_list.extend_from_slice(&v.to_be_bytes());
        }
        lookup_list.extend_from_slice(&subtable);
        let mut gpos = Vec::new();
        gpos.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        for v in [0u16, 10, 24] {
            gpos.extend_from_slice(&v.to_be_bytes());
        }
        gpos.extend_from_slice(&feature_list);
        gpos.extend_from_slice(&lookup_list);
        assert!(has_feature(Some(&gpos), b"kern"));
        let kernels = gpos_kernels(Some(&gpos));
        assert_eq!(kernels.len(), 1);
        assert!(kernel_has_kerning(&kernels[0], 11, 1));
        assert!(!kernel_has_kerning(&kernels[0], 11, 2));
    }
}
