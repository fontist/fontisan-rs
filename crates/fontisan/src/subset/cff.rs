//! Native CFF (version 1) subsetter strategy, mirroring
//! `Subset::TableStrategy::Cff`.
//!
//! Rebuilds the CFF table from its binary structures instead of routing
//! through the UFO model: CharStrings are copied verbatim (so hints and
//! subroutine calls are preserved), Global/Local Subr INDEXes and the String
//! INDEX are preserved, the Charset is rebuilt for the new glyph order,
//! Private DICTs (with their Local Subrs) are relocated intact, and CID-keyed
//! fonts keep their FDArray/FDSelect (FDSelect filtered to the subset). Top
//! DICT / Font DICT operators that reference relocated structures are
//! re-encoded with fixed-size int32 operands so the size of each DICT is
//! stable across layout passes; every other operator is copied from the
//! source bytes verbatim.

use super::raw_bytes::{
    DictEntry, dict_entries, encode_override_entry, fail, fetch, find_entry, pair_ints, single_int,
};
use super::{Mapping, SubsetError};
use crate::cffread::{EXPERT, EXPERT_SUBSET};
use crate::sfnt::standard_strings::STANDARD;

const TAG: &str = "CFF ";
const OP_CHARSET: u32 = 15;
const OP_ENCODING: u32 = 16;
const OP_CHARSTRINGS: u32 = 17;
const OP_PRIVATE: u32 = 18;
const OP_SUBRS: u32 = 19;
const OP_ROS: u32 = 1230; // [12, 30]
const OP_FDARRAY: u32 = 1236; // [12, 36]
const OP_FDSELECT: u32 = 1237; // [12, 37]
const MAX_ITERATIONS: usize = 8;

struct CffIndex {
    items: Vec<Vec<u8>>,
    total_size: usize,
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    Native::new(raw, mapping).subset()
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let old_ids: Vec<u32> = (0..num_glyphs).collect();
    let mapping = Mapping { old_ids };
    Native::new(data, &mapping).validate(num_glyphs)
}

struct PrivateRef {
    size: i64,
    block: usize,
}

struct FontDict {
    entries: Vec<DictEntry>,
    priv_size: Option<i64>,
    block: Option<usize>,
}

struct Native<'a> {
    raw: &'a [u8],
    mapping: &'a Mapping,
    hdr_size: usize,
    header_bytes: Vec<u8>,
    name_start: usize,
    name_index: CffIndex,
    top_dict_start: usize,
    top_dict_index: CffIndex,
    string_start: usize,
    string_index: CffIndex,
    gsubr_start: usize,
    gsubr_index: CffIndex,
    top_entries: Vec<DictEntry>,
    cid: bool,
    source_charstrings_off: i64,
    source_charstrings: CffIndex,
    source_count: usize,
    old_by_new: Vec<Option<u32>>,
    source_charset_ids: Vec<u16>,
    blocks: Vec<Vec<u8>>,
    block_keys: Vec<((i64, i64), usize)>,
    top_private: Option<PrivateRef>,
    font_dicts: Vec<FontDict>,
    fdselect_bytes: Option<Vec<u8>>,
}

struct Sections {
    name_bytes: Vec<u8>,
    string_bytes: Vec<u8>,
    gsubr_bytes: Vec<u8>,
    charset_bytes: Vec<u8>,
    charstrings_bytes: Vec<u8>,
}

struct Offsets {
    charset: i64,
    charstrings: i64,
    blocks: Vec<i64>,
    fdarray: Option<i64>,
    fdselect: Option<i64>,
}

impl<'a> Native<'a> {
    fn new(raw: &'a [u8], mapping: &'a Mapping) -> Self {
        Self {
            raw,
            mapping,
            hdr_size: 0,
            header_bytes: Vec::new(),
            name_start: 0,
            name_index: CffIndex {
                items: Vec::new(),
                total_size: 0,
            },
            top_dict_start: 0,
            top_dict_index: CffIndex {
                items: Vec::new(),
                total_size: 0,
            },
            string_start: 0,
            string_index: CffIndex {
                items: Vec::new(),
                total_size: 0,
            },
            gsubr_start: 0,
            gsubr_index: CffIndex {
                items: Vec::new(),
                total_size: 0,
            },
            top_entries: Vec::new(),
            cid: false,
            source_charstrings_off: 0,
            source_charstrings: CffIndex {
                items: Vec::new(),
                total_size: 0,
            },
            source_count: 0,
            old_by_new: Vec::new(),
            source_charset_ids: Vec::new(),
            blocks: Vec::new(),
            block_keys: Vec::new(),
            top_private: None,
            font_dicts: Vec::new(),
            fdselect_bytes: None,
        }
    }

    fn subset(mut self) -> Result<Vec<u8>, SubsetError> {
        self.parse_source()?;
        let sections = self.build_sections()?;
        self.assemble(&sections)
    }

    fn validate(mut self, expected_num_glyphs: u32) -> Result<(), SubsetError> {
        self.parse_source()?;
        if self.source_count as u64 != u64::from(expected_num_glyphs) {
            return Err(fail(
                TAG,
                format!(
                    "CharStrings count {} != numGlyphs {expected_num_glyphs}",
                    self.source_count
                ),
            ));
        }
        self.validate_charset_ids()
    }

    fn validate_charset_ids(&self) -> Result<(), SubsetError> {
        if self.cid {
            return Ok(());
        }
        for (gid, &sid) in self.source_charset_ids.iter().enumerate() {
            if gid == 0 {
                continue;
            }
            if sid > 390 && i64::from(sid) - 391 >= self.string_index.items.len() as i64 {
                return Err(fail(
                    TAG,
                    format!("glyph {gid} charset SID {sid} outside String INDEX"),
                ));
            }
        }
        Ok(())
    }

    // ---------- source parsing ----------

    fn parse_source(&mut self) -> Result<(), SubsetError> {
        if self.raw.len() < 4 {
            return Err(fail(TAG, "table too short"));
        }
        self.hdr_size = usize::from(self.raw[2]);
        let major = self.raw[0];
        if major != 1 {
            return Err(fail(TAG, format!("unsupported CFF major version {major}")));
        }
        if self.hdr_size < 4 || self.hdr_size > self.raw.len() {
            return Err(fail(TAG, format!("invalid header size {}", self.hdr_size)));
        }
        self.header_bytes = self.raw[..self.hdr_size].to_vec();

        let mut pos = self.hdr_size;
        self.name_start = pos;
        self.name_index = self.read_index(pos as i64)?;
        pos += self.name_index.total_size;
        self.top_dict_start = pos;
        self.top_dict_index = self.read_index(pos as i64)?;
        pos += self.top_dict_index.total_size;
        self.string_start = pos;
        self.string_index = self.read_index(pos as i64)?;
        pos += self.string_index.total_size;
        self.gsubr_start = pos;
        self.gsubr_index = self.read_index(pos as i64)?;

        if !(self.name_index.items.len() == 1 && self.top_dict_index.items.len() == 1) {
            return Err(fail(
                TAG,
                format!(
                    "expected exactly one font in CFF (Name INDEX count {}, Top DICT count {})",
                    self.name_index.items.len(),
                    self.top_dict_index.items.len()
                ),
            ));
        }

        self.top_entries = dict_entries(&self.top_dict_index.items[0], TAG, false)?;
        self.cid = find_entry(&self.top_entries, OP_ROS).is_some();

        let cs_entry = find_entry(&self.top_entries, OP_CHARSTRINGS)
            .ok_or_else(|| fail(TAG, "Top DICT is missing operator 17"))?
            .clone();
        self.source_charstrings_off = single_int(&cs_entry, "CharStrings", TAG)?;
        self.source_charstrings = self.read_index(self.source_charstrings_off)?;
        self.source_count = self.source_charstrings.items.len();
        if self.source_count == 0 {
            return Err(fail(TAG, "CharStrings INDEX is empty"));
        }
        for &old_gid in &self.mapping.old_ids {
            if old_gid as usize >= self.source_count {
                return Err(fail(
                    TAG,
                    format!(
                        "glyph {old_gid} >= source glyph count {}",
                        self.source_count
                    ),
                ));
            }
        }
        self.old_by_new = (0..self.mapping.size())
            .map(|new_gid| self.mapping.old_id(new_gid as u32))
            .collect();

        let charset_val = match find_entry(&self.top_entries, OP_CHARSET) {
            Some(entry) => single_int(entry, "charset", TAG)?,
            None => 0,
        };
        self.source_charset_ids = self.parse_charset(charset_val)?;

        self.parse_private_and_fdarray()?;
        self.parse_fdselect()?;
        Ok(())
    }

    fn read_index(&self, offset: i64) -> Result<CffIndex, SubsetError> {
        if offset < 0 || offset as usize >= self.raw.len() {
            return Err(fail(TAG, format!("INDEX offset {offset} outside table")));
        }
        parse_cff_index(self.raw, offset as usize)
    }

    fn parse_charset(&self, charset_val: i64) -> Result<Vec<u16>, SubsetError> {
        if (0..=2).contains(&charset_val) {
            if self.cid {
                return Err(fail(TAG, "CID-keyed CFF cannot use a predefined charset"));
            }
            return self.predefined_charset_ids(charset_val);
        }
        if charset_val < 0 || charset_val as usize >= self.raw.len() {
            return Err(fail(
                TAG,
                format!("charset offset {charset_val} outside table"),
            ));
        }
        let at = charset_val as usize;
        let format = self.raw[at];
        let need = self.source_count - 1;
        let mut ids: Vec<u16> = vec![0];
        match format {
            0 => {
                if at + 1 + need * 2 > self.raw.len() {
                    return Err(fail(TAG, "charset runs past table"));
                }
                for i in 0..need {
                    let p = at + 1 + i * 2;
                    ids.push(u16::from_be_bytes([self.raw[p], self.raw[p + 1]]));
                }
            }
            1 | 2 => {
                let mut pos = at + 1;
                while ids.len() <= need {
                    if pos + 2 > self.raw.len() {
                        return Err(fail(
                            TAG,
                            format!("truncated reading uint16 at offset {pos}"),
                        ));
                    }
                    let first = u16::from_be_bytes([self.raw[pos], self.raw[pos + 1]]);
                    let n_left = if format == 1 {
                        if pos + 3 > self.raw.len() {
                            return Err(fail(TAG, format!("truncated at offset {}", pos + 2)));
                        }
                        let n = usize::from(self.raw[pos + 2]);
                        pos += 3;
                        n
                    } else {
                        if pos + 4 > self.raw.len() {
                            return Err(fail(
                                TAG,
                                format!("truncated reading uint16 at offset {}", pos + 2),
                            ));
                        }
                        let n =
                            usize::from(u16::from_be_bytes([self.raw[pos + 2], self.raw[pos + 3]]));
                        pos += 4;
                        n
                    };
                    if ids.len() + n_left > need {
                        return Err(fail(TAG, "charset range exceeds glyph count"));
                    }
                    for k in 0..=n_left {
                        ids.push((u32::from(first) + k as u32) as u16);
                    }
                }
                if pos > self.raw.len() {
                    return Err(fail(TAG, "charset runs past table"));
                }
            }
            other => {
                return Err(fail(TAG, format!("unsupported charset format {other}")));
            }
        }
        Ok(ids)
    }

    fn predefined_charset_ids(&self, value: i64) -> Result<Vec<u16>, SubsetError> {
        let names: Vec<&str> = match value {
            0 => STANDARD[..229].to_vec(),
            1 => EXPERT.to_vec(),
            _ => EXPERT_SUBSET.to_vec(),
        };
        if self.source_count > names.len() {
            return Err(fail(
                TAG,
                format!(
                    "predefined charset {value} has {} glyphs, source has {}",
                    names.len(),
                    self.source_count
                ),
            ));
        }
        let mut out = Vec::with_capacity(self.source_count);
        for (gid, name) in names[..self.source_count].iter().enumerate() {
            if gid == 0 {
                out.push(0);
                continue;
            }
            let sid = STANDARD.iter().position(|n| n == name).ok_or_else(|| {
                fail(TAG, format!("glyph name {name:?} is not a standard string"))
            })?;
            out.push(sid as u16);
        }
        Ok(out)
    }

    fn parse_private_and_fdarray(&mut self) -> Result<(), SubsetError> {
        self.blocks = Vec::new();
        self.block_keys = Vec::new();
        self.top_private = None;
        if let Some(entry) = find_entry(&self.top_entries, OP_PRIVATE) {
            let entry = entry.clone();
            let (size, offset) = pair_ints(&entry, "Private", TAG)?;
            let block = self.add_block(size, offset)?;
            self.top_private = Some(PrivateRef { size, block });
        }
        if self.cid {
            let entry = find_entry(&self.top_entries, OP_FDARRAY)
                .ok_or_else(|| fail(TAG, "Top DICT is missing FDArray"))?
                .clone();
            let fdarray_off = single_int(&entry, "FDArray", TAG)?;
            let fd_index = self.read_index(fdarray_off)?;
            if fd_index.items.is_empty() {
                return Err(fail(TAG, "FDArray INDEX is empty"));
            }
            if fd_index.items.len() > 256 {
                return Err(fail(
                    TAG,
                    format!(
                        "FDArray has {} Font DICTs (CFF1 supports at most 256)",
                        fd_index.items.len()
                    ),
                ));
            }
            let mut font_dicts = Vec::with_capacity(fd_index.items.len());
            for data in &fd_index.items {
                let entries = dict_entries(data, TAG, false)?;
                let mut priv_size = None;
                let mut block = None;
                if let Some(priv_entry) = find_entry(&entries, OP_PRIVATE) {
                    let priv_entry = priv_entry.clone();
                    let (size, offset) = pair_ints(&priv_entry, "Font DICT Private", TAG)?;
                    let b = self.add_block(size, offset)?;
                    priv_size = Some(size);
                    block = Some(b);
                }
                font_dicts.push(FontDict {
                    entries,
                    priv_size,
                    block,
                });
            }
            self.font_dicts = font_dicts;
        } else {
            self.font_dicts = Vec::new();
        }
        Ok(())
    }

    fn add_block(&mut self, size: i64, offset: i64) -> Result<usize, SubsetError> {
        if size < 0 || offset < 0 || offset + size > self.raw.len() as i64 {
            return Err(fail(
                TAG,
                format!("Private DICT [{offset}, {}) outside table", offset + size),
            ));
        }
        let key = (offset, size);
        if let Some((_, idx)) = self.block_keys.iter().find(|(k, _)| *k == key) {
            return Ok(*idx);
        }
        let private_bytes = &self.raw[offset as usize..(offset + size) as usize];
        let block = self.private_block_bytes(private_bytes, offset)?;
        let index = self.blocks.len();
        self.blocks.push(block);
        self.block_keys.push((key, index));
        Ok(index)
    }

    fn private_block_bytes(
        &self,
        private_bytes: &[u8],
        private_offset: i64,
    ) -> Result<Vec<u8>, SubsetError> {
        let entries = dict_entries(private_bytes, TAG, false)?;
        let Some(subrs_entry) = find_entry(&entries, OP_SUBRS) else {
            return Ok(private_bytes.to_vec());
        };
        let subrs_offset = single_int(subrs_entry, "Subrs", TAG)?;
        if subrs_offset == 0 {
            return Ok(private_bytes.to_vec());
        }
        if subrs_offset < 0 {
            return Err(fail(TAG, format!("negative Subrs offset {subrs_offset}")));
        }
        let subrs_abs = private_offset + subrs_offset;
        let subrs_index = self.read_index(subrs_abs)?;
        let total = subrs_index.total_size;
        if subrs_abs + total as i64 > self.raw.len() as i64 {
            return Err(fail(TAG, "Local Subr INDEX runs past table"));
        }
        Ok(self.raw[private_offset as usize..(subrs_abs as usize + total)].to_vec())
    }

    fn parse_fdselect(&mut self) -> Result<(), SubsetError> {
        self.fdselect_bytes = None;
        if !self.cid {
            return Ok(());
        }
        let Some(entry) = find_entry(&self.top_entries, OP_FDSELECT) else {
            return Ok(());
        };
        let entry = entry.clone();
        let offset = single_int(&entry, "FDSelect", TAG)?;
        let assignments = read_fdselect(self.raw, offset, self.source_count)?;
        for &fd in &assignments {
            if fd as usize >= self.font_dicts.len() {
                return Err(fail(
                    TAG,
                    format!(
                        "FDSelect index {fd} >= FDArray size {}",
                        self.font_dicts.len()
                    ),
                ));
            }
        }
        let new_assign: Vec<u16> = self
            .old_by_new
            .iter()
            .map(|old| old.map_or(0, |g| assignments[g as usize]))
            .collect();
        self.fdselect_bytes = Some(build_fdselect(&new_assign)?);
        Ok(())
    }

    // ---------- rebuilding ----------

    fn build_sections(&self) -> Result<Sections, SubsetError> {
        let name_bytes =
            self.raw[self.name_start..self.name_start + self.name_index.total_size].to_vec();
        let string_bytes =
            self.raw[self.string_start..self.string_start + self.string_index.total_size].to_vec();
        let gsubr_bytes =
            self.raw[self.gsubr_start..self.gsubr_start + self.gsubr_index.total_size].to_vec();
        let charset_bytes = self.new_charset_bytes()?;
        let mut items: Vec<Vec<u8>> = Vec::with_capacity(self.mapping.size());
        for &old_opt in &self.old_by_new {
            match old_opt {
                None => items.push(vec![0x0e]),
                Some(old_gid) => {
                    let item = self
                        .source_charstrings
                        .items
                        .get(old_gid as usize)
                        .ok_or_else(|| {
                            fail(TAG, format!("CharStrings INDEX missing glyph {old_gid}"))
                        })?;
                    items.push(item.clone());
                }
            }
        }
        if items.len() > 0xFFFF {
            return Err(fail(TAG, "glyph count exceeds 65535"));
        }
        let charstrings_bytes = build_cff_index(&items);
        Ok(Sections {
            name_bytes,
            string_bytes,
            gsubr_bytes,
            charset_bytes,
            charstrings_bytes,
        })
    }

    fn new_charset_bytes(&self) -> Result<Vec<u8>, SubsetError> {
        let ids: Vec<u16> = (0..self.mapping.size())
            .map(|new_gid| {
                if new_gid == 0 {
                    0
                } else {
                    self.old_by_new[new_gid].map_or(0, |old| self.source_charset_ids[old as usize])
                }
            })
            .collect();
        let entries = if ids.len() > 1 { &ids[1..] } else { &[][..] };
        let mut out = vec![2u8];
        let mut i = 0usize;
        while i < entries.len() {
            let first = u32::from(entries[i]);
            let mut run = 1usize;
            while i + run < entries.len()
                && u32::from(entries[i + run]) == first + run as u32
                && run < 0xFFFF
            {
                run += 1;
            }
            out.extend_from_slice(&(first as u16).to_be_bytes());
            out.extend_from_slice(&((run - 1) as u16).to_be_bytes());
            i += run;
        }
        Ok(out)
    }

    fn build_fdarray_bytes(&self, private_offsets: &[i64]) -> Result<Vec<u8>, SubsetError> {
        let mut dicts = Vec::with_capacity(self.font_dicts.len());
        for fd in &self.font_dicts {
            let mut overrides: Vec<(u32, Vec<i64>)> = Vec::new();
            if let Some(block) = fd.block {
                overrides.push((
                    OP_PRIVATE,
                    vec![fd.priv_size.unwrap_or(0), private_offsets[block]],
                ));
            }
            dicts.push(build_dict(&fd.entries, &overrides, &[])?);
        }
        Ok(build_cff_index(&dicts))
    }

    fn top_overrides(&self, offsets: &Offsets) -> Vec<(u32, Vec<i64>)> {
        let mut overrides: Vec<(u32, Vec<i64>)> = vec![
            (OP_CHARSET, vec![offsets.charset]),
            (OP_CHARSTRINGS, vec![offsets.charstrings]),
        ];
        if find_entry(&self.top_entries, OP_ENCODING).is_some() {
            overrides.push((OP_ENCODING, vec![0]));
        }
        if let Some(private) = &self.top_private {
            overrides.push((
                OP_PRIVATE,
                vec![private.size, offsets.blocks[private.block]],
            ));
        }
        if self.cid {
            overrides.push((OP_FDARRAY, vec![offsets.fdarray.unwrap_or(0)]));
            if self.fdselect_bytes.is_some() {
                overrides.push((OP_FDSELECT, vec![offsets.fdselect.unwrap_or(0)]));
            }
        }
        overrides
    }

    fn build_top_dict_bytes(&self, offsets: &Offsets) -> Result<Vec<u8>, SubsetError> {
        let mut additions: Vec<(u32, Vec<i64>)> = Vec::new();
        if find_entry(&self.top_entries, OP_CHARSET).is_none() {
            additions.push((OP_CHARSET, vec![offsets.charset]));
        }
        build_dict(&self.top_entries, &self.top_overrides(offsets), &additions)
    }

    fn assemble(&self, sections: &Sections) -> Result<Vec<u8>, SubsetError> {
        let placeholder = Offsets {
            charset: 0,
            charstrings: 0,
            blocks: vec![0; self.blocks.len()],
            fdarray: if self.cid { Some(0) } else { None },
            fdselect: if self.fdselect_bytes.is_some() {
                Some(0)
            } else {
                None
            },
        };
        let mut top_data = self.build_top_dict_bytes(&placeholder)?;
        let mut top_index_size = build_cff_index(std::slice::from_ref(&top_data)).len();
        let fdarray_placeholder = if self.cid {
            Some(self.build_fdarray_bytes(&placeholder.blocks)?)
        } else {
            None
        };
        let mut offsets = Offsets {
            charset: 0,
            charstrings: 0,
            blocks: Vec::new(),
            fdarray: None,
            fdselect: None,
        };
        let mut prev_top_size: Option<usize> = None;
        for _ in 0..MAX_ITERATIONS {
            let mut pos = self.hdr_size
                + sections.name_bytes.len()
                + top_index_size
                + sections.string_bytes.len()
                + sections.gsubr_bytes.len();
            offsets.charset = pos as i64;
            pos += sections.charset_bytes.len();
            if let Some(placeholder) = &fdarray_placeholder {
                offsets.fdarray = Some(pos as i64);
                pos += placeholder.len();
            }
            if let Some(fdselect) = &self.fdselect_bytes {
                offsets.fdselect = Some(pos as i64);
                pos += fdselect.len();
            }
            offsets.charstrings = pos as i64;
            pos += sections.charstrings_bytes.len();
            let mut blocks = Vec::with_capacity(self.blocks.len());
            for block in &self.blocks {
                blocks.push(pos as i64);
                pos += block.len();
            }
            offsets.blocks = blocks;

            top_data = self.build_top_dict_bytes(&offsets)?;
            let new_index_size = build_cff_index(std::slice::from_ref(&top_data)).len();
            if new_index_size == top_index_size && prev_top_size == Some(top_data.len()) {
                break;
            }
            prev_top_size = Some(top_data.len());
            top_index_size = new_index_size;
        }
        let top_index = build_cff_index(std::slice::from_ref(&top_data));
        let fdarray_bytes = if self.cid {
            let bytes = self.build_fdarray_bytes(&offsets.blocks)?;
            if let Some(placeholder) = &fdarray_placeholder {
                if bytes.len() != placeholder.len() {
                    return Err(fail(TAG, "FDArray size changed after layout"));
                }
            }
            Some(bytes)
        } else {
            None
        };
        let mut out = Vec::new();
        out.extend_from_slice(&self.header_bytes);
        out.extend_from_slice(&sections.name_bytes);
        out.extend_from_slice(&top_index);
        out.extend_from_slice(&sections.string_bytes);
        out.extend_from_slice(&sections.gsubr_bytes);
        out.extend_from_slice(&sections.charset_bytes);
        if let Some(bytes) = fdarray_bytes {
            out.extend_from_slice(&bytes);
        }
        if let Some(bytes) = &self.fdselect_bytes {
            out.extend_from_slice(bytes);
        }
        out.extend_from_slice(&sections.charstrings_bytes);
        for block in &self.blocks {
            out.extend_from_slice(block);
        }
        Ok(out)
    }
}

fn build_dict(
    entries: &[DictEntry],
    overrides: &[(u32, Vec<i64>)],
    additions: &[(u32, Vec<i64>)],
) -> Result<Vec<u8>, SubsetError> {
    let mut out = Vec::new();
    let mut seen: Vec<u32> = Vec::new();
    let override_of = |op: u32| overrides.iter().find(|(o, _)| *o == op).map(|(_, v)| v);
    for entry in entries {
        if let Some(operands) = override_of(entry.operator) {
            encode_override_entry(entry.operator, operands, &mut out);
            if !seen.contains(&entry.operator) {
                seen.push(entry.operator);
            }
        } else {
            out.extend_from_slice(&entry.raw);
        }
    }
    for (operator, operands) in additions {
        if overrides.iter().any(|(o, _)| o == operator) && seen.contains(operator) {
            continue;
        }
        if !seen.contains(operator) && !entries.iter().any(|e| e.operator == *operator) {
            encode_override_entry(*operator, operands, &mut out);
        }
    }
    Ok(out)
}

fn parse_cff_index(raw: &[u8], offset: usize) -> Result<CffIndex, SubsetError> {
    let idx_fail = |msg: String| fail(TAG, msg);
    if offset + 2 > raw.len() {
        return Err(idx_fail("Unexpected end of INDEX data".to_string()));
    }
    let count = usize::from(u16::from_be_bytes([raw[offset], raw[offset + 1]]));
    if count == 0 {
        return Ok(CffIndex {
            items: Vec::new(),
            total_size: 2,
        });
    }
    if offset + 3 > raw.len() {
        return Err(idx_fail("Unexpected end of INDEX data".to_string()));
    }
    let off_size = usize::from(raw[offset + 2]);
    if !(1..=4).contains(&off_size) {
        return Err(idx_fail(format!(
            "Invalid INDEX offSize: {off_size} (must be 1-4)"
        )));
    }
    let offsets_start = offset + 3;
    let offsets_len = (count + 1) * off_size;
    if offsets_start + offsets_len > raw.len() {
        return Err(idx_fail("Unexpected end of INDEX data".to_string()));
    }
    let read_offset = |i: usize| -> usize {
        let mut v = 0usize;
        for b in &raw[offsets_start + i * off_size..offsets_start + (i + 1) * off_size] {
            v = (v << 8) | usize::from(*b);
        }
        v
    };
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        offsets.push(read_offset(i));
    }
    if offsets[0] != 1 {
        return Err(idx_fail(format!(
            "Invalid INDEX: first offset must be 1, got {}",
            offsets[0]
        )));
    }
    for pair in offsets.windows(2) {
        if pair[1] < pair[0] {
            return Err(idx_fail(
                "Invalid INDEX: offsets are not in ascending order".to_string(),
            ));
        }
    }
    let data_start = offsets_start + offsets_len;
    let data_size = offsets[count] - 1;
    if data_start + data_size > raw.len() {
        return Err(idx_fail("Unexpected end of INDEX data".to_string()));
    }
    let data = &raw[data_start..data_start + data_size];
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let start = offsets[i] - 1;
        let end = offsets[i + 1] - 1;
        items.push(data[start..end].to_vec());
    }
    Ok(CffIndex {
        items,
        total_size: 2 + 1 + offsets_len + data.len(),
    })
}

fn build_cff_index(items: &[Vec<u8>]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0];
    }
    let data_size: usize = items.iter().map(Vec::len).sum();
    let max_offset = data_size + 1;
    let off_size = if max_offset <= 0xFF {
        1
    } else if max_offset <= 0xFFFF {
        2
    } else if max_offset <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    out.push(off_size as u8);
    let put = |out: &mut Vec<u8>, v: usize| {
        let bytes = (v as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    };
    let mut off = 1usize;
    put(&mut out, off);
    for item in items {
        off += item.len();
        put(&mut out, off);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn read_fdselect(raw: &[u8], offset: i64, num_glyphs: usize) -> Result<Vec<u16>, SubsetError> {
    if offset < 0 || offset as usize >= raw.len() {
        return Err(fail(TAG, "Unexpected end of FDSelect"));
    }
    let at = offset as usize;
    let format = raw[at];
    match format {
        0 => {
            let start = at + 1;
            if start + num_glyphs > raw.len() {
                return Err(fail(TAG, "Unexpected end of FDSelect"));
            }
            Ok(raw[start..start + num_glyphs]
                .iter()
                .map(|&b| u16::from(b))
                .collect())
        }
        3 => {
            let mut pos = at + 1;
            let count = read_u16(raw, &mut pos)?;
            let mut ranges = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                let first = read_u16(raw, &mut pos)?;
                let fd = read_byte(raw, &mut pos)?;
                ranges.push((u32::from(first), u16::from(fd)));
            }
            let sentinel = read_u16(raw, &mut pos)?;
            Ok(fdselect_assignments(
                num_glyphs,
                &ranges,
                u32::from(sentinel),
            ))
        }
        4 => {
            let mut pos = at + 1;
            let count = read_u32(raw, &mut pos)? as usize;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let first = read_u32(raw, &mut pos)?;
                let fd = read_u16(raw, &mut pos)?;
                ranges.push((first, fd));
            }
            let sentinel = read_u32(raw, &mut pos)?;
            Ok(fdselect_assignments(num_glyphs, &ranges, sentinel))
        }
        other => Err(fail(TAG, format!("Invalid FDSelect format: {other}"))),
    }
}

fn fdselect_assignments(num_glyphs: usize, ranges: &[(u32, u16)], sentinel: u32) -> Vec<u16> {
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

fn read_byte(raw: &[u8], pos: &mut usize) -> Result<u8, SubsetError> {
    let b = raw
        .get(*pos)
        .copied()
        .ok_or_else(|| fail(TAG, "Unexpected end of FDSelect"))?;
    *pos += 1;
    Ok(b)
}

fn read_u16(raw: &[u8], pos: &mut usize) -> Result<u16, SubsetError> {
    if *pos + 2 > raw.len() {
        return Err(fail(TAG, "Unexpected end of FDSelect"));
    }
    let v = u16::from_be_bytes([raw[*pos], raw[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

fn read_u32(raw: &[u8], pos: &mut usize) -> Result<u32, SubsetError> {
    if *pos + 4 > raw.len() {
        return Err(fail(TAG, "Unexpected end of FDSelect"));
    }
    let v = u32::from_be_bytes([raw[*pos], raw[*pos + 1], raw[*pos + 2], raw[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn build_fdselect(assignments: &[u16]) -> Result<Vec<u8>, SubsetError> {
    if assignments.iter().any(|&fd| fd > 255) {
        return Err(fail(TAG, "FDSelect index exceeds 255"));
    }
    let mut out = Vec::with_capacity(1 + assignments.len());
    out.push(0);
    for &fd in assignments {
        out.push(fd as u8);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::tables_of_lenient;

    fn fixture_cff(name: &str) -> Vec<u8> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/subset_fixtures")
            .join(name);
        let bytes = std::fs::read(path).expect("fixture");
        let (_v, tables) = tables_of_lenient(&bytes).expect("tables");
        super::super::find(&tables, "CFF ")
            .expect("CFF table")
            .to_vec()
    }

    #[test]
    fn native_subset_preserves_cid_structures_charstrings_and_subrs() {
        let raw = fixture_cff("noto-sans-jp-small.otf");
        let old_ids = vec![0u32, 1, 2, 3];
        let mapping = Mapping {
            old_ids: old_ids.clone(),
        };
        let out = subset(&mapping, &raw).expect("subset");
        validate(&out, 4).expect("output validates");

        // Discover the source CharStrings count to parse the source with an
        // identity mapping.
        let probe_mapping = Mapping { old_ids: vec![0] };
        let probe = Native::new(&raw, &probe_mapping);
        let hdr_size = usize::from(raw[2]);
        let name_end = probe.read_index(hdr_size as i64).unwrap().total_size;
        let top_idx = probe.read_index((hdr_size + name_end) as i64).unwrap();
        let top_entries = dict_entries(&top_idx.items[0], TAG, false).unwrap();
        let cs_off = single_int(
            find_entry(&top_entries, OP_CHARSTRINGS).unwrap(),
            "CharStrings",
            TAG,
        )
        .unwrap();
        let cs_count = probe.read_index(cs_off).unwrap().items.len();
        let source_mapping = Mapping {
            old_ids: (0..cs_count as u32).collect(),
        };
        let mut source = Native::new(&raw, &source_mapping);
        source.parse_source().expect("source parse");

        let mut parsed = Native::new(&out, &mapping);
        parsed.parse_source().expect("output parse");

        assert_eq!(parsed.cid, source.cid);
        assert!(parsed.cid, "fixture is CID-keyed");
        assert_eq!(parsed.source_count, 4);
        assert_eq!(
            parsed.font_dicts.len(),
            source.font_dicts.len(),
            "FDArray preserved"
        );
        assert_eq!(
            parsed.source_charset_ids,
            old_ids
                .iter()
                .map(|&g| source.source_charset_ids[g as usize])
                .collect::<Vec<_>>(),
            "charset remapped in mapping order"
        );
        for (new_gid, &old_gid) in old_ids.iter().enumerate() {
            assert_eq!(
                parsed.source_charstrings.items[new_gid],
                source.source_charstrings.items[old_gid as usize],
                "charstring {old_gid} copied verbatim"
            );
        }
        assert_eq!(
            parsed.fdselect_bytes.as_ref().map(|b| b.len()),
            Some(1 + 4),
            "FDSelect filtered to the subset"
        );
        assert_eq!(parsed.blocks, source.blocks, "Private DICT + Subrs intact");
    }

    #[test]
    fn truncated_cff_fails_closed() {
        let err = validate(&[1, 0, 4, 4], 2).expect_err("truncated CFF");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert!(err.message.starts_with("CFF "), "{}", err.message);
    }

    #[test]
    fn subset_errors_wrap_as_subsetting_error() {
        let mapping = Mapping {
            old_ids: vec![0, 1],
        };
        let err = subset(&mapping, &[1, 0, 4]).expect_err("short CFF");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert!(err.message.starts_with("CFF "), "{}", err.message);
    }
}
