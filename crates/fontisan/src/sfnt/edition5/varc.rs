//! The `VARC` (Variable Components) table (ISO/IEC 14496-22:2026, 7.3.10).
//!
//! VARC encodes variable-composite glyphs compactly: a coverage table lists
//! the glyphs that have variable-composite records, and each record is a
//! sequence of variable component records (glyph id, optional variation
//! condition, per-axis coordinate overrides, and an affine transform). The
//! table also carries a `MultiItemVariationStore` (for axis-value and
//! transform deltas), a condition list (`Condition` formats 1–5) and a shared
//! axis-index list (a CFF2 INDEX of `TupleValues`).
//!
//! The parser follows `harfbuzz/boring-expansion-spec/VARC.md` and
//! read-fonts' `Varc` table. All reads are bounds-checked; malformed data is a
//! `CorruptedTable` error, never a panic.

use super::super::cursor::Cursor;
use super::super::error::{Error, ErrorClass};

fn corrupt(m: impl Into<String>) -> Error {
    Error::new(ErrorClass::CorruptedTable, m)
}

// ---- VARC component flags -----------------------------------------------

pub const FLAG_RESET_UNSPECIFIED_AXES: u32 = 1 << 0;
pub const FLAG_HAVE_AXES: u32 = 1 << 1;
pub const FLAG_AXIS_VALUES_HAVE_VARIATION: u32 = 1 << 2;
pub const FLAG_TRANSFORM_HAS_VARIATION: u32 = 1 << 3;
pub const FLAG_HAVE_TRANSLATE_X: u32 = 1 << 4;
pub const FLAG_HAVE_TRANSLATE_Y: u32 = 1 << 5;
pub const FLAG_HAVE_ROTATION: u32 = 1 << 6;
pub const FLAG_HAVE_CONDITION: u32 = 1 << 7;
pub const FLAG_HAVE_SCALE_X: u32 = 1 << 8;
pub const FLAG_HAVE_SCALE_Y: u32 = 1 << 9;
pub const FLAG_HAVE_TCENTER_X: u32 = 1 << 10;
pub const FLAG_HAVE_TCENTER_Y: u32 = 1 << 11;
pub const FLAG_GID_IS_24BIT: u32 = 1 << 12;
pub const FLAG_HAVE_SKEW_X: u32 = 1 << 13;
pub const FLAG_HAVE_SKEW_Y: u32 = 1 << 14;
/// Bits 15..=31 are reserved and must be zero in a valid record.
pub const RESERVED_MASK: u32 = 0xFFFF_8000;
/// `NO_VARIATION_INDEX`: an absent variation index (0xFFFF_FFFF).
pub const NO_VARIATION_INDEX: u32 = 0xFFFF_FFFF;

// ---- byte reader helpers ------------------------------------------------

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
    fn is_empty(&self) -> bool {
        self.remaining() == 0
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| corrupt("VARC read overflows"))?;
        let s = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| corrupt("VARC data is truncated"))?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&mut self) -> Result<i16, Error> {
        let b = self.take(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }
    fn u24(&mut self) -> Result<u32, Error> {
        let b = self.take(3)?;
        Ok((u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// `uint32var` (VARC.md): 1 to 5 bytes depending on the leading bits.
    fn u32_var(&mut self) -> Result<u32, Error> {
        let b0 = self.u8()?;
        Ok(match b0 {
            _ if b0 < 0x80 => u32::from(b0),
            _ if b0 < 0xC0 => (u32::from(b0 - 0x80) << 8) | u32::from(self.u8()?),
            _ if b0 < 0xE0 => {
                (u32::from(b0 - 0xC0) << 16) | (u32::from(self.u8()?) << 8) | u32::from(self.u8()?)
            }
            _ if b0 < 0xF0 => {
                (u32::from(b0 - 0xE0) << 24)
                    | (u32::from(self.u8()?) << 16)
                    | (u32::from(self.u8()?) << 8)
                    | u32::from(self.u8()?)
            }
            _ => {
                // 0xF0 is a dedicated 5-byte prefix; high bits come from the
                // four following bytes (read-fonts `read_u32_var`).
                (u32::from(self.u8()?) << 24)
                    | (u32::from(self.u8()?) << 16)
                    | (u32::from(self.u8()?) << 8)
                    | u32::from(self.u8()?)
            }
        })
    }
}

/// Decodes a `TupleValues` run stream: the OpenType packed-delta format with
/// the VARC addition that both top control bits set means 32-bit values.
/// Returns the next position.
fn read_tuple_values(
    data: &[u8],
    mut pos: usize,
    count: usize,
    out: &mut Vec<i32>,
) -> Result<usize, Error> {
    while out.len() < count {
        let ctl = *data
            .get(pos)
            .ok_or_else(|| corrupt("VARC TupleValues are truncated"))?;
        pos += 1;
        let run = usize::from(ctl & 0x3F) + 1;
        let take = run.min(count - out.len());
        match ctl & 0xC0 {
            0x00 => {
                let bytes = data
                    .get(pos..pos + take)
                    .ok_or_else(|| corrupt("VARC TupleValues are truncated"))?;
                out.extend(bytes.iter().map(|&b| i32::from(b as i8)));
                pos += take;
            }
            0x40 => {
                let bytes = data
                    .get(pos..pos + take * 2)
                    .ok_or_else(|| corrupt("VARC TupleValues are truncated"))?;
                out.extend(
                    bytes
                        .chunks_exact(2)
                        .map(|b| i32::from(i16::from_be_bytes([b[0], b[1]]))),
                );
                pos += take * 2;
            }
            0x80 => {
                out.extend(std::iter::repeat_n(0, take));
            }
            _ => {
                let bytes = data
                    .get(pos..pos + take * 4)
                    .ok_or_else(|| corrupt("VARC TupleValues are truncated"))?;
                out.extend(
                    bytes
                        .chunks_exact(4)
                        .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
                );
                pos += take * 4;
            }
        }
    }
    Ok(pos)
}

fn read_all_tuple_values(data: &[u8]) -> Result<Vec<i32>, Error> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let ctl = data[pos];
        let run = usize::from(ctl & 0x3F) + 1;
        pos = read_tuple_values(data, pos, run, &mut out)?;
    }
    Ok(out)
}

// ---- CFF2 INDEX ---------------------------------------------------------

/// A CFF2 INDEX (`count: uint32`), used for the VARC glyph records and the
/// axis-indices list. Entries are borrowed slices of the original table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cff2Index<'a> {
    pub entries: Vec<&'a [u8]>,
}

impl<'a> Cff2Index<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < 4 {
            return Err(corrupt("CFF2 INDEX is truncated"));
        }
        let count = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        if count == 0 {
            return Ok(Self {
                entries: Vec::new(),
            });
        }
        let off_size = *data
            .get(4)
            .ok_or_else(|| corrupt("CFF2 INDEX offset size is missing"))?;
        if !(1..=4).contains(&off_size) {
            return Err(corrupt(format!(
                "CFF2 INDEX has invalid offSize {off_size}"
            )));
        }
        let n = count
            .checked_add(1)
            .ok_or_else(|| corrupt("CFF2 INDEX count overflows"))?;
        let offsets_len = n
            .checked_mul(usize::from(off_size))
            .ok_or_else(|| corrupt("CFF2 INDEX offsets overflow"))?;
        let offsets_at = 5usize;
        let data_at = offsets_at
            .checked_add(offsets_len)
            .ok_or_else(|| corrupt("CFF2 INDEX offsets overflow"))?;
        if data_at > data.len() {
            return Err(corrupt("CFF2 INDEX offsets are truncated"));
        }
        let read_offset = |i: usize| -> Result<usize, Error> {
            let at = offsets_at + i * usize::from(off_size);
            let mut v = 0usize;
            for &b in &data[at..at + usize::from(off_size)] {
                v = (v << 8) | usize::from(b);
            }
            Ok(v)
        };
        let first = read_offset(0)?;
        if first == 0 {
            return Err(corrupt("CFF2 INDEX first offset is 0"));
        }
        let last = read_offset(count)?;
        if last < first {
            return Err(corrupt("CFF2 INDEX offsets are not monotonic"));
        }
        let data_len = data.len() - data_at + 1;
        if last > data_len {
            return Err(corrupt("CFF2 INDEX data is truncated"));
        }
        let mut entries = Vec::with_capacity(count.min(data.len() / 2));
        for i in 0..count {
            let a = read_offset(i)?;
            let b = read_offset(i + 1)?;
            if b < a {
                return Err(corrupt("CFF2 INDEX offsets are not monotonic"));
            }
            // Offsets are relative to the byte before the data (first == 1).
            let start = data_at + a - 1;
            let end = data_at + b - 1;
            let entry = data
                .get(start..end)
                .ok_or_else(|| corrupt("CFF2 INDEX object is truncated"))?;
            entries.push(entry);
        }
        Ok(Self { entries })
    }
}

// ---- Coverage -----------------------------------------------------------

/// The VARC coverage table (standard OpenType Coverage formats 1 and 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarcCoverage {
    Format1 { glyphs: Vec<u16> },
    Format2 { ranges: Vec<(u16, u16, u16)> },
}

impl VarcCoverage {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let format = c.u16().map_err(|_| corrupt("VARC coverage is truncated"))?;
        match format {
            1 => {
                let count = c.u16().map_err(|_| corrupt("VARC coverage is truncated"))?;
                let b = c
                    .bytes(usize::from(count) * 2)
                    .map_err(|_| corrupt("VARC coverage is truncated"))?;
                let glyphs: Vec<u16> = b
                    .chunks_exact(2)
                    .map(|x| u16::from_be_bytes([x[0], x[1]]))
                    .collect();
                Ok(Self::Format1 { glyphs })
            }
            2 => {
                let count = c.u16().map_err(|_| corrupt("VARC coverage is truncated"))?;
                let b = c
                    .bytes(usize::from(count) * 6)
                    .map_err(|_| corrupt("VARC coverage is truncated"))?;
                let ranges = b
                    .chunks_exact(6)
                    .map(|x| {
                        (
                            u16::from_be_bytes([x[0], x[1]]),
                            u16::from_be_bytes([x[2], x[3]]),
                            u16::from_be_bytes([x[4], x[5]]),
                        )
                    })
                    .collect();
                Ok(Self::Format2 { ranges })
            }
            other => Err(corrupt(format!("Unsupported VARC coverage format {other}"))),
        }
    }

    /// Coverage index of `glyph` (its position in coverage order), if covered.
    pub fn index_of(&self, glyph: u32) -> Option<usize> {
        let g = u16::try_from(glyph).ok()?;
        match self {
            Self::Format1 { glyphs } => glyphs.iter().position(|&x| x == g),
            Self::Format2 { ranges } => {
                for &(first, last, index) in ranges {
                    if (first..=last).contains(&g) {
                        return Some(usize::from(index) + usize::from(g - first));
                    }
                }
                None
            }
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Format1 { glyphs } => glyphs.len(),
            Self::Format2 { ranges } => {
                ranges.iter().map(|&(a, b, _)| usize::from(b - a) + 1).sum()
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Glyphs in coverage order.
    pub fn glyphs(&self) -> Vec<u32> {
        match self {
            Self::Format1 { glyphs } => glyphs.iter().map(|&g| u32::from(g)).collect(),
            Self::Format2 { ranges } => {
                let mut out = Vec::with_capacity(self.len());
                for &(first, last, _) in ranges {
                    out.extend(u32::from(first)..=u32::from(last));
                }
                out
            }
        }
    }
}

// ---- Conditions ---------------------------------------------------------

/// A variation condition (`Condition` formats 1..5).
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    /// Format 1: the axis coordinate must lie in `[min, max]` (F2Dot14).
    AxisRange { axis_index: u16, min: i16, max: i16 },
    /// Format 2: `default + delta(var_index) > 0`.
    VariableValue { default_value: i16, var_index: u32 },
    /// Format 3: logical AND.
    And(Vec<Condition>),
    /// Format 4: logical OR.
    Or(Vec<Condition>),
    /// Format 5: logical NOT.
    Negate(Box<Condition>),
}

impl Condition {
    /// Parses a condition from `data` starting at offset 0. Nested offsets are
    /// relative to the start of this condition table.
    fn parse(data: &[u8], depth: usize) -> Result<Condition, Error> {
        if depth == 0 {
            return Err(corrupt("Condition nesting is too deep"));
        }
        let mut r = Reader::new(data);
        let format = r.u16()?;
        match format {
            1 => {
                let axis_index = r.u16()?;
                let min = r.i16()?;
                let max = r.i16()?;
                Ok(Condition::AxisRange {
                    axis_index,
                    min,
                    max,
                })
            }
            2 => {
                let default_value = r.i16()?;
                let var_index = r.u32()?;
                Ok(Condition::VariableValue {
                    default_value,
                    var_index,
                })
            }
            3 | 4 => {
                let count = usize::from(r.u8()?);
                let mut children = Vec::with_capacity(count.min(64));
                for _ in 0..count {
                    let off = r.u24()? as usize;
                    let child = data
                        .get(off..)
                        .ok_or_else(|| corrupt("Condition offset is past the table"))?;
                    children.push(Condition::parse(child, depth - 1)?);
                }
                if format == 3 {
                    Ok(Condition::And(children))
                } else {
                    Ok(Condition::Or(children))
                }
            }
            5 => {
                let off = r.u24()? as usize;
                let child = data
                    .get(off..)
                    .ok_or_else(|| corrupt("Condition offset is past the table"))?;
                Ok(Condition::Negate(Box::new(Condition::parse(
                    child,
                    depth - 1,
                )?)))
            }
            other => Err(corrupt(format!("Unsupported Condition format {other}"))),
        }
    }

    /// Evaluates the condition at raw F2Dot14 `coords`. `delta` resolves a
    /// variation index from the VARC multi-item store.
    pub fn evaluate(
        &self,
        coords: &[i16],
        delta: &dyn Fn(u32) -> Result<f64, Error>,
    ) -> Result<bool, Error> {
        Ok(match self {
            Condition::AxisRange {
                axis_index,
                min,
                max,
            } => {
                let coord = coords.get(usize::from(*axis_index)).copied().unwrap_or(0);
                coord >= *min && coord <= *max
            }
            Condition::VariableValue {
                default_value,
                var_index,
            } => {
                let d = if *var_index == NO_VARIATION_INDEX {
                    0.0
                } else {
                    delta(*var_index)?
                };
                f64::from(*default_value) + d > 0.0
            }
            Condition::And(children) => {
                for c in children {
                    if !c.evaluate(coords, delta)? {
                        return Ok(false);
                    }
                }
                true
            }
            Condition::Or(children) => {
                for c in children {
                    if c.evaluate(coords, delta)? {
                        return Ok(true);
                    }
                }
                false
            }
            Condition::Negate(c) => !c.evaluate(coords, delta)?,
        })
    }
}

// ---- MultiItemVariationStore -------------------------------------------

/// A sparse variation region: `(axis_index, start, peak, end)` per active
/// axis (F2Dot14 raw values).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparseVariationRegion {
    pub axes: Vec<(u16, i16, i16, i16)>,
}

impl SparseVariationRegion {
    /// Scalar for this region at raw F2Dot14 `coords`, mirroring read-fonts'
    /// `SparseVariationRegion::compute_scalar_f32` (raw bit ratios).
    pub fn scalar(&self, coords: &[i16]) -> f64 {
        let mut scalar = 1.0f64;
        for &(axis_index, start, peak, end) in &self.axes {
            if peak == 0 {
                continue;
            }
            let coord = coords.get(usize::from(axis_index)).copied().unwrap_or(0);
            if coord == peak {
                continue;
            }
            if coord == 0 {
                return 0.0;
            }
            if start > peak || peak > end || (start < 0 && end > 0) {
                continue;
            }
            if coord < start || coord > end {
                return 0.0;
            }
            if coord < peak {
                let numerat = i64::from(coord) - i64::from(start);
                if numerat == 0 {
                    return 0.0;
                }
                let denom = i64::from(peak) - i64::from(start);
                scalar *= numerat as f64 / denom as f64;
            } else {
                let numerat = i64::from(end) - i64::from(coord);
                if numerat == 0 {
                    return 0.0;
                }
                let denom = i64::from(end) - i64::from(peak);
                scalar *= numerat as f64 / denom as f64;
            }
        }
        scalar
    }
}

/// One `MultiItemVariationData` subtable: region indices and an INDEX of
/// packed tuple-delta sets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiItemVariationData {
    pub region_indexes: Vec<u16>,
    pub delta_sets: Vec<Vec<u8>>,
}

/// The VARC `MultiItemVariationStore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiItemVariationStore {
    pub format: u16,
    pub regions: Vec<SparseVariationRegion>,
    pub item_data: Vec<MultiItemVariationData>,
}

impl MultiItemVariationStore {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(data);
        let format = r.u16()?;
        let region_list_offset = r.u32()? as usize;
        let data_count = usize::from(r.u16()?);
        let mut data_offsets = Vec::with_capacity(data_count.min(data.len() / 4));
        for _ in 0..data_count {
            data_offsets.push(r.u32()? as usize);
        }
        let list = data
            .get(region_list_offset..)
            .ok_or_else(|| corrupt("MultiItemVariationStore region list is past the table"))?;
        let mut lr = Reader::new(list);
        let region_count = lr.u32()? as usize;
        if region_count > data.len() / 4 {
            return Err(corrupt("MultiItemVariationStore region count is too large"));
        }
        let mut region_offsets = Vec::with_capacity(region_count.min(4096));
        for _ in 0..region_count {
            region_offsets.push(lr.u32()? as usize);
        }
        let mut regions = Vec::with_capacity(region_offsets.len());
        for off in region_offsets {
            let rdata = list
                .get(off..)
                .ok_or_else(|| corrupt("SparseVariationRegion offset is past the table"))?;
            let mut rr = Reader::new(rdata);
            let axis_count = usize::from(rr.u16()?);
            let mut offsets = Vec::with_capacity(axis_count.min(64));
            for _ in 0..axis_count {
                offsets.push(rr.u32()? as usize);
            }
            let mut axes = Vec::with_capacity(offsets.len());
            for aoff in offsets {
                let adata = rdata.get(aoff..).ok_or_else(|| {
                    corrupt("SparseRegionAxisCoordinates offset is past the region")
                })?;
                let mut ar = Reader::new(adata);
                let axis_index = ar.u16()?;
                let start = ar.i16()?;
                let peak = ar.i16()?;
                let end = ar.i16()?;
                axes.push((axis_index, start, peak, end));
            }
            regions.push(SparseVariationRegion { axes });
        }
        let mut item_data = Vec::with_capacity(data_offsets.len());
        for off in data_offsets {
            let idata = data
                .get(off..)
                .ok_or_else(|| corrupt("MultiItemVariationData offset is past the table"))?;
            let mut ir = Reader::new(idata);
            let _format = ir.u8()?;
            let region_index_count = usize::from(ir.u16()?);
            if region_index_count > idata.len() / 2 {
                return Err(corrupt(
                    "MultiItemVariationData regionIndexCount is too large",
                ));
            }
            let mut region_indexes = Vec::with_capacity(region_index_count);
            for _ in 0..region_index_count {
                region_indexes.push(ir.u16()?);
            }
            let delta_sets_offset = ir.u32()? as usize;
            let index_data = idata.get(delta_sets_offset..).ok_or_else(|| {
                corrupt("MultiItemVariationData deltaSets offset is past the data")
            })?;
            let index = Cff2Index::parse(index_data)?;
            item_data.push(MultiItemVariationData {
                region_indexes,
                delta_sets: index.entries.iter().map(|e| e.to_vec()).collect(),
            });
        }
        Ok(Self {
            format,
            regions,
            item_data,
        })
    }

    /// Computes the tuple deltas for variation index `var_idx` (outer in the
    /// top 16 bits, inner in the low 16 bits) at raw F2Dot14 `coords`. Each
    /// delta set is a `TupleValues` stream with `tuple_len` values per region.
    pub fn compute_deltas(
        &self,
        var_idx: u32,
        coords: &[i16],
        tuple_len: usize,
    ) -> Result<Vec<f64>, Error> {
        let mut out = vec![0.0f64; tuple_len];
        if tuple_len == 0 || var_idx == NO_VARIATION_INDEX {
            return Ok(out);
        }
        let outer = (var_idx >> 16) as usize;
        let inner = (var_idx & 0xFFFF) as usize;
        let Some(data) = self.item_data.get(outer) else {
            return Err(corrupt(format!(
                "MultiItemVariationStore varc index outer {outer} is out of range"
            )));
        };
        let Some(raw) = data.delta_sets.get(inner) else {
            return Err(corrupt(format!(
                "MultiItemVariationStore varc index inner {inner} is out of range"
            )));
        };
        let mut pos = 0usize;
        for &region_index in &data.region_indexes {
            let region = self.regions.get(usize::from(region_index)).ok_or_else(|| {
                corrupt(format!(
                    "MultiItemVariationStore region index {region_index} is out of range"
                ))
            })?;
            let scalar = region.scalar(coords);
            // Always consume `tuple_len` values even when the scalar is zero.
            let mut vals = Vec::with_capacity(tuple_len);
            pos = read_tuple_values(raw, pos, tuple_len, &mut vals)?;
            if scalar != 0.0 {
                for (o, v) in out.iter_mut().zip(vals) {
                    *o += scalar * f64::from(v);
                }
            }
        }
        Ok(out)
    }
}

// ---- Variable components ------------------------------------------------

/// A decomposed variable-component transform (VARC.md "Variable Component
/// Transformation"): the fields are the values before building the matrix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VarTransform {
    pub translate_x: f64,
    pub translate_y: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    pub skew_y: f64,
    pub center_x: f64,
    pub center_y: f64,
}

impl Default for VarTransform {
    fn default() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            rotation: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            skew_x: 0.0,
            skew_y: 0.0,
            center_x: 0.0,
            center_y: 0.0,
        }
    }
}

/// A 2x3 affine matrix `[xx, yx, xy, yy, dx, dy]` for
/// `x' = xx*x + xy*y + dx`, `y' = yx*x + yy*y + dy`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine(pub [f64; 6]);

impl std::ops::Mul for Affine {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [g, h, i, j, k, l] = rhs.0;
        Self([
            a * g + c * h,
            b * g + d * h,
            a * i + c * j,
            b * i + d * j,
            a * k + c * l + e,
            b * k + d * l + f,
        ])
    }
}

impl Affine {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }
}

impl VarTransform {
    /// Builds the transform matrix, matching fontTools' sequence and
    /// read-fonts' `DecomposedTransform::matrix`.
    pub fn matrix(&self) -> Affine {
        let mut m = Affine::IDENTITY;
        m.0[4] = self.translate_x + self.center_x;
        m.0[5] = self.translate_y + self.center_y;
        if self.rotation != 0.0 {
            let (s, c) = (self.rotation * std::f64::consts::PI).sin_cos();
            m = m * Affine([c, s, -s, c, 0.0, 0.0]);
        }
        if (self.scale_x, self.scale_y) != (1.0, 1.0) {
            m = m * Affine([self.scale_x, 0.0, 0.0, self.scale_y, 0.0, 0.0]);
        }
        if (self.skew_x, self.skew_y) != (0.0, 0.0) {
            m = m * Affine([
                1.0,
                (self.skew_y * std::f64::consts::PI).tan(),
                (-self.skew_x * std::f64::consts::PI).tan(),
                1.0,
                0.0,
                0.0,
            ]);
        }
        if (self.center_x, self.center_y) != (0.0, 0.0) {
            m = m * Affine([1.0, 0.0, 0.0, 1.0, -self.center_x, -self.center_y]);
        }
        m
    }
}

/// One variable component record (`VarComponent`).
#[derive(Clone, Debug, PartialEq)]
pub struct VarcComponent {
    pub flags: u32,
    pub glyph_id: u32,
    pub condition_index: Option<u32>,
    pub axis_indices_index: Option<u32>,
    /// One raw axis value per axis listed by the referenced axis-indices entry.
    pub axis_values: Option<Vec<i32>>,
    pub axis_values_var_index: Option<u32>,
    pub transform_var_index: Option<u32>,
    pub transform: VarTransform,
    /// Reserved flag bits seen on the record (a validation finding).
    pub reserved_flags: u32,
}

impl VarcComponent {
    pub fn reset_unspecified_axes(&self) -> bool {
        self.flags & FLAG_RESET_UNSPECIFIED_AXES != 0
    }
    pub fn has_axes(&self) -> bool {
        self.flags & FLAG_HAVE_AXES != 0
    }
}

/// The parsed VARC table.
#[derive(Clone, Debug, PartialEq)]
pub struct Varc {
    pub version: (u16, u16),
    pub coverage: VarcCoverage,
    pub multi_var_store: Option<MultiItemVariationStore>,
    /// Condition list entries in order; `None` is a NULL offset (unconditional).
    pub conditions: Option<Vec<Option<Condition>>>,
    /// The shared axis-indices list, each entry a list of fvar axis indices.
    pub axis_indices: Option<Vec<Vec<u16>>>,
    /// One component list per coverage entry, in coverage order.
    pub glyph_records: Vec<Vec<VarcComponent>>,
}

impl Varc {
    /// Parses a `VARC` table from raw bytes (fuzz/API entry point).
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 24 {
            return Err(corrupt("VARC header is truncated"));
        }
        let mut r = Reader::new(data);
        let version = (r.u16()?, r.u16()?);
        let coverage_offset = r.u32()? as usize;
        let multi_var_store_offset = r.u32()? as usize;
        let condition_list_offset = r.u32()? as usize;
        let axis_indices_list_offset = r.u32()? as usize;
        let var_composite_glyphs_offset = r.u32()? as usize;

        let cov_data = data
            .get(coverage_offset..)
            .ok_or_else(|| corrupt("VARC coverage offset is past the table"))?;
        let coverage = VarcCoverage::parse(cov_data)?;

        let multi_var_store = if multi_var_store_offset != 0 {
            let s = data
                .get(multi_var_store_offset..)
                .ok_or_else(|| corrupt("VARC multiVarStore offset is past the table"))?;
            Some(MultiItemVariationStore::parse(s)?)
        } else {
            None
        };

        let conditions = if condition_list_offset != 0 {
            let cdata = data
                .get(condition_list_offset..)
                .ok_or_else(|| corrupt("VARC conditionList offset is past the table"))?;
            let mut cr = Reader::new(cdata);
            let count = cr.u32()? as usize;
            if count > cdata.len() / 4 {
                return Err(corrupt("VARC condition list count is too large"));
            }
            let mut offsets = Vec::with_capacity(count);
            for _ in 0..count {
                offsets.push(cr.u32()? as usize);
            }
            let mut list = Vec::with_capacity(offsets.len());
            for off in offsets {
                if off == 0 {
                    list.push(None);
                    continue;
                }
                let c = cdata
                    .get(off..)
                    .ok_or_else(|| corrupt("VARC condition offset is past the condition list"))?;
                list.push(Some(Condition::parse(c, 32)?));
            }
            Some(list)
        } else {
            None
        };

        let axis_indices = if axis_indices_list_offset != 0 {
            let adata = data
                .get(axis_indices_list_offset..)
                .ok_or_else(|| corrupt("VARC axisIndicesList offset is past the table"))?;
            let index = Cff2Index::parse(adata)?;
            let mut lists = Vec::with_capacity(index.entries.len());
            for entry in index.entries {
                let vals = read_all_tuple_values(entry)?;
                let mut axes = Vec::with_capacity(vals.len());
                for v in vals {
                    if v < 0 || v > u16::MAX as i32 {
                        return Err(corrupt(format!("VARC axis index {v} is out of range")));
                    }
                    axes.push(v as u16);
                }
                lists.push(axes);
            }
            Some(lists)
        } else {
            None
        };

        let records_data = data
            .get(var_composite_glyphs_offset..)
            .ok_or_else(|| corrupt("VARC glyph records offset is past the table"))?;
        let glyph_index = Cff2Index::parse(records_data)?;
        let records_len = glyph_index.entries.len();
        let mut glyph_records = Vec::with_capacity(records_len);
        for (i, entry) in glyph_index.entries.into_iter().enumerate() {
            let comps = parse_glyph_record(entry, axis_indices.as_deref(), i)?;
            glyph_records.push(comps);
        }
        Ok(Self {
            version,
            coverage,
            multi_var_store,
            conditions,
            axis_indices,
            glyph_records,
        })
    }

    /// The components of the VARC glyph at coverage `index`, if any.
    pub fn components(&self, coverage_index: usize) -> Option<&[VarcComponent]> {
        self.glyph_records.get(coverage_index).map(Vec::as_slice)
    }

    /// Components of `glyph`, if it has a VARC record.
    pub fn glyph_components(&self, glyph: u32) -> Option<&[VarcComponent]> {
        let idx = self.coverage.index_of(glyph)?;
        self.components(idx)
    }
}

fn parse_glyph_record(
    data: &[u8],
    axis_indices: Option<&[Vec<u16>]>,
    record_index: usize,
) -> Result<Vec<VarcComponent>, Error> {
    let mut r = Reader::new(data);
    let mut out = Vec::new();
    while !r.is_empty() {
        let flags = r.u32_var()?;
        let glyph_id = if flags & FLAG_GID_IS_24BIT != 0 {
            r.u24()?
        } else {
            u32::from(r.u16()?)
        };
        let condition_index = if flags & FLAG_HAVE_CONDITION != 0 {
            Some(r.u32_var()?)
        } else {
            None
        };
        let (axis_indices_index, axis_values) = if flags & FLAG_HAVE_AXES != 0 {
            let idx = r.u32_var()?;
            let lists = axis_indices.ok_or_else(|| {
                corrupt(format!(
                    "VARC glyph record {record_index}: HAVE_AXES but no axisIndicesList"
                ))
            })?;
            let axes = lists.get(idx as usize).ok_or_else(|| {
                corrupt(format!(
                    "VARC glyph record {record_index}: axisIndicesIndex {idx} is out of range"
                ))
            })?;
            let count = axes.len();
            let mut vals = Vec::with_capacity(count);
            if count > 0 {
                r.pos = read_tuple_values(r.data, r.pos, count, &mut vals)?;
            }
            (Some(idx), Some(vals))
        } else {
            (None, None)
        };
        let axis_values_var_index = if flags & FLAG_AXIS_VALUES_HAVE_VARIATION != 0 {
            Some(r.u32_var()?)
        } else {
            None
        };
        let transform_var_index = if flags & FLAG_TRANSFORM_HAS_VARIATION != 0 {
            Some(r.u32_var()?)
        } else {
            None
        };
        let mut t = VarTransform::default();
        if flags & FLAG_HAVE_TRANSLATE_X != 0 {
            t.translate_x = f64::from(r.i16()?);
        }
        if flags & FLAG_HAVE_TRANSLATE_Y != 0 {
            t.translate_y = f64::from(r.i16()?);
        }
        if flags & FLAG_HAVE_ROTATION != 0 {
            t.rotation = f64::from(r.i16()?) / 4096.0;
        }
        if flags & FLAG_HAVE_SCALE_X != 0 {
            t.scale_x = f64::from(r.i16()?) / 1024.0;
        }
        t.scale_y = if flags & FLAG_HAVE_SCALE_Y != 0 {
            f64::from(r.i16()?) / 1024.0
        } else {
            t.scale_x
        };
        if flags & FLAG_HAVE_SKEW_X != 0 {
            t.skew_x = f64::from(r.i16()?) / 4096.0;
        }
        if flags & FLAG_HAVE_SKEW_Y != 0 {
            t.skew_y = f64::from(r.i16()?) / 4096.0;
        }
        if flags & FLAG_HAVE_TCENTER_X != 0 {
            t.center_x = f64::from(r.i16()?);
        }
        if flags & FLAG_HAVE_TCENTER_Y != 0 {
            t.center_y = f64::from(r.i16()?);
        }
        let reserved_flags = flags & RESERVED_MASK;
        if reserved_flags != 0 {
            for _ in 0..reserved_flags.count_ones() {
                r.u32_var()?;
            }
        }
        out.push(VarcComponent {
            flags,
            glyph_id,
            condition_index,
            axis_indices_index,
            axis_values,
            axis_values_var_index,
            transform_var_index,
            transform: t,
            reserved_flags,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uint32var_round_trips_the_documented_values() {
        let cases: [(u32, Vec<u8>); 6] = [
            (0, vec![0]),
            (127, vec![127]),
            (128, vec![0x80, 0x80]),
            (0x3FFF, vec![0xBF, 0xFF]),
            (0x4000, vec![0xC0, 0x40, 0x00]),
            (0x123456, vec![0xD2, 0x34, 0x56]),
        ];
        for (want, bytes) in cases {
            let mut r = Reader::new(&bytes);
            assert_eq!(r.u32_var().unwrap(), want, "{bytes:?}");
        }
        let mut r = Reader::new(&[0xE1, 0x23, 0x45, 0x67]);
        assert_eq!(r.u32_var().unwrap(), 0x0123_4567);
        let mut r = Reader::new(&[0xF0, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!(r.u32_var().unwrap(), 0x1234_5678);
    }

    #[test]
    fn tuple_values_decode_i8_i16_i32_and_zero_runs() {
        // run of 2 i8 values (1, -2), run of 1 i16 (300), run of 2 zero,
        // run of 1 i32 (-70000).
        let data = [
            0x01, 0x01, 0xFE, 0x40, 0x01, 0x2C, 0x81, 0xC0, 0xFF, 0xFE, 0xEE, 0x90,
        ];
        let mut out = Vec::new();
        let end = read_tuple_values(&data, 0, 6, &mut out).unwrap();
        assert_eq!(out, vec![1, -2, 300, 0, 0, -70000]);
        assert_eq!(end, data.len());
    }

    #[test]
    fn cff2_index_reads_empty_and_entries() {
        // count 0: four bytes only
        assert_eq!(
            Cff2Index::parse(&[0, 0, 0, 0]).unwrap().entries,
            Vec::<&[u8]>::new()
        );
        // count 2, offSize 1, offsets [1, 3, 6], data "ab" "cde"
        let d = [0, 0, 0, 2, 1, 1, 3, 6, b'a', b'b', b'c', b'd', b'e'];
        assert_eq!(
            Cff2Index::parse(&d).unwrap().entries,
            vec![&b"ab"[..], &b"cde"[..]]
        );
    }

    #[test]
    fn coverage_maps_glyph_to_index() {
        let data = [0, 1, 0, 2, 0, 10, 0, 20];
        let c = VarcCoverage::parse(&data).unwrap();
        assert_eq!(c.index_of(10), Some(0));
        assert_eq!(c.index_of(20), Some(1));
        assert_eq!(c.index_of(11), None);
        let data = [0, 2, 0, 2, 0, 5, 0, 10, 0, 0, 0, 12, 0, 12, 0, 6];
        let c = VarcCoverage::parse(&data).unwrap();
        assert_eq!(c.index_of(5), Some(0));
        assert_eq!(c.index_of(8), Some(3));
        assert_eq!(c.index_of(12), Some(6));
    }

    #[test]
    fn condition_tree_evaluates() {
        // Format 1: axis 0 in [0, 0.5]
        let data = [0, 1, 0, 0, 0, 0, 0x20, 0];
        let c = Condition::parse(&data, 8).unwrap();
        let always = |_: u32| Ok(0.0);
        assert!(c.evaluate(&[0], &always).unwrap());
        assert!(c.evaluate(&[8192], &always).unwrap());
        assert!(!c.evaluate(&[-1], &always).unwrap());
        // Format 2 with a variation delta
        let data = [0, 2, 0xFF, 0xFF, 0, 0, 0, 1];
        let c = Condition::parse(&data, 8).unwrap();
        assert!(!c.evaluate(&[0], &|_| Ok(0.0)).unwrap());
        assert!(c.evaluate(&[0], &|_| Ok(2.0)).unwrap());
        // Format 5 negate around format 1
        let mut d = Vec::new();
        d.extend(5u16.to_be_bytes());
        d.extend([0, 0, 5]); // Offset24: the child starts at offset 5
        d.extend([0, 1, 0, 0, 0, 0, 0x20, 0]);
        let c = Condition::parse(&d, 8).unwrap();
        assert!(!c.evaluate(&[8192], &always).unwrap());
        assert!(c.evaluate(&[-1], &always).unwrap());
    }
}
