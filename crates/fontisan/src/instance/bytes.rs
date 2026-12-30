//! Bounds-checked big-endian reads. Ruby would raise `NoMethodError` on a nil
//! slice; here a truncated table is a typed error.

use crate::convert::{ConvertError, ERROR_CLASS};

pub(crate) type R<T> = Result<T, ConvertError>;

pub(crate) fn bad() -> ConvertError {
    ConvertError::new(
        ERROR_CLASS,
        "Static instancing: truncated or malformed table",
    )
}

/// `Fontisan::CorruptedTableError` as the Ruby BinaryHelpers raise it.
pub(crate) const CORRUPTED_CLASS: &str = "Fontisan::CorruptedTableError";

pub(crate) fn corrupted(msg: impl Into<String>) -> ConvertError {
    ConvertError::new(CORRUPTED_CLASS, msg)
}

pub(crate) fn table_end(pos: usize) -> ConvertError {
    corrupted(format!("Unexpected end of table at {pos}"))
}

/// Ruby `BinaryHelpers.u16`: "Unexpected end of table at #{pos}" on a short read.
pub(crate) fn bu16(d: &[u8], pos: usize) -> R<u16> {
    let b = pos.checked_add(2).and_then(|e| d.get(pos..e));
    match b {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => Err(table_end(pos)),
    }
}

pub(crate) fn bi16(d: &[u8], pos: usize) -> R<i16> {
    Ok(bu16(d, pos)? as i16)
}

pub(crate) fn bu32(d: &[u8], pos: usize) -> R<u32> {
    let b = pos.checked_add(4).and_then(|e| d.get(pos..e));
    match b {
        Some(b) => Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        None => Err(table_end(pos)),
    }
}

pub(crate) fn bf2dot14(d: &[u8], pos: usize) -> R<f64> {
    Ok(f64::from(bi16(d, pos)?) / 16384.0)
}

/// Ruby `BinaryHelpers.bytes`: the slice or "Unexpected end of table at #{pos}".
pub(crate) fn bbytes(d: &[u8], pos: usize, len: usize) -> R<&[u8]> {
    let end = pos.checked_add(len).ok_or_else(|| table_end(pos))?;
    d.get(pos..end).ok_or_else(|| table_end(pos))
}

pub(crate) fn clamp_i16(value: i64) -> i64 {
    value.clamp(-32_768, 32_767)
}

pub(crate) fn clamp_u16(value: i64) -> i64 {
    value.clamp(0, 65_535)
}

/// Ruby `BinaryHelpers.ot_round`.
pub(crate) fn ot_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

pub(crate) fn class_def_length(d: &[u8], pos: usize) -> R<usize> {
    match bu16(d, pos)? {
        1 => Ok(6 + usize::from(bu16(d, pos + 2)?) * 2),
        2 => Ok(4 + usize::from(bu16(d, pos + 2)?) * 6),
        _ => Err(corrupted("Unsupported ClassDef format")),
    }
}

pub(crate) fn coverage_length(d: &[u8], pos: usize) -> R<usize> {
    match bu16(d, pos)? {
        1 => Ok(4 + usize::from(bu16(d, pos + 2)?) * 2),
        2 => Ok(4 + usize::from(bu16(d, pos + 2)?) * 6),
        _ => Err(corrupted("Unsupported Coverage format")),
    }
}

pub(crate) fn byte_at(d: &[u8], pos: usize) -> R<u8> {
    d.get(pos).copied().ok_or_else(|| table_end(pos))
}

pub(crate) fn sl(d: &[u8], pos: usize, len: usize) -> R<&[u8]> {
    let end = pos.checked_add(len).ok_or_else(bad)?;
    d.get(pos..end).ok_or_else(bad)
}

pub(crate) fn u8_(d: &[u8], pos: usize) -> R<u8> {
    d.get(pos).copied().ok_or_else(bad)
}

pub(crate) fn u16_(d: &[u8], pos: usize) -> R<u16> {
    let b = sl(d, pos, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn i16_(d: &[u8], pos: usize) -> R<i16> {
    Ok(u16_(d, pos)? as i16)
}

pub(crate) fn u32_(d: &[u8], pos: usize) -> R<u32> {
    let b = sl(d, pos, 4)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn i32_(d: &[u8], pos: usize) -> R<i32> {
    Ok(u32_(d, pos)? as i32)
}

/// Ruby `Float#to_s`: `Infinity`, `-Infinity`, `NaN`, fixed notation for decimal
/// exponents in -4..16, otherwise `d.ddde+XX` with at least two exponent digits.
pub(crate) fn rb_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity" } else { "Infinity" }.into();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    // `{:e}` is the shortest round-trip digits, like Ruby's.
    let sci = format!("{v:e}");
    let (mant, exp) = sci.split_once('e').expect("exponent form");
    let exp: i32 = exp.parse().expect("exponent");
    let decpt = exp + 1;
    if (-3..=16).contains(&decpt) {
        let fixed = format!("{v}");
        if fixed.contains('.') {
            fixed
        } else {
            format!("{fixed}.0")
        }
    } else {
        let mant = if mant.contains('.') {
            mant.to_string()
        } else {
            format!("{mant}.0")
        };
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mant}e{sign}{:02}", exp.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::rb_float;

    #[test]
    fn rb_float_matches_ruby_to_s() {
        for (v, want) in [
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (f64::NAN, "NaN"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (700.0, "700.0"),
            (489.59, "489.59"),
            (1e15, "1000000000000000.0"),
            (1e16, "1.0e+16"),
            (1e-4, "0.0001"),
            (1e-5, "1.0e-05"),
            (1.5e300, "1.5e+300"),
            (-2.5e-7, "-2.5e-07"),
            (1e9, "1000000000.0"),
        ] {
            assert_eq!(rb_float(v), want, "{v:?}");
        }
    }
}
