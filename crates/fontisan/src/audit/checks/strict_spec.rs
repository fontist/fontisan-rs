//! `strict_spec` (strict OpenType specification validation profile): opt-in
//! checks independent of the Ruby reference's quirks. The default audit checks
//! reproduce Ruby behaviour (including some deliberate gaps); this check
//! validates the sfnt file against the OpenType specification itself.
//!
//! Rules (all issues use the `strict_spec` category; the location names the
//! rule; every rule is an error except `directory.nonzero_padding`):
//!
//! * `directory.table_order`, `directory.overlap`, `directory.out_of_bounds`,
//!   `directory.missing_table`, `directory.nonzero_padding`
//! * `checksum.table`, `checksum.head_adjustment`
//! * `loca.non_monotonic`, `loca.out_of_bounds`, `glyf.composite_gid`,
//!   `cmap.glyph_id`, `hmtx.metric_count`, `layout.offset`
//! * `colr.glyph_id`, `colr.palette_index`, `colr.var_index`, `colr.paint`,
//!   `colr.clip`, `colr.order` (COLR structure and references)
//! * `ift.patch_map`, `ift.iftx_without_ift`, `ift.compatibility_id`,
//!   `ift.charstrings`, `ift.structure` (fonts carrying `IFT `/`IFTX` tables;
//!   see `crate::ift::validate_font`)
//!
//! Malformed tables never fail the check: parse failures become structured
//! `strict_spec` issues (`<table>.parse`). WOFF/WOFF2 input is validated over
//! the decoded sfnt the loader holds; the whole-font `checkSumAdjustment` check
//! is skipped where the decoded layout is not a standalone sfnt.
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::{Font, Format};
use std::collections::{HashMap, HashSet};

pub const CODE: &str = "strict_spec";

/// Per-location cap so a heavily corrupted directory cannot flood the report.
const MAX_PER_LOCATION: usize = 8;
const HEAD_CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;
const HEAD_ADJUSTMENT_AT: usize = 8;

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut sink = Sink::default();
    let raw = font.sfnt_bytes();
    let entries = font.entries();

    check_directory(font, raw, entries, &mut sink);
    check_checksums(font, raw, entries, &mut sink);

    let head = parse_table(font.head(), "head", &mut sink);
    let hhea = parse_table(font.hhea(), "hhea", &mut sink);
    let maxp = parse_table(font.maxp(), "maxp", &mut sink);

    let loca = check_loca(font, raw, head.as_ref(), maxp.as_ref(), &mut sink);
    check_glyf_composites(font, raw, maxp.as_ref(), loca.as_deref(), &mut sink);
    check_cmap(font, raw, maxp.as_ref(), &mut sink);
    check_hmtx(font, raw, hhea.as_ref(), maxp.as_ref(), &mut sink);
    check_layout(font, raw, &mut sink);
    check_colr(font, maxp.as_ref(), &mut sink);
    check_ift(font, &mut sink);

    Ok(sink.issues)
}

/// IFT/IFTX patch map validation (W3C Incremental Font Transfer) folded into
/// the strict profile. Non-incremental fonts emit nothing.
fn check_ift(font: &Font<'_>, sink: &mut Sink) {
    for issue in crate::ift::validate_font(font) {
        let location: &'static str = match issue.kind {
            "parse" => "ift.patch_map",
            "iftx_without_ift" => "ift.iftx_without_ift",
            "compatibility_id" => "ift.compatibility_id",
            kind if kind.starts_with("cff") => "ift.charstrings",
            _ => "ift.structure",
        };
        sink.error(location, issue.message);
    }
}

#[derive(Default)]
struct Sink {
    issues: Vec<Issue>,
    counts: HashMap<&'static str, usize>,
}

impl Sink {
    fn push(&mut self, location: &'static str, severity: Severity, message: String) {
        let count = self.counts.entry(location).or_insert(0);
        if *count >= MAX_PER_LOCATION {
            return;
        }
        *count += 1;
        self.issues
            .push(Issue::new(CODE, severity, message).at(location));
    }

    fn error(&mut self, location: &'static str, message: impl Into<String>) {
        self.push(location, Severity::Error, message.into());
    }

    fn warning(&mut self, location: &'static str, message: impl Into<String>) {
        self.push(location, Severity::Warning, message.into());
    }

    fn full(&self, location: &'static str) -> bool {
        self.counts
            .get(location)
            .is_some_and(|&c| c >= MAX_PER_LOCATION)
    }
}

fn parse_table<T>(
    parsed: Result<Option<T>, crate::sfnt::Error>,
    name: &'static str,
    sink: &mut Sink,
) -> Option<T> {
    match parsed {
        Ok(v) => v,
        Err(e) => {
            // Static location per table; the caller passes its tag.
            let location: &'static str = match name {
                "head" => "head.parse",
                "hhea" => "hhea.parse",
                "maxp" => "maxp.parse",
                _ => "table.parse",
            };
            sink.error(location, format!("{name} table could not be parsed: {e}"));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// sfnt directory
// ---------------------------------------------------------------------------

fn tag_str(tag: &[u8; 4]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

fn check_directory(
    font: &Font<'_>,
    raw: &[u8],
    entries: &[crate::sfnt::TableEntry],
    sink: &mut Sink,
) {
    // Tags must be sorted in strictly ascending order. WOFF/WOFF2 input is a
    // wrapper: the sfnt directory rules apply to sfnt sources only (the
    // wrapper's decoded layout is validated through its tables).
    let sfnt_source = !is_wrapper(font.format());
    if sfnt_source {
        for pair in entries.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            match a.tag.cmp(&b.tag) {
                std::cmp::Ordering::Equal => sink.error(
                    "directory.table_order",
                    format!(
                        "Duplicate table tag '{}' in table directory",
                        tag_str(&a.tag)
                    ),
                ),
                std::cmp::Ordering::Greater => sink.error(
                    "directory.table_order",
                    format!(
                        "Table directory is not sorted by tag: '{}' precedes '{}'",
                        tag_str(&a.tag),
                        tag_str(&b.tag)
                    ),
                ),
                std::cmp::Ordering::Less => {}
            }
        }
    }

    let dir_start = font.directory_offset();
    let dir_end = dir_start
        .saturating_add(12)
        .saturating_add(16 * entries.len());
    let file_len = raw.len() as u64;

    if sfnt_source {
        if dir_end as u64 > file_len {
            sink.error(
                "directory.out_of_bounds",
                format!(
                    "Table directory ends at {dir_end} but the file is {} bytes",
                    raw.len()
                ),
            );
        }
        for e in entries {
            let tag = tag_str(&e.tag);
            let start = u64::from(e.offset);
            let end = start.saturating_add(u64::from(e.length));
            if start > file_len || end > file_len {
                sink.error(
                    "directory.out_of_bounds",
                    format!(
                        "Table '{tag}' range (offset {}, length {}) extends past the end of the file ({} bytes)",
                        e.offset, e.length, raw.len()
                    ),
                );
            }
            if e.length > 0 && start < dir_end as u64 {
                sink.error(
                    "directory.overlap",
                    format!(
                        "Table '{tag}' overlaps the table directory (offset {}, directory ends at {dir_end})",
                        e.offset
                    ),
                );
            }
        }

        // Pairwise overlap, found by sweeping ranges sorted by start.
        let mut ranges: Vec<(u64, u64, &crate::sfnt::TableEntry)> = entries
            .iter()
            .filter(|e| e.length > 0)
            .map(|e| {
                (
                    u64::from(e.offset),
                    u64::from(e.offset) + u64::from(e.length),
                    e,
                )
            })
            .collect();
        ranges.sort_by_key(|r| (r.0, r.1));
        let mut active: Option<(u64, &crate::sfnt::TableEntry)> = None;
        for (start, end, e) in ranges {
            if let Some((active_end, active_entry)) = active {
                if start < active_end {
                    sink.error(
                        "directory.overlap",
                        format!(
                            "Tables '{}' and '{}' overlap (offsets {} and {}, lengths {} and {})",
                            tag_str(&active_entry.tag),
                            tag_str(&e.tag),
                            active_entry.offset,
                            e.offset,
                            active_entry.length,
                            e.length
                        ),
                    );
                }
                if end > active_end {
                    active = Some((end, e));
                }
            } else {
                active = Some((end, e));
            }
        }
    }

    // Required tables per sfnt flavor.
    let mut missing: Vec<String> = Vec::new();
    let mut require = |tag: &str| {
        if !font.has_table(tag) {
            missing.push(tag.to_string());
        }
    };
    for tag in [
        "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post",
    ] {
        require(tag);
    }
    match font.sfnt_version {
        0x0001_0000 | 0x7472_7565 => {
            require("glyf");
            require("loca");
        }
        0x4F54_544F => {
            let cff =
                if font.has_table("CFF2") || (font.has_table("fvar") && !font.has_table("CFF ")) {
                    "CFF2"
                } else {
                    "CFF "
                };
            require(cff);
        }
        _ => {}
    }
    if font.has_table("fvar") {
        require("STAT");
    }
    for tag in missing {
        sink.error(
            "directory.missing_table",
            format!("Required table '{tag}' is missing"),
        );
    }

    // Padding: zero bytes between 4-byte-aligned table ranges and after the
    // last table. Applies to sfnt sources only.
    if sfnt_source {
        check_padding(raw, entries, sink);
    }
}

fn is_wrapper(format: Format) -> bool {
    matches!(
        format,
        Format::Woff | Format::Woff2 | Format::Woff2Collection
    )
}

fn is_woff2_layout(format: Format) -> bool {
    matches!(format, Format::Woff2 | Format::Woff2Collection)
}

fn check_padding(raw: &[u8], entries: &[crate::sfnt::TableEntry], sink: &mut Sink) {
    let spans: Vec<(usize, usize, &crate::sfnt::TableEntry)> = entries
        .iter()
        .filter(|e| e.length > 0)
        .filter_map(|e| {
            let start = usize::try_from(e.offset).ok()?;
            let len = usize::try_from(e.length).ok()?;
            Some((start, len, e))
        })
        .collect();
    let mut offsets: Vec<usize> = spans.iter().map(|(start, _, _)| *start).collect();
    offsets.sort_unstable();
    offsets.dedup();
    let mut scan_budget = raw.len().saturating_mul(4).saturating_add(1_048_576);
    for (offset, length, e) in spans {
        if sink.full("directory.nonzero_padding") {
            break;
        }
        let Some(raw_len) = offset.checked_add(length) else {
            continue;
        };
        let Some(padded_end) = offset.checked_add(length.saturating_add(3) & !3) else {
            continue;
        };
        let next_index = offsets.partition_point(|&off| off <= offset);
        let next_offset = offsets.get(next_index).copied().unwrap_or(raw.len());
        let stop = padded_end.min(next_offset).min(raw.len());
        if raw_len >= raw.len() || stop <= raw_len {
            continue;
        }
        let Some(region) = raw.get(raw_len..stop) else {
            continue;
        };
        if region.len() > scan_budget {
            sink.warning(
                "directory.nonzero_padding",
                format!(
                    "Padding validation stopped at table '{}': validation work limit exceeded",
                    tag_str(&e.tag)
                ),
            );
            break;
        }
        scan_budget -= region.len();
        if region.iter().any(|&b| b != 0) {
            sink.warning(
                "directory.nonzero_padding",
                format!(
                    "Non-zero padding bytes after table '{}' at offset {raw_len} ({} byte(s))",
                    tag_str(&e.tag),
                    stop - raw_len
                ),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// checksums
// ---------------------------------------------------------------------------

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..)
        .and_then(|s| s.get(..2))
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..)
        .and_then(|s| s.get(..4))
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn table_bytes<'a>(font: &Font<'_>, raw: &'a [u8], tag: &str) -> Option<&'a [u8]> {
    let entry = font.entries().iter().find(|e| e.tag_is(tag))?;
    let start = usize::try_from(entry.offset).ok()?;
    let end = start.checked_add(usize::try_from(entry.length).ok()?)?;
    raw.get(start..end)
}

fn checksum(data: &[u8]) -> u32 {
    checksum_with_zero(data, None, 0)
}

/// Checksum of `data`, treating bytes in `[zero_start, zero_start + zero_len)`
/// as zero (used for `head.checkSumAdjustment`).
fn checksum_with_zero(data: &[u8], zero_len: Option<usize>, zero_start: usize) -> u32 {
    let mut sum = 0u32;
    for (i, chunk) in data.chunks(4).enumerate() {
        let base = i * 4;
        let mut word = [0u8; 4];
        for (j, &b) in chunk.iter().enumerate() {
            let pos = base + j;
            let zeroed = zero_len.is_some_and(|n| pos >= zero_start && pos < zero_start + n);
            word[j] = if zeroed { 0 } else { b };
        }
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

fn check_checksums(
    font: &Font<'_>,
    raw: &[u8],
    entries: &[crate::sfnt::TableEntry],
    sink: &mut Sink,
) {
    // WOFF2 is a wrapper with its own compressed layout: the decoded tables are
    // not the original font file, so skip the sfnt checksum rules cleanly (the
    // Ruby check validates WOFF1 original checksums and skips WOFF2 too).
    if is_woff2_layout(font.format()) {
        return;
    }
    let file_len = raw.len() as u64;
    let mut budget = raw.len().saturating_mul(8).saturating_add(1_048_576);
    for e in entries {
        let start = u64::from(e.offset);
        let end = start.saturating_add(u64::from(e.length));
        if end > file_len {
            continue; // reported as directory.out_of_bounds
        }
        let Some(start) = usize::try_from(e.offset).ok() else {
            continue;
        };
        let Some(end) = start.checked_add(e.length as usize) else {
            continue;
        };
        let data_len = end - start;
        if data_len > budget {
            sink.error(
                "checksum.table",
                format!(
                    "Table '{}' was not checksummed: validation work limit exceeded",
                    tag_str(&e.tag)
                ),
            );
            break;
        }
        budget -= data_len;
        let data = &raw[start..end];
        let tag = tag_str(&e.tag);
        let computed = if e.tag_is("head") && data.len() >= HEAD_ADJUSTMENT_AT + 4 {
            checksum_with_zero(data, Some(4), HEAD_ADJUSTMENT_AT)
        } else {
            checksum(data)
        };
        if computed != e.checksum {
            sink.error(
                "checksum.table",
                format!(
                    "Table '{tag}' directory checksum is 0x{:08x} but computed checksum is 0x{:08x}",
                    e.checksum, computed
                ),
            );
        }
    }

    // head.checkSumAdjustment over the whole standalone sfnt. Skipped for WOFF
    // (the decoded layout is not the original file layout), collections and
    // dfont faces where no standalone sfnt checksum applies.
    let eligible =
        font.directory_offset() == 0 && matches!(font.format(), Format::Ttf | Format::Otf);
    if !eligible {
        return;
    }
    let Some(head) = entries.iter().find(|e| e.tag_is("head")) else {
        return;
    };
    let Some(head_start) = usize::try_from(head.offset).ok() else {
        return;
    };
    let Some(head_len) = usize::try_from(head.length).ok() else {
        return;
    };
    let Some(head_end) = head_start.checked_add(head_len) else {
        return;
    };
    if head_end > raw.len() {
        return; // directory.out_of_bounds
    }
    if head_len < HEAD_ADJUSTMENT_AT + 4 {
        sink.error(
            "checksum.head_adjustment",
            format!("head table is {head_len} bytes, too short for checkSumAdjustment"),
        );
        return;
    }
    let stored = u32_at(raw, head_start + HEAD_ADJUSTMENT_AT).unwrap_or(0);
    let sum = checksum_with_zero(raw, Some(4), head_start + HEAD_ADJUSTMENT_AT);
    let expected = HEAD_CHECKSUM_MAGIC.wrapping_sub(sum);
    if stored != expected {
        sink.error(
            "checksum.head_adjustment",
            format!("head.checkSumAdjustment is 0x{stored:08x} but must be 0x{expected:08x}"),
        );
    }
}

// ---------------------------------------------------------------------------
// loca / glyf
// ---------------------------------------------------------------------------

/// Parse and validate `loca`. Returns the decoded offsets when the table is
/// well formed (monotonically increasing and within `glyf`), so the composite
/// scan can reuse them.
fn check_loca(
    font: &Font<'_>,
    raw: &[u8],
    head: Option<&crate::sfnt::Head>,
    maxp: Option<&crate::sfnt::Maxp>,
    sink: &mut Sink,
) -> Option<Vec<u32>> {
    let (Some(head), Some(maxp)) = (head, maxp) else {
        return None;
    };
    let data = table_bytes(font, raw, "loca")?;
    let width = match head.index_to_loc_format {
        0 => 2usize,
        1 => 4usize,
        _ => return None,
    };
    let num_glyphs = usize::from(maxp.num_glyphs);
    let expected = num_glyphs.saturating_add(1);
    let available = data.len() / width;
    let count = available.min(expected);
    let mut offsets = Vec::with_capacity(count);
    for i in 0..count {
        let at = i * width;
        let value = if width == 2 {
            u64::from(u16_at(data, at).unwrap_or(0)) * 2
        } else {
            u64::from(u32_at(data, at).unwrap_or(0))
        };
        offsets.push(u32::try_from(value).unwrap_or(u32::MAX));
    }

    for (i, pair) in offsets.windows(2).enumerate() {
        if pair[1] < pair[0] {
            sink.error(
                "loca.non_monotonic",
                format!(
                    "loca offset for glyph index {} ({}) is less than glyph index {i} ({})",
                    i + 1,
                    pair[1],
                    pair[0]
                ),
            );
        }
    }
    if available < expected {
        sink.error(
            "loca.out_of_bounds",
            format!(
                "loca table has {available} offset(s) but maxp.numGlyphs={num_glyphs} requires {expected}"
            ),
        );
    }
    if let Some(glyf) = table_bytes(font, raw, "glyf") {
        let glyf_size = glyf.len() as u64;
        for (i, &off) in offsets.iter().enumerate() {
            if u64::from(off) > glyf_size {
                sink.error(
                    "loca.out_of_bounds",
                    format!(
                        "loca offset for glyph index {i} ({off}) exceeds glyf table size ({glyf_size} bytes)"
                    ),
                );
            }
        }
    }
    Some(offsets)
}

fn check_glyf_composites(
    font: &Font<'_>,
    raw: &[u8],
    maxp: Option<&crate::sfnt::Maxp>,
    offsets: Option<&[u32]>,
    sink: &mut Sink,
) {
    let (Some(maxp), Some(offsets)) = (maxp, offsets) else {
        return;
    };
    let num_glyphs = maxp.num_glyphs;
    if num_glyphs == 0 {
        return;
    }
    let Some(glyf) = table_bytes(font, raw, "glyf") else {
        return;
    };
    let glyph_count = offsets.len().saturating_sub(1);
    let mut budget = glyf.len().saturating_mul(8).saturating_add(65_536);
    for gid in 0..glyph_count {
        if sink.full("glyf.composite_gid") {
            break;
        }
        let start = offsets[gid] as usize;
        let stop = offsets[gid + 1] as usize;
        if stop <= start || stop > glyf.len() {
            continue;
        }
        if stop - start > budget {
            sink.error(
                "glyf.composite_gid",
                format!(
                    "Composite glyph scanning stopped at glyph {gid}: validation work limit exceeded"
                ),
            );
            break;
        }
        budget -= stop - start;
        let Some(glyph) = glyf.get(start..stop) else {
            continue;
        };
        if glyph.len() < 2 {
            continue;
        }
        let num_contours = i16::from_be_bytes([glyph[0], glyph[1]]);
        if num_contours >= 0 {
            continue;
        }
        let mut pos = 10usize;
        let mut components = 0usize;
        while pos + 4 <= glyph.len() {
            components += 1;
            if components > 10_000 {
                sink.error(
                    "glyf.composite_gid",
                    format!("Composite glyph {gid} has too many components"),
                );
                break;
            }
            let flags = u16::from_be_bytes([glyph[pos], glyph[pos + 1]]);
            let component_gid = u16::from_be_bytes([glyph[pos + 2], glyph[pos + 3]]);
            if component_gid >= num_glyphs {
                sink.error(
                    "glyf.composite_gid",
                    format!(
                        "Composite glyph {gid} references component GID {component_gid} (>= numGlyphs {num_glyphs})"
                    ),
                );
                if sink.full("glyf.composite_gid") {
                    break;
                }
            }
            let mut cursor = pos + 4;
            cursor += if flags & 0x0001 != 0 { 4 } else { 2 };
            cursor += if flags & 0x0008 != 0 {
                2
            } else if flags & 0x0040 != 0 {
                4
            } else if flags & 0x0080 != 0 {
                8
            } else {
                0
            };
            if cursor > glyph.len() {
                sink.error(
                    "glyf.composite_gid",
                    format!("Composite glyph {gid} has a truncated component record"),
                );
                break;
            }
            pos = cursor;
            if flags & 0x0020 == 0 {
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// cmap
// ---------------------------------------------------------------------------

const CMAP_GID_ITERATION_BUDGET: usize = 200_000;

struct CmapCtx<'a, 'b> {
    data: &'a [u8],
    num_glyphs: u16,
    budget: usize,
    sink: &'b mut Sink,
}

impl CmapCtx<'_, '_> {
    fn require_bounds(&self, offset: usize, length: usize) -> Result<(), String> {
        match offset.checked_add(length) {
            Some(end) if end <= self.data.len() => Ok(()),
            _ => Err(format!(
                "read of {length} byte(s) at offset {offset} exceeds table size {}",
                self.data.len()
            )),
        }
    }

    fn u8(&self, offset: usize) -> Result<u8, String> {
        self.require_bounds(offset, 1)?;
        Ok(self.data[offset])
    }

    fn u16(&self, offset: usize) -> Result<u16, String> {
        self.require_bounds(offset, 2)?;
        Ok(u16_at(self.data, offset).unwrap_or(0))
    }

    fn s16(&self, offset: usize) -> Result<i16, String> {
        Ok(self.u16(offset)? as i16)
    }

    fn u32(&self, offset: usize) -> Result<u32, String> {
        self.require_bounds(offset, 4)?;
        Ok(u32_at(self.data, offset).unwrap_or(0))
    }

    fn capped(&self) -> bool {
        self.sink.full("cmap.glyph_id")
    }

    fn spend(&mut self) -> Result<(), String> {
        if self.budget == 0 {
            return Err("cmap mapping budget exceeded".into());
        }
        self.budget -= 1;
        Ok(())
    }

    fn emit(&mut self, message: String) {
        self.sink.error("cmap.glyph_id", message);
    }
}

fn check_cmap(font: &Font<'_>, raw: &[u8], maxp: Option<&crate::sfnt::Maxp>, sink: &mut Sink) {
    let Some(maxp) = maxp else {
        return;
    };
    if maxp.num_glyphs == 0 {
        return;
    }
    let Some(data) = table_bytes(font, raw, "cmap") else {
        return;
    };
    let mut ctx = CmapCtx {
        data,
        num_glyphs: maxp.num_glyphs,
        budget: CMAP_GID_ITERATION_BUDGET,
        sink,
    };
    if let Err(message) = validate_cmap_view(&mut ctx) {
        ctx.emit(format!("cmap: malformed table: {message}"));
    }
}

fn validate_cmap_view(ctx: &mut CmapCtx<'_, '_>) -> Result<(), String> {
    if ctx.data.len() < 4 {
        ctx.emit(format!(
            "cmap table is {} byte(s), shorter than its header",
            ctx.data.len()
        ));
        return Ok(());
    }
    let record_count = usize::from(ctx.u16(2)?);
    let mut count = record_count;
    if 4 + count * 8 > ctx.data.len() {
        ctx.emit(format!(
            "cmap encoding record array ({record_count} records) extends past table end ({} bytes)",
            ctx.data.len()
        ));
        count = (ctx.data.len() - 4) / 8;
    }
    let mut seen = HashSet::new();
    for index in 0..count {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let offset = ctx.u32(4 + index * 8 + 4)? as usize;
        if !seen.insert(offset) {
            continue;
        }
        validate_cmap_subtable(ctx, offset)?;
    }
    Ok(())
}

fn cmap_in_bounds(data: &[u8], offset: usize, length: usize) -> bool {
    offset
        .checked_add(length)
        .is_some_and(|end| end <= data.len())
}

fn validate_cmap_subtable(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    if !cmap_in_bounds(ctx.data, offset, 2) {
        let len = ctx.data.len();
        ctx.emit(format!(
            "cmap subtable offset {offset} is outside the table ({len} bytes)"
        ));
        return Ok(());
    }
    match ctx.u16(offset)? {
        0 => validate_cmap_format0(ctx, offset),
        4 => validate_cmap_format4(ctx, offset),
        6 => validate_cmap_format6(ctx, offset),
        8 => validate_cmap_format8(ctx, offset),
        10 => validate_cmap_format10(ctx, offset),
        12 | 13 => validate_cmap_format12(ctx, offset, ctx.u16(offset)?),
        _ => Ok(()),
    }
}

fn validate_cmap_format0(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    ctx.require_bounds(offset, 6 + 256)?;
    for index in 0..256 {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let glyph = ctx.u8(offset + 6 + index)?;
        if u32::from(glyph) >= u32::from(ctx.num_glyphs) {
            let num = ctx.num_glyphs;
            emit_cmap_gid(ctx, "format 0", index as u32, u32::from(glyph), num);
        }
    }
    Ok(())
}

fn validate_cmap_format6(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    ctx.require_bounds(offset, 10)?;
    let first_code = ctx.u16(offset + 6)?;
    let entry_count = usize::from(ctx.u16(offset + 8)?);
    ctx.require_bounds(offset + 10, entry_count * 2)?;
    for index in 0..entry_count {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let glyph = ctx.u16(offset + 10 + index * 2)?;
        if glyph >= ctx.num_glyphs {
            let num = ctx.num_glyphs;
            emit_cmap_gid(
                ctx,
                "format 6",
                u32::from(first_code) + index as u32,
                u32::from(glyph),
                num,
            );
        }
    }
    Ok(())
}

fn validate_cmap_format10(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    ctx.require_bounds(offset, 20)?;
    let start_code = ctx.u32(offset + 12)?;
    let num_chars = ctx.u32(offset + 16)?;
    if num_chars > 0x10_0000 {
        return Err(format!("format 10 numChars {num_chars} is too large"));
    }
    let num_chars = num_chars as usize;
    ctx.require_bounds(offset + 20, num_chars * 2)?;
    for index in 0..num_chars {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let glyph = ctx.u16(offset + 20 + index * 2)?;
        if glyph >= ctx.num_glyphs {
            let num = ctx.num_glyphs;
            emit_cmap_gid(
                ctx,
                "format 10",
                start_code.wrapping_add(index as u32),
                u32::from(glyph),
                num,
            );
        }
    }
    Ok(())
}

fn validate_cmap_format4(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    ctx.require_bounds(offset, 14)?;
    let seg_count = usize::from(ctx.u16(offset + 6)?) / 2;
    if seg_count == 0 {
        return Ok(());
    }
    let end_codes = offset + 14;
    let start_codes = end_codes + seg_count * 2 + 2;
    let deltas = start_codes + seg_count * 2;
    let ranges = deltas + seg_count * 2;
    ctx.require_bounds(offset, 14)?;
    ctx.require_bounds(offset + 14, seg_count * 8 + 2)?;
    for index in 0..seg_count {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let start_code = ctx.u16(start_codes + index * 2)?;
        let end_code = ctx.u16(end_codes + index * 2)?;
        if start_code > end_code {
            continue;
        }
        let delta = i32::from(ctx.s16(deltas + index * 2)?);
        let range_offset = usize::from(ctx.u16(ranges + index * 2)?);
        if range_offset == 0 {
            let max_gid = format4_delta_max_gid(start_code, end_code, delta);
            if max_gid >= u32::from(ctx.num_glyphs) {
                let num = ctx.num_glyphs;
                ctx.emit(format!(
                    "cmap format 4 segment U+{start_code:04X}..U+{end_code:04X} maps glyph IDs up to {max_gid} (>= numGlyphs {num})"
                ));
            }
        } else {
            let range_base = ranges + index * 2 + range_offset;
            for code in u32::from(start_code)..=u32::from(end_code) {
                if ctx.capped() {
                    break;
                }
                ctx.spend()?;
                let address = range_base + ((code - u32::from(start_code)) as usize) * 2;
                let word = ctx.u16(address)?;
                if word == 0 {
                    continue;
                }
                let glyph = ((i32::from(word) + delta) & 0xFFFF) as u32;
                if glyph >= u32::from(ctx.num_glyphs) {
                    let num = ctx.num_glyphs;
                    emit_cmap_gid(ctx, "format 4", code, glyph, num);
                }
            }
        }
    }
    Ok(())
}

fn format4_delta_max_gid(start_code: u16, end_code: u16, delta: i32) -> u32 {
    let span = u32::from(end_code) - u32::from(start_code);
    if span >= 0xFFFF {
        return 0xFFFF;
    }
    let first_gid = ((i32::from(start_code) + delta) & 0xFFFF) as u32;
    let last_gid = ((i32::from(end_code) + delta) & 0xFFFF) as u32;
    if ((last_gid.wrapping_sub(first_gid)) & 0xFFFF) == span {
        last_gid
    } else {
        0xFFFF
    }
}

fn validate_cmap_format8(ctx: &mut CmapCtx<'_, '_>, offset: usize) -> Result<(), String> {
    ctx.require_bounds(offset, 12 + 8192 + 4)?;
    let num_groups = ctx.u32(offset + 12 + 8192)?;
    validate_cmap_groups(ctx, offset + 12 + 8192 + 4, num_groups, "format 8", 12)
}

fn validate_cmap_format12(
    ctx: &mut CmapCtx<'_, '_>,
    offset: usize,
    format: u16,
) -> Result<(), String> {
    ctx.require_bounds(offset, 16)?;
    let num_groups = ctx.u32(offset + 12)?;
    validate_cmap_groups(
        ctx,
        offset + 16,
        num_groups,
        &format!("format {format}"),
        format,
    )
}

fn validate_cmap_groups(
    ctx: &mut CmapCtx<'_, '_>,
    groups_start: usize,
    num_groups: u32,
    label: &str,
    format: u16,
) -> Result<(), String> {
    if groups_start > ctx.data.len() {
        return Err(format!(
            "{label} group array starts past table end ({} bytes)",
            ctx.data.len()
        ));
    }
    let available = ((ctx.data.len() - groups_start) / 12) as u32;
    let mut count = num_groups;
    if count > available {
        ctx.emit(format!(
            "cmap {label} declares {num_groups} groups but only {available} fit in the table"
        ));
        count = available;
    }
    for index in 0..count {
        if ctx.capped() {
            break;
        }
        ctx.spend()?;
        let position = groups_start + index as usize * 12;
        let first_code = ctx.u32(position)?;
        let last_code = ctx.u32(position + 4)?;
        let start_gid = ctx.u32(position + 8)?;
        if first_code > last_code {
            continue;
        }
        let max_gid = if format == 13 {
            u64::from(start_gid)
        } else {
            u64::from(start_gid) + u64::from(last_code - first_code)
        };
        if max_gid >= u64::from(ctx.num_glyphs) {
            let num = ctx.num_glyphs;
            ctx.emit(format!(
                "cmap {label} group U+{first_code:04X}..U+{last_code:04X} maps GID {max_gid} (>= numGlyphs {num})"
            ));
        }
    }
    Ok(())
}

fn emit_cmap_gid(ctx: &mut CmapCtx<'_, '_>, label: &str, code: u32, glyph: u32, num_glyphs: u16) {
    ctx.emit(format!(
        "cmap {label} maps U+{code:04X} to GID {glyph} (>= numGlyphs {num_glyphs})"
    ));
}

// ---------------------------------------------------------------------------
// hmtx
// ---------------------------------------------------------------------------

fn check_hmtx(
    font: &Font<'_>,
    raw: &[u8],
    hhea: Option<&crate::sfnt::Hhea>,
    maxp: Option<&crate::sfnt::Maxp>,
    sink: &mut Sink,
) {
    let (Some(hhea), Some(maxp)) = (hhea, maxp) else {
        return;
    };
    if maxp.num_glyphs == 0 {
        return;
    }
    if !font.has_table("hmtx") {
        return;
    }
    let Some(data) = table_bytes(font, raw, "hmtx") else {
        return; // directory.out_of_bounds
    };
    let n = usize::from(hhea.number_of_h_metrics);
    let glyphs = usize::from(maxp.num_glyphs);
    if n == 0 || n > glyphs {
        sink.error(
            "hmtx.metric_count",
            format!(
                "hhea.numberOfHMetrics is {n} but must be between 1 and maxp.numGlyphs ({glyphs})"
            ),
        );
        return;
    }
    let expected = 4 * n + 2 * (glyphs - n);
    if data.len() != expected {
        sink.error(
            "hmtx.metric_count",
            format!(
                "hmtx table is {} byte(s) but hhea.numberOfHMetrics={n} and maxp.numGlyphs={glyphs} require {expected}",
                data.len()
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// COLR / CPAL references
// ---------------------------------------------------------------------------

/// COLR structure and references: glyph IDs below `maxp.numGlyphs`, palette
/// indices below `CPAL.numPaletteEntries` (`0xFFFF` is the text foreground
/// colour), paint graphs and LayerList entries that resolve, `varIndexBase`
/// sequences that do not overflow, sorted base glyph / clip records and
/// non-overlapping clip ranges.
fn check_colr(font: &Font<'_>, maxp: Option<&crate::sfnt::Maxp>, sink: &mut Sink) {
    if !font.has_table("COLR") {
        return;
    }
    let colr = match font.colr() {
        Ok(Some(colr)) => colr,
        Ok(None) => return,
        Err(e) => {
            sink.error(
                "colr.paint",
                format!(
                    "COLR table could not be parsed: {}: {}",
                    e.class.ruby_name(),
                    e.message
                ),
            );
            return;
        }
    };
    let num_glyphs = maxp.map_or(u32::MAX, |m| u32::from(m.num_glyphs));
    let palette_entries = match font.cpal() {
        Ok(Some(cpal)) => Some(usize::from(cpal.num_palette_entries)),
        Ok(None) => None,
        Err(e) => {
            sink.error(
                "colr.palette_index",
                format!(
                    "CPAL table could not be parsed: {}: {}",
                    e.class.ruby_name(),
                    e.message
                ),
            );
            None
        }
    };
    for issue in colr.validate_references(num_glyphs, palette_entries) {
        sink.error(issue.kind.location(), issue.message);
    }
}

// ---------------------------------------------------------------------------
// GSUB / GPOS / GDEF offsets and bounds
// ---------------------------------------------------------------------------

fn check_layout(font: &Font<'_>, raw: &[u8], sink: &mut Sink) {
    for tag in ["GSUB", "GPOS"] {
        if let Some(data) = table_bytes(font, raw, tag) {
            let mut ctx = LayoutCtx::new(tag, data, sink);
            ctx.validate_layout();
        }
    }
    if let Some(data) = table_bytes(font, raw, "GDEF") {
        let mut ctx = LayoutCtx::new("GDEF", data, sink);
        ctx.validate_gdef();
    }
}

struct LayoutCtx<'a> {
    name: &'static str,
    data: &'a [u8],
    sink: &'a mut Sink,
    budget: usize,
    stopped: bool,
    scripts_seen: HashSet<usize>,
    features_seen: HashSet<usize>,
    lookups_seen: HashSet<usize>,
    langsys_seen: HashSet<usize>,
}

impl<'a> LayoutCtx<'a> {
    fn new(name: &'static str, data: &'a [u8], sink: &'a mut Sink) -> Self {
        let budget = data
            .len()
            .saturating_mul(16)
            .saturating_add(1024)
            .min(4_000_000);
        Self {
            name,
            data,
            sink,
            budget,
            stopped: false,
            scripts_seen: HashSet::new(),
            features_seen: HashSet::new(),
            lookups_seen: HashSet::new(),
            langsys_seen: HashSet::new(),
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.sink.error("layout.offset", message.into());
    }

    fn tick(&mut self) -> bool {
        if self.budget == 0 {
            if !self.stopped {
                self.stopped = true;
                self.fail(format!(
                    "{} table structure validation exceeded the work limit",
                    self.name
                ));
            }
            return false;
        }
        self.budget -= 1;
        true
    }

    fn resolve_u32(&mut self, base: usize, rel: u32, what: &str) -> Option<usize> {
        if rel == 0 {
            self.fail(format!("{} {what} is 0", self.name));
            return None;
        }
        let abs = base.checked_add(rel as usize);
        match abs {
            Some(a) if a < self.data.len() => Some(a),
            _ => {
                self.fail(format!(
                    "{} {what} {rel} is out of bounds (table length {})",
                    self.name,
                    self.data.len()
                ));
                None
            }
        }
    }

    fn resolve(&mut self, base: usize, rel: u16, what: &str) -> Option<usize> {
        self.resolve_u32(base, u32::from(rel), what)
    }

    fn need(&mut self, at: usize, len: usize, what: &str) -> bool {
        match at.checked_add(len) {
            Some(end) if end <= self.data.len() => true,
            _ => {
                self.fail(format!(
                    "{} {what} is truncated (needs {len} bytes at offset {at}, table length {})",
                    self.name,
                    self.data.len()
                ));
                false
            }
        }
    }

    fn validate_layout(&mut self) {
        if self.data.len() < 10 {
            self.fail(format!(
                "{} table is {} bytes but the header needs 10",
                self.name,
                self.data.len()
            ));
            return;
        }
        let major = u16_at(self.data, 0).unwrap_or(0);
        let minor = u16_at(self.data, 2).unwrap_or(0);
        if major != 1 {
            self.fail(format!(
                "{} majorVersion is {major} but must be 1",
                self.name
            ));
            return;
        }
        let feature_variations = if minor >= 1 {
            if self.data.len() < 14 {
                self.fail(format!(
                    "{} header is {} bytes but version 1.1 needs 14",
                    self.name,
                    self.data.len()
                ));
                None
            } else {
                u32_at(self.data, 10)
            }
        } else {
            None
        };
        let script_off = u16_at(self.data, 4).unwrap_or(0);
        let feature_off = u16_at(self.data, 6).unwrap_or(0);
        let lookup_off = u16_at(self.data, 8).unwrap_or(0);

        let lookup_count = self
            .resolve(0, lookup_off, "LookupList")
            .and_then(|base| self.validate_lookup_list(base));
        let feature_count = self
            .resolve(0, feature_off, "FeatureList")
            .and_then(|base| self.validate_feature_list(base, lookup_count));
        if let Some(base) = self.resolve(0, script_off, "ScriptList") {
            self.validate_script_list(base, feature_count);
        }
        if let Some(rel) = feature_variations {
            if rel != 0 {
                if let Some(base) = self.resolve_u32(0, rel, "FeatureVariations") {
                    self.validate_feature_variations(base, feature_count);
                }
            }
        }
    }

    fn validate_lookup_list(&mut self, base: usize) -> Option<u16> {
        if !self.need(base, 2, "LookupList header") {
            return None;
        }
        let count = u16_at(self.data, base).unwrap_or(0);
        let records_at = base + 2;
        if !self.need(records_at, usize::from(count) * 2, "LookupList offsets") {
            return Some(count);
        }
        for i in 0..count {
            if !self.tick() {
                break;
            }
            let rel = u16_at(self.data, records_at + usize::from(i) * 2).unwrap_or(0);
            let Some(lookup) = self.resolve(base, rel, &format!("LookupList lookupOffsets[{i}]"))
            else {
                continue;
            };
            if !self.lookups_seen.insert(lookup) || self.stopped {
                continue;
            }
            self.validate_lookup(lookup, i);
        }
        Some(count)
    }

    fn validate_lookup(&mut self, at: usize, index: u16) {
        if !self.need(at, 6, &format!("Lookup[{index}] header")) {
            return;
        }
        let lookup_type = u16_at(self.data, at).unwrap_or(0);
        let lookup_flag = u16_at(self.data, at + 2).unwrap_or(0);
        let sub_count = u16_at(self.data, at + 4).unwrap_or(0);
        let offsets_at = at + 6;
        if !self.need(
            offsets_at,
            usize::from(sub_count) * 2,
            &format!("Lookup[{index}] subtableOffsets"),
        ) {
            return;
        }
        for j in 0..sub_count {
            if !self.tick() {
                return;
            }
            let rel = u16_at(self.data, offsets_at + usize::from(j) * 2).unwrap_or(0);
            let Some(sub) = self.resolve(at, rel, &format!("Lookup[{index}] subtableOffsets[{j}]"))
            else {
                continue;
            };
            if !self.need(sub, 2, &format!("Lookup[{index}] subtable[{j}]")) {
                continue;
            }
            if lookup_type == 9 {
                if !self.need(sub, 8, &format!("Lookup[{index}] extension subtable")) {
                    continue;
                }
                let ext_type = u16_at(self.data, sub + 2).unwrap_or(0);
                if ext_type == 9 {
                    self.fail(format!(
                        "{} Lookup[{index}] subtable[{j}] extensionLookupType is 9 (extension lookups cannot nest)",
                        self.name
                    ));
                }
                let ext_off = u32_at(self.data, sub + 4).unwrap_or(0);
                let _ = self.resolve_u32(
                    sub,
                    ext_off,
                    &format!("Lookup[{index}] subtable[{j}] extensionOffset"),
                );
            }
        }
        if lookup_flag & 0x0010 != 0 {
            let at_mark = offsets_at + usize::from(sub_count) * 2;
            self.need(at_mark, 2, &format!("Lookup[{index}] markFilteringSet"));
        }
    }

    fn validate_feature_list(&mut self, base: usize, lookup_count: Option<u16>) -> Option<u16> {
        if !self.need(base, 2, "FeatureList header") {
            return None;
        }
        let count = u16_at(self.data, base).unwrap_or(0);
        let records_at = base + 2;
        if !self.need(records_at, usize::from(count) * 6, "FeatureList records") {
            return Some(count);
        }
        for i in 0..count {
            if !self.tick() {
                break;
            }
            let rel = u16_at(self.data, records_at + usize::from(i) * 6 + 4).unwrap_or(0);
            let Some(feature) =
                self.resolve(base, rel, &format!("FeatureList featureOffsets[{i}]"))
            else {
                continue;
            };
            if !self.features_seen.insert(feature) || self.stopped {
                continue;
            }
            self.validate_feature(feature, lookup_count, i);
        }
        Some(count)
    }

    fn validate_feature(&mut self, at: usize, lookup_count: Option<u16>, index: u16) {
        if !self.need(at, 4, &format!("Feature[{index}] header")) {
            return;
        }
        let params_off = u16_at(self.data, at).unwrap_or(0);
        let lookup_index_count = u16_at(self.data, at + 2).unwrap_or(0);
        let indices_at = at + 4;
        if !self.need(
            indices_at,
            usize::from(lookup_index_count) * 2,
            &format!("Feature[{index}] lookupListIndices"),
        ) {
            return;
        }
        if params_off != 0 {
            let _ = self.resolve(
                at,
                params_off,
                &format!("Feature[{index}] featureParamsOffset"),
            );
        }
        if let Some(lc) = lookup_count {
            for k in 0..lookup_index_count {
                if !self.tick() {
                    return;
                }
                let idx = u16_at(self.data, indices_at + usize::from(k) * 2).unwrap_or(0);
                if idx >= lc {
                    self.fail(format!(
                        "{} Feature[{index}] lookup index {idx} is out of range (lookupCount is {lc})",
                        self.name
                    ));
                }
            }
        }
    }

    fn validate_script_list(&mut self, base: usize, feature_count: Option<u16>) {
        if !self.need(base, 2, "ScriptList header") {
            return;
        }
        let count = u16_at(self.data, base).unwrap_or(0);
        let records_at = base + 2;
        if !self.need(records_at, usize::from(count) * 6, "ScriptList records") {
            return;
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let record_at = records_at + usize::from(i) * 6;
            let rel = u16_at(self.data, record_at + 4).unwrap_or(0);
            let Some(script) = self.resolve(base, rel, &format!("ScriptList scriptOffsets[{i}]"))
            else {
                continue;
            };
            if !self.scripts_seen.insert(script) || self.stopped {
                continue;
            }
            self.validate_script(script, feature_count, i);
        }
    }

    fn validate_script(&mut self, at: usize, feature_count: Option<u16>, index: u16) {
        if !self.need(at, 4, &format!("Script[{index}] header")) {
            return;
        }
        let default_lang_sys = u16_at(self.data, at).unwrap_or(0);
        let lang_sys_count = u16_at(self.data, at + 2).unwrap_or(0);
        let records_at = at + 4;
        if !self.need(
            records_at,
            usize::from(lang_sys_count) * 6,
            &format!("Script[{index}] LangSysRecords"),
        ) {
            return;
        }
        if default_lang_sys != 0 {
            if let Some(lang) = self.resolve(at, default_lang_sys, "Script defaultLangSysOffset") {
                self.validate_lang_sys(lang, feature_count);
            }
        }
        for j in 0..lang_sys_count {
            if !self.tick() {
                return;
            }
            let rel = u16_at(self.data, records_at + usize::from(j) * 6 + 4).unwrap_or(0);
            let Some(lang) = self.resolve(at, rel, &format!("Script[{index}] langSysOffsets[{j}]"))
            else {
                continue;
            };
            if self.stopped {
                continue;
            }
            self.validate_lang_sys(lang, feature_count);
        }
    }

    fn validate_lang_sys(&mut self, at: usize, feature_count: Option<u16>) {
        if !self.langsys_seen.insert(at) {
            return;
        }
        if !self.need(at, 6, "LangSys header") {
            return;
        }
        let required_feature = u16_at(self.data, at + 2).unwrap_or(0);
        let feature_index_count = u16_at(self.data, at + 4).unwrap_or(0);
        let indices_at = at + 6;
        if !self.need(
            indices_at,
            usize::from(feature_index_count) * 2,
            "LangSys featureIndices",
        ) {
            return;
        }
        if let Some(fc) = feature_count {
            if required_feature != 0xFFFF && required_feature >= fc {
                self.fail(format!(
                    "{} LangSys requiredFeatureIndex {required_feature} is out of range (featureCount is {fc})",
                    self.name
                ));
            }
            for k in 0..feature_index_count {
                if !self.tick() {
                    return;
                }
                let idx = u16_at(self.data, indices_at + usize::from(k) * 2).unwrap_or(0);
                if idx >= fc {
                    self.fail(format!(
                        "{} LangSys feature index {idx} is out of range (featureCount is {fc})",
                        self.name
                    ));
                }
            }
        }
    }

    fn validate_feature_variations(&mut self, at: usize, feature_count: Option<u16>) {
        if !self.need(at, 8, "FeatureVariations header") {
            return;
        }
        let count = u32_at(self.data, at + 4).unwrap_or(0) as usize;
        let records_at = at + 8;
        let Some(records_len) = count.checked_mul(8) else {
            self.fail(format!(
                "{} FeatureVariations record count is too large",
                self.name
            ));
            return;
        };
        if !self.need(records_at, records_len, "FeatureVariations records") {
            return;
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rec = records_at + i * 8;
            let condition_off = u32_at(self.data, rec).unwrap_or(0);
            let substitution_off = u32_at(self.data, rec + 4).unwrap_or(0);
            if condition_off != 0 {
                if let Some(cond) = self.resolve_u32(
                    at,
                    condition_off,
                    &format!("FeatureVariations conditionSetOffsets[{i}]"),
                ) {
                    self.validate_condition_set(cond);
                }
            }
            if substitution_off != 0 {
                if let Some(sub) = self.resolve_u32(
                    at,
                    substitution_off,
                    &format!("FeatureVariations featureTableSubstitutionOffsets[{i}]"),
                ) {
                    self.validate_feature_table_substitution(sub, feature_count);
                }
            }
        }
    }

    fn validate_condition_set(&mut self, at: usize) {
        if !self.need(at, 4, "ConditionSet header") {
            return;
        }
        let count = u16_at(self.data, at + 2).unwrap_or(0);
        let offsets_at = at + 4;
        if !self.need(offsets_at, usize::from(count) * 4, "ConditionSet offsets") {
            return;
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rel = u32_at(self.data, offsets_at + usize::from(i) * 4).unwrap_or(0);
            if let Some(cond) =
                self.resolve_u32(at, rel, &format!("ConditionSet conditionOffsets[{i}]"))
            {
                self.need(cond, 4, &format!("ConditionTable[{i}]"));
            }
        }
    }

    fn validate_feature_table_substitution(&mut self, at: usize, feature_count: Option<u16>) {
        if !self.need(at, 6, "FeatureTableSubstitution header") {
            return;
        }
        let count = u16_at(self.data, at + 4).unwrap_or(0);
        let records_at = at + 6;
        if !self.need(
            records_at,
            usize::from(count) * 6,
            "FeatureTableSubstitution records",
        ) {
            return;
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rec = records_at + usize::from(i) * 6;
            let feature_index = u16_at(self.data, rec).unwrap_or(0);
            let alt_off = u32_at(self.data, rec + 2).unwrap_or(0);
            if let Some(fc) = feature_count {
                if feature_index >= fc {
                    self.fail(format!(
                        "{} FeatureTableSubstitution featureIndex {feature_index} is out of range (featureCount is {fc})",
                        self.name
                    ));
                }
            }
            if let Some(alt) = self.resolve_u32(
                at,
                alt_off,
                &format!("FeatureTableSubstitution alternateFeatureOffsets[{i}]"),
            ) {
                if self.need(alt, 4, &format!("FeatureTableSubstitution alternate[{i}]")) {
                    let lookup_count = u16_at(self.data, alt + 2).unwrap_or(0);
                    let _ = self.need(
                        alt + 4,
                        usize::from(lookup_count) * 2,
                        &format!("FeatureTableSubstitution alternate[{i}] lookupListIndices"),
                    );
                }
            }
        }
    }

    fn validate_gdef(&mut self) {
        if self.data.len() < 4 {
            self.fail(format!(
                "GDEF table is {} bytes but the header needs at least 4",
                self.data.len()
            ));
            return;
        }
        let major = u16_at(self.data, 0).unwrap_or(0);
        let minor = u16_at(self.data, 2).unwrap_or(0);
        if major != 1 {
            self.fail(format!("GDEF majorVersion is {major} but must be 1"));
            return;
        }
        let header_len = match minor {
            0 => 12usize,
            2 => 14usize,
            3 => 18usize,
            _ => {
                self.fail(format!(
                    "GDEF minorVersion is {minor} but must be 0, 2 or 3"
                ));
                return;
            }
        };
        if self.data.len() < header_len {
            self.fail(format!(
                "GDEF header is {} bytes but version 1.{minor} needs {header_len}",
                self.data.len()
            ));
            return;
        }
        let glyph_class = u16_at(self.data, 4).unwrap_or(0);
        let attach = u16_at(self.data, 6).unwrap_or(0);
        let lig_caret = u16_at(self.data, 8).unwrap_or(0);
        let mark_attach = u16_at(self.data, 10).unwrap_or(0);
        let mark_sets = if minor >= 2 {
            u16_at(self.data, 12).unwrap_or(0)
        } else {
            0
        };
        let item_var = if minor >= 3 {
            u32_at(self.data, 14).unwrap_or(0)
        } else {
            0
        };

        if glyph_class != 0 {
            if let Some(at) = self.resolve(0, glyph_class, "glyphClassDefOffset") {
                self.validate_class_def(at, "GlyphClassDef");
            }
        }
        if attach != 0 {
            if let Some(at) = self.resolve(0, attach, "attachListOffset") {
                self.validate_attach_list(at);
            }
        }
        if lig_caret != 0 {
            if let Some(at) = self.resolve(0, lig_caret, "ligCaretListOffset") {
                self.validate_lig_caret_list(at);
            }
        }
        if mark_attach != 0 {
            if let Some(at) = self.resolve(0, mark_attach, "markAttachClassDefOffset") {
                self.validate_class_def(at, "MarkAttachClassDef");
            }
        }
        if mark_sets != 0 {
            if let Some(at) = self.resolve(0, mark_sets, "markGlyphSetsDefOffset") {
                self.validate_mark_glyph_sets(at);
            }
        }
        if item_var != 0 {
            if let Some(at) = self.resolve_u32(0, item_var, "itemVarStoreOffset") {
                self.validate_item_var_store(at);
            }
        }
    }

    fn validate_class_def(&mut self, at: usize, what: &str) {
        if !self.need(at, 4, what) {
            return;
        }
        match u16_at(self.data, at).unwrap_or(0) {
            1 => {
                if !self.need(at, 6, what) {
                    return;
                }
                let count = usize::from(u16_at(self.data, at + 4).unwrap_or(0));
                self.need(at + 6, count * 2, what);
            }
            2 => {
                let count = usize::from(u16_at(self.data, at + 2).unwrap_or(0));
                self.need(at + 4, count * 6, what);
            }
            format => self.fail(format!(
                "GDEF {what} has unsupported ClassDef format {format}"
            )),
        }
    }

    fn validate_coverage(&mut self, at: usize, what: &str) {
        if !self.need(at, 4, what) {
            return;
        }
        match u16_at(self.data, at).unwrap_or(0) {
            1 => {
                let count = usize::from(u16_at(self.data, at + 2).unwrap_or(0));
                self.need(at + 4, count * 2, what);
            }
            2 => {
                let count = usize::from(u16_at(self.data, at + 2).unwrap_or(0));
                self.need(at + 4, count * 6, what);
            }
            format => self.fail(format!(
                "GDEF {what} has unsupported Coverage format {format}"
            )),
        }
    }

    fn validate_attach_list(&mut self, at: usize) {
        if !self.need(at, 4, "AttachList header") {
            return;
        }
        let coverage = u16_at(self.data, at).unwrap_or(0);
        let count = u16_at(self.data, at + 2).unwrap_or(0);
        let offsets_at = at + 4;
        if !self.need(offsets_at, usize::from(count) * 2, "AttachList offsets") {
            return;
        }
        if coverage != 0 {
            if let Some(cov) = self.resolve(at, coverage, "AttachList coverageOffset") {
                self.validate_coverage(cov, "AttachList Coverage");
            }
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rel = u16_at(self.data, offsets_at + usize::from(i) * 2).unwrap_or(0);
            let Some(point) = self.resolve(at, rel, &format!("AttachList attachPointOffsets[{i}]"))
            else {
                continue;
            };
            if self.need(point, 2, &format!("AttachPoint[{i}]")) {
                let n = usize::from(u16_at(self.data, point).unwrap_or(0));
                self.need(point + 2, n * 2, &format!("AttachPoint[{i}] pointIndices"));
            }
        }
    }

    fn validate_lig_caret_list(&mut self, at: usize) {
        if !self.need(at, 4, "LigCaretList header") {
            return;
        }
        let coverage = u16_at(self.data, at).unwrap_or(0);
        let count = u16_at(self.data, at + 2).unwrap_or(0);
        let offsets_at = at + 4;
        if !self.need(offsets_at, usize::from(count) * 2, "LigCaretList offsets") {
            return;
        }
        if coverage != 0 {
            if let Some(cov) = self.resolve(at, coverage, "LigCaretList coverageOffset") {
                self.validate_coverage(cov, "LigCaretList Coverage");
            }
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rel = u16_at(self.data, offsets_at + usize::from(i) * 2).unwrap_or(0);
            let Some(lig) = self.resolve(at, rel, &format!("LigCaretList ligGlyphOffsets[{i}]"))
            else {
                continue;
            };
            if !self.need(lig, 2, &format!("LigGlyph[{i}]")) {
                continue;
            }
            let caret_count = u16_at(self.data, lig).unwrap_or(0);
            let carets_at = lig + 2;
            if !self.need(
                carets_at,
                usize::from(caret_count) * 2,
                &format!("LigGlyph[{i}] caretValueOffsets"),
            ) {
                continue;
            }
            for j in 0..caret_count {
                if !self.tick() {
                    return;
                }
                let rel = u16_at(self.data, carets_at + usize::from(j) * 2).unwrap_or(0);
                let Some(caret) =
                    self.resolve(lig, rel, &format!("LigGlyph[{i}] caretValueOffsets[{j}]"))
                else {
                    continue;
                };
                if !self.need(caret, 2, &format!("CaretValue[{i}][{j}]")) {
                    continue;
                }
                match u16_at(self.data, caret).unwrap_or(0) {
                    1 | 2 => {
                        self.need(caret, 4, &format!("CaretValue[{i}][{j}]"));
                    }
                    3 => {
                        if self.need(caret, 6, &format!("CaretValue[{i}][{j}]")) {
                            let device = u16_at(self.data, caret + 4).unwrap_or(0);
                            if device != 0 {
                                if let Some(dev) = self.resolve(
                                    caret,
                                    device,
                                    &format!("CaretValue[{i}][{j}] deviceOffset"),
                                ) {
                                    self.need(dev, 6, &format!("Device[{i}][{j}]"));
                                }
                            }
                        }
                    }
                    format => self.fail(format!(
                        "GDEF CaretValue[{i}][{j}] has unsupported format {format}"
                    )),
                }
            }
        }
    }

    fn validate_mark_glyph_sets(&mut self, at: usize) {
        if !self.need(at, 4, "MarkGlyphSetsDef header") {
            return;
        }
        let format = u16_at(self.data, at).unwrap_or(0);
        if format != 1 {
            self.fail(format!(
                "GDEF MarkGlyphSetsDef has unsupported format {format}"
            ));
            return;
        }
        let count = u16_at(self.data, at + 2).unwrap_or(0);
        let offsets_at = at + 4;
        if !self.need(
            offsets_at,
            usize::from(count) * 4,
            "MarkGlyphSetsDef offsets",
        ) {
            return;
        }
        for i in 0..count {
            if !self.tick() {
                return;
            }
            let rel = u32_at(self.data, offsets_at + usize::from(i) * 4).unwrap_or(0);
            if let Some(cov) =
                self.resolve_u32(at, rel, &format!("MarkGlyphSetsDef coverageOffsets[{i}]"))
            {
                self.validate_coverage(cov, "MarkGlyphSetsDef Coverage");
            }
        }
    }

    fn validate_item_var_store(&mut self, at: usize) {
        if !self.need(at, 8, "ItemVariationStore header") {
            return;
        }
        let format = u16_at(self.data, at).unwrap_or(0);
        if format != 1 {
            self.fail(format!(
                "GDEF ItemVariationStore has unsupported format {format}"
            ));
            return;
        }
        let region_list = u32_at(self.data, at + 2).unwrap_or(0);
        let data_count = u16_at(self.data, at + 6).unwrap_or(0);
        let offsets_at = at + 8;
        if !self.need(
            offsets_at,
            usize::from(data_count) * 4,
            "ItemVariationStore offsets",
        ) {
            return;
        }
        let mut region_count = 0usize;
        if let Some(regions) = self.resolve_u32(at, region_list, "variationRegionListOffset") {
            if self.need(regions, 4, "VariationRegionList header") {
                let axis_count = usize::from(u16_at(self.data, regions).unwrap_or(0));
                region_count = usize::from(u16_at(self.data, regions + 2).unwrap_or(0));
                if let Some(len) = axis_count
                    .checked_mul(region_count)
                    .and_then(|n| n.checked_mul(6))
                {
                    self.need(regions + 4, len, "VariationRegionList regions");
                } else {
                    self.fail("GDEF VariationRegionList size overflows");
                }
            }
        }
        for i in 0..data_count {
            if !self.tick() {
                return;
            }
            let rel = u32_at(self.data, offsets_at + usize::from(i) * 4).unwrap_or(0);
            let Some(data) = self.resolve_u32(at, rel, &format!("ItemVariationData offsets[{i}]"))
            else {
                continue;
            };
            if !self.need(data, 6, &format!("ItemVariationData[{i}] header")) {
                continue;
            }
            let region_index_count = usize::from(u16_at(self.data, data + 4).unwrap_or(0));
            let indices_at = data + 6;
            if !self.need(
                indices_at,
                region_index_count * 2,
                &format!("ItemVariationData[{i}] regionIndexes"),
            ) {
                continue;
            }
            for j in 0..region_index_count {
                if !self.tick() {
                    return;
                }
                let idx = usize::from(u16_at(self.data, indices_at + j * 2).unwrap_or(0));
                if region_count > 0 && idx >= region_count {
                    self.fail(format!(
                        "GDEF ItemVariationData[{i}] regionIndex {idx} is out of range (regionCount is {region_count})"
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::Font;
    use crate::validation;

    fn head_table() -> Vec<u8> {
        let mut d = vec![0u8; 54];
        d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // version 1.0
        d[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        d[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm
        d[50..52].copy_from_slice(&0i16.to_be_bytes()); // indexToLocFormat short
        d
    }

    fn hhea_table(number_of_h_metrics: u16) -> Vec<u8> {
        let mut d = vec![0u8; 36];
        d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        d[34..36].copy_from_slice(&number_of_h_metrics.to_be_bytes());
        d
    }

    fn maxp_table(num_glyphs: u16) -> Vec<u8> {
        let mut d = vec![0u8; 32];
        d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        d[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
        d
    }

    fn hmtx_table(num_glyphs: u16, number_of_h_metrics: u16) -> Vec<u8> {
        let len = 4 * usize::from(number_of_h_metrics)
            + 2 * (usize::from(num_glyphs) - usize::from(number_of_h_metrics));
        vec![0u8; len]
    }

    fn name_table() -> Vec<u8> {
        vec![0, 0, 0, 0, 0, 6]
    }

    fn os2_table() -> Vec<u8> {
        vec![0u8; 78]
    }

    fn post_table() -> Vec<u8> {
        let mut d = vec![0u8; 32];
        d[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        d
    }

    /// A true type `cmap` with one format 4 segment mapping 'A' to `gid`.
    fn cmap_table(gid: u16) -> Vec<u8> {
        let seg_count: u16 = 2;
        let seg_count_x2 = seg_count * 2;
        let mut sub = Vec::new();
        sub.extend(4u16.to_be_bytes()); // format
        sub.extend(32u16.to_be_bytes()); // length
        sub.extend(0u16.to_be_bytes()); // language
        sub.extend(seg_count_x2.to_be_bytes());
        sub.extend((2 * 2u16).to_be_bytes()); // searchRange
        sub.extend(1u16.to_be_bytes()); // entrySelector
        sub.extend(0u16.to_be_bytes()); // rangeShift
        sub.extend(0x41u16.to_be_bytes()); // endCode 'A'
        sub.extend(0xFFFFu16.to_be_bytes()); // endCode sentinel
        sub.extend(0u16.to_be_bytes()); // reservedPad
        sub.extend(0x41u16.to_be_bytes()); // startCode 'A'
        sub.extend(0xFFFFu16.to_be_bytes()); // startCode sentinel
        sub.extend(gid.wrapping_sub(0x41).to_be_bytes()); // idDelta
        sub.extend(1u16.to_be_bytes()); // idDelta sentinel
        sub.extend(0u16.to_be_bytes()); // idRangeOffset
        sub.extend(0u16.to_be_bytes()); // idRangeOffset
        assert_eq!(sub.len(), 32);
        let mut d = Vec::new();
        d.extend(0u16.to_be_bytes()); // version
        d.extend(1u16.to_be_bytes()); // numTables
        d.extend(3u16.to_be_bytes()); // platform 3
        d.extend(1u16.to_be_bytes()); // encoding 1
        d.extend(12u32.to_be_bytes()); // offset
        d.extend(sub);
        d
    }

    fn simple_glyf() -> Vec<u8> {
        // gid 1: simple glyph header with 0 contours.
        vec![0u8; 10]
    }

    fn loca_table(offsets: &[u16]) -> Vec<u8> {
        let mut d = Vec::new();
        for &off in offsets {
            d.extend((off / 2).to_be_bytes());
        }
        d
    }

    fn valid_tables() -> Vec<([u8; 4], Vec<u8>)> {
        vec![
            (*b"OS/2", os2_table()),
            (*b"cmap", cmap_table(1)),
            (*b"glyf", simple_glyf()),
            (*b"head", head_table()),
            (*b"hhea", hhea_table(1)),
            (*b"hmtx", hmtx_table(2, 1)),
            (*b"loca", loca_table(&[0, 0, 10])),
            (*b"maxp", maxp_table(2)),
            (*b"name", name_table()),
            (*b"post", post_table()),
        ]
    }

    struct Builder {
        sfnt_version: u32,
        tables: Vec<([u8; 4], Vec<u8>)>,
    }

    impl Builder {
        fn valid() -> Self {
            Self {
                sfnt_version: 0x0001_0000,
                tables: valid_tables(),
            }
        }

        fn set(&mut self, tag: &[u8; 4], data: Vec<u8>) {
            if let Some((_, d)) = self.tables.iter_mut().find(|(t, _)| t == tag) {
                *d = data;
            } else {
                self.tables.push((*tag, data));
            }
        }

        fn remove(&mut self, tag: &[u8; 4]) {
            self.tables.retain(|(t, _)| t != tag);
        }

        fn build(&self) -> Vec<u8> {
            let mut tables = self.tables.clone();
            tables.sort_by_key(|(t, _)| *t);
            let n = tables.len() as u16;
            let mut out = Vec::new();
            out.extend(self.sfnt_version.to_be_bytes());
            out.extend(n.to_be_bytes());
            let power = if n == 0 {
                0
            } else {
                1u32 << (31 - u32::from(n).leading_zeros())
            };
            out.extend(((power * 16) as u16).to_be_bytes());
            out.extend((power.trailing_zeros() as u16).to_be_bytes());
            out.extend(((u32::from(n) * 16 - power * 16) as u16).to_be_bytes());
            let mut checksums = Vec::new();
            for (tag, data) in &tables {
                let sum = if tag == b"head" && data.len() >= 12 {
                    checksum_with_zero(data, Some(4), HEAD_ADJUSTMENT_AT)
                } else {
                    checksum(data)
                };
                checksums.push(sum);
            }
            let mut offset = 12u32 + 16 * u32::from(n);
            for ((tag, data), sum) in tables.iter().zip(checksums) {
                out.extend(*tag);
                out.extend(sum.to_be_bytes());
                out.extend(offset.to_be_bytes());
                out.extend((data.len() as u32).to_be_bytes());
                offset += (data.len() as u32 + 3) & !3;
            }
            for (_, data) in &tables {
                out.extend(data);
                let pad = (4 - data.len() % 4) % 4;
                out.extend(std::iter::repeat_n(0u8, pad));
            }
            fix_head_adjustment(&mut out);
            out
        }
    }

    fn find_table(bytes: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
        let n = u16::from_be_bytes([*bytes.get(4)?, *bytes.get(5)?]) as usize;
        for i in 0..n.min(bytes.len() / 16) {
            let rec = 12 + 16 * i;
            if bytes.get(rec..rec + 4)? == tag {
                let off =
                    u32::from_be_bytes(bytes.get(rec + 8..rec + 12)?.try_into().ok()?) as usize;
                let len =
                    u32::from_be_bytes(bytes.get(rec + 12..rec + 16)?.try_into().ok()?) as usize;
                return Some((off, len));
            }
        }
        None
    }

    fn fix_head_adjustment(bytes: &mut [u8]) {
        let Some((off, len)) = find_table(bytes, b"head") else {
            return;
        };
        if len < 12 || off + 12 > bytes.len() {
            return;
        }
        bytes[off + 8..off + 12].fill(0);
        let sum = checksum(bytes);
        let adjustment = HEAD_CHECKSUM_MAGIC.wrapping_sub(sum);
        bytes[off + 8..off + 12].copy_from_slice(&adjustment.to_be_bytes());
    }

    /// Recompute every directory checksum and the head adjustment after a
    /// structural mutation, so a test exercises only the rule it corrupts.
    fn seal(bytes: &mut [u8]) {
        let n = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        if let Some((head_off, head_len)) = find_table(bytes, b"head") {
            if head_len >= 12 && head_off + 12 <= bytes.len() {
                bytes[head_off + 8..head_off + 12].fill(0);
            }
        }
        for i in 0..n.min(bytes.len() / 16) {
            let rec = 12 + 16 * i;
            let tag: [u8; 4] = bytes[rec..rec + 4].try_into().unwrap();
            let off = u32::from_be_bytes(bytes[rec + 8..rec + 12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(bytes[rec + 12..rec + 16].try_into().unwrap()) as usize;
            let Some(data) = off.checked_add(len).and_then(|end| bytes.get(off..end)) else {
                continue;
            };
            let sum = if &tag == b"head" && len >= 12 {
                checksum_with_zero(data, Some(4), HEAD_ADJUSTMENT_AT)
            } else {
                checksum(data)
            };
            bytes[rec + 4..rec + 8].copy_from_slice(&sum.to_be_bytes());
        }
        fix_head_adjustment(bytes);
    }

    fn issues_of(bytes: &[u8]) -> Vec<Issue> {
        let font = Font::from_bytes(bytes).unwrap();
        validation::validate(&font, "strict").unwrap()
    }

    fn locations(issues: &[Issue]) -> Vec<&str> {
        issues
            .iter()
            .map(|i| i.location.as_deref().unwrap_or(""))
            .collect()
    }

    fn valid_font() -> Vec<u8> {
        Builder::valid().build()
    }

    #[test]
    fn strict_profile_is_registered_and_accepts_a_valid_font() {
        assert!(validation::is_profile("strict"));
        let p = validation::profile("strict").unwrap();
        assert_eq!(p.name, "strict");
        assert_eq!(p.severity_threshold, Some(Severity::Warning));
        assert_eq!(p.requirements.len(), 1);
        assert_eq!(p.requirements[0].id, "strict_spec");
        assert!(matches!(
            p.requirements[0].kind,
            crate::validation::RequirementKind::Check { .. }
        ));
        let issues = issues_of(&valid_font());
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn valid_optional_layout_tables_pass() {
        let mut b = Builder::valid();
        // GSUB 1.0 with empty ScriptList, FeatureList and LookupList.
        let mut gsub = vec![0u8; 16];
        gsub[0..2].copy_from_slice(&1u16.to_be_bytes());
        gsub[4..6].copy_from_slice(&10u16.to_be_bytes());
        gsub[6..8].copy_from_slice(&12u16.to_be_bytes());
        gsub[8..10].copy_from_slice(&14u16.to_be_bytes());
        b.set(b"GSUB", gsub);
        // GPOS with empty lists.
        let mut gpos = vec![0u8; 16];
        gpos[0..2].copy_from_slice(&1u16.to_be_bytes());
        gpos[4..6].copy_from_slice(&10u16.to_be_bytes());
        gpos[6..8].copy_from_slice(&12u16.to_be_bytes());
        gpos[8..10].copy_from_slice(&14u16.to_be_bytes());
        b.set(b"GPOS", gpos);
        // GDEF 1.0 with no optional subtables.
        let mut gdef = vec![0u8; 12];
        gdef[0..2].copy_from_slice(&1u16.to_be_bytes());
        b.set(b"GDEF", gdef);
        let issues = issues_of(&b.build());
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn directory_table_order_is_reported() {
        let mut bytes = valid_font();
        let first = bytes[12..28].to_vec();
        let second = bytes[28..44].to_vec();
        bytes[12..28].copy_from_slice(&second);
        bytes[28..44].copy_from_slice(&first);
        seal(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(locations(&issues), vec!["directory.table_order"]);
        assert_eq!(issues[0].severity, Severity::Error);
    }

    #[test]
    fn directory_overlap_is_reported() {
        let mut bytes = valid_font();
        let (name_off, _) = find_table(&bytes, b"name").unwrap();
        let (post_rec, _) = {
            let n = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
            let mut found = None;
            for i in 0..n {
                let rec = 12 + 16 * i;
                if &bytes[rec..rec + 4] == b"post" {
                    found = Some((rec, i));
                    break;
                }
            }
            found.unwrap()
        };
        bytes[post_rec + 8..post_rec + 12].copy_from_slice(&(name_off as u32).to_be_bytes());
        let issues = issues_of(&bytes);
        assert!(
            issues
                .iter()
                .any(|i| i.location.as_deref() == Some("directory.overlap")
                    && i.severity == Severity::Error),
            "{issues:#?}"
        );
    }

    #[test]
    fn directory_out_of_bounds_is_reported() {
        let mut bytes = valid_font();
        let n = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        for i in 0..n {
            let rec = 12 + 16 * i;
            if &bytes[rec..rec + 4] == b"post" {
                bytes[rec + 8..rec + 12].copy_from_slice(&0xFFFF_FF00u32.to_be_bytes());
                break;
            }
        }
        let issues = issues_of(&bytes);
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("directory.out_of_bounds")
                    && i.message.contains("post")
            }),
            "{issues:#?}"
        );
    }

    #[test]
    fn directory_missing_required_tables_are_reported() {
        let mut b = Builder::valid();
        b.remove(b"loca");
        let issues = issues_of(&b.build());
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("directory.missing_table")
                    && i.message.contains("loca")
            }),
            "{issues:#?}"
        );

        let mut otf = Builder::valid();
        otf.sfnt_version = 0x4F54_544F; // OTTO
        let issues = issues_of(&otf.build());
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("directory.missing_table")
                    && i.message.contains("CFF")
            }),
            "{issues:#?}"
        );
    }

    #[test]
    fn directory_nonzero_padding_is_a_warning() {
        let mut bytes = valid_font();
        let (glyf_off, glyf_len) = find_table(&bytes, b"glyf").unwrap();
        assert_eq!(glyf_len % 4, 2);
        bytes[glyf_off + glyf_len] = 0xAB;
        fix_head_adjustment(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(locations(&issues), vec!["directory.nonzero_padding"]);
        assert_eq!(issues[0].severity, Severity::Warning);
    }

    #[test]
    fn checksum_table_is_reported() {
        let mut bytes = valid_font();
        let (name_off, _) = find_table(&bytes, b"name").unwrap();
        bytes[name_off] = 1;
        fix_head_adjustment(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(locations(&issues), vec!["checksum.table"]);
        assert!(issues[0].message.contains("name"));
    }

    #[test]
    fn checksum_head_adjustment_is_reported() {
        let mut bytes = valid_font();
        let (head_off, _) = find_table(&bytes, b"head").unwrap();
        bytes[head_off + 8..head_off + 12].fill(0);
        let issues = issues_of(&bytes);
        assert_eq!(locations(&issues), vec!["checksum.head_adjustment"]);
    }

    #[test]
    fn loca_non_monotonic_and_out_of_bounds_are_reported() {
        let mut bytes = valid_font();
        let (loca_off, _) = find_table(&bytes, b"loca").unwrap();
        // offsets 0, 8, 4 (short loca stores offset / 2): 8 -> 4 decreases.
        bytes[loca_off + 2..loca_off + 4].copy_from_slice(&4u16.to_be_bytes());
        bytes[loca_off + 4..loca_off + 6].copy_from_slice(&2u16.to_be_bytes());
        seal(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(
            locations(&issues),
            vec!["loca.non_monotonic"],
            "{issues:#?}"
        );

        let mut bytes = valid_font();
        let (loca_off, _) = find_table(&bytes, b"loca").unwrap();
        // last offset 12 exceeds glyf length 10 (stored as 6).
        bytes[loca_off + 4..loca_off + 6].copy_from_slice(&6u16.to_be_bytes());
        seal(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(
            locations(&issues),
            vec!["loca.out_of_bounds"],
            "{issues:#?}"
        );
    }

    #[test]
    fn glyf_composite_gid_is_reported() {
        let mut b = Builder::valid();
        let mut glyf = vec![0u8; 16];
        glyf[0..2].copy_from_slice(&(-1i16).to_be_bytes()); // composite
        glyf[10..12].copy_from_slice(&0u16.to_be_bytes()); // flags
        glyf[12..14].copy_from_slice(&5u16.to_be_bytes()); // component gid
        b.set(b"glyf", glyf);
        b.set(b"loca", loca_table(&[0, 0, 16]));
        let issues = issues_of(&b.build());
        assert_eq!(
            locations(&issues),
            vec!["glyf.composite_gid"],
            "{issues:#?}"
        );
        assert!(issues[0].message.contains("GID 5"));
    }

    #[test]
    fn cmap_gid_is_reported() {
        let mut b = Builder::valid();
        b.set(b"cmap", cmap_table(5));
        let issues = issues_of(&b.build());
        assert_eq!(locations(&issues), vec!["cmap.glyph_id"], "{issues:#?}");
        assert!(issues[0].message.contains("U+0041"));
    }

    #[test]
    fn hmtx_metric_count_is_reported() {
        let mut bytes = valid_font();
        let (hhea_off, _) = find_table(&bytes, b"hhea").unwrap();
        bytes[hhea_off + 34..hhea_off + 36].copy_from_slice(&2u16.to_be_bytes());
        seal(&mut bytes);
        let issues = issues_of(&bytes);
        assert_eq!(locations(&issues), vec!["hmtx.metric_count"], "{issues:#?}");
    }

    #[test]
    fn layout_offsets_are_reported() {
        // GSUB scriptListOffset past the table end.
        let mut b = Builder::valid();
        let mut gsub = vec![0u8; 16];
        gsub[0..2].copy_from_slice(&1u16.to_be_bytes());
        gsub[4..6].copy_from_slice(&0xFFFFu16.to_be_bytes());
        gsub[6..8].copy_from_slice(&12u16.to_be_bytes());
        gsub[8..10].copy_from_slice(&14u16.to_be_bytes());
        b.set(b"GSUB", gsub);
        let issues = issues_of(&b.build());
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("layout.offset")
                    && i.message.contains("GSUB")
                    && i.message.contains("ScriptList")
            }),
            "{issues:#?}"
        );

        // GPOS LookupList offset past the table end.
        let mut b = Builder::valid();
        let mut gpos = vec![0u8; 18];
        gpos[0..2].copy_from_slice(&1u16.to_be_bytes());
        gpos[4..6].copy_from_slice(&10u16.to_be_bytes());
        gpos[6..8].copy_from_slice(&12u16.to_be_bytes());
        gpos[8..10].copy_from_slice(&14u16.to_be_bytes());
        gpos[14..16].copy_from_slice(&1u16.to_be_bytes()); // lookupCount
        gpos[16..18].copy_from_slice(&0xFFFFu16.to_be_bytes()); // lookup offset
        b.set(b"GPOS", gpos);
        let issues = issues_of(&b.build());
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("layout.offset")
                    && i.message.contains("GPOS")
                    && i.message.contains("LookupList")
            }),
            "{issues:#?}"
        );

        // GDEF glyphClassDefOffset past the table end.
        let mut b = Builder::valid();
        let mut gdef = vec![0u8; 12];
        gdef[0..2].copy_from_slice(&1u16.to_be_bytes());
        gdef[4..6].copy_from_slice(&0xFFFFu16.to_be_bytes());
        b.set(b"GDEF", gdef);
        let issues = issues_of(&b.build());
        assert!(
            issues.iter().any(|i| {
                i.location.as_deref() == Some("layout.offset")
                    && i.message.contains("GDEF")
                    && i.message.contains("glyphClassDefOffset")
            }),
            "{issues:#?}"
        );
    }

    #[test]
    fn malformed_tables_emit_structured_issues_not_fatal_errors() {
        let mut b = Builder::valid();
        b.set(b"head", vec![0, 1, 0, 0]);
        let issues = issues_of(&b.build());
        assert!(!issues.is_empty());
        assert!(issues.iter().all(|i| i.category == CODE));
        assert!(issues.iter().all(|i| i.severity != Severity::Fatal));
        assert!(
            issues
                .iter()
                .any(|i| i.location.as_deref() == Some("head.parse"))
        );

        let mut b = Builder::valid();
        b.set(b"maxp", vec![0, 1, 0]);
        let issues = issues_of(&b.build());
        assert!(issues.iter().all(|i| i.category == CODE));
        assert!(
            issues
                .iter()
                .any(|i| i.location.as_deref() == Some("maxp.parse"))
        );
    }

    /// Wrap an sfnt in WOFF 1.0 with uncompressed (compLength == origLength)
    /// table payloads.
    fn wrap_woff(sfnt: &[u8]) -> Vec<u8> {
        let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
        let mut entries = Vec::new();
        let mut offset = 44 + 20 * num_tables;
        for i in 0..num_tables {
            let rec = 12 + 16 * i;
            let tag = sfnt[rec..rec + 4].to_vec();
            let checksum = u32::from_be_bytes(sfnt[rec + 4..rec + 8].try_into().unwrap());
            let off = u32::from_be_bytes(sfnt[rec + 8..rec + 12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(sfnt[rec + 12..rec + 16].try_into().unwrap()) as usize;
            entries.push((tag, checksum, offset, len, sfnt[off..off + len].to_vec()));
            offset += (len + 3) & !3;
        }
        let total = offset;
        let mut out = Vec::new();
        out.extend(b"wOFF");
        out.extend(&sfnt[0..4]);
        out.extend((total as u32).to_be_bytes());
        out.extend((num_tables as u16).to_be_bytes());
        out.extend(0u16.to_be_bytes()); // reserved
        out.extend((sfnt.len() as u32).to_be_bytes());
        out.extend(1u16.to_be_bytes()); // major
        out.extend(0u16.to_be_bytes()); // minor
        out.extend([0u8; 20]); // meta/priv offsets and lengths
        for (tag, checksum, off, len, _) in &entries {
            out.extend(tag);
            out.extend((*off as u32).to_be_bytes());
            out.extend((*len as u32).to_be_bytes());
            out.extend((*len as u32).to_be_bytes());
            out.extend(checksum.to_be_bytes());
        }
        for (_, _, _, len, data) in &entries {
            out.extend(data);
            out.extend(std::iter::repeat_n(0u8, (4 - len % 4) % 4));
        }
        assert_eq!(out.len(), total);
        out
    }

    #[test]
    fn woff_and_woff2_input_validate_decoded_tables() {
        let sfnt = valid_font();
        let woff = wrap_woff(&sfnt);
        let issues = issues_of(&woff);
        assert!(issues.is_empty(), "{issues:#?}");

        let woff2 = crate::convert::woff2::encode_woff2(&sfnt, Some(0)).unwrap();
        let issues = issues_of(&woff2);
        assert!(issues.is_empty(), "{issues:#?}");

        for bytes in [
            &include_bytes!("../../../../../fuzz/seeds/names-mac-and-windows-mixed.ttf")[..],
            &include_bytes!("../../../../../fuzz/seeds/names-mac-and-windows-mixed.woff2")[..],
        ] {
            let issues = issues_of(bytes);
            assert!(issues.is_empty(), "{issues:#?}");
        }
    }

    #[test]
    fn malformed_seed_bad_checksum_is_caught() {
        let bytes = include_bytes!("../../../../../fuzz/seeds/malformed-bad-checksum.ttf");
        let issues = issues_of(bytes);
        assert!(
            issues
                .iter()
                .any(|i| i.location.as_deref() == Some("checksum.table")),
            "{issues:#?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.location.as_deref() == Some("checksum.head_adjustment")),
            "{issues:#?}"
        );
    }

    #[test]
    fn strict_profile_is_exposed_through_audit_profile_dispatch() {
        let reports =
            crate::audit::audit_staged_profile(&valid_font(), "x.ttf", Some("strict")).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].validation_issues.as_ref().unwrap().is_empty());

        let mut bytes = valid_font();
        let (head_off, _) = find_table(&bytes, b"head").unwrap();
        bytes[head_off + 8..head_off + 12].fill(0);
        let reports = crate::audit::audit_staged_profile(&bytes, "x.ttf", Some("strict")).unwrap();
        let issues = reports[0].validation_issues.as_ref().unwrap();
        assert!(issues.iter().any(|i| {
            i.category == CODE && i.location.as_deref() == Some("checksum.head_adjustment")
        }));
    }
}
