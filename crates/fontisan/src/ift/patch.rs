//! Font patch formats (W3C IFT §6): Table Keyed (`iftk`, formats 1 and 2) and
//! Glyph Keyed (`ifgk`, format 3).
//!
//! Table Keyed patches are Brotli streams compressed with the corresponding
//! base table as a shared LZ77 dictionary (or with no dictionary for
//! replacements). Glyph Keyed patches carry a Brotli-compressed
//! `GlyphPatches` table replacing per-glyph data in `glyf`/`loca`, `gvar`,
//! `CFF ` and `CFF2`, and mark their own entry ignored in the patch map with
//! the matching compatibility ID.

use super::IftError;
use super::patch_map::{CompatibilityId, IFT_TAG, IFTX_TAG, PatchMap};
use crate::convert::Tables;
use crate::convert::{tables_of_lenient, write_font_alphabetical};
use std::collections::BTreeMap;

/// Brotli compression helper. `dict` is the shared LZ77 dictionary (empty for
/// replacement streams and glyph keyed payloads).
pub(crate) fn brotli_compress(data: &[u8], dict: &[u8], quality: u8) -> Result<Vec<u8>, IftError> {
    use brotli::enc::interface::{PredictionModeContextMap, StaticCommand};
    use brotli::enc::{BrotliCompressCustomIoCustomDict, BrotliEncoderParams, StandardAlloc};
    use brotli::{InputPair, InputReferenceMut, IoReaderWrapper, IoWriterWrapper};
    let params = BrotliEncoderParams {
        quality: i32::from(quality),
        size_hint: data.len(),
        ..BrotliEncoderParams::default()
    };
    let mut reader = std::io::Cursor::new(data);
    let mut writer: Vec<u8> = Vec::new();
    let mut input_buffer = [0u8; 4096];
    let mut output_buffer = [0u8; 4096];
    let mut callback = |_: &mut PredictionModeContextMap<InputReferenceMut>,
                        _: &mut [StaticCommand],
                        _: InputPair,
                        _: &mut StandardAlloc| {};
    let mut wrapped_reader = IoReaderWrapper(&mut reader);
    let mut wrapped_writer = IoWriterWrapper(&mut writer);
    BrotliCompressCustomIoCustomDict(
        &mut wrapped_reader,
        &mut wrapped_writer,
        &mut input_buffer,
        &mut output_buffer,
        &params,
        StandardAlloc::default(),
        &mut callback,
        dict,
        std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "unexpected EOF"),
    )
    .map_err(|e| IftError::invalid(format!("brotli compression failed: {e}")))?;
    Ok(writer)
}

/// Brotli decompression with an optional shared dictionary and a maximum
/// uncompressed length. Trailing bytes after the Brotli stream are an error
/// (spec §6.2.1 / §6.3.1: "If there is any data in brotliStream which was not
/// used by the decoding process return an error").
pub(crate) fn brotli_decompress(
    stream: &[u8],
    dict: &[u8],
    max_len: usize,
) -> Result<Vec<u8>, IftError> {
    use brotli::enc::StandardAlloc;
    use brotli::{BrotliDecompressStream, BrotliResult, BrotliState};
    let alloc = StandardAlloc::default();
    let mut state = BrotliState::new_with_custom_dictionary(
        alloc,
        StandardAlloc::default(),
        StandardAlloc::default(),
        dict.to_vec().into(),
    );
    let mut out: Vec<u8> = Vec::new();
    let mut available_in = stream.len();
    let mut input_offset = 0usize;
    let mut total_out = 0usize;
    let mut buffer = [0u8; 8192];
    loop {
        let mut available_out = buffer.len();
        let mut output_offset = 0usize;
        let result = BrotliDecompressStream(
            &mut available_in,
            &mut input_offset,
            stream,
            &mut available_out,
            &mut output_offset,
            &mut buffer,
            &mut total_out,
            &mut state,
        );
        if out.len() + output_offset > max_len {
            return Err(IftError::invalid(format!(
                "brotli stream decodes to more than maxUncompressedLength ({max_len})"
            )));
        }
        out.extend_from_slice(&buffer[..output_offset]);
        match result {
            BrotliResult::ResultSuccess => {
                if input_offset != stream.len() {
                    return Err(IftError::invalid(
                        "brotli stream has data after the end of the stream",
                    ));
                }
                return Ok(out);
            }
            BrotliResult::NeedsMoreOutput => continue,
            BrotliResult::NeedsMoreInput => {
                return Err(IftError::invalid(
                    "brotli stream ended before the end of the stream",
                ));
            }
            BrotliResult::ResultFailure => {
                return Err(IftError::invalid("brotli stream is corrupt"));
            }
        }
    }
}

/// One `TablePatch` record inside a Table Keyed patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TablePatch {
    pub tag: [u8; 4],
    /// Bit 0: replace the table (no dictionary); bit 1: drop the table.
    pub flags: u8,
    pub max_uncompressed_length: u32,
    pub brotli_stream: Vec<u8>,
}

impl TablePatch {
    pub const REPLACE_TABLE: u8 = 0b01;
    pub const DROP_TABLE: u8 = 0b10;

    /// A replacement table patch: `data` compressed without a dictionary.
    pub fn replace(tag: [u8; 4], data: &[u8], quality: u8) -> Result<Self, IftError> {
        Ok(Self {
            tag,
            flags: Self::REPLACE_TABLE,
            max_uncompressed_length: data.len() as u32,
            brotli_stream: brotli_compress(data, &[], quality)?,
        })
    }

    /// A delta table patch: `new` compressed with `old` as shared dictionary.
    pub fn diff(tag: [u8; 4], old: &[u8], new: &[u8], quality: u8) -> Result<Self, IftError> {
        Ok(Self {
            tag,
            flags: 0,
            max_uncompressed_length: new.len() as u32,
            brotli_stream: brotli_compress(new, old, quality)?,
        })
    }

    /// A table removal patch.
    pub fn drop(tag: [u8; 4]) -> Self {
        Self {
            tag,
            flags: Self::DROP_TABLE,
            max_uncompressed_length: 0,
            brotli_stream: Vec::new(),
        }
    }

    /// Decode this patch against `base` (the base table bytes, required for a
    /// delta patch). Returns `None` for a drop.
    pub fn decode(&self, base: Option<&[u8]>) -> Result<Option<Vec<u8>>, IftError> {
        if self.flags & Self::DROP_TABLE != 0 {
            if self.flags & Self::REPLACE_TABLE != 0 {
                return Err(IftError::invalid(format!(
                    "table patch {:?}: replace and drop flags are both set",
                    String::from_utf8_lossy(&self.tag)
                )));
            }
            return Ok(None);
        }
        let data = if self.flags & Self::REPLACE_TABLE != 0 {
            brotli_decompress(
                &self.brotli_stream,
                &[],
                self.max_uncompressed_length as usize,
            )?
        } else {
            let base = base.ok_or_else(|| {
                IftError::invalid(format!(
                    "table patch {:?}: base table is missing for a delta patch",
                    String::from_utf8_lossy(&self.tag)
                ))
            })?;
            brotli_decompress(
                &self.brotli_stream,
                base,
                self.max_uncompressed_length as usize,
            )?
        };
        Ok(Some(data))
    }
}

/// A Table Keyed patch (`iftk`, §6.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableKeyedPatch {
    pub compatibility_id: CompatibilityId,
    pub patches: Vec<TablePatch>,
}

impl TableKeyedPatch {
    /// Parse and validate a Table Keyed patch.
    pub fn parse(data: &[u8]) -> Result<Self, IftError> {
        let err = |msg: String| IftError::invalid(format!("table keyed patch: {msg}"));
        if data.len() < 4 + 4 + 16 + 2 {
            return Err(err("truncated header".into()));
        }
        if &data[..4] != b"iftk" {
            return Err(err(format!(
                "format tag is {:?}, expected 'iftk'",
                String::from_utf8_lossy(&data[..4])
            )));
        }
        let reserved = u32::from_be_bytes(data[4..8].try_into().expect("4 bytes"));
        if reserved != 0 {
            return Err(err(format!("reserved field is {reserved:#x}, expected 0")));
        }
        let mut compatibility_id = CompatibilityId([0u8; 16]);
        compatibility_id.0.copy_from_slice(&data[8..24]);
        let count = usize::from(u16::from_be_bytes(
            data[24..26].try_into().expect("2 bytes"),
        ));
        let offsets_start = 26usize;
        let offsets_end = offsets_start + (count + 1) * 4;
        if data.len() < offsets_end {
            return Err(err(format!(
                "truncated patches offset array ({count} patches need {} bytes)",
                (count + 1) * 4
            )));
        }
        let mut offsets = Vec::with_capacity(count + 1);
        for i in 0..=count {
            let at = offsets_start + i * 4;
            offsets
                .push(u32::from_be_bytes(data[at..at + 4].try_into().expect("4 bytes")) as usize);
        }
        for pair in offsets.windows(2) {
            if pair[1] < pair[0] {
                return Err(err(format!(
                    "patches offsets are not sorted ascending ({} after {})",
                    pair[1], pair[0]
                )));
            }
        }
        if let Some(&last) = offsets.last() {
            if last > data.len() {
                return Err(err(format!(
                    "patches offset {last} is past the end of the patch ({})",
                    data.len()
                )));
            }
        }
        let mut patches = Vec::with_capacity(count);
        for i in 0..count {
            let (start, end) = (offsets[i], offsets[i + 1]);
            if start < offsets_end {
                return Err(err(format!(
                    "table patch {i} starts at {start}, inside the header/offset array"
                )));
            }
            let body = &data[start..end];
            if body.len() < 9 {
                return Err(err(format!("table patch {i} is shorter than 9 bytes")));
            }
            let tag = [body[0], body[1], body[2], body[3]];
            let flags = body[4];
            if flags & !(TablePatch::REPLACE_TABLE | TablePatch::DROP_TABLE) != 0 {
                return Err(err(format!("table patch {i}: unknown flags {flags:#04x}")));
            }
            if flags == TablePatch::REPLACE_TABLE | TablePatch::DROP_TABLE {
                return Err(err(format!(
                    "table patch {i}: replace and drop flags are both set"
                )));
            }
            let max_uncompressed_length =
                u32::from_be_bytes(body[5..9].try_into().expect("4 bytes"));
            patches.push(TablePatch {
                tag,
                flags,
                max_uncompressed_length,
                brotli_stream: body[9..].to_vec(),
            });
        }
        Ok(Self {
            compatibility_id,
            patches,
        })
    }

    /// Encode this patch.
    pub fn encode(&self) -> Result<Vec<u8>, IftError> {
        if self.patches.len() > usize::from(u16::MAX) {
            return Err(IftError::arg(
                "table keyed patch: more than 65535 table patches",
            ));
        }
        let offsets_len = (self.patches.len() + 1) * 4;
        let base = 26 + offsets_len;
        let mut bodies: Vec<Vec<u8>> = Vec::with_capacity(self.patches.len());
        let mut offsets: Vec<u32> = Vec::with_capacity(self.patches.len() + 1);
        let mut at = base as u32;
        for p in &self.patches {
            if p.flags & !(TablePatch::REPLACE_TABLE | TablePatch::DROP_TABLE) != 0
                || p.flags == (TablePatch::REPLACE_TABLE | TablePatch::DROP_TABLE)
            {
                return Err(IftError::arg(format!(
                    "table keyed patch: invalid flags {:#04x} for {:?}",
                    p.flags,
                    String::from_utf8_lossy(&p.tag)
                )));
            }
            let mut body = Vec::with_capacity(9 + p.brotli_stream.len());
            body.extend_from_slice(&p.tag);
            body.push(p.flags);
            body.extend_from_slice(&p.max_uncompressed_length.to_be_bytes());
            body.extend_from_slice(&p.brotli_stream);
            offsets.push(at);
            at = at
                .checked_add(body.len() as u32)
                .ok_or_else(|| IftError::arg("table keyed patch is larger than 4 GiB"))?;
            bodies.push(body);
        }
        offsets.push(at);
        let mut out = Vec::with_capacity(at as usize);
        out.extend_from_slice(b"iftk");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&self.compatibility_id.0);
        out.extend_from_slice(&(self.patches.len() as u16).to_be_bytes());
        for off in &offsets {
            out.extend_from_slice(&off.to_be_bytes());
        }
        for body in &bodies {
            out.extend_from_slice(body);
        }
        Ok(out)
    }

    /// Build a Table Keyed patch transforming `base_tables` into
    /// `target_tables`. Unchanged tables are omitted; target-only tables are
    /// replacements; base-only tables are drops; changed tables are deltas
    /// with the base table as dictionary.
    pub fn diff(
        compatibility_id: CompatibilityId,
        base_tables: &Tables,
        target_tables: &Tables,
        quality: u8,
    ) -> Result<Self, IftError> {
        let mut patches = Vec::new();
        for (tag, new_data) in target_tables {
            match base_tables.iter().find(|(t, _)| t == tag) {
                Some((_, old_data)) if old_data == new_data => {}
                Some((_, old_data)) => {
                    patches.push(TablePatch::diff(*tag, old_data, new_data, quality)?);
                }
                None => patches.push(TablePatch::replace(*tag, new_data, quality)?),
            }
        }
        for (tag, _) in base_tables {
            if !target_tables.iter().any(|(t, _)| t == tag) {
                patches.push(TablePatch::drop(*tag));
            }
        }
        Ok(Self {
            compatibility_id,
            patches,
        })
    }

    /// Apply the patch to `base_tables`, enforcing its compatibility ID and
    /// the base font's requirement to carry an `IFT ` or `IFTX` table.
    pub fn apply_tables(
        &self,
        base_tables: &Tables,
        expected: &CompatibilityId,
    ) -> Result<Tables, IftError> {
        if &self.compatibility_id != expected {
            return Err(IftError::invalid(format!(
                "table keyed patch compatibility ID {} does not match the patch map's {}",
                self.compatibility_id, expected
            )));
        }
        if !base_tables
            .iter()
            .any(|(t, _)| t == &IFT_TAG || t == &IFTX_TAG)
        {
            return Err(IftError::invalid(
                "table keyed patch base font has neither an 'IFT ' nor an 'IFTX' table",
            ));
        }
        let mut out: Tables = base_tables.to_vec();
        let mut applied_tags: Vec<[u8; 4]> = Vec::new();
        for patch in &self.patches {
            if applied_tags.contains(&patch.tag) {
                continue;
            }
            let base_data = base_tables
                .iter()
                .find(|(t, _)| t == &patch.tag)
                .map(|(_, d)| d.as_slice());
            match patch.decode(base_data)? {
                None => out.retain(|(t, _)| t != &patch.tag),
                Some(data) => match out.iter_mut().find(|(t, _)| t == &patch.tag) {
                    Some(slot) => slot.1 = data,
                    None => out.push((patch.tag, data)),
                },
            }
            applied_tags.push(patch.tag);
        }
        Ok(out)
    }

    /// Apply the patch to serialized sfnt font bytes.
    pub fn apply(&self, base: &[u8], expected: &CompatibilityId) -> Result<Vec<u8>, IftError> {
        let (version, tables) = tables_of_lenient(base)
            .map_err(|e| IftError::invalid(format!("base font: {}", e.message)))?;
        let extended = self.apply_tables(&tables, expected)?;
        Ok(write_font_alphabetical(&extended, version))
    }
}

/// The decoded `GlyphPatches` table inside a Glyph Keyed patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphPatches {
    /// Ascending, unique glyph IDs.
    pub glyph_ids: Vec<u32>,
    /// Ascending, unique table tags.
    pub tables: Vec<[u8; 4]>,
    /// `data[table_index][glyph_index]`: the replacement glyph data.
    pub data: Vec<Vec<Vec<u8>>>,
}

impl GlyphPatches {
    pub fn parse(data: &[u8], wide_glyph_ids: bool) -> Result<Self, IftError> {
        let err = |msg: String| IftError::invalid(format!("glyph keyed patch GlyphPatches: {msg}"));
        if data.len() < 5 {
            return Err(err("truncated header".into()));
        }
        let glyph_count = u32::from_be_bytes(data[0..4].try_into().expect("4 bytes")) as usize;
        let table_count = usize::from(data[4]);
        let id_size = if wide_glyph_ids { 3 } else { 2 };
        let glyph_ids_start = 5usize;
        let glyph_ids_end = glyph_count
            .checked_mul(id_size)
            .and_then(|n| n.checked_add(glyph_ids_start))
            .ok_or_else(|| err("glyphIds array size overflow".into()))?;
        if data.len() < glyph_ids_end {
            return Err(err("truncated glyphIds array".into()));
        }
        let mut glyph_ids = Vec::with_capacity(glyph_count);
        for i in 0..glyph_count {
            let at = glyph_ids_start + i * id_size;
            let id = if wide_glyph_ids {
                u32::from_be_bytes([0, data[at], data[at + 1], data[at + 2]])
            } else {
                u32::from(u16::from_be_bytes([data[at], data[at + 1]]))
            };
            if let Some(&prev) = glyph_ids.last() {
                if id <= prev {
                    return Err(err(format!(
                        "glyphIds must be ascending and unique (got {id} after {prev})"
                    )));
                }
            }
            glyph_ids.push(id);
        }
        let tables_end = table_count
            .checked_mul(4)
            .and_then(|n| n.checked_add(glyph_ids_end))
            .ok_or_else(|| err("tables array size overflow".into()))?;
        if data.len() < tables_end {
            return Err(err("truncated tables array".into()));
        }
        let mut tables = Vec::with_capacity(table_count);
        for i in 0..table_count {
            let at = glyph_ids_end + i * 4;
            let tag = [data[at], data[at + 1], data[at + 2], data[at + 3]];
            if let Some(&prev) = tables.last() {
                if tag <= prev {
                    return Err(err(format!(
                        "tables must be ascending and unique (got {:?} after {:?})",
                        String::from_utf8_lossy(&tag),
                        String::from_utf8_lossy(&prev)
                    )));
                }
            }
            tables.push(tag);
        }
        let offsets_count = glyph_count
            .checked_mul(table_count)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| err("glyphDataOffsets count overflow".into()))?;
        let offsets_start = tables_end;
        let offsets_end = offsets_count
            .checked_mul(4)
            .and_then(|n| n.checked_add(offsets_start))
            .ok_or_else(|| err("glyphDataOffsets size overflow".into()))?;
        if data.len() < offsets_end {
            return Err(err("truncated glyphDataOffsets array".into()));
        }
        let mut offsets = Vec::with_capacity(offsets_count);
        for i in 0..offsets_count {
            let at = offsets_start + i * 4;
            offsets
                .push(u32::from_be_bytes(data[at..at + 4].try_into().expect("4 bytes")) as usize);
        }
        for pair in offsets.windows(2) {
            if pair[1] < pair[0] {
                return Err(err(format!(
                    "glyphDataOffsets must be sorted ascending ({} after {})",
                    pair[1], pair[0]
                )));
            }
        }
        if let Some(&first) = offsets.first() {
            if first < offsets_end {
                return Err(err(format!(
                    "first glyphData offset {first} is inside the table header ({offsets_end})"
                )));
            }
        }
        if let Some(&last) = offsets.last() {
            if last > data.len() {
                return Err(err(format!(
                    "glyphData offset {last} is past the end of the table ({})",
                    data.len()
                )));
            }
        }
        let mut matrix: Vec<Vec<Vec<u8>>> = Vec::with_capacity(table_count);
        for t in 0..table_count {
            let mut per_glyph = Vec::with_capacity(glyph_count);
            for g in 0..glyph_count {
                let idx = t * glyph_count + g;
                per_glyph.push(data[offsets[idx]..offsets[idx + 1]].to_vec());
            }
            matrix.push(per_glyph);
        }
        Ok(Self {
            glyph_ids,
            tables,
            data: matrix,
        })
    }

    pub fn encode(&self, wide_glyph_ids: bool) -> Result<Vec<u8>, IftError> {
        let glyph_count = self.glyph_ids.len();
        if glyph_count > u32::MAX as usize {
            return Err(IftError::arg("glyph keyed patch: too many glyphs"));
        }
        if self.tables.len() > usize::from(u8::MAX) {
            return Err(IftError::arg("glyph keyed patch: more than 255 tables"));
        }
        for pair in self.glyph_ids.windows(2) {
            if pair[1] <= pair[0] {
                return Err(IftError::arg(
                    "glyph keyed patch: glyphIds must be ascending and unique",
                ));
            }
        }
        for pair in self.tables.windows(2) {
            if pair[1] <= pair[0] {
                return Err(IftError::arg(
                    "glyph keyed patch: tables must be ascending and unique",
                ));
            }
        }
        if self.data.len() != self.tables.len() || self.data.iter().any(|g| g.len() != glyph_count)
        {
            return Err(IftError::arg(
                "glyph keyed patch: data matrix shape does not match glyphs x tables",
            ));
        }
        let mut out = Vec::new();
        out.extend_from_slice(&(glyph_count as u32).to_be_bytes());
        out.push(self.tables.len() as u8);
        for &gid in &self.glyph_ids {
            if wide_glyph_ids {
                out.extend_from_slice(&gid.to_be_bytes()[1..]);
            } else {
                let g16 = u16::try_from(gid).map_err(|_| {
                    IftError::arg("glyph keyed patch: glyph id does not fit uint16")
                })?;
                out.extend_from_slice(&g16.to_be_bytes());
            }
        }
        for tag in &self.tables {
            out.extend_from_slice(tag);
        }
        let offsets_count = glyph_count * self.tables.len() + 1;
        let offsets_start = out.len();
        out.resize(offsets_start + offsets_count * 4, 0);
        let mut data_blob: Vec<u8> = Vec::new();
        let mut offsets = Vec::with_capacity(offsets_count);
        offsets.push(offsets_start + offsets_count * 4);
        for t in 0..self.tables.len() {
            for g in 0..glyph_count {
                data_blob.extend_from_slice(&self.data[t][g]);
                offsets.push(offsets_start + offsets_count * 4 + data_blob.len());
            }
        }
        for (i, off) in offsets.iter().enumerate() {
            let at = offsets_start + i * 4;
            let v = u32::try_from(*off)
                .map_err(|_| IftError::arg("glyph keyed patch: table is larger than 4 GiB"))?;
            out[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(&data_blob);
        Ok(out)
    }
}

/// A Glyph Keyed patch (`ifgk`, §6.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphKeyedPatch {
    pub wide_glyph_ids: bool,
    pub compatibility_id: CompatibilityId,
    pub max_uncompressed_length: u32,
    pub glyph_patches: GlyphPatches,
}

impl GlyphKeyedPatch {
    /// Parse and validate a Glyph Keyed patch (including its Brotli payload).
    pub fn parse(data: &[u8]) -> Result<Self, IftError> {
        let err = |msg: String| IftError::invalid(format!("glyph keyed patch: {msg}"));
        if data.len() < 4 + 4 + 1 + 16 + 4 {
            return Err(err("truncated header".into()));
        }
        if &data[..4] != b"ifgk" {
            return Err(err(format!(
                "format tag is {:?}, expected 'ifgk'",
                String::from_utf8_lossy(&data[..4])
            )));
        }
        let reserved = u32::from_be_bytes(data[4..8].try_into().expect("4 bytes"));
        if reserved != 0 {
            return Err(err(format!("reserved field is {reserved:#x}, expected 0")));
        }
        let flags = data[8];
        if flags & !0b1 != 0 {
            return Err(err(format!("unknown flags {flags:#04x}")));
        }
        let wide_glyph_ids = flags & 1 != 0;
        let mut compatibility_id = CompatibilityId([0u8; 16]);
        compatibility_id.0.copy_from_slice(&data[9..25]);
        let max_uncompressed_length = u32::from_be_bytes(data[25..29].try_into().expect("4 bytes"));
        let stream = &data[29..];
        let decoded = brotli_decompress(stream, &[], max_uncompressed_length as usize)?;
        let glyph_patches = GlyphPatches::parse(&decoded, wide_glyph_ids)?;
        Ok(Self {
            wide_glyph_ids,
            compatibility_id,
            max_uncompressed_length,
            glyph_patches,
        })
    }

    /// Encode this patch; the `GlyphPatches` payload is Brotli-compressed with
    /// the given quality.
    pub fn encode(&self, quality: u8) -> Result<Vec<u8>, IftError> {
        let payload = self.glyph_patches.encode(self.wide_glyph_ids)?;
        let stream = brotli_compress(&payload, &[], quality)?;
        let max_uncompressed_length = self.max_uncompressed_length.max(payload.len() as u32);
        let mut out = Vec::with_capacity(29 + stream.len());
        out.extend_from_slice(b"ifgk");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.push(u8::from(self.wide_glyph_ids));
        out.extend_from_slice(&self.compatibility_id.0);
        out.extend_from_slice(&max_uncompressed_length.to_be_bytes());
        out.extend_from_slice(&stream);
        Ok(out)
    }

    /// Apply the patch to serialized sfnt font bytes (§6.3.1).
    pub fn apply(
        &self,
        base: &[u8],
        patch_url: &str,
        expected: &CompatibilityId,
    ) -> Result<Vec<u8>, IftError> {
        if &self.compatibility_id != expected {
            return Err(IftError::invalid(format!(
                "glyph keyed patch compatibility ID {} does not match the patch map's {}",
                self.compatibility_id, expected
            )));
        }
        let (version, tables) = tables_of_lenient(base)
            .map_err(|e| IftError::invalid(format!("base font: {}", e.message)))?;
        if !tables.iter().any(|(t, _)| t == &IFT_TAG || t == &IFTX_TAG) {
            return Err(IftError::invalid(
                "glyph keyed patch base font has neither an 'IFT ' nor an 'IFTX' table",
            ));
        }

        let table = |tag: &[u8; 4]| -> Option<&[u8]> {
            tables
                .iter()
                .find(|(t, _)| t == tag)
                .map(|(_, d)| d.as_slice())
        };
        let patch_map = |tag: &[u8; 4]| -> Result<Option<PatchMap>, IftError> {
            table(tag).map(|d| PatchMap::parse(*tag, d)).transpose()
        };
        let ift = patch_map(&IFT_TAG)?;
        let iftx = patch_map(&IFTX_TAG)?;
        let matching = ift
            .as_ref()
            .filter(|m| &m.compatibility_id == expected)
            .map(|m| (IFT_TAG, m))
            .or_else(|| {
                iftx.as_ref()
                    .filter(|m| &m.compatibility_id == expected)
                    .map(|m| (IFTX_TAG, m))
            })
            .ok_or_else(|| {
                IftError::invalid(format!(
                    "glyph keyed patch: no patch map table has compatibility ID {expected}"
                ))
            })?;

        let mut replacements: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        let maxp_glyphs =
            table(b"maxp").and_then(|d| (d.len() >= 6).then(|| u16::from_be_bytes([d[4], d[5]])));
        let require = |tag: &[u8; 4]| -> Result<&[u8], IftError> {
            table(tag).ok_or_else(|| {
                IftError::invalid(format!(
                    "glyph keyed patch: base font has no {:?} table",
                    String::from_utf8_lossy(tag)
                ))
            })
        };
        for (t, tag) in self.glyph_patches.tables.iter().enumerate() {
            let map: BTreeMap<u32, &[u8]> = self
                .glyph_patches
                .glyph_ids
                .iter()
                .enumerate()
                .map(|(g, &gid)| (gid, self.glyph_patches.data[t][g].as_slice()))
                .collect();
            match tag {
                b"glyf" => {
                    let base_data = require(tag)?;
                    let loca = table(b"loca").ok_or_else(|| {
                        IftError::invalid("glyph keyed glyf patch: base font has no 'loca' table")
                    })?;
                    let head = table(b"head").ok_or_else(|| {
                        IftError::invalid("glyph keyed glyf patch: base font has no 'head' table")
                    })?;
                    let num_glyphs = maxp_glyphs.ok_or_else(|| {
                        IftError::invalid("glyph keyed glyf patch: base font has no 'maxp' table")
                    })?;
                    if head.len() < 54 {
                        return Err(IftError::invalid(
                            "glyph keyed glyf patch: truncated 'head'",
                        ));
                    }
                    let index_to_loc_format = i16::from_be_bytes([head[50], head[51]]);
                    let (glyf, loca) =
                        apply_glyf(base_data, loca, index_to_loc_format, num_glyphs, &map)?;
                    replacements.insert(*tag, glyf);
                    replacements.insert(*b"loca", loca);
                }
                b"gvar" => {
                    let base_data = require(tag)?;
                    replacements.insert(*tag, apply_gvar(base_data, &map)?);
                }
                b"CFF " => {
                    let base_data = require(tag)?;
                    let offset = ift.as_ref().and_then(|m| m.cff_charstrings_offset).ok_or_else(|| {
                        IftError::invalid(
                            "glyph keyed CFF patch: the 'IFT ' table has no cffCharStringsOffset",
                        )
                    })? as usize;
                    replacements.insert(*tag, apply_cff_index(base_data, offset, false, &map)?);
                }
                b"CFF2" => {
                    let base_data = require(tag)?;
                    let offset = ift.as_ref().and_then(|m| m.cff2_charstrings_offset).ok_or_else(|| {
                        IftError::invalid(
                            "glyph keyed CFF2 patch: the 'IFT ' table has no cff2CharStringsOffset",
                        )
                    })? as usize;
                    replacements.insert(*tag, apply_cff_index(base_data, offset, true, &map)?);
                }
                _ => {
                    // "Entries for tables of any other types must be ignored."
                }
            }
        }

        // Remove Entries from a Patch Map: mark the applied URL ignored in the
        // matching table and copy it into the extended font.
        let (map_tag, map) = matching;
        let mut map = map.clone();
        map.mark_ignored_by_url(patch_url);
        replacements.insert(map_tag, map.encode()?);

        let mut out: Tables = tables
            .into_iter()
            .filter(|(t, _)| !replacements.contains_key(t))
            .collect();
        for (tag, data) in replacements {
            out.push((tag, data));
        }
        Ok(write_font_alphabetical(&out, version))
    }
}

fn read_u16(data: &[u8], at: usize, what: &str) -> Result<u16, IftError> {
    data.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| IftError::invalid(format!("{what}: truncated at offset {at}")))
}

fn read_u32(data: &[u8], at: usize, what: &str) -> Result<u32, IftError> {
    data.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| IftError::invalid(format!("{what}: truncated at offset {at}")))
}

/// Rebuild `glyf` and `loca` replacing the glyph data of `replacements`.
fn apply_glyf(
    glyf: &[u8],
    loca: &[u8],
    index_to_loc_format: i16,
    num_glyphs: u16,
    replacements: &BTreeMap<u32, &[u8]>,
) -> Result<(Vec<u8>, Vec<u8>), IftError> {
    let err = |msg: String| IftError::invalid(format!("glyph keyed glyf patch: {msg}"));
    for &gid in replacements.keys() {
        if gid >= u32::from(num_glyphs) {
            return Err(err(format!(
                "glyph id {gid} is beyond maxp.numGlyphs ({num_glyphs})"
            )));
        }
    }
    let slices = crate::sfnt::glyf_slices(glyf, loca, index_to_loc_format, num_glyphs)
        .map_err(|e| err(e.message))?;
    let mut new_glyf: Vec<u8> = Vec::new();
    let mut offsets: Vec<u32> = Vec::with_capacity(slices.len() + 1);
    offsets.push(0);
    for (gid, slice) in slices.iter().enumerate() {
        let data: &[u8] = replacements.get(&(gid as u32)).copied().unwrap_or(slice);
        new_glyf.extend_from_slice(data);
        // Glyph records are padded to a 2-byte boundary (required by short
        // loca and harmless for long loca).
        if new_glyf.len() % 2 == 1 {
            new_glyf.push(0);
        }
        offsets.push(new_glyf.len() as u32);
    }
    let mut new_loca: Vec<u8> = Vec::new();
    if index_to_loc_format == 0 {
        let max = offsets.last().copied().unwrap_or(0);
        if max > 0x1FFFE {
            return Err(err(format!(
                "rebuilt glyf is {max} bytes, beyond the short loca offset maximum (131070)"
            )));
        }
        for off in &offsets {
            new_loca.extend_from_slice(&((off / 2) as u16).to_be_bytes());
        }
    } else if index_to_loc_format == 1 {
        for off in &offsets {
            new_loca.extend_from_slice(&off.to_be_bytes());
        }
    } else {
        return Err(err(format!(
            "invalid head.indexToLocFormat {index_to_loc_format}"
        )));
    }
    Ok((new_glyf, new_loca))
}

/// Rebuild `gvar` replacing per-glyph variation data.
fn apply_gvar(gvar: &[u8], replacements: &BTreeMap<u32, &[u8]>) -> Result<Vec<u8>, IftError> {
    let err = |msg: String| IftError::invalid(format!("glyph keyed gvar patch: {msg}"));
    if gvar.len() < 20 {
        return Err(err("truncated header".into()));
    }
    let axis_count = read_u16(gvar, 4, "gvar")? as usize;
    let shared_tuple_count = read_u16(gvar, 6, "gvar")? as usize;
    let shared_tuples_offset = read_u32(gvar, 8, "gvar")? as usize;
    let glyph_count = read_u16(gvar, 12, "gvar")? as usize;
    let flags = read_u16(gvar, 14, "gvar")?;
    let data_offset = read_u32(gvar, 16, "gvar")? as usize;
    let long_offsets = flags & 1 != 0;
    let offsets_at = 20usize;
    let entry_size = if long_offsets { 4 } else { 2 };
    let offsets_end = offsets_at + (glyph_count + 1) * entry_size;
    if gvar.len() < offsets_end || data_offset > gvar.len() || data_offset < offsets_end {
        return Err(err("truncated or inconsistent header/offsets".into()));
    }
    let mut offsets = Vec::with_capacity(glyph_count + 1);
    for i in 0..=glyph_count {
        let at = offsets_at + i * entry_size;
        let value = if long_offsets {
            read_u32(gvar, at, "gvar")? as usize
        } else {
            read_u16(gvar, at, "gvar")? as usize * 2
        };
        offsets.push(value);
    }
    for pair in offsets.windows(2) {
        if pair[1] < pair[0] {
            return Err(err("glyph variation data offsets are not ascending".into()));
        }
    }
    let shared_len = shared_tuple_count
        .checked_mul(axis_count)
        .and_then(|n| n.checked_mul(2))
        .ok_or_else(|| err("shared tuple array size overflow".into()))?;
    let shared = if shared_len == 0 {
        Vec::new()
    } else {
        gvar.get(shared_tuples_offset..shared_tuples_offset + shared_len)
            .ok_or_else(|| err("shared tuples are out of bounds".into()))?
            .to_vec()
    };
    for &gid in replacements.keys() {
        if gid as usize >= glyph_count {
            return Err(err(format!(
                "glyph id {gid} is beyond gvar glyphCount ({glyph_count})"
            )));
        }
    }
    let mut new_data: Vec<u8> = Vec::new();
    let mut new_offsets: Vec<u32> = Vec::with_capacity(glyph_count + 1);
    new_offsets.push(0);
    for gid in 0..glyph_count {
        let slice = gvar
            .get(data_offset + offsets[gid]..data_offset + offsets[gid + 1])
            .ok_or_else(|| err("glyph variation data is out of bounds".into()))?;
        let data: &[u8] = replacements.get(&(gid as u32)).copied().unwrap_or(slice);
        new_data.extend_from_slice(data);
        if new_data.len() % 2 == 1 {
            new_data.push(0);
        }
        new_offsets.push(new_data.len() as u32);
    }
    let mut use_long = long_offsets;
    if !use_long && new_offsets.last().copied().unwrap_or(0) > 0x1FFFE {
        use_long = true;
    }
    let new_offsets_len = (glyph_count + 1) * if use_long { 4 } else { 2 };
    let new_shared_offset = 20 + new_offsets_len;
    let new_data_offset = new_shared_offset + shared.len();
    let mut out = Vec::with_capacity(new_data_offset + new_data.len());
    out.extend_from_slice(&gvar[..4]);
    out.extend_from_slice(&(axis_count as u16).to_be_bytes());
    out.extend_from_slice(&(shared_tuple_count as u16).to_be_bytes());
    out.extend_from_slice(&(new_shared_offset as u32).to_be_bytes());
    out.extend_from_slice(&(glyph_count as u16).to_be_bytes());
    let new_flags = (flags & !1) | u16::from(use_long);
    out.extend_from_slice(&new_flags.to_be_bytes());
    out.extend_from_slice(&(new_data_offset as u32).to_be_bytes());
    for off in &new_offsets {
        if use_long {
            out.extend_from_slice(&off.to_be_bytes());
        } else {
            out.extend_from_slice(&((off / 2) as u16).to_be_bytes());
        }
    }
    out.extend_from_slice(&shared);
    out.extend_from_slice(&new_data);
    Ok(out)
}

/// Parse a CFF/CFF2 INDEX at `at` (CharStrings INDEX). Returns the entries and
/// the byte offset just past the INDEX.
pub(crate) fn parse_cff_index(
    data: &[u8],
    at: usize,
    cff2: bool,
) -> Result<(Vec<&[u8]>, usize), IftError> {
    let err = |msg: String| IftError::invalid(format!("glyph keyed CFF patch: {msg}"));
    let what = if cff2 {
        "CFF2 CharStrings INDEX"
    } else {
        "CFF CharStrings INDEX"
    };
    let (count, mut pos) = if cff2 {
        (read_u32(data, at, what)? as usize, at + 4)
    } else {
        (usize::from(read_u16(data, at, what)?), at + 2)
    };
    if count == 0 {
        return Ok((Vec::new(), pos));
    }
    let off_size = *data
        .get(pos)
        .ok_or_else(|| err(format!("{what}: truncated offSize")))?;
    if !(1..=4).contains(&off_size) {
        return Err(err(format!("{what}: invalid offSize {off_size}")));
    }
    pos += 1;
    let off_size = usize::from(off_size);
    let offsets_end = pos + (count + 1) * off_size;
    if data.len() < offsets_end {
        return Err(err(format!("{what}: truncated offsets")));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let p = pos + i * off_size;
        let mut v: u32 = 0;
        for b in &data[p..p + off_size] {
            v = (v << 8) | u32::from(*b);
        }
        offsets.push(v as usize);
    }
    if offsets[0] != 1 {
        return Err(err(format!(
            "{what}: first offset is {}, expected 1",
            offsets[0]
        )));
    }
    for pair in offsets.windows(2) {
        if pair[1] < pair[0] {
            return Err(err(format!("{what}: offsets are not ascending")));
        }
    }
    let data_start = offsets_end;
    let end = data_start
        .checked_add(offsets[count].saturating_sub(1))
        .ok_or_else(|| err(format!("{what}: data length overflow")))?;
    if end > data.len() {
        return Err(err(format!("{what}: data runs past the end of the table")));
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let start = data_start + (offsets[i] - 1);
        let stop = data_start + (offsets[i + 1] - 1);
        items.push(&data[start..stop]);
    }
    Ok((items, end))
}

/// Encode a CFF (count u16) or CFF2 (count u32) INDEX.
fn encode_cff_index(items: &[Vec<u8>], cff2: bool) -> Result<Vec<u8>, IftError> {
    let err = |msg: String| IftError::invalid(format!("glyph keyed CFF patch: {msg}"));
    if cff2 {
        if items.len() > u32::MAX as usize {
            return Err(err("CFF2 INDEX count overflow".into()));
        }
    } else if items.len() > usize::from(u16::MAX) {
        return Err(err(format!(
            "CFF INDEX holds at most 65535 glyphs, got {}",
            items.len()
        )));
    }
    if items.is_empty() {
        return Ok(if cff2 {
            0u32.to_be_bytes().to_vec()
        } else {
            0u16.to_be_bytes().to_vec()
        });
    }
    let mut total = 0usize;
    for item in items {
        total = total
            .checked_add(item.len())
            .ok_or_else(|| err("INDEX data length overflow".into()))?;
    }
    let last = total + 1;
    let off_size: u8 = if last <= 0xFF {
        1
    } else if last <= 0xFFFF {
        2
    } else if last <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut out = Vec::new();
    if cff2 {
        out.extend_from_slice(&(items.len() as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    }
    out.push(off_size);
    let mut offset: u32 = 1;
    let write_offset = |out: &mut Vec<u8>, value: u32| {
        let bytes = value.to_be_bytes();
        out.extend_from_slice(&bytes[4 - usize::from(off_size)..]);
    };
    write_offset(&mut out, offset);
    for item in items {
        offset += item.len() as u32;
        write_offset(&mut out, offset);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    Ok(out)
}

/// Replace per-glyph CharStrings entries in a CFF/CFF2 table whose CharStrings
/// INDEX starts at `offset` and is the last element of the table (§5.2).
fn apply_cff_index(
    table: &[u8],
    offset: usize,
    cff2: bool,
    replacements: &BTreeMap<u32, &[u8]>,
) -> Result<Vec<u8>, IftError> {
    let err = |msg: String| IftError::invalid(format!("glyph keyed CFF patch: {msg}"));
    let (items, end) = parse_cff_index(table, offset, cff2)?;
    let rest = &table[end..];
    if rest.len() >= 4 || rest.iter().any(|&b| b != 0) {
        return Err(err(
            "CharStrings INDEX is not the last element of the CFF/CFF2 table (only 0 padding to a 4-byte boundary is allowed)".into(),
        ));
    }
    let mut items: Vec<Vec<u8>> = items.into_iter().map(<[u8]>::to_vec).collect();
    for (&gid, data) in replacements {
        let slot = items
            .get_mut(gid as usize)
            .ok_or_else(|| err(format!("glyph id {gid} is beyond the CharStrings INDEX")))?;
        *slot = data.to_vec();
    }
    let index = encode_cff_index(&items, cff2)?;
    let mut out = Vec::with_capacity(offset + index.len() + 3);
    out.extend_from_slice(&table[..offset]);
    out.extend_from_slice(&index);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brotli_shared_dictionary_roundtrip_and_trailing_data() {
        let dict = b"the quick brown fox jumps over the lazy dog ".repeat(8);
        let data = b"the quick brown fox jumps over the lazy dog ".repeat(8);
        let compressed = brotli_compress(&data, &dict, 5).unwrap();
        let inflated = brotli_decompress(&compressed, &dict, data.len()).unwrap();
        assert_eq!(inflated, data);
        // Oversize guard.
        assert!(brotli_decompress(&compressed, &dict, data.len() - 1).is_err());
        // Trailing bytes after the stream are rejected.
        let mut trailing = compressed.clone();
        trailing.push(0);
        assert!(brotli_decompress(&trailing, &dict, data.len()).is_err());
        // Wrong dictionary yields either an error or different bytes.
        if let Ok(other) = brotli_decompress(&compressed, b"not the dictionary", data.len()) {
            assert_ne!(other, data);
        }
    }

    #[test]
    fn table_keyed_patch_roundtrips_replace_delta_and_drop() {
        use crate::convert::write_font;
        let mut head = vec![0u8; 54];
        head[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        let mut target_head = head.clone();
        target_head[12..14].copy_from_slice(&7u16.to_be_bytes());
        let base_tables: Tables = vec![
            (*b"IFT ", vec![2, 0, 0, 0, 0]),
            (*b"head", head),
            (*b"glyf", b"old-glyph-data".repeat(10)),
            (*b"name", vec![1, 2, 3, 4]),
        ];
        let target_tables: Tables = vec![
            (*b"IFT ", vec![2, 0, 0, 0, 0]),
            (*b"head", target_head),
            (
                *b"glyf",
                b"old-glyph-data"
                    .repeat(10)
                    .into_iter()
                    .chain(*b"extra")
                    .collect(),
            ),
            (*b"cmap", vec![9, 9, 9]),
        ];
        let cid = CompatibilityId::from_u32s([0, 0, 0, 7]);
        let patch = TableKeyedPatch::diff(cid, &base_tables, &target_tables, 5).unwrap();
        let bytes = patch.encode().unwrap();
        let parsed = TableKeyedPatch::parse(&bytes).unwrap();
        assert_eq!(parsed, patch);
        let base_font = write_font(&base_tables, 0x0001_0000);
        let applied = parsed.apply(&base_font, &cid).unwrap();
        let (_, applied_tables) = tables_of_lenient(&applied).unwrap();
        assert_eq!(applied_tables.len(), target_tables.len());
        for (tag, data) in &target_tables {
            let got = &applied_tables.iter().find(|(t, _)| t == tag).unwrap().1;
            if tag == b"head" {
                // The writer recomputes head.checkSumAdjustment, so compare
                // everything else in head.
                assert_eq!(&got[..8], &data[..8]);
                assert_eq!(&got[12..], &data[12..]);
                continue;
            }
            assert_eq!(got, data, "{:?}", String::from_utf8_lossy(tag));
        }
        // Wrong compatibility ID fails.
        let wrong = CompatibilityId::from_u32s([0, 0, 0, 8]);
        assert!(parsed.apply(&base_font, &wrong).is_err());
    }

    #[test]
    fn table_keyed_patch_rejects_bad_offsets_and_tags() {
        let cid = CompatibilityId::from_u32s([1, 2, 3, 4]);
        let patch = TableKeyedPatch {
            compatibility_id: cid,
            patches: vec![TablePatch::drop(*b"glyf")],
        };
        let mut bytes = patch.encode().unwrap();
        assert!(TableKeyedPatch::parse(&bytes).is_ok());
        bytes[0] = b'x';
        assert!(TableKeyedPatch::parse(&bytes).is_err());

        // Unsorted offsets.
        let patch = TableKeyedPatch {
            compatibility_id: cid,
            patches: vec![TablePatch::drop(*b"glyf"), TablePatch::drop(*b"loca")],
        };
        let mut bytes = patch.encode().unwrap();
        let first = u32::from_be_bytes(bytes[26..30].try_into().unwrap());
        bytes[26..30].copy_from_slice(&(first + 4).to_be_bytes());
        assert!(TableKeyedPatch::parse(&bytes).is_err());
    }

    #[test]
    fn glyph_patches_roundtrip() {
        let gp = GlyphPatches {
            glyph_ids: vec![1, 5, 70000],
            tables: vec![*b"CFF ", *b"glyf"],
            data: vec![
                vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()],
                vec![b"d".to_vec(), b"".to_vec(), b"f".to_vec()],
            ],
        };
        let encoded = gp.encode(true).unwrap();
        let parsed = GlyphPatches::parse(&encoded, true).unwrap();
        assert_eq!(parsed, gp);
        // uint16 ids cannot hold 70000.
        assert!(gp.encode(false).is_err());
    }

    #[test]
    fn glyph_keyed_patch_roundtrips_and_validates() {
        let cid = CompatibilityId::from_u32s([0, 0, 0, 9]);
        let preview = GlyphKeyedPatch {
            wide_glyph_ids: false,
            compatibility_id: cid,
            max_uncompressed_length: 0,
            glyph_patches: GlyphPatches {
                glyph_ids: vec![3],
                tables: vec![*b"glyf"],
                data: vec![vec![vec![1, 2, 3, 4]]],
            },
        };
        let bytes = preview.encode(5).unwrap();
        let parsed = GlyphKeyedPatch::parse(&bytes).unwrap();
        assert_eq!(parsed.glyph_patches, preview.glyph_patches);
        assert_eq!(parsed.compatibility_id, cid);
        // Bad tag.
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert!(GlyphKeyedPatch::parse(&bad).is_err());
        // Unknown flag.
        let mut bad = bytes.clone();
        bad[8] = 0x80;
        assert!(GlyphKeyedPatch::parse(&bad).is_err());
    }
}
