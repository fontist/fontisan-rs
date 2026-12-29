//! glyf glyph ranges located through loca, as Ruby's `Tables::Loca` does it.
use crate::sfnt::error::{Error, ErrorClass};

fn corrupted(msg: String) -> Error {
    Error::new(ErrorClass::CorruptedTable, msg)
}

/// Parse loca for `num_glyphs` and slice `glyf`. A glyph whose range starts at
/// or past the end of `glyf` is empty and one running past it is cut short, like
/// Ruby's `byteslice(...) || ""`.
pub(super) fn glyphs<'a>(
    glyf: &'a [u8],
    loca: &[u8],
    index_to_loc_format: i16,
    num_glyphs: u16,
) -> Result<Vec<&'a [u8]>, Error> {
    if index_to_loc_format != 0 && index_to_loc_format != 1 {
        return Err(Error::new(
            ErrorClass::Argument,
            format!("indexToLocFormat must be 0 (short) or 1 (long), got: {index_to_loc_format}"),
        ));
    }
    if num_glyphs < 1 {
        return Err(Error::new(
            ErrorClass::Argument,
            format!("numGlyphs must be >= 1, got: {num_glyphs}"),
        ));
    }
    let count = usize::from(num_glyphs) + 1;
    let (width, kind, scale) = if index_to_loc_format == 0 {
        (2, "short", 2)
    } else {
        (4, "long", 1)
    };
    let mut offsets = Vec::with_capacity(count);
    for i in 0..count {
        let b = loca.get(i * width..(i + 1) * width).ok_or_else(|| {
            corrupted(format!("Insufficient data for {kind} offset at index {i}"))
        })?;
        let v = if width == 2 {
            u64::from(u16::from_be_bytes([b[0], b[1]]))
        } else {
            u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        offsets.push(v * scale);
    }
    for (i, w) in offsets.windows(2).enumerate() {
        if w[1] < w[0] {
            return Err(corrupted(format!(
                "Offsets are not monotonically increasing: offset[{i}]={}, offset[{}]={}",
                w[0],
                i + 1,
                w[1]
            )));
        }
    }
    Ok(offsets
        .windows(2)
        .map(|w| {
            let start = usize::try_from(w[0]).unwrap_or(usize::MAX);
            let len = usize::try_from(w[1] - w[0]).unwrap_or(usize::MAX);
            match glyf.get(start..) {
                Some(rest) => &rest[..len.min(rest.len())],
                None => &[][..],
            }
        })
        .collect())
}

/// `SimpleGlyph.parse` as far as hint extraction and validation need it:
/// returns the instruction stream after validating the header, contour ends,
/// flags and coordinate runs the way Ruby's parser does. The caller has
/// checked the 10-byte header and `numberOfContours >= 0`.
pub(super) fn instructions(glyph: &[u8], glyph_id: usize) -> Result<Vec<u8>, Error> {
    let num_contours = i16::from_be_bytes([glyph[0], glyph[1]]);
    if num_contours < 0 {
        return Err(corrupted(format!(
            "Simple glyph {glyph_id} has negative contour count: {num_contours}"
        )));
    }
    let contours = num_contours as usize;
    let mut p = 10usize;
    let mut ends: Vec<usize> = Vec::new();
    if contours > 0 {
        let raw = glyph.get(p..p + contours * 2).ok_or_else(|| {
            corrupted(format!(
                "Insufficient contour end data for simple glyph {glyph_id}"
            ))
        })?;
        ends = raw
            .chunks_exact(2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .collect();
        p += contours * 2;
    }
    let il_raw = glyph.get(p..p + 2).ok_or_else(|| {
        corrupted(format!(
            "Insufficient instruction length data for simple glyph {glyph_id}"
        ))
    })?;
    let ilen = usize::from(u16::from_be_bytes([il_raw[0], il_raw[1]]));
    p += 2;
    let instructions = if ilen > 0 {
        let data = glyph.get(p..p + ilen).ok_or_else(|| {
            corrupted(format!(
                "Insufficient instruction data for simple glyph {glyph_id}"
            ))
        })?;
        p += ilen;
        data.to_vec()
    } else {
        Vec::new()
    };
    if contours == 0 {
        return Ok(instructions);
    }
    let total = ends.last().copied().map_or(0, |e| e + 1);
    let mut flags: Vec<u8> = Vec::new();
    while flags.len() < total {
        let f = *glyph.get(p).ok_or_else(|| {
            corrupted(format!(
                "Insufficient flag data for simple glyph {glyph_id}"
            ))
        })?;
        p += 1;
        flags.push(f);
        if f & 0x08 != 0 {
            let repeat = *glyph.get(p).ok_or_else(|| {
                corrupted(format!(
                    "Missing repeat count for simple glyph {glyph_id}"
                ))
            })?;
            p += 1;
            for _ in 0..usize::from(repeat) {
                flags.push(f);
            }
        }
    }
    if flags.len() != total {
        return Err(corrupted(format!(
            "Flag count mismatch for simple glyph {glyph_id}: expected {total}, got {}",
            flags.len()
        )));
    }
    for (axis, short_flag, same_flag) in [("x", 0x02u8, 0x10u8), ("y", 0x04u8, 0x20u8)] {
        for (i, f) in flags.iter().enumerate() {
            let need = if f & short_flag != 0 {
                1
            } else if f & same_flag != 0 {
                0
            } else {
                2
            };
            if p + need > glyph.len() {
                return Err(corrupted(format!(
                    "Insufficient {axis} coordinate data for simple glyph {glyph_id} at point {i}"
                )));
            }
            p += need;
        }
    }
    if ends.windows(2).any(|w| w[1] <= w[0]) {
        return Err(corrupted(format!(
            "Invalid contour end points for simple glyph {glyph_id}: not monotonically increasing"
        )));
    }
    Ok(instructions)
}
