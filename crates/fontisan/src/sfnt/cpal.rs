//! `CPAL`, mirroring the Ruby `Fontisan::Tables::Cpal` parser (versions 0/1):
//!
//! * the header reads with `StringIO#read(n).unpack1` (a read past the end is
//!   Ruby's `NoMethodError` on `unpack1`); palette indices follow the 12-byte
//!   v0 header and version 1 adds its three optional array offsets after that
//!   palette indices array;
//! * `validate_header!` accepts versions 0 and 1 and requires
//!   `numColorRecords >= numPalettes * numPaletteEntries`;
//! * colour records are BGRA bytes at `colorRecordsArrayOffset`;
//! * version 1 metadata arrays (`paletteTypes`, `paletteLabels`,
//!   `paletteEntryLabels`) are nil when their offset is 0 or the bytes do not
//!   fit, like Ruby's `walk_*` helpers.
//!
//! Divergence: a palette index cut short by the table end becomes 0 here
//! (Ruby's `unpack1` yields nil and stores nil in the index array).
use super::error::{Error, ErrorClass};
use super::font::Font;

const LIGHT_ON_DARK: u32 = 0x01;
const DARK_ON_LIGHT: u32 = 0x02;

/// One CPAL colour record (stored BGRA, exposed as RGBA fields like Ruby's hash).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpalColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl CpalColor {
    /// Ruby `color_to_hex`: `#RRGGBBAA`.
    pub fn to_hex(&self) -> String {
        format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            self.red, self.green, self.blue, self.alpha
        )
    }
}

/// The parsed `CPAL` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cpal {
    pub version: u16,
    pub num_palette_entries: u16,
    pub num_palettes: u16,
    pub num_color_records: u16,
    pub color_records_array_offset: u32,
    pub palette_types_array_offset: Option<u32>,
    pub palette_labels_array_offset: Option<u32>,
    pub palette_entry_labels_array_offset: Option<u32>,
    pub palette_indices: Vec<u16>,
    pub color_records: Vec<CpalColor>,
    pub palette_types: Option<Vec<u32>>,
    pub palette_labels: Option<Vec<u16>>,
    pub palette_entry_labels: Option<Vec<u16>>,
}

fn failed(message: impl std::fmt::Display) -> Error {
    Error::new(
        ErrorClass::CorruptedTable,
        format!("Failed to parse CPAL table: {message}"),
    )
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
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

    fn u16(&mut self) -> Result<Option<u16>, Error> {
        match self.read(2) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 2 => Ok(None),
            Some(b) => Ok(Some(u16::from_be_bytes([b[0], b[1]]))),
        }
    }

    fn u32(&mut self) -> Result<Option<u32>, Error> {
        match self.read(4) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 4 => Ok(None),
            Some(b) => Ok(Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
        }
    }

    fn u8(&mut self) -> Result<u8, Error> {
        match self.read(1) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) => Ok(b[0]),
        }
    }
}

/// Ruby `raw_data[offset, count * width].unpack(...)`; `None` when the slice
/// is absent or shorter than `count * width`.
fn walk<T: Copy>(
    data: &[u8],
    offset: Option<u32>,
    count: usize,
    width: usize,
    parse: impl Fn(&[u8]) -> T,
) -> Option<Vec<T>> {
    let offset = offset.filter(|&o| o != 0)?;
    if count == 0 {
        return Some(Vec::new());
    }
    let start = usize::try_from(offset).ok()?;
    let bytes = data.get(start..start.checked_add(count * width)?)?;
    Some(bytes.chunks_exact(width).map(parse).collect::<Vec<T>>())
}

impl Cpal {
    /// `Cpal.read(data)` / `parse!`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut io = Reader { data, pos: 0 };
        let version = io.u16()?;
        let num_palette_entries = io.u16()?;
        let num_palettes = io.u16()?;
        let num_color_records = io.u16()?;
        let color_records_array_offset = io.u32()?;
        let missing = |m: &str| failed(format!("undefined method '{m}' for nil"));
        let version = match version {
            Some(v @ (0 | 1)) => v,
            other => {
                return Err(failed(format!(
                    "Unsupported CPAL version: {} (only versions 0 and 1 supported)",
                    other.map(|v| v.to_string()).unwrap_or_default()
                )));
            }
        };
        let num_palette_entries = num_palette_entries.ok_or_else(|| missing("negative?"))?;
        let num_palettes = num_palettes.ok_or_else(|| missing("negative?"))?;
        let num_color_records = num_color_records.ok_or_else(|| missing("negative?"))?;
        let color_records_array_offset = color_records_array_offset
            .ok_or_else(|| failed("no implicit conversion from nil to integer"))?;
        let expected = usize::from(num_palettes) * usize::from(num_palette_entries);
        if usize::from(num_color_records) < expected {
            return Err(failed(format!(
                "Insufficient color records: expected at least {expected}, got {num_color_records}"
            )));
        }
        let mut palette_indices = Vec::with_capacity(usize::from(num_palettes));
        for _ in 0..num_palettes {
            palette_indices.push(io.u16()?.unwrap_or(0));
        }
        // Version 1 adds its three array offsets after the palette indices.
        let mut palette_types_array_offset = None;
        let mut palette_labels_array_offset = None;
        let mut palette_entry_labels_array_offset = None;
        if version == 1 {
            palette_types_array_offset = io.u32()?;
            palette_labels_array_offset = io.u32()?;
            palette_entry_labels_array_offset = io.u32()?;
        }
        io.pos = usize::try_from(color_records_array_offset).unwrap_or(usize::MAX);
        let mut color_records = Vec::with_capacity(usize::from(num_color_records));
        for _ in 0..num_color_records {
            let blue = io.u8()?;
            let green = io.u8()?;
            let red = io.u8()?;
            let alpha = io.u8()?;
            color_records.push(CpalColor {
                red,
                green,
                blue,
                alpha,
            });
        }
        let (palette_types, palette_labels, palette_entry_labels) = if version == 1 {
            (
                walk(
                    data,
                    palette_types_array_offset,
                    usize::from(num_palettes),
                    4,
                    |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                ),
                walk(
                    data,
                    palette_labels_array_offset,
                    usize::from(num_palettes),
                    2,
                    |b| u16::from_be_bytes([b[0], b[1]]),
                ),
                walk(
                    data,
                    palette_entry_labels_array_offset,
                    usize::from(num_palette_entries),
                    2,
                    |b| u16::from_be_bytes([b[0], b[1]]),
                ),
            )
        } else {
            (None, None, None)
        };
        Ok(Self {
            version,
            num_palette_entries,
            num_palettes,
            num_color_records,
            color_records_array_offset,
            palette_types_array_offset,
            palette_labels_array_offset,
            palette_entry_labels_array_offset,
            palette_indices,
            color_records,
            palette_types,
            palette_labels,
            palette_entry_labels,
        })
    }

    /// `palette(index)`: `#RRGGBBAA` strings, `None` for an out-of-range index.
    pub fn palette(&self, index: usize) -> Option<Vec<String>> {
        if index >= usize::from(self.num_palettes) {
            return None;
        }
        let start = usize::from(self.palette_indices[index]);
        let colors = (0..usize::from(self.num_palette_entries))
            .filter_map(|i| self.color_records.get(start.checked_add(i)?))
            .map(CpalColor::to_hex)
            .collect();
        Some(colors)
    }

    /// `all_palettes`.
    pub fn all_palettes(&self) -> Vec<Option<Vec<String>>> {
        (0..usize::from(self.num_palettes))
            .map(|i| self.palette(i))
            .collect()
    }

    /// `color_at(palette_index, entry_index)`.
    pub fn color_at(&self, palette_index: usize, entry_index: usize) -> Option<String> {
        if palette_index >= usize::from(self.num_palettes)
            || entry_index >= usize::from(self.num_palette_entries)
        {
            return None;
        }
        let start = usize::from(self.palette_indices[palette_index]);
        self.color_records
            .get(start.checked_add(entry_index)?)
            .map(CpalColor::to_hex)
    }

    /// Typed color record at `(palette_index, entry_index)`.
    pub fn color_record_at(&self, palette_index: usize, entry_index: usize) -> Option<CpalColor> {
        if palette_index >= usize::from(self.num_palettes)
            || entry_index >= usize::from(self.num_palette_entries)
        {
            return None;
        }
        let start = usize::from(*self.palette_indices.get(palette_index)?);
        self.color_records
            .get(start.checked_add(entry_index)?)
            .copied()
    }

    /// Typed colors for `palette_index` (the record counterpart of [`palette`]).
    pub fn palette_colors(&self, palette_index: usize) -> Option<Vec<CpalColor>> {
        if palette_index >= usize::from(self.num_palettes) {
            return None;
        }
        let start = usize::from(*self.palette_indices.get(palette_index)?);
        let colors = (0..usize::from(self.num_palette_entries))
            .filter_map(|i| self.color_records.get(start.checked_add(i)?).copied())
            .collect();
        Some(colors)
    }

    /// Raw CPAL v1 palette type flags for `palette_index` (the bit-flag
    /// counterpart of [`light_on_dark`] / [`dark_on_light`]).
    pub fn palette_type(&self, palette_index: usize) -> Option<u32> {
        self.palette_types.as_ref()?.get(palette_index).copied()
    }

    /// `palette_label(palette_index)`: the name ID for a palette's label.
    pub fn palette_label(&self, palette_index: usize) -> Option<u16> {
        self.palette_labels.as_ref()?.get(palette_index).copied()
    }

    /// `palette_entry_label(entry_index)`: the name ID for an entry label.
    pub fn palette_entry_label(&self, entry_index: usize) -> Option<u16> {
        self.palette_entry_labels
            .as_ref()?
            .get(entry_index)
            .copied()
    }

    fn palette_type_set(&self, palette_index: usize, bit: u32) -> bool {
        self.palette_types
            .as_ref()
            .and_then(|t| t.get(palette_index))
            .is_some_and(|v| v & bit != 0)
    }

    pub fn light_on_dark(&self, palette_index: usize) -> bool {
        self.palette_type_set(palette_index, LIGHT_ON_DARK)
    }

    pub fn dark_on_light(&self, palette_index: usize) -> bool {
        self.palette_type_set(palette_index, DARK_ON_LIGHT)
    }

    /// `valid?`.
    pub fn is_valid(&self) -> bool {
        matches!(self.version, 0 | 1)
    }
}

impl Font<'_> {
    /// `font.table("CPAL")`: the typed colour palette table, `None` when absent
    /// or its data is not readable.
    pub fn cpal(&self) -> Result<Option<Cpal>, Error> {
        self.parsed("CPAL", Cpal::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v0_palettes_and_colors() {
        // v0 header: 1 entry per palette, 2 palettes, 3 color records, offset 16.
        let mut d = vec![0, 0, 0, 1, 0, 2, 0, 3];
        d.extend(16u32.to_be_bytes());
        d.extend([0, 0, 0, 1]); // palette indices 0 and 1
        d.extend([4, 5, 6, 255]); // BGRA -> R=6 G=5 B=4 A=255
        d.extend([10, 11, 12, 13]);
        d.extend([20, 21, 22, 23]);
        let c = Cpal::parse(&d).unwrap();
        assert_eq!(c.version, 0);
        assert_eq!(c.palette_indices, vec![0, 1]);
        assert_eq!(c.color_records.len(), 3);
        assert_eq!(c.color_records[0].to_hex(), "#060504FF");
        assert_eq!(c.palette(0), Some(vec!["#060504FF".to_string()]));
        assert_eq!(c.palette(1), Some(vec!["#0C0B0A0D".to_string()]));
        assert_eq!(c.color_at(1, 0).as_deref(), Some("#0C0B0A0D"));
        assert_eq!(c.palette(2), None);
        assert!(c.palette_types.is_none());
        assert!(!c.light_on_dark(0));
    }

    #[test]
    fn rejects_unsupported_version_and_too_few_records() {
        let e = Cpal::parse(&[0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse CPAL table: Unsupported CPAL version: 2 (only versions 0 and 1 supported)"
        );
        let e = Cpal::parse(&[0, 0, 0, 2, 0, 1, 0, 1, 0, 0, 0, 12]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse CPAL table: Insufficient color records: expected at least 2, got 1"
        );
    }

    #[test]
    fn parses_v1_metadata_arrays() {
        let mut d = Vec::new();
        d.extend([0, 1, 0, 1, 0, 1, 0, 1]);
        d.extend(26u32.to_be_bytes()); // color records after v1 header + palette index
        d.extend([0, 0]); // palette index 0
        d.extend(30u32.to_be_bytes()); // palette types after the palette indices
        d.extend(34u32.to_be_bytes()); // palette labels at 34
        d.extend(36u32.to_be_bytes()); // entry labels at 36
        d.extend([1, 2, 3, 4]); // color record
        d.extend([0, 0, 0, 1]); // palette type: light on dark
        d.extend([0, 7]); // palette label name id 7
        d.extend([0, 9]); // entry label name id 9
        let c = Cpal::parse(&d).unwrap();
        assert_eq!(c.version, 1);
        assert_eq!(c.palette_types, Some(vec![1]));
        assert_eq!(c.palette_labels, Some(vec![7]));
        assert_eq!(c.palette_entry_labels, Some(vec![9]));
        assert!(c.light_on_dark(0));
        assert!(!c.dark_on_light(0));
        assert_eq!(c.palette_label(0), Some(7));
        assert_eq!(c.palette_entry_label(0), Some(9));
        assert_eq!(c.palette_type(0), Some(1));
        assert_eq!(c.palette_type(1), None);
        let expected = CpalColor {
            red: 3,
            green: 2,
            blue: 1,
            alpha: 4,
        };
        assert_eq!(c.color_record_at(0, 0), Some(expected));
        assert_eq!(c.palette_colors(0), Some(vec![expected]));
        assert_eq!(c.color_record_at(0, 1), None);
        assert_eq!(c.color_record_at(1, 0), None);
        assert_eq!(c.palette_colors(1), None);
    }

    #[test]
    fn v0_has_no_v1_metadata_helpers() {
        let mut d = vec![0, 0, 0, 2, 0, 2, 0, 4];
        d.extend(16u32.to_be_bytes());
        d.extend([0, 0, 0, 2]); // palette indices: palettes start at 0 and 2
        d.extend([1, 2, 3, 4]); // 4 color records (BGRA)
        d.extend([5, 6, 7, 8]);
        d.extend([9, 10, 11, 12]);
        d.extend([13, 14, 15, 16]);
        let c = Cpal::parse(&d).unwrap();
        assert_eq!(c.palette_type(0), None);
        let palette0 = c.palette_colors(0).unwrap();
        assert_eq!(palette0.len(), 2);
        assert_eq!(palette0[0].to_hex(), "#03020104");
        assert_eq!(palette0[1].to_hex(), "#07060508");
        let palette1 = c.palette_colors(1).unwrap();
        assert_eq!(palette1[0].to_hex(), "#0B0A090C");
        assert_eq!(
            c.color_record_at(1, 1),
            Some(CpalColor {
                red: 15,
                green: 14,
                blue: 13,
                alpha: 16,
            })
        );
        assert_eq!(c.palette_colors(2), None);
        assert_eq!(c.color_record_at(0, 2), None);
    }

    #[test]
    fn v1_palette_indices_precede_the_v1_offsets() {
        let mut d = Vec::new();
        d.extend([0, 1, 0, 2, 0, 3, 0, 6]); // v1, 2 entries, 3 palettes, 6 records
        d.extend(30u32.to_be_bytes()); // color records follow the v1 offsets
        d.extend([0, 0, 0, 2, 0, 4]); // palette indices: 0, 2, 4
        d.extend(54u32.to_be_bytes()); // palette types follow the color records
        d.extend(0u32.to_be_bytes()); // no palette labels
        d.extend(0u32.to_be_bytes()); // no entry labels
        for i in 0..6u8 {
            d.extend([i, i + 1, i + 2, 255]); // BGRA
        }
        d.extend([0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1]); // types [0, 2, 1]
        let c = Cpal::parse(&d).unwrap();
        assert_eq!(c.palette_indices, vec![0, 2, 4]);
        assert_eq!(c.palette_types, Some(vec![0, 2, 1]));
        assert_eq!(c.palette_labels, None);
        assert_eq!(c.palette_entry_labels, None);
        assert_eq!(c.palette_type(1), Some(2));
        assert_eq!(c.palette_colors(0).unwrap()[0].to_hex(), "#020100FF");
        assert_eq!(c.palette_colors(1).unwrap()[0].to_hex(), "#040302FF");
        assert_eq!(c.palette_colors(2).unwrap()[0].to_hex(), "#060504FF");
        assert!(c.dark_on_light(1));
        assert!(c.light_on_dark(2));
    }
}
