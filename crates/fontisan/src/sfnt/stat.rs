//! `STAT` (Style Attributes): the typed table — design axes, axis values and
//! the optional elided fallback name ID — sharing the byte layout of the
//! reference facade's `STAT` digest parser.
//!
//! There is no Ruby `Tables::Stat`; the digest parser in
//! `variations::digests` is the reference layout (axis records at
//! `designAxesOffset` with stride `designAxisSize`; axis-value formats 1–4).
//! A structure running past the table is `CorruptedTableError`.
use super::error::{Error, ErrorClass};
use super::font::Font;
use super::variations::{AxisValue, StatAxis};

/// The parsed `STAT` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub major_version: u16,
    pub minor_version: u16,
    pub design_axis_size: u16,
    pub design_axis_count: u16,
    pub design_axes_offset: u32,
    pub axis_value_count: u16,
    pub axis_value_offsets: u32,
    pub elided_fallback_name_id: Option<u16>,
    pub design_axes: Vec<StatAxis>,
    pub axis_values: Vec<AxisValue>,
}

fn truncated() -> Error {
    Error::new(ErrorClass::CorruptedTable, "STAT table is truncated")
}

fn u16_at(data: &[u8], off: usize) -> Result<u16, Error> {
    data.get(off..off + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(truncated)
}

fn u32_at(data: &[u8], off: usize) -> Result<u32, Error> {
    data.get(off..off + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(truncated)
}

impl Stat {
    /// Parse a `STAT` table body.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let digest = super::variations::stat_digest(data).map_err(|_| truncated())?;
        Ok(Self {
            major_version: digest.version.0,
            minor_version: digest.version.1,
            design_axis_size: u16_at(data, 4)?,
            design_axis_count: u16_at(data, 6)?,
            design_axes_offset: u32_at(data, 8)?,
            axis_value_count: u16_at(data, 12)?,
            axis_value_offsets: u32_at(data, 14)?,
            elided_fallback_name_id: digest.elided_fallback_name_id,
            design_axes: digest.axes,
            axis_values: digest.axis_values,
        })
    }
}

impl Font<'_> {
    /// `font.table("STAT")`: the typed style attributes table, `None` when
    /// absent or its data is not readable.
    pub fn stat(&self) -> Result<Option<Stat>, Error> {
        self.parsed("STAT", Stat::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat_bytes() -> Vec<u8> {
        // v1.1, axis size 8, 1 axis at 20, 1 axis value at 28 (offset 4).
        let mut d = Vec::new();
        d.extend(1u16.to_be_bytes());
        d.extend(1u16.to_be_bytes());
        d.extend(8u16.to_be_bytes());
        d.extend(1u16.to_be_bytes());
        d.extend(20u32.to_be_bytes());
        d.extend(1u16.to_be_bytes());
        d.extend(28u32.to_be_bytes());
        d.extend(2u16.to_be_bytes()); // elided fallback name id
        d.extend(*b"wght"); // axis record: tag
        d.extend(256u16.to_be_bytes()); // name id
        d.extend(0u16.to_be_bytes()); // ordering
        d.extend(2u16.to_be_bytes()); // axis value offset (relative to 28)
        d.extend(1u16.to_be_bytes()); // format 1
        d.extend(0u16.to_be_bytes()); // axis index
        d.extend(0u16.to_be_bytes()); // flags
        d.extend(257u16.to_be_bytes()); // value name id
        d.extend(400i32.to_be_bytes()); // value (Fixed)
        d
    }

    #[test]
    fn parses_axes_values_and_elided_fallback() {
        let s = Stat::parse(&stat_bytes()).unwrap();
        assert_eq!((s.major_version, s.minor_version), (1, 1));
        assert_eq!(s.design_axis_count, 1);
        assert_eq!(s.design_axes[0].tag, "wght");
        assert_eq!(s.design_axes[0].name_id, 256);
        assert_eq!(s.axis_value_count, 1);
        assert_eq!(s.elided_fallback_name_id, Some(2));
        assert_eq!(
            s.axis_values[0],
            AxisValue::Fixed {
                format: 1,
                axis_index: 0,
                flags: 0,
                value_name_id: 257,
                values: vec![("value", 400)],
            }
        );
    }

    #[test]
    fn truncation_is_corrupted_table() {
        let d = stat_bytes();
        let e = Stat::parse(&d[..10]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(e.message, "STAT table is truncated");
    }
}
