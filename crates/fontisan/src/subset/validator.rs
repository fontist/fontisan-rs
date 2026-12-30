//! Fail-closed output validation, mirroring `Subset::Validator`.
//!
//! After the subset font has been assembled, re-parse the SFNT directory and
//! every table that carries glyph IDs or structural pointers. Any
//! out-of-bounds offset, glyph count mismatch, or glyph reference beyond the
//! subset's glyph count raises `Fontisan::SubsettingError` instead of
//! returning a silently corrupted font.

use std::collections::BTreeMap;

use super::SubsetError;
use super::raw_bytes::{DictEntry, dict_entries, find_entry, pair_ints};
use super::{base, cff, colr, cpal, jstf, kern, layout_validator, math, post, sbix, svg, vorg};
use crate::sfnt::cmap::Cmap;

const SFNT_TRUETYPE: u32 = 0x0001_0000;
const SFNT_OTTO: u32 = 0x4F54_544F;

fn fail(message: impl Into<String>) -> SubsetError {
    SubsetError::new("Fontisan::SubsettingError", message)
}

pub(crate) fn validate(bytes: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let v = Validator { bytes, num_glyphs };
    v.run()
}

struct Validator<'a> {
    bytes: &'a [u8],
    num_glyphs: u32,
}

impl<'a> Validator<'a> {
    fn run(&self) -> Result<(), SubsetError> {
        let tables = self.parse_directory()?;
        self.validate_glyph_count()?;
        for tag in ["head", "maxp", "hhea", "hmtx", "cmap"] {
            if !tables.contains_key(tag) {
                return Err(fail(format!("required table '{tag}' is missing")));
            }
        }
        self.validate_maxp(tables.get("maxp").map(|b| b.as_slice()).unwrap_or(&[]))?;
        self.validate_head(tables.get("head").map(|b| b.as_slice()).unwrap_or(&[]))?;
        self.validate_hhea_hmtx(
            tables.get("hhea").map(|b| b.as_slice()).unwrap_or(&[]),
            tables.get("hmtx").map(|b| b.as_slice()),
        )?;
        self.validate_vhea_vmtx(
            tables.get("vhea").map(|b| b.as_slice()),
            tables.get("vmtx").map(|b| b.as_slice()),
        )?;
        self.validate_loca_glyf(
            tables.get("loca").map(|b| b.as_slice()),
            tables.get("glyf").map(|b| b.as_slice()),
            tables.get("head").map(|b| b.as_slice()).unwrap_or(&[]),
        )?;
        self.validate_cmap(tables.get("cmap").map(|b| b.as_slice()).unwrap_or(&[]))?;
        if let Some(data) = tables.get("post") {
            self.validate_post(data)?;
        }
        if let Some(data) = tables.get("name") {
            self.validate_name(data)?;
        }
        if let Some(data) = tables.get("CFF2") {
            validate_cff2(data, self.num_glyphs)?;
        }
        let n = self.num_glyphs;
        if let Some(data) = tables.get("CFF ") {
            cff::validate(data, n)?;
        }
        if let Some(data) = tables.get("GSUB") {
            layout_validator::validate_gsub(data, n)?;
        }
        if let Some(data) = tables.get("GPOS") {
            layout_validator::validate_gpos(data, n)?;
        }
        if let Some(data) = tables.get("GDEF") {
            layout_validator::validate_gdef(data, n)?;
        }
        if let Some(data) = tables.get("COLR") {
            colr::validate(data, n)?;
        }
        if let Some(data) = tables.get("CPAL") {
            cpal::validate(data, n)?;
        }
        if let Some(data) = tables.get("SVG ") {
            svg::validate(data, n)?;
        }
        if let Some(data) = tables.get("sbix") {
            sbix::validate(data, n)?;
        }
        if let Some(data) = tables.get("kern") {
            kern::validate(data, n)?;
        }
        if let Some(data) = tables.get("BASE") {
            base::validate(data, n)?;
        }
        if let Some(data) = tables.get("JSTF") {
            let lookup_validator = |slice: &[u8]| layout_validator::validate_gpos_lookup(slice, n);
            jstf::validate(data, n, Some(&lookup_validator))?;
        }
        if let Some(data) = tables.get("VORG") {
            vorg::validate(data, n)?;
        }
        if let Some(data) = tables.get("MATH") {
            math::validate(data, n)?;
        }
        Ok(())
    }

    // ---------- SFNT directory ----------

    fn parse_directory(&self) -> Result<BTreeMap<String, Vec<u8>>, SubsetError> {
        if self.bytes.len() < 12 {
            return Err(fail("font is too short for an SFNT header"));
        }
        let version = u32_at(self.bytes, 0, "")?;
        let num_tables = usize::from(u16_at(self.bytes, 4, "")?);
        if num_tables == 0 {
            return Err(fail("numTables is zero"));
        }
        let dir_end = 12 + num_tables * 16;
        if dir_end > self.bytes.len() {
            return Err(fail("table directory runs past end of font"));
        }
        let mut tables: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut entries: Vec<(usize, usize, String)> = Vec::new();
        for i in 0..num_tables {
            let off = 12 + i * 16;
            let tag = String::from_utf8_lossy(&self.bytes[off..off + 4]).into_owned();
            let table_off = u32_at(self.bytes, off + 8, "")? as usize;
            let table_len = u32_at(self.bytes, off + 12, "")? as usize;
            if tables.contains_key(&tag) {
                return Err(fail(format!("duplicate table '{tag}'")));
            }
            if table_off < dir_end || table_off.saturating_add(table_len) > self.bytes.len() {
                return Err(fail(format!(
                    "table '{tag}' [{table_off}, {}) outside font",
                    table_off.saturating_add(table_len)
                )));
            }
            if table_off % 4 != 0 {
                return Err(fail(format!(
                    "table '{tag}' offset {table_off} is not 4-byte aligned"
                )));
            }
            entries.push((table_off, table_len, tag.clone()));
            tables.insert(tag, self.bytes[table_off..table_off + table_len].to_vec());
        }
        let mut positive: Vec<(usize, usize, String)> =
            entries.into_iter().filter(|(_, len, _)| *len > 0).collect();
        positive.sort_by_key(|(off, _, _)| *off);
        for pair in positive.windows(2) {
            let (o1, l1, t1) = &pair[0];
            let (o2, _, t2) = &pair[1];
            if o1 + l1 > *o2 {
                return Err(fail(format!("tables '{t1}' and '{t2}' overlap")));
            }
        }
        let has_cff = tables.contains_key("CFF ") || tables.contains_key("CFF2");
        if has_cff {
            if version != SFNT_OTTO {
                return Err(fail("sfnt version is not OTTO for a CFF font"));
            }
        } else if version != SFNT_TRUETYPE {
            return Err(fail(format!(
                "sfnt version 0x{version:x} does not match the table set"
            )));
        }
        Ok(tables)
    }

    // ---------- core tables ----------

    fn validate_glyph_count(&self) -> Result<(), SubsetError> {
        if self.num_glyphs == 0 {
            return Err(fail("mapping has no glyphs"));
        }
        if self.num_glyphs > 0xFFFF {
            return Err(fail("numGlyphs exceeds 65535"));
        }
        Ok(())
    }

    fn validate_head(&self, data: &[u8]) -> Result<(), SubsetError> {
        if data.len() < 54 {
            return Err(fail(format!(
                "head: table too short ({} bytes)",
                data.len()
            )));
        }
        Ok(())
    }

    fn validate_maxp(&self, data: &[u8]) -> Result<(), SubsetError> {
        if data.len() < 6 {
            return Err(fail(format!(
                "maxp: table too short ({} bytes)",
                data.len()
            )));
        }
        let version = u32_at(data, 0, "maxp")?;
        if ![0x0000_5000u32, 0x0001_0000].contains(&version) {
            return Err(fail(format!("maxp: unsupported version 0x{version:x}")));
        }
        let count = u16_at(data, 4, "maxp")?;
        if u32::from(count) != self.num_glyphs {
            return Err(fail(format!(
                "maxp: numGlyphs {count} != subset glyph count {}",
                self.num_glyphs
            )));
        }
        Ok(())
    }

    fn validate_hhea_hmtx(&self, hhea: &[u8], hmtx: Option<&[u8]>) -> Result<(), SubsetError> {
        if hhea.len() < 36 {
            return Err(fail(format!(
                "hhea: table too short ({} bytes)",
                hhea.len()
            )));
        }
        let number = u32::from(u16_at(hhea, 34, "hhea")?);
        if number == 0 || number > self.num_glyphs {
            return Err(fail(format!(
                "hhea: numberOfHMetrics {number} out of range for {} glyphs",
                self.num_glyphs
            )));
        }
        let Some(hmtx) = hmtx else { return Ok(()) };
        let required = number as usize * 4 + (self.num_glyphs - number) as usize * 2;
        if hmtx.len() < required {
            return Err(fail(format!(
                "hmtx: table is {} bytes, need {required}",
                hmtx.len()
            )));
        }
        Ok(())
    }

    fn validate_vhea_vmtx(
        &self,
        vhea: Option<&[u8]>,
        vmtx: Option<&[u8]>,
    ) -> Result<(), SubsetError> {
        if vhea.is_some() != vmtx.is_some() {
            return Err(fail("vhea and vmtx must be present together"));
        }
        let (Some(vhea), Some(vmtx)) = (vhea, vmtx) else {
            return Ok(());
        };
        if vhea.len() < 36 {
            return Err(fail(format!(
                "vhea: table too short ({} bytes)",
                vhea.len()
            )));
        }
        let number = u32::from(u16_at(vhea, 34, "vhea")?);
        if number == 0 || number > self.num_glyphs {
            return Err(fail(format!(
                "vhea: numberOfVMetrics {number} out of range for {} glyphs",
                self.num_glyphs
            )));
        }
        let required = number as usize * 4 + (self.num_glyphs - number) as usize * 2;
        if vmtx.len() < required {
            return Err(fail(format!(
                "vmtx: table is {} bytes, need {required}",
                vmtx.len()
            )));
        }
        Ok(())
    }

    fn validate_loca_glyf(
        &self,
        loca: Option<&[u8]>,
        glyf: Option<&[u8]>,
        head: &[u8],
    ) -> Result<(), SubsetError> {
        if loca.is_some() != glyf.is_some() {
            return Err(fail("loca and glyf must be present together"));
        }
        let (Some(loca), Some(glyf)) = (loca, glyf) else {
            return Ok(());
        };
        let loc_format = i16_at(head, 50, "head")?;
        if !(loc_format == 0 || loc_format == 1) {
            return Err(fail(format!("head: invalid indexToLocFormat {loc_format}")));
        }
        let entry_size = if loc_format == 0 { 2 } else { 4 };
        let expected = (self.num_glyphs as usize + 1) * entry_size;
        if loca.len() != expected {
            return Err(fail(format!(
                "loca: size {} != expected {expected} for {} glyphs",
                loca.len(),
                self.num_glyphs
            )));
        }
        let mut offsets = Vec::with_capacity(self.num_glyphs as usize + 1);
        for i in 0..(self.num_glyphs as usize + 1) {
            let off = if loc_format == 0 {
                u32::from(u16_at(loca, i * 2, "loca")?) * 2
            } else {
                u32_at(loca, i * 4, "loca")?
            };
            offsets.push(off as usize);
        }
        for pair in offsets.windows(2) {
            if pair[1] < pair[0] {
                return Err(fail("loca: offsets are not ascending"));
            }
        }
        if offsets.last().copied().unwrap_or(0) > glyf.len() {
            return Err(fail(format!(
                "loca: final offset {} exceeds glyf size {}",
                offsets.last().copied().unwrap_or(0),
                glyf.len()
            )));
        }
        for gid in 0..self.num_glyphs as usize {
            let start = offsets[gid];
            let end = offsets[gid + 1];
            if end == start {
                continue;
            }
            self.validate_glyph(glyf, start, end - start, gid)?;
        }
        Ok(())
    }

    fn validate_glyph(
        &self,
        glyf: &[u8],
        start_off: usize,
        length: usize,
        gid: usize,
    ) -> Result<(), SubsetError> {
        if length < 10 {
            return Err(fail(format!("glyf: glyph {gid} is {length} bytes (< 10)")));
        }
        let num_contours = i16_at(glyf, start_off, "glyf")?;
        if num_contours == -1 {
            self.validate_compound(glyf, start_off, length, gid)
        } else if num_contours >= 0 {
            let n = num_contours as usize;
            let need = 10 + n * 2 + 2;
            if length < need {
                return Err(fail(format!("glyf: glyph {gid} simple header truncated")));
            }
            let instruction_len = usize::from(u16_at(glyf, start_off + 10 + n * 2, "glyf")?);
            if need + instruction_len > length {
                return Err(fail(format!(
                    "glyf: glyph {gid} instructions run past glyph data"
                )));
            }
            Ok(())
        } else {
            Err(fail(format!(
                "glyf: glyph {gid} has invalid contour count {num_contours}"
            )))
        }
    }

    fn validate_compound(
        &self,
        glyf: &[u8],
        start_off: usize,
        length: usize,
        gid: usize,
    ) -> Result<(), SubsetError> {
        let mut pos = start_off + 10;
        let finish = start_off + length;
        let mut components = 0usize;
        loop {
            if pos + 4 > finish {
                return Err(fail(format!(
                    "glyf: glyph {gid} composite record truncated"
                )));
            }
            let flags = u16_at(glyf, pos, "glyf")?;
            let glyph_index = u16_at(glyf, pos + 2, "glyf")?;
            if u32::from(glyph_index) >= self.num_glyphs {
                return Err(fail(format!(
                    "glyf: glyph {gid} component references glyph {glyph_index} >= numGlyphs"
                )));
            }
            pos += 4;
            pos += if flags & 0x0001 == 0 { 2 } else { 4 };
            if flags & 0x0080 != 0 {
                pos += 8;
            } else if flags & 0x0040 != 0 {
                pos += 4;
            } else if flags & 0x0008 != 0 {
                pos += 2;
            }
            if pos > finish {
                return Err(fail(format!(
                    "glyf: glyph {gid} composite record runs past glyph data"
                )));
            }
            components += 1;
            if components > 1000 {
                return Err(fail(format!("glyf: glyph {gid} has too many components")));
            }
            if flags & 0x0020 == 0 {
                break;
            }
        }
        Ok(())
    }

    fn validate_cmap(&self, data: &[u8]) -> Result<(), SubsetError> {
        if data.len() < 4 {
            return Err(fail("cmap: table too short"));
        }
        let num_tables = usize::from(u16_at(data, 2, "cmap")?);
        if 4 + num_tables * 8 > data.len() {
            return Err(fail("cmap: encoding records run past table"));
        }
        for i in 0..num_tables {
            let rec = 4 + i * 8;
            let offset = u32_at(data, rec + 4, "cmap")? as usize;
            if offset + 2 > data.len() {
                return Err(fail(format!(
                    "cmap: subtable offset {offset} outside table"
                )));
            }
            let fmt = u16_at(data, offset, "cmap")?;
            let length = match fmt {
                0 | 2 | 4 | 6 => u32::from(u16_at(data, offset + 2, "cmap")?),
                8 | 10 | 12 | 13 => u32_at(data, offset + 4, "cmap")?,
                14 => u32_at(data, offset + 2, "cmap")?,
                other => return Err(fail(format!("cmap: unsupported subtable format {other}"))),
            };
            if length < 4 || offset + length as usize > data.len() {
                return Err(fail("cmap: subtable runs past table"));
            }
        }
        let cmap =
            Cmap::parse(data).map_err(|e| fail(format!("cmap: failed to parse: {}", e.message)))?;
        let mappings = cmap.mappings();
        for (codepoint, gid) in mappings {
            if codepoint > 0x10FFFF {
                return Err(fail(format!(
                    "cmap: codepoint 0x{codepoint:x} out of range"
                )));
            }
            if gid >= self.num_glyphs {
                return Err(fail(format!(
                    "cmap: codepoint U+{:X} maps to glyph {gid} >= numGlyphs",
                    codepoint
                )));
            }
        }
        Ok(())
    }

    fn validate_post(&self, data: &[u8]) -> Result<(), SubsetError> {
        if data.len() < 32 {
            return Err(fail(format!(
                "post: table too short ({} bytes)",
                data.len()
            )));
        }
        let version = u32_at(data, 0, "post")?;
        match version {
            0x0003_0000 => Ok(()),
            0x0002_0000 => {
                let parsed = post::parse_v2_table(data)?;
                if parsed.indices.len() != self.num_glyphs as usize {
                    return Err(fail(format!(
                        "post: glyph name count {} != {}",
                        parsed.indices.len(),
                        self.num_glyphs
                    )));
                }
                for (gid, &index) in parsed.indices.iter().enumerate() {
                    if index < 258 {
                        continue;
                    }
                    if usize::from(index - 258) >= parsed.custom_names.len() {
                        return Err(fail(format!(
                            "post: glyph {gid} name index {index} has no custom string"
                        )));
                    }
                }
                Ok(())
            }
            0x0001_0000 => {
                if self.num_glyphs > 258 {
                    return Err(fail(format!(
                        "post: version 1 with {} glyphs exceeds 258",
                        self.num_glyphs
                    )));
                }
                Ok(())
            }
            other => Err(fail(format!("post: unsupported version 0x{other:x}"))),
        }
    }

    fn validate_name(&self, data: &[u8]) -> Result<(), SubsetError> {
        if data.len() < 6 {
            return Err(fail(format!(
                "name: table too short ({} bytes)",
                data.len()
            )));
        }
        let format = u16_at(data, 0, "name")?;
        if format != 0 && format != 1 {
            return Err(fail(format!("name: unsupported format {format}")));
        }
        let count = usize::from(u16_at(data, 2, "name")?);
        let string_offset = usize::from(u16_at(data, 4, "name")?);
        let record_end = 6 + count * 12;
        if record_end > data.len() {
            return Err(fail("name: name records run past table"));
        }
        if string_offset < record_end && count > 0 {
            return Err(fail("name: string storage starts inside header"));
        }
        if string_offset > data.len() {
            return Err(fail("name: string storage offset outside table"));
        }
        if format != 1 {
            return Ok(());
        }
        if record_end + 2 > data.len() {
            return Err(fail("name: format 1 language tag count missing"));
        }
        let lang_count = usize::from(u16_at(data, record_end, "name")?);
        if record_end + 2 + lang_count * 4 > data.len() {
            return Err(fail("name: language tag records run past table"));
        }
        Ok(())
    }
}

fn u16_at(data: &[u8], off: usize, tag: &str) -> Result<u16, SubsetError> {
    data.get(off..off + 2)
        .filter(|b| b.len() == 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| {
            let msg = if tag.is_empty() {
                format!("truncated uint16 at offset {off}")
            } else {
                format!("{tag}: truncated uint16 at offset {off}")
            };
            fail(msg)
        })
}

fn i16_at(data: &[u8], off: usize, tag: &str) -> Result<i16, SubsetError> {
    Ok(u16_at(data, off, tag)? as i16)
}

fn u32_at(data: &[u8], off: usize, tag: &str) -> Result<u32, SubsetError> {
    data.get(off..off + 4)
        .filter(|b| b.len() == 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| {
            let msg = if tag.is_empty() {
                format!("truncated uint32 at offset {off}")
            } else {
                format!("{tag}: truncated uint32 at offset {off}")
            };
            fail(msg)
        })
}

// ---------- CFF2 validation ----------

struct Cff2Index {
    items: Vec<(usize, usize)>,
    end: usize,
}

fn read_cff2_index(data: &[u8], start: usize) -> Result<Cff2Index, SubsetError> {
    let eof = || fail("CFF2: unexpected EOF in CFF2 INDEX");
    let count_bytes = data.get(start..start + 4).ok_or_else(eof)?;
    let count = u32::from_be_bytes([
        count_bytes[0],
        count_bytes[1],
        count_bytes[2],
        count_bytes[3],
    ]) as usize;
    if count == 0 {
        return Ok(Cff2Index {
            items: Vec::new(),
            end: start + 4,
        });
    }
    let off_size = usize::from(*data.get(start + 4).ok_or_else(eof)?);
    if !(1..=4).contains(&off_size) {
        return Err(fail(format!("CFF2: invalid CFF2 offSize: {off_size}")));
    }
    let offsets_start = start + 5;
    let offsets_len = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(off_size))
        .ok_or_else(eof)?;
    let data_start = offsets_start + offsets_len;
    if data_start > data.len() {
        return Err(eof());
    }
    let read_at = |i: usize| -> usize {
        data[offsets_start + i * off_size..offsets_start + (i + 1) * off_size]
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | usize::from(b))
    };
    if read_at(0) != 1 {
        return Err(fail(format!(
            "CFF2: CFF2 INDEX first offset must be 1, got {}",
            read_at(0)
        )));
    }
    for i in 0..count {
        if read_at(i + 1) < read_at(i) {
            return Err(fail("CFF2: CFF2 INDEX offsets not ascending"));
        }
    }
    let data_size = read_at(count) - 1;
    if data_start + data_size > data.len() {
        return Err(eof());
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let a = read_at(i) - 1;
        let b = read_at(i + 1) - 1;
        items.push((data_start + a, data_start + b));
    }
    Ok(Cff2Index {
        items,
        end: data_start + data_size,
    })
}

fn cff2_dict_get(entries: &[DictEntry], op: u32) -> Option<&DictEntry> {
    find_entry(entries, op)
}

fn validate_cff2(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    if data.len() < 5 {
        return Err(fail("CFF2: failed to parse: table too short"));
    }
    let major = data[0];
    let minor = data[1];
    if major != 2 || minor != 0 {
        return Err(fail(format!(
            "CFF2: failed to parse: Invalid CFF2 version: {major}.{minor}"
        )));
    }
    let header_size = usize::from(data[2]);
    let top_dict_len = usize::from(u16::from_be_bytes([data[3], data[4]]));
    if header_size < 5 || header_size + top_dict_len > data.len() {
        return Err(fail("CFF2: failed to parse: Top DICT runs past table"));
    }
    let top = dict_entries(&data[header_size..header_size + top_dict_len], "CFF2", true)?;
    let cs_off = cff2_dict_get(&top, 17)
        .and_then(|e| e.operands.first().and_then(|o| o.int()))
        .ok_or_else(|| fail("CFF2: failed to parse: missing CharStrings"))?;
    if cs_off < 0 || cs_off as usize >= data.len() {
        return Err(fail(
            "CFF2: failed to parse: CharStrings offset outside table",
        ));
    }
    let cs = read_cff2_index(data, cs_off as usize)?;
    if cs.items.len() != num_glyphs as usize {
        return Err(fail(format!(
            "CFF2: CharStrings count {} != numGlyphs {num_glyphs}",
            cs.items.len()
        )));
    }
    let fd_array = cff2_dict_get(&top, 1236)
        .and_then(|e| e.operands.first().and_then(|o| o.int()))
        .ok_or_else(|| fail("CFF2: failed to parse: missing FDArray"))?;
    if fd_array < 0 || fd_array as usize >= data.len() {
        return Err(fail("CFF2: failed to parse: FDArray offset outside table"));
    }
    let fd_index = read_cff2_index(data, fd_array as usize)?;
    if fd_index.items.is_empty() {
        return Err(fail("CFF2: FDArray is empty"));
    }
    for (offset, len) in &fd_index.items {
        let fd = dict_entries(&data[*offset..*len], "CFF2", true)?;
        let Some(priv_entry) = find_entry(&fd, 18) else {
            continue;
        };
        if priv_entry.operands.len() != 2
            || !matches!(
                priv_entry.operands[0],
                super::raw_bytes::DictOperand::Int(_)
            )
            || !matches!(
                priv_entry.operands[1],
                super::raw_bytes::DictOperand::Int(_)
            )
        {
            return Err(fail("CFF2: Font DICT has invalid Private operator"));
        }
        let (size, offset) = pair_ints(&priv_entry.clone(), "Private", "CFF2")
            .map_err(|e| fail(format!("CFF2: {}", e.message.trim_start_matches("CFF2: "))))?;
        if size < 0 || offset < 0 || offset + size > data.len() as i64 {
            return Err(fail("CFF2: Font DICT Private DICT outside table"));
        }
        let priv_bytes = &data[offset as usize..(offset + size) as usize];
        let entries = dict_entries(priv_bytes, "CFF2", true)?;
        if let Some(subrs) = find_entry(&entries, 19) {
            if subrs.operands.len() != 1
                || !matches!(subrs.operands[0], super::raw_bytes::DictOperand::Int(_))
            {
                return Err(fail("CFF2: Font DICT has invalid Subrs operand"));
            }
            let value = subrs.operands[0].int().unwrap_or(0);
            if value != 0 {
                if value < 0 {
                    return Err(fail("CFF2: font DICT has negative Subrs offset"));
                }
                let abs = offset + value;
                if abs < 0 || abs as usize >= data.len() {
                    return Err(fail(
                        "CFF2: failed to parse: Local Subr INDEX offset outside table",
                    ));
                }
                let local = read_cff2_index(data, abs as usize)?;
                if local.end > data.len() {
                    return Err(fail("CFF2: Local Subr INDEX runs past table"));
                }
            }
        }
    }
    if let Some(fds_entry) = cff2_dict_get(&top, 1237) {
        if let Some(offset) = fds_entry.operands.first().and_then(|o| o.int()) {
            if offset < 0 || offset as usize >= data.len() {
                return Err(fail("CFF2: failed to parse: FDSelect offset outside table"));
            }
            let selection = read_cff2_fdselect(data, offset as usize, num_glyphs as usize)?;
            if selection.len() != num_glyphs as usize {
                return Err(fail(format!(
                    "CFF2: FDSelect length {} != numGlyphs {num_glyphs}",
                    selection.len()
                )));
            }
            for fd in selection {
                if fd as usize >= fd_index.items.len() {
                    return Err(fail(format!(
                        "CFF2: FDSelect index {fd} >= FDArray size {}",
                        fd_index.items.len()
                    )));
                }
            }
        }
    }
    Ok(())
}

fn read_cff2_fdselect(
    data: &[u8],
    offset: usize,
    num_glyphs: usize,
) -> Result<Vec<u16>, SubsetError> {
    let format = *data
        .get(offset)
        .ok_or_else(|| fail("CFF2: failed to parse: unexpected end of FDSelect"))?;
    let eof = || fail("CFF2: failed to parse: unexpected end of FDSelect");
    match format {
        0 => {
            let start = offset + 1;
            let bytes = data.get(start..start + num_glyphs).ok_or_else(eof)?;
            Ok(bytes.iter().map(|&b| u16::from(b)).collect())
        }
        3 => {
            let mut pos = offset + 1;
            let count = u16_take(data, &mut pos, eof)?;
            let mut ranges = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                let first = u16_take(data, &mut pos, eof)?;
                let fd = *data.get(pos).ok_or_else(eof)?;
                pos += 1;
                ranges.push((u32::from(first), u16::from(fd)));
            }
            let sentinel = u32::from(u16_take(data, &mut pos, eof)?);
            Ok(fdselect_fill(num_glyphs, &ranges, sentinel))
        }
        4 => {
            let mut pos = offset + 1;
            let count = u32_take(data, &mut pos, eof)? as usize;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let first = u32_take(data, &mut pos, eof)?;
                let fd = u16_take(data, &mut pos, eof)?;
                ranges.push((first, fd));
            }
            let sentinel = u32_take(data, &mut pos, eof)?;
            Ok(fdselect_fill(num_glyphs, &ranges, sentinel))
        }
        other => Err(fail(format!(
            "CFF2: failed to parse: unsupported FDSelect format: {other}"
        ))),
    }
}

fn u16_take(
    data: &[u8],
    pos: &mut usize,
    eof: impl Fn() -> SubsetError,
) -> Result<u16, SubsetError> {
    let bytes = data.get(*pos..*pos + 2).ok_or_else(&eof)?;
    *pos += 2;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn u32_take(
    data: &[u8],
    pos: &mut usize,
    eof: impl Fn() -> SubsetError,
) -> Result<u32, SubsetError> {
    let bytes = data.get(*pos..*pos + 4).ok_or_else(&eof)?;
    *pos += 4;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn fdselect_fill(num_glyphs: usize, ranges: &[(u32, u16)], sentinel: u32) -> Vec<u16> {
    let mut result = vec![0u16; num_glyphs];
    for (index, &(first, fd)) in ranges.iter().enumerate() {
        let limit = if index + 1 < ranges.len() {
            ranges[index + 1].0
        } else {
            sentinel
        };
        if first as usize >= num_glyphs {
            continue;
        }
        let stop = (limit as usize).min(num_glyphs);
        if stop <= first as usize {
            continue;
        }
        for slot in result.iter_mut().take(stop).skip(first as usize) {
            *slot = fd;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{Tables, write_font};

    fn minimal_tables() -> Tables {
        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
        let hmtx = vec![0u8; 6];
        let sub = [
            0, 4, 0, 24, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 1, 0, 0,
        ];
        let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        cmap.extend_from_slice(&sub);
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        let name = vec![0, 0, 0, 0, 0, 6];
        vec![
            (*b"cmap", cmap),
            (*b"head", head),
            (*b"maxp", maxp),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"name", name),
            (*b"post", post),
        ]
    }

    fn table_entry(bytes: &[u8], tag: &[u8; 4]) -> usize {
        let n = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        for i in 0..n {
            let e = &bytes[12 + i * 16..28 + i * 16];
            if &e[0..4] == tag {
                return u32::from_be_bytes(e[8..12].try_into().unwrap()) as usize;
            }
        }
        panic!("missing table {tag:?}");
    }

    #[test]
    fn accepts_a_valid_assembled_subset() {
        let bytes = write_font(&minimal_tables(), SFNT_TRUETYPE);
        validate(&bytes, 2).expect("valid");
    }

    #[test]
    fn rejects_maxp_glyph_count_mismatch() {
        let mut bytes = write_font(&minimal_tables(), SFNT_TRUETYPE);
        let off = table_entry(&bytes, b"maxp");
        bytes[off + 4..off + 6].copy_from_slice(&99u16.to_be_bytes());
        let err = validate(&bytes, 2).expect_err("mismatch");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert_eq!(err.message, "maxp: numGlyphs 99 != subset glyph count 2");
    }

    #[test]
    fn rejects_truncated_font() {
        let bytes = write_font(&minimal_tables(), SFNT_TRUETYPE);
        let err = validate(&bytes[..100], 2).expect_err("truncated");
        assert_eq!(err.class, "Fontisan::SubsettingError");
    }

    #[test]
    fn rejects_zero_length_name_table() {
        let mut tables = minimal_tables();
        for (tag, data) in tables.iter_mut() {
            if tag == b"name" {
                *data = Vec::new();
            }
        }
        let bytes = write_font(&tables, SFNT_TRUETYPE);
        let err = validate(&bytes, 2).expect_err("empty name");
        assert_eq!(err.message, "name: table too short (0 bytes)");
    }

    #[test]
    fn rejects_wrong_sfnt_version_for_cff_table_set() {
        let mut tables = minimal_tables();
        tables.push((*b"CFF ", vec![1, 0, 4, 4]));
        let bytes = write_font(&tables, SFNT_TRUETYPE);
        let err = validate(&bytes, 2).expect_err("version");
        assert_eq!(err.message, "sfnt version is not OTTO for a CFF font");
    }
}
