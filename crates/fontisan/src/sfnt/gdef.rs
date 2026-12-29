//! `GDEF` (Glyph Definition): the header, glyph/attach/ligature/mark-class
//! definition tables and mark glyph sets, typed.
//!
//! No Ruby `Tables::Gdef` exists; the Ruby reference reads GDEF only through
//! `Fontisan::Tables::Gpos::GlyphFilter`, whose header accept list (major 1,
//! minor 0/2/3), `Coverage` / `ClassDefinition` validations and messages are
//! mirrored here (`ErrorClass::CorruptedTable`). The Item Variation Store
//! offset of a 1.3 header is kept as a typed field (its store is not modelled).
use super::cursor::Cursor;
use super::error::{Error, ErrorClass};
use super::font::Font;

fn bad(message: impl Into<String>) -> Error {
    Error::new(ErrorClass::CorruptedTable, message)
}

/// A `Coverage` table (formats 1 and 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coverage {
    Format1 { glyphs: Vec<u16> },
    Format2 { ranges: Vec<(u16, u16, u16)> },
}

impl Default for Coverage {
    fn default() -> Self {
        Self::Format1 { glyphs: Vec::new() }
    }
}

impl Coverage {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        match c.u16().map_err(|_| bad("Truncated GDEF data"))? {
            1 => {
                let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
                let run = c.bytes(count * 2).map_err(|_| bad("Truncated GDEF data"))?;
                let glyphs: Vec<u16> = run
                    .chunks_exact(2)
                    .map(|b| u16::from_be_bytes([b[0], b[1]]))
                    .collect();
                if glyphs.windows(2).any(|w| w[0] >= w[1]) {
                    return Err(bad("Unsorted or duplicate GDEF glyph IDs"));
                }
                Ok(Self::Format1 { glyphs })
            }
            2 => {
                let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
                let run = c.bytes(count * 6).map_err(|_| bad("Truncated GDEF data"))?;
                let ranges: Vec<(u16, u16, u16)> = run
                    .chunks_exact(6)
                    .map(|b| {
                        (
                            u16::from_be_bytes([b[0], b[1]]),
                            u16::from_be_bytes([b[2], b[3]]),
                            u16::from_be_bytes([b[4], b[5]]),
                        )
                    })
                    .collect();
                let mut previous: Option<u16> = None;
                let mut size: u32 = 0;
                for &(first, last, index) in &ranges {
                    let valid = first <= last
                        && u32::from(index) == size
                        && previous.is_none_or(|p| first > p);
                    if !valid {
                        return Err(bad("Invalid GDEF coverage range"));
                    }
                    size += u32::from(last - first) + 1;
                    previous = Some(last);
                }
                Ok(Self::Format2 { ranges })
            }
            other => Err(bad(format!("Unsupported Coverage format {other}"))),
        }
    }

    pub fn contains(&self, glyph: u16) -> bool {
        match self {
            Self::Format1 { glyphs } => glyphs.binary_search(&glyph).is_ok(),
            Self::Format2 { ranges } => ranges
                .iter()
                .any(|&(first, last, _)| (first..=last).contains(&glyph)),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Format1 { glyphs } => glyphs.len(),
            Self::Format2 { ranges } => ranges
                .iter()
                .map(|&(first, last, _)| usize::from(last - first) + 1)
                .sum(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A `ClassDef` table: the class values of glyphs (formats 1 and 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassDef {
    Format1 {
        start_glyph_id: u16,
        classes: Vec<u16>,
    },
    Format2 {
        ranges: Vec<(u16, u16, u16)>,
    },
}

impl ClassDef {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        match c.u16().map_err(|_| bad("Truncated GDEF data"))? {
            1 => {
                let start_glyph_id = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
                let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
                if usize::from(start_glyph_id) + count > 65536 {
                    return Err(bad("Invalid GDEF class definition"));
                }
                let run = c.bytes(count * 2).map_err(|_| bad("Truncated GDEF data"))?;
                Ok(Self::Format1 {
                    start_glyph_id,
                    classes: run
                        .chunks_exact(2)
                        .map(|b| u16::from_be_bytes([b[0], b[1]]))
                        .collect(),
                })
            }
            2 => {
                let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
                let run = c.bytes(count * 6).map_err(|_| bad("Truncated GDEF data"))?;
                let ranges: Vec<(u16, u16, u16)> = run
                    .chunks_exact(6)
                    .map(|b| {
                        (
                            u16::from_be_bytes([b[0], b[1]]),
                            u16::from_be_bytes([b[2], b[3]]),
                            u16::from_be_bytes([b[4], b[5]]),
                        )
                    })
                    .collect();
                let mut previous: Option<u16> = None;
                for &(first, last, _) in &ranges {
                    if first > last || previous.is_some_and(|p| first <= p) {
                        return Err(bad("Invalid GDEF class definition"));
                    }
                    previous = Some(last);
                }
                Ok(Self::Format2 { ranges })
            }
            other => Err(bad(format!("Unsupported ClassDef format {other}"))),
        }
    }

    /// Every defined `(glyph, class)` pair, in ascending glyph order.
    pub fn entries(&self) -> Vec<(u16, u16)> {
        match self {
            Self::Format1 {
                start_glyph_id,
                classes,
            } => classes
                .iter()
                .enumerate()
                .map(|(i, &class)| (start_glyph_id + i as u16, class))
                .collect(),
            Self::Format2 { ranges } => ranges
                .iter()
                .flat_map(|&(first, last, class)| (first..=last).map(move |g| (g, class)))
                .collect(),
        }
    }

    /// `ClassDefinition#[]`: the class of `glyph` (0 when unlisted).
    pub fn class_of(&self, glyph: u16) -> u16 {
        match self {
            Self::Format1 {
                start_glyph_id,
                classes,
            } => {
                let index = glyph.checked_sub(*start_glyph_id).map(usize::from);
                index.and_then(|i| classes.get(i).copied()).unwrap_or(0)
            }
            Self::Format2 { ranges } => ranges
                .iter()
                .find(|&&(first, last, _)| (first..=last).contains(&glyph))
                .map(|&(_, _, class)| class)
                .unwrap_or(0),
        }
    }

    /// The maximum class value in the table (`ClassDefinition#maximum`).
    pub fn maximum(&self) -> u16 {
        match self {
            Self::Format1 { classes, .. } => classes.iter().copied().max().unwrap_or(0),
            Self::Format2 { ranges } => ranges.iter().map(|r| r.2).max().unwrap_or(0),
        }
    }
}

/// One `AttachPoint` table: the contour point indices to attach to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachPoint {
    pub point_indices: Vec<u16>,
}

/// The `AttachList` table: coverage and one AttachPoint per covered glyph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachList {
    pub coverage: Coverage,
    pub attach_points: Vec<Option<AttachPoint>>,
}

/// One `CaretValue` table (formats 1-3; unknown formats keep the format tag).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaretValue {
    Format1 {
        coordinate: i16,
    },
    Format2 {
        caret_value_point_index: u16,
    },
    Format3 {
        coordinate: i16,
        device_table_offset: u16,
    },
    Unsupported(u16),
}

/// One `LigGlyph` table: its caret values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LigGlyph {
    pub caret_values: Vec<CaretValue>,
}

/// The `LigCaretList` table: coverage and one LigGlyph per covered ligature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LigCaretList {
    pub coverage: Coverage,
    pub lig_glyphs: Vec<Option<LigGlyph>>,
}

/// The `MarkGlyphSetsDef` table (format 1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkGlyphSets {
    pub coverage_sets: Vec<Coverage>,
}

impl MarkGlyphSets {
    fn parse(data: &[u8], offset: usize) -> Result<Self, Error> {
        let mut c = Cursor::new(data, offset);
        let format = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
        if format != 1 {
            return Err(bad("Unsupported GDEF mark glyph sets format"));
        }
        let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
        let mut offsets = Vec::with_capacity(count);
        for _ in 0..count {
            offsets.push(c.u32().map_err(|_| bad("Truncated GDEF data"))?);
        }
        let mut coverage_sets = Vec::with_capacity(count);
        for off in offsets {
            let at = offset
                .checked_add(usize::try_from(off).map_err(|_| bad("Invalid GDEF offset"))?)
                .ok_or_else(|| bad("Invalid GDEF offset"))?;
            coverage_sets.push(Coverage::parse(
                data.get(at..).ok_or_else(|| bad("Truncated GDEF data"))?,
            )?);
        }
        Ok(Self { coverage_sets })
    }
}

/// The typed `GDEF` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gdef {
    pub major_version: u16,
    pub minor_version: u16,
    pub glyph_class_def_offset: u16,
    pub attach_list_offset: u16,
    pub lig_caret_list_offset: u16,
    pub mark_attach_class_def_offset: u16,
    pub mark_glyph_sets_def_offset: Option<u16>,
    pub item_var_store_offset: Option<u32>,
    pub glyph_class_def: Option<ClassDef>,
    pub attach_list: Option<AttachList>,
    pub lig_caret_list: Option<LigCaretList>,
    pub mark_attach_class_def: Option<ClassDef>,
    pub mark_glyph_sets: Option<MarkGlyphSets>,
}

fn at(data: &[u8], offset: u16) -> Result<&[u8], Error> {
    if offset == 0 {
        return Err(bad("Invalid GDEF offset 0"));
    }
    data.get(usize::from(offset)..)
        .ok_or_else(|| bad("Truncated GDEF data"))
}

fn parse_attach_list(data: &[u8], offset: u16) -> Result<AttachList, Error> {
    let d = at(data, offset)?;
    let mut c = Cursor::new(d, 0);
    let coverage_offset = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    let mut offsets = Vec::with_capacity(count);
    for _ in 0..count {
        offsets.push(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    }
    let coverage = Coverage::parse(
        d.get(coverage_offset..)
            .ok_or_else(|| bad("Truncated GDEF data"))?,
    )?;
    let mut attach_points = Vec::with_capacity(count);
    for off in offsets {
        if off == 0 {
            attach_points.push(None);
            continue;
        }
        let Some(point_data) = d.get(usize::from(off)..) else {
            attach_points.push(None);
            continue;
        };
        let mut pc = Cursor::new(point_data, 0);
        let point_count = usize::from(pc.u16().map_err(|_| bad("Truncated GDEF data"))?);
        let run = pc
            .bytes(point_count * 2)
            .map_err(|_| bad("Truncated GDEF data"))?;
        attach_points.push(Some(AttachPoint {
            point_indices: run
                .chunks_exact(2)
                .map(|b| u16::from_be_bytes([b[0], b[1]]))
                .collect(),
        }));
    }
    Ok(AttachList {
        coverage,
        attach_points,
    })
}

fn parse_caret_value(d: &[u8], offset: u16) -> Result<Option<CaretValue>, Error> {
    if offset == 0 {
        return Ok(None);
    }
    let Some(data) = d.get(usize::from(offset)..) else {
        return Ok(None);
    };
    let mut c = Cursor::new(data, 0);
    let format = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
    let value = match format {
        1 => CaretValue::Format1 {
            coordinate: c.i16().map_err(|_| bad("Truncated GDEF data"))?,
        },
        2 => CaretValue::Format2 {
            caret_value_point_index: c.u16().map_err(|_| bad("Truncated GDEF data"))?,
        },
        3 => CaretValue::Format3 {
            coordinate: c.i16().map_err(|_| bad("Truncated GDEF data"))?,
            device_table_offset: c.u16().map_err(|_| bad("Truncated GDEF data"))?,
        },
        other => CaretValue::Unsupported(other),
    };
    Ok(Some(value))
}

fn parse_lig_caret_list(data: &[u8], offset: u16) -> Result<LigCaretList, Error> {
    let d = at(data, offset)?;
    let mut c = Cursor::new(d, 0);
    let coverage_offset = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    let count = usize::from(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    let mut offsets = Vec::with_capacity(count);
    for _ in 0..count {
        offsets.push(c.u16().map_err(|_| bad("Truncated GDEF data"))?);
    }
    let coverage = Coverage::parse(
        d.get(coverage_offset..)
            .ok_or_else(|| bad("Truncated GDEF data"))?,
    )?;
    let mut lig_glyphs = Vec::with_capacity(count);
    for off in offsets {
        if off == 0 {
            lig_glyphs.push(None);
            continue;
        }
        let Some(glyph_data) = d.get(usize::from(off)..) else {
            lig_glyphs.push(None);
            continue;
        };
        let mut gc = Cursor::new(glyph_data, 0);
        let caret_count = usize::from(gc.u16().map_err(|_| bad("Truncated GDEF data"))?);
        let mut caret_offsets = Vec::with_capacity(caret_count);
        for _ in 0..caret_count {
            caret_offsets.push(gc.u16().map_err(|_| bad("Truncated GDEF data"))?);
        }
        let mut caret_values = Vec::with_capacity(caret_count);
        for co in caret_offsets {
            caret_values.push(parse_caret_value(glyph_data, co)?);
        }
        lig_glyphs.push(Some(LigGlyph {
            caret_values: caret_values.into_iter().flatten().collect(),
        }));
    }
    Ok(LigCaretList {
        coverage,
        lig_glyphs,
    })
}

impl Gdef {
    /// Parse a `GDEF` table body.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let major_version = c.u16().map_err(|_| bad("Unsupported GDEF version"))?;
        let minor_version = c.u16().map_err(|_| bad("Unsupported GDEF version"))?;
        if major_version != 1 || !matches!(minor_version, 0 | 2 | 3) {
            return Err(bad("Unsupported GDEF version"));
        }
        let glyph_class_def_offset = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
        let attach_list_offset = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
        let lig_caret_list_offset = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
        let mark_attach_class_def_offset = c.u16().map_err(|_| bad("Truncated GDEF data"))?;
        let mark_glyph_sets_def_offset = if minor_version >= 2 {
            Some(c.u16().map_err(|_| bad("Truncated GDEF data"))?)
        } else {
            None
        };
        let item_var_store_offset = if minor_version >= 3 {
            Some(c.u32().map_err(|_| bad("Truncated GDEF data"))?)
        } else {
            None
        };
        let glyph_class_def = if glyph_class_def_offset != 0 {
            let def = ClassDef::parse(at(data, glyph_class_def_offset)?)?;
            if def.maximum() > 4 {
                return Err(bad("Invalid GDEF glyph class"));
            }
            Some(def)
        } else {
            None
        };
        let attach_list = if attach_list_offset != 0 {
            Some(parse_attach_list(data, attach_list_offset)?)
        } else {
            None
        };
        let lig_caret_list = if lig_caret_list_offset != 0 {
            Some(parse_lig_caret_list(data, lig_caret_list_offset)?)
        } else {
            None
        };
        let mark_attach_class_def = if mark_attach_class_def_offset != 0 {
            Some(ClassDef::parse(at(data, mark_attach_class_def_offset)?)?)
        } else {
            None
        };
        let mark_glyph_sets = match mark_glyph_sets_def_offset {
            Some(off) if off != 0 => Some(MarkGlyphSets::parse(data, usize::from(off))?),
            _ => None,
        };
        Ok(Self {
            major_version,
            minor_version,
            glyph_class_def_offset,
            attach_list_offset,
            lig_caret_list_offset,
            mark_attach_class_def_offset,
            mark_glyph_sets_def_offset,
            item_var_store_offset,
            glyph_class_def,
            attach_list,
            lig_caret_list,
            mark_attach_class_def,
            mark_glyph_sets,
        })
    }
}

impl Font<'_> {
    /// `font.table("GDEF")`: the typed glyph definition table, `None` when
    /// absent or its data is not readable.
    pub fn gdef(&self) -> Result<Option<Gdef>, Error> {
        self.parsed("GDEF", Gdef::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_def_formats_and_coverage() {
        // Format 1: start 2, classes [1, 3]
        let cd = ClassDef::parse(&[0, 1, 0, 2, 0, 2, 0, 1, 0, 3]).unwrap();
        assert_eq!(cd.class_of(1), 0);
        assert_eq!(cd.class_of(2), 1);
        assert_eq!(cd.class_of(3), 3);
        assert_eq!(cd.maximum(), 3);
        // Format 2: ranges (2..=3 -> 1), (5..=5 -> 2)
        let cd = ClassDef::parse(&[0, 2, 0, 2, 0, 2, 0, 3, 0, 1, 0, 5, 0, 5, 0, 2]).unwrap();
        assert_eq!(cd.class_of(3), 1);
        assert_eq!(cd.class_of(4), 0);
        assert_eq!(cd.class_of(5), 2);
        assert_eq!(cd.maximum(), 2);

        let cov = Coverage::parse(&[0, 1, 0, 3, 0, 1, 0, 4, 0, 9]).unwrap();
        assert!(cov.contains(4));
        assert!(!cov.contains(2));
        assert_eq!(cov.len(), 3);
        // Unsorted format 1
        assert!(Coverage::parse(&[0, 1, 0, 2, 0, 4, 0, 4]).is_err());
    }

    #[test]
    fn parses_minor_version_2_with_mark_glyph_sets() {
        // header 14 bytes; class def at 14 (format1 start 0 classes [1]);
        // mark sets at 22: format 1, count 1, coverage offset 12:
        // coverage format 1, count 1, glyph 7.
        let mut d = Vec::new();
        d.extend(1u16.to_be_bytes());
        d.extend(2u16.to_be_bytes());
        d.extend(14u16.to_be_bytes()); // glyphClassDef
        d.extend(0u16.to_be_bytes()); // attach
        d.extend(0u16.to_be_bytes()); // lig
        d.extend(0u16.to_be_bytes()); // mark attach
        d.extend(22u16.to_be_bytes()); // mark glyph sets
        d.extend([0, 1, 0, 0, 0, 1, 0, 1]); // classdef: format1 start0 count1 class1
        d.extend([0, 1, 0, 1, 0, 0, 0, 8]); // mark sets: fmt1 count1 off8
        d.extend([0, 1, 0, 1, 0, 7]); // coverage: fmt1 count1 glyph7
        let g = Gdef::parse(&d).unwrap();
        assert_eq!(g.minor_version, 2);
        assert_eq!(g.glyph_class_def.as_ref().unwrap().class_of(0), 1);
        let sets = g.mark_glyph_sets.unwrap();
        assert_eq!(sets.coverage_sets.len(), 1);
        assert!(sets.coverage_sets[0].contains(7));
        assert_eq!(g.item_var_store_offset, None);
    }

    #[test]
    fn rejects_unsupported_versions_and_bad_classes() {
        let e = Gdef::parse(&[0, 2, 0, 0]).unwrap_err();
        assert_eq!(e.message, "Unsupported GDEF version");
        // class 5 in glyph class def
        let mut d = Vec::new();
        d.extend(1u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(12u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend([0, 1, 0, 0, 0, 1, 0, 5]);
        let e = Gdef::parse(&d).unwrap_err();
        assert_eq!(e.message, "Invalid GDEF glyph class");
    }
}
