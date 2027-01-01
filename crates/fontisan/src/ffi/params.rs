//! Wire-format argument parsing shared by the stateless ops and the handle
//! ops. A stateless op's input is its parameter prefix followed by the font
//! bytes; the matching handle op receives only the prefix, because the handle
//! supplies the source bytes. Parsing them in one place keeps both paths'
//! validation and error messages identical.
use super::read_ops::{AUDIT_FLAG_FONTSPECTOR, AUDIT_FLAG_PROFILE, AUDIT_FLAG_VALIDATE};
use super::{FfiError, FontisanStatus};
use crate::sfnt::{Error, ErrorClass};

pub(super) fn bad(message: impl Into<String>) -> FfiError {
    FfiError::new(FontisanStatus::InvalidArgument, message)
}

fn be32(input: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([input[at], input[at + 1], input[at + 2], input[at + 3]])
}

/// The validation profile the audit flags select and the input after the
/// optional profile-name prefix. `None` = no checks.
pub(super) fn audit_profile(input: &[u8], flags: u32) -> Result<(Option<&str>, &[u8]), FfiError> {
    if flags & AUDIT_FLAG_PROFILE != 0 {
        let len = input
            .get(..4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| bad("audit profile prefix needs a 4-byte name length"))?;
        let end = 4usize
            .checked_add(len)
            .filter(|&e| e <= input.len())
            .ok_or_else(|| bad("audit profile name is truncated or not UTF-8"))?;
        let name = std::str::from_utf8(&input[4..end])
            .map_err(|_| bad("audit profile name is truncated or not UTF-8"))?;
        return Ok((Some(name), &input[end..]));
    }
    let profile = if flags & AUDIT_FLAG_FONTSPECTOR != 0 {
        Some("fontspector")
    } else if flags & AUDIT_FLAG_VALIDATE != 0 {
        Some("default")
    } else {
        None
    };
    Ok((profile, input))
}

/// `u32 BE name length, UTF-8 source file name`; returns the name and the bytes
/// after it (the font bytes statelessly, nothing from a handle).
pub(super) fn split_audit_name(input: &[u8]) -> Result<(&str, &[u8]), FfiError> {
    let len = input
        .get(..4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| bad("audit input needs a 4-byte source-name length"))?;
    let end = 4usize
        .checked_add(len)
        .filter(|&e| e <= input.len())
        .ok_or_else(|| bad("audit source name is truncated or not UTF-8"))?;
    let name = std::str::from_utf8(&input[4..end])
        .map_err(|_| bad("audit source name is truncated or not UTF-8"))?;
    Ok((name, &input[end..]))
}

/// `OP_CONVERT` / `OP_EXTRACT` prefix: 16 bytes (u32 BE target/index, u32 BE
/// source hint, i64 BE timestamp), then the remaining bytes.
pub(super) fn convert_prefix(
    input: &[u8],
) -> Result<(u32, crate::convert::SourceType, i64, &[u8]), FfiError> {
    if input.len() < 16 {
        return Err(bad("input is shorter than the 16-byte parameter prefix"));
    }
    let param = be32(input, 0);
    let source = crate::convert::SourceType::from_hint(be32(input, 4));
    let mut ts = [0u8; 8];
    ts.copy_from_slice(&input[8..16]);
    Ok((param, source, i64::from_be_bytes(ts), &input[16..]))
}

/// `OP_SUBSET` prefix: 16 bytes (u32 BE profile 0 pdf / 1 web / 2 minimal /
/// 3 full, u32 BE glyph count N, u32 BE retained axis count A, 4 reserved),
/// then N u32 BE glyph ids, then A 4-byte axis tags, then the remaining bytes.
/// An axes count of 0 is the ABI 3 shape (glyph ids then the font bytes).
type SubsetParams<'a> = (&'static str, Vec<u32>, Vec<Vec<u8>>, &'a [u8]);

pub(super) fn subset_params(input: &[u8]) -> Result<SubsetParams<'_>, FfiError> {
    if input.len() < 16 {
        return Err(bad("input is shorter than the 16-byte parameter prefix"));
    }
    let profile = match be32(input, 0) {
        0 => "pdf",
        1 => "web",
        2 => "minimal",
        3 => "full",
        p => return Err(bad(format!("unknown profile {p}"))),
    };
    let n = be32(input, 4) as usize;
    let ids_end = n
        .checked_mul(4)
        .and_then(|b| b.checked_add(16))
        .filter(|e| *e <= input.len())
        .ok_or_else(|| bad("glyph id list is longer than the input"))?;
    let gids: Vec<u32> = input[16..ids_end]
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let axis_count = be32(input, 8) as usize;
    let axes_end = axis_count
        .checked_mul(4)
        .and_then(|b| b.checked_add(ids_end))
        .filter(|e| *e <= input.len())
        .ok_or_else(|| bad("axis tag list is longer than the input"))?;
    let axes: Vec<Vec<u8>> = input[ids_end..axes_end]
        .chunks_exact(4)
        .map(|c| c.to_vec())
        .collect();
    Ok((profile, gids, axes, &input[axes_end..]))
}

/// `OP_GLYPH_IDS` prefix: u32 BE baseline length, UTF-8 basename, u32 BE
/// codepoint count, codepoints, then the remaining bytes.
pub(super) fn glyph_ids_params(input: &[u8]) -> Result<(String, Vec<u32>, &[u8]), FfiError> {
    if input.len() < 8 {
        return Err(bad("input is shorter than the 8-byte header"));
    }
    let name_len = be32(input, 0) as usize;
    let short_name = || bad("input is shorter than the basename header");
    let at = 4usize.checked_add(name_len).ok_or_else(short_name)?;
    let count_at = at
        .checked_add(4)
        .filter(|&v| v <= input.len())
        .ok_or_else(short_name)?;
    let name =
        String::from_utf8(input[4..at].to_vec()).map_err(|_| bad("basename is not UTF-8"))?;
    let n = be32(input, at) as usize;
    let cps_at = count_at;
    let cps_end = n
        .checked_mul(4)
        .and_then(|b| b.checked_add(cps_at))
        .filter(|e| *e <= input.len())
        .ok_or_else(|| bad("codepoint list is longer than the input"))?;
    let codepoints: Vec<u32> = input[cps_at..cps_end]
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok((name, codepoints, &input[cps_end..]))
}

/// One `OP_INSTANCE` coordinate: axis tag and user-space value.
pub(super) type AxisCoordinate = ([u8; 4], f64);

/// `OP_INSTANCE` prefix: u32 BE axis count N, N x (4-byte axis tag, i32 BE
/// 16.16 user value), then the remaining bytes.
pub(super) fn instance_params(input: &[u8]) -> Result<(Vec<AxisCoordinate>, &[u8]), FfiError> {
    let short = || bad("input is shorter than its axis list");
    let n = input.get(..4).ok_or_else(short)?;
    let n = u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize;
    let list_end = n
        .checked_mul(8)
        .and_then(|l| l.checked_add(4))
        .filter(|&e| e <= input.len())
        .ok_or_else(short)?;
    let coords = input[4..list_end]
        .chunks_exact(8)
        .map(|c| {
            let raw = i32::from_be_bytes([c[4], c[5], c[6], c[7]]);
            ([c[0], c[1], c[2], c[3]], f64::from(raw) / 65536.0)
        })
        .collect();
    Ok((coords, &input[list_end..]))
}

/// `OP_IFT_ENCODE` parameters: options header, base and segment code points,
/// then the font bytes.
pub(super) type IftEncodeParams<'a> = (Option<u8>, Option<u8>, Vec<u32>, Vec<Vec<u32>>, &'a [u8]);

/// `OP_IFT_ENCODE` prefix: 8 bytes (`u8` Brotli quality where 0 means the
/// encoder default, `u8` patch format where 0 means 2 = Table Keyed partial
/// invalidation, 6 reserved bytes that must be 0), then `u32 BE base count`,
/// base code points (`u32 BE` each), `u32 BE segment count`, and for each
/// segment `u32 BE count` followed by its code points; the remaining bytes are
/// the font.
pub(super) fn ift_encode_params(input: &[u8]) -> Result<IftEncodeParams<'_>, FfiError> {
    if input.len() < 8 {
        return Err(bad("IFT encode input needs an 8-byte options header"));
    }
    let quality = if input[0] == 0 {
        None
    } else {
        if input[0] > 11 {
            return Err(bad(format!(
                "IFT brotli quality {} is outside 0..=11",
                input[0]
            )));
        }
        Some(input[0])
    };
    let format = match input[1] {
        0 => None,
        1 => Some(1u8),
        2 => Some(2u8),
        f => {
            return Err(bad(format!(
                "IFT encode patch format {f} is not a table keyed format"
            )));
        }
    };
    if input[2..8].iter().any(|&b| b != 0) {
        return Err(bad("IFT encode reserved header bytes must be 0"));
    }
    let read_codepoints = |at: &mut usize| -> Result<Vec<u32>, FfiError> {
        let n = input
            .get(*at..*at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| bad("IFT encode codepoint list is truncated"))?;
        let start = *at + 4;
        let end = start
            .checked_add(
                n.checked_mul(4)
                    .ok_or_else(|| bad("IFT encode codepoint count overflow"))?,
            )
            .filter(|&e| e <= input.len())
            .ok_or_else(|| bad("IFT encode codepoint list is longer than the input"))?;
        let cps = input[start..end]
            .chunks_exact(4)
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        *at = end;
        Ok(cps)
    };
    let mut at = 8usize;
    let base = read_codepoints(&mut at)?;
    let segment_count = input
        .get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| bad("IFT encode segment count is truncated"))?;
    at += 4;
    if segment_count > 1024 {
        return Err(bad(format!(
            "IFT encode segment count {segment_count} is unreasonably large"
        )));
    }
    let mut segments = Vec::with_capacity(segment_count);
    for _ in 0..segment_count {
        segments.push(read_codepoints(&mut at)?);
    }
    Ok((quality, format, base, segments, &input[at..]))
}

/// `OP_IFT_APPLY` parameters: format code, compatibility ID, patch URL, patch
/// bytes and the base font bytes.
pub(super) type IftApplyParams<'a> = (u8, [u8; 16], &'a str, &'a [u8], &'a [u8]);

/// `OP_IFT_APPLY` prefix: `u32 BE` patch format (1, 2 or 3), 16-byte
/// compatibility ID, `u32 BE` URL length + UTF-8 URL, `u32 BE` patch length +
/// patch bytes; the remaining bytes are the base font.
pub(super) fn ift_apply_params(input: &[u8]) -> Result<IftApplyParams<'_>, FfiError> {
    if input.len() < 4 + 16 + 4 {
        return Err(bad("IFT apply input needs a 24-byte header before the URL"));
    }
    let format = match be32(input, 0) {
        1 => 1u8,
        2 => 2u8,
        3 => 3u8,
        f => return Err(bad(format!("unknown IFT patch format {f}"))),
    };
    let mut compatibility_id = [0u8; 16];
    compatibility_id.copy_from_slice(&input[4..20]);
    let url_len = be32(input, 20) as usize;
    let url_end = 24usize
        .checked_add(url_len)
        .filter(|&e| e <= input.len())
        .ok_or_else(|| bad("IFT apply patch URL is longer than the input"))?;
    let url = std::str::from_utf8(&input[24..url_end])
        .map_err(|_| bad("IFT apply patch URL is not UTF-8"))?;
    let patch_len = input
        .get(url_end..url_end + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| bad("IFT apply patch length is truncated"))?;
    let patch_start = url_end + 4;
    let patch_end = patch_start
        .checked_add(patch_len)
        .filter(|&e| e <= input.len())
        .ok_or_else(|| bad("IFT apply patch bytes are longer than the input"))?;
    Ok((
        format,
        compatibility_id,
        url,
        &input[patch_start..patch_end],
        &input[patch_end..],
    ))
}

/// The error surface of a failed audit (stateless or handle): Unsupported
/// keeps its status, everything else is the Ruby command error JSON.
pub(super) fn audit_failure(e: &Error, stage: crate::audit::Stage) -> FfiError {
    if e.class == ErrorClass::Unsupported {
        return FfiError::new(FontisanStatus::Unsupported, e.to_string());
    }
    FfiError::new(
        FontisanStatus::ReadFailed,
        crate::audit::command_error_json(e, stage).render(),
    )
    .with_kind(e.kind())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(profile: u32, count: u32, axes: u32, reserved: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&profile.to_be_bytes());
        v.extend_from_slice(&count.to_be_bytes());
        v.extend_from_slice(&axes.to_be_bytes());
        v.extend_from_slice(&reserved.to_be_bytes());
        v
    }

    #[test]
    fn subset_params_reads_legacy_and_axes_payloads() {
        let mut legacy = prefix(1, 2, 0, 0);
        legacy.extend_from_slice(&10u32.to_be_bytes());
        legacy.extend_from_slice(&20u32.to_be_bytes());
        legacy.extend_from_slice(&[9, 8, 7]);
        let (profile, gids, axes, rest) = subset_params(&legacy).unwrap();
        assert_eq!(profile, "web");
        assert_eq!(gids, vec![10, 20]);
        assert!(axes.is_empty());
        assert_eq!(rest, &[9, 8, 7]);

        let mut with_axes = prefix(3, 1, 2, 0);
        with_axes.extend_from_slice(&5u32.to_be_bytes());
        with_axes.extend_from_slice(b"wghtwdth");
        with_axes.extend_from_slice(&[1, 2, 3]);
        let (profile, gids, axes, rest) = subset_params(&with_axes).unwrap();
        assert_eq!(profile, "full");
        assert_eq!(gids, vec![5]);
        assert_eq!(axes, vec![b"wght".to_vec(), b"wdth".to_vec()]);
        assert_eq!(rest, &[1, 2, 3]);

        assert_eq!(
            subset_params(&[0; 15]).unwrap_err().message,
            "input is shorter than the 16-byte parameter prefix"
        );
        let short_axes = prefix(1, 0, 2, 0);
        assert_eq!(
            subset_params(&short_axes).unwrap_err().message,
            "axis tag list is longer than the input"
        );
        let long_gids = prefix(1, 2, 0, 0);
        assert_eq!(
            subset_params(&long_gids).unwrap_err().message,
            "glyph id list is longer than the input"
        );
        let bad_profile = prefix(9, 0, 0, 0);
        assert_eq!(
            subset_params(&bad_profile).unwrap_err().message,
            "unknown profile 9"
        );
    }
}
