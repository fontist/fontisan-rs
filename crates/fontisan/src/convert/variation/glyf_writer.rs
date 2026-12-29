//! TrueType simple-glyph writer (`Variation::Conversion::TrueTypeGlyphWriter`):
//! encodes exact point lists into glyf and long loca tables.

pub(crate) struct Glyph {
    pub x: Vec<i64>,
    pub y: Vec<i64>,
    pub on_curve: Vec<bool>,
    pub end_pts: Vec<usize>,
}

const ON_CURVE_POINT: u8 = 0x01;
const X_SHORT_VECTOR: u8 = 0x02;
const Y_SHORT_VECTOR: u8 = 0x04;
const REPEAT_FLAG: u8 = 0x08;
const X_IS_SAME_OR_POSITIVE_X_SHORT: u8 = 0x10;
const Y_IS_SAME_OR_POSITIVE_Y_SHORT: u8 = 0x20;

/// Build glyf and loca tables (long loca format, 1).
pub(crate) fn build_tables(glyphs: &[Glyph]) -> (Vec<u8>, Vec<u8>, i64) {
    let mut glyf = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    for glyph in glyphs {
        offsets.push(glyf.len());
        if glyph.x.is_empty() {
            continue;
        }
        let data = build_glyph(glyph);
        glyf.extend_from_slice(&data);
        let padding = (4 - (glyf.len() % 4)) % 4;
        if padding > 0 {
            glyf.resize(glyf.len() + padding, 0);
        }
    }
    offsets.push(glyf.len());
    let mut loca = Vec::with_capacity(offsets.len() * 4);
    for offset in offsets {
        loca.extend_from_slice(&(offset as u32).to_be_bytes());
    }
    (glyf, loca, 1)
}

fn build_glyph(glyph: &Glyph) -> Vec<u8> {
    let count = glyph.end_pts.len();
    let xs = &glyph.x;
    let ys = &glyph.y;
    let x_min = *xs.iter().min().unwrap();
    let x_max = *xs.iter().max().unwrap();
    let y_min = *ys.iter().min().unwrap();
    let y_max = *ys.iter().max().unwrap();

    let mut data = Vec::new();
    data.extend_from_slice(&(count as i16).to_be_bytes());
    for value in [x_min, y_min, x_max, y_max] {
        data.extend_from_slice(&(value as i16).to_be_bytes());
    }
    for end in &glyph.end_pts {
        data.extend_from_slice(&(*end as u16).to_be_bytes());
    }
    data.extend_from_slice(&0u16.to_be_bytes()); // instructionLength
    data.extend_from_slice(&encode_flags_and_coordinates(glyph));
    data
}

fn encode_flags_and_coordinates(glyph: &Glyph) -> Vec<u8> {
    let xs = &glyph.x;
    let ys = &glyph.y;
    let mut flags: Vec<u8> = Vec::new();
    let mut x_bytes = Vec::new();
    let mut y_bytes = Vec::new();
    let mut prev_x = 0i64;
    let mut prev_y = 0i64;

    for (index, &x) in xs.iter().enumerate() {
        let y = ys[index];
        let dx = x - prev_x;
        let dy = y - prev_y;
        let mut flag = if glyph.on_curve.get(index).copied().unwrap_or(false) {
            ON_CURVE_POINT
        } else {
            0
        };

        if dx == 0 {
            flag |= X_IS_SAME_OR_POSITIVE_X_SHORT;
        } else if (-255..=255).contains(&dx) {
            flag |= X_SHORT_VECTOR;
            if dx > 0 {
                flag |= X_IS_SAME_OR_POSITIVE_X_SHORT;
                x_bytes.push(dx as u8);
            } else {
                x_bytes.push((-dx) as u8);
            }
        } else {
            x_bytes.extend_from_slice(&(dx as i16).to_be_bytes());
        }

        if dy == 0 {
            flag |= Y_IS_SAME_OR_POSITIVE_Y_SHORT;
        } else if (-255..=255).contains(&dy) {
            flag |= Y_SHORT_VECTOR;
            if dy > 0 {
                flag |= Y_IS_SAME_OR_POSITIVE_Y_SHORT;
                y_bytes.push(dy as u8);
            } else {
                y_bytes.push((-dy) as u8);
            }
        } else {
            y_bytes.extend_from_slice(&(dy as i16).to_be_bytes());
        }

        flags.push(flag);
        prev_x = x;
        prev_y = y;
    }

    let mut out = compress_flags(&flags);
    out.extend_from_slice(&x_bytes);
    out.extend_from_slice(&y_bytes);
    out
}

fn compress_flags(flags: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut index = 0usize;
    while index < flags.len() {
        let flag = flags[index];
        let mut count = 1usize;
        while index + count < flags.len() && flags[index + count] == flag && count < 256 {
            count += 1;
        }
        if count > 1 {
            data.push(flag | REPEAT_FLAG);
            data.push((count - 1) as u8);
            index += count;
        } else {
            data.push(flag);
            index += 1;
        }
    }
    data
}
