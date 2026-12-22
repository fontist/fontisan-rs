//! `COLR`, mirroring the Ruby `Fontisan::Tables::Colr` parser (version 0):
//!
//! * the header is read with `StringIO#read(n).unpack1`: a read past the end
//!   is `nil`, and calling `unpack1`/`zero?`/`negative?` on `nil` is Ruby's
//!   `NoMethodError`; every failure inside `parse!` is re-raised as
//!   `CorruptedTableError "Failed to parse COLR table: <message>"`;
//! * base glyph records and layer records are read at their header offsets
//!   with BinData's fixed-record rule: `nil` or empty data is an all-zero
//!   record, a partial field is `EOFError`/`IOError`;
//! * only version 0 is supported (`Unsupported COLR version: <v> (only version
//!   0 supported)`); COLR v1 fields are not modelled.
use super::cursor::Cursor;
use super::error::{Error, ErrorClass};
use super::font::Font;

/// `LayerRecord::FOREGROUND_COLOR` (the palette index meaning "use text color").
pub const FOREGROUND_COLOR: u16 = 0xFFFF;

/// One COLR base glyph record (6 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColrBaseGlyphRecord {
    pub glyph_id: u16,
    pub first_layer_index: u16,
    pub num_layers: u16,
}

impl ColrBaseGlyphRecord {
    pub fn has_layers(&self) -> bool {
        self.num_layers > 0
    }

    fn parse(data: Option<&[u8]>) -> Result<Self, Error> {
        let Some(data) = data.filter(|d| !d.is_empty()) else {
            return Ok(Self::default());
        };
        let mut c = Cursor::new(data, 0);
        Ok(Self {
            glyph_id: c.u16()?,
            first_layer_index: c.u16()?,
            num_layers: c.u16()?,
        })
    }
}

/// One COLR layer record (4 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColrLayerRecord {
    pub glyph_id: u16,
    pub palette_index: u16,
}

impl ColrLayerRecord {
    pub const FOREGROUND_COLOR: u16 = FOREGROUND_COLOR;

    pub fn uses_foreground_color(&self) -> bool {
        self.palette_index == FOREGROUND_COLOR
    }

    pub fn uses_palette_color(&self) -> bool {
        !self.uses_foreground_color()
    }

    fn parse(data: Option<&[u8]>) -> Result<Self, Error> {
        let Some(data) = data.filter(|d| !d.is_empty()) else {
            return Ok(Self::default());
        };
        let mut c = Cursor::new(data, 0);
        Ok(Self {
            glyph_id: c.u16()?,
            palette_index: c.u16()?,
        })
    }
}

/// The parsed version-0 `COLR` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colr {
    pub version: u16,
    pub num_base_glyph_records: u16,
    pub base_glyph_records_offset: u32,
    pub layer_records_offset: u32,
    pub num_layer_records: u16,
    pub base_glyph_records: Vec<ColrBaseGlyphRecord>,
    pub layer_records: Vec<ColrLayerRecord>,
}

fn failed(message: impl std::fmt::Display) -> Error {
    Error::new(
        ErrorClass::CorruptedTable,
        format!("Failed to parse COLR table: {message}"),
    )
}

/// Ruby `StringIO#read(n)`: `None` at or past the end, else up to `n` bytes.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read(&mut self, n: usize) -> Option<&'a [u8]> {
        if n == 0 {
            return Some(&[]);
        }
        if self.pos >= self.data.len() {
            return None;
        }
        let end = self.pos.saturating_add(n).min(self.data.len());
        let s = &self.data[self.pos..end];
        self.pos = end;
        Some(s)
    }

    /// `io.read(2).unpack1("n")`: nil read is NoMethodError on `unpack1`,
    /// a one-byte string unpacks to nil.
    fn u16(&mut self) -> Result<Option<u16>, Error> {
        match self.read(2) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 2 => Ok(None),
            Some(b) => Ok(Some(u16::from_be_bytes([b[0], b[1]]))),
        }
    }

    /// `io.read(4).unpack1("N")`.
    fn u32(&mut self) -> Result<Option<u32>, Error> {
        match self.read(4) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 4 => Ok(None),
            Some(b) => Ok(Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
        }
    }

    /// `io.seek(offset)`.
    fn seek(&mut self, offset: u32) {
        self.pos = usize::try_from(offset).unwrap_or(usize::MAX);
    }
}

impl Colr {
    /// `Colr.read(data)` / `parse!`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut io = Reader::new(data);
        let version = io.u16()?;
        let num_base = io.u16()?;
        let base_off = io.u32()?;
        let layer_off = io.u32()?;
        let num_layer = io.u16()?;

        let version = version.ok_or_else(|| failed("undefined method 'zero?' for nil"))?;
        if version != 0 {
            return Err(failed(format!(
                "Unsupported COLR version: {version} (only version 0 supported)"
            )));
        }
        // `negative?` on the unsigned counts is always false in Ruby (the
        // fields read as unsigned u16); only a nil field raises here.
        let num_base = num_base.ok_or_else(|| failed("undefined method 'negative?' for nil"))?;
        let num_layer = num_layer.ok_or_else(|| failed("undefined method 'negative?' for nil"))?;
        let base_off =
            base_off.ok_or_else(|| failed("no implicit conversion from nil to integer"))?;
        let layer_off =
            layer_off.ok_or_else(|| failed("no implicit conversion from nil to integer"))?;

        let mut base_glyph_records = Vec::new();
        if num_base > 0 {
            io.seek(base_off);
            for _ in 0..num_base {
                let chunk = io.read(6);
                let record = ColrBaseGlyphRecord::parse(chunk).map_err(|e| failed(e.message))?;
                base_glyph_records.push(record);
            }
        }
        let mut layer_records = Vec::new();
        if num_layer > 0 {
            io.seek(layer_off);
            for _ in 0..num_layer {
                let chunk = io.read(4);
                let record = ColrLayerRecord::parse(chunk).map_err(|e| failed(e.message))?;
                layer_records.push(record);
            }
        }
        Ok(Self {
            version,
            num_base_glyph_records: num_base,
            base_glyph_records_offset: base_off,
            layer_records_offset: layer_off,
            num_layer_records: num_layer,
            base_glyph_records,
            layer_records,
        })
    }

    /// `find_base_glyph_record`: Ruby's binary search over the record array.
    fn find_base_glyph_record(&self, glyph_id: u16) -> Option<&ColrBaseGlyphRecord> {
        let mut left: isize = 0;
        let mut right: isize = self.base_glyph_records.len() as isize - 1;
        while left <= right {
            let mid = usize::try_from((left + right) / 2).ok()?;
            let record = &self.base_glyph_records[mid];
            match record.glyph_id.cmp(&glyph_id) {
                std::cmp::Ordering::Equal => return Some(record),
                std::cmp::Ordering::Less => left = mid as isize + 1,
                std::cmp::Ordering::Greater => right = mid as isize - 1,
            }
        }
        None
    }

    /// `layers_for_glyph(glyph_id)`: `[]` when the glyph has no base record
    /// or no layers.
    pub fn layers_for_glyph(&self, glyph_id: u16) -> Vec<ColrLayerRecord> {
        let Some(record) = self.find_base_glyph_record(glyph_id) else {
            return vec![];
        };
        if record.num_layers == 0 {
            return vec![];
        }
        let start = usize::from(record.first_layer_index);
        let end = start.saturating_add(usize::from(record.num_layers));
        self.layer_records
            .get(start..end.min(self.layer_records.len()))
            .map(<[_]>::to_vec)
            .unwrap_or_default()
    }

    /// `has_color_glyph?(glyph_id)`.
    pub fn has_color_glyph(&self, glyph_id: u16) -> bool {
        !self.layers_for_glyph(glyph_id).is_empty()
    }

    /// `color_glyph_ids`.
    pub fn color_glyph_ids(&self) -> Vec<u16> {
        self.base_glyph_records.iter().map(|r| r.glyph_id).collect()
    }

    /// `num_color_glyphs`.
    pub fn num_color_glyphs(&self) -> u16 {
        self.num_base_glyph_records
    }
}

impl Font<'_> {
    /// `font.table("COLR")`: the typed COLR table, `None` when absent or its
    /// data is not readable.
    pub fn colr(&self) -> Result<Option<Colr>, Error> {
        self.parsed("COLR", Colr::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(version: u16, nbase: u16, boff: u32, loff: u32, nlayer: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(version.to_be_bytes());
        v.extend(nbase.to_be_bytes());
        v.extend(boff.to_be_bytes());
        v.extend(loff.to_be_bytes());
        v.extend(nlayer.to_be_bytes());
        v
    }

    #[test]
    fn parses_records_and_layers() {
        let mut d = header(0, 2, 14, 26, 2);
        d.extend([0, 1, 0, 0, 0, 2]); // glyph 1: layers [0, 2)
        d.extend([0, 2, 0, 0, 0, 1]); // glyph 2: layer [0, 1)
        d.extend([0, 5, 0, 3]); // layer: glyph 5 palette 3
        d.extend([0, 6, 0xff, 0xff]); // layer: foreground color
        let colr = Colr::parse(&d).unwrap();
        assert_eq!(colr.num_base_glyph_records, 2);
        assert_eq!(colr.num_layer_records, 2);
        assert_eq!(colr.base_glyph_records[0].glyph_id, 1);
        assert_eq!(colr.base_glyph_records[1].num_layers, 1);
        assert_eq!(colr.layers_for_glyph(1).len(), 2);
        assert_eq!(colr.layers_for_glyph(2), vec![colr.layer_records[0]]);
        assert!(colr.layers_for_glyph(2)[0].uses_palette_color());
        assert!(colr.layer_records[1].uses_foreground_color());
        assert!(!colr.has_color_glyph(3));
        assert_eq!(colr.color_glyph_ids(), vec![1, 2]);
    }

    #[test]
    fn short_header_is_ruby_no_method_error_wrapped() {
        let e = Colr::parse(&[]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: undefined method 'unpack1' for nil"
        );
        let e = Colr::parse(&header(0, 1, 14, 0, 0)[..13]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: undefined method 'negative?' for nil"
        );
    }

    #[test]
    fn version_one_is_unsupported() {
        let e = Colr::parse(&header(1, 0, 0, 0, 0)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Unsupported COLR version: 1 (only version 0 supported)"
        );
    }

    #[test]
    fn record_reads_mirror_bindata_short_data() {
        // Offset at the end: every record is an all-zero struct.
        let colr = Colr::parse(&header(0, 2, 14, 0, 0)).unwrap();
        assert_eq!(colr.base_glyph_records.len(), 2);
        assert!(
            colr.base_glyph_records
                .iter()
                .all(|r| *r == Default::default())
        );

        // Two bytes into a record: the second uint16 hits EOF.
        let mut d = header(0, 1, 14, 0, 0);
        d.extend([0, 1]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(e.message, "Failed to parse COLR table: End of file reached");

        // A partial uint16 field is truncated.
        let mut d = header(0, 1, 14, 0, 0);
        d.push(0);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(e.message, "Failed to parse COLR table: data truncated");
    }
}
