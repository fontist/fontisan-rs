//! Explicit hint-loss policy for cross-outline conversion (port of Ruby
//! `OutlineConverter#apply_hint_loss_policy`).
//!
//! TrueType bytecode (`fpgm`/`prep`/glyph instructions + CVT) and CFF
//! hintmask/cntrmask + Private DICT hint parameters cannot be represented in
//! the other outline format; conversion may approximate them at best.

use crate::convert::{ConvertError, HintLoss, Tables, HINT_LOSS_ERROR_CLASS};
use crate::sfnt::cff::{CffNumber, CffPrivateDict};
use crate::sfnt::{Cff, CffValue, Head, Maxp, OutlineKind, Outlines, cff2_hint_data, glyf_slices};

/// The source outline family Ruby's `OutlineConverter#detect_format` names:
/// CFF2 wins over CFF, which wins over glyf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutlineSource {
    Ttf,
    Otf,
    Cff2,
}

impl OutlineSource {
    pub(crate) fn upper(self) -> &'static str {
        match self {
            Self::Ttf => "TTF",
            Self::Otf => "OTF",
            Self::Cff2 => "CFF2",
        }
    }
}

fn find<'a>(tables: &'a Tables, tag: &str) -> Option<&'a [u8]> {
    tables
        .iter()
        .find(|(t, _)| t == tag.as_bytes())
        .map(|(_, d)| d.as_slice())
}

/// Ruby `OutlineConverter#detect_format`: CFF2, then CFF, then glyf.
pub(crate) fn source_format(tables: &Tables) -> Option<OutlineSource> {
    if find(tables, "CFF2").is_some() {
        Some(OutlineSource::Cff2)
    } else if find(tables, "CFF ").is_some() {
        Some(OutlineSource::Otf)
    } else if find(tables, "glyf").is_some() {
        Some(OutlineSource::Ttf)
    } else {
        None
    }
}

/// Enforce `policy` for a conversion from `source` to `target` (the target's
/// uppercase name, e.g. `"OTF"`). `Warn` writes Ruby's `Kernel.warn` line to
/// stderr; `Error` returns `Fontisan::HintLossError`.
pub(crate) fn apply_hint_loss_policy(
    tables: &Tables,
    source: OutlineSource,
    target: &str,
    policy: HintLoss,
) -> Result<(), ConvertError> {
    if policy == HintLoss::Ignore {
        return Ok(());
    }
    if !source_has_hints(tables, source) {
        return Ok(());
    }
    let message = format!(
        "conversion {} -> {target} cannot represent source hinting exactly; hinting information may be lost or approximated",
        source.upper()
    );
    match policy {
        HintLoss::Error => Err(ConvertError::new(HINT_LOSS_ERROR_CLASS, message)),
        HintLoss::Warn => {
            eprintln!("Warning: {message}");
            Ok(())
        }
        HintLoss::Ignore => Ok(()),
    }
}

fn source_has_hints(tables: &Tables, source: OutlineSource) -> bool {
    match source {
        OutlineSource::Ttf => truetype_hints_present(tables),
        OutlineSource::Otf => cff1_hints_present(tables),
        OutlineSource::Cff2 => cff2_hints_present(tables),
    }
}

fn truetype_hints_present(tables: &Tables) -> bool {
    if ["fpgm", "prep", "cvt "]
        .iter()
        .any(|tag| find(tables, tag).is_some_and(|raw| !raw.is_empty()))
    {
        return true;
    }
    let (Some(maxp_data), Some(glyf), Some(loca), Some(head_data)) = (
        find(tables, "maxp"),
        find(tables, "glyf"),
        find(tables, "loca"),
        find(tables, "head"),
    ) else {
        return false;
    };
    let Ok(maxp) = Maxp::parse(maxp_data) else {
        return false;
    };
    let Ok(head) = Head::parse(head_data) else {
        return false;
    };
    let Ok(glyphs) = glyf_slices(glyf, loca, head.index_to_loc_format, maxp.num_glyphs) else {
        return false;
    };
    let outlines = Outlines {
        kind: OutlineKind::Glyf,
        glyphs,
        cff: None,
    };
    for gid in 0..usize::from(maxp.num_glyphs) {
        match outlines.glyf_instructions(gid) {
            Ok(bytes) => {
                if !bytes.is_empty() {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
    false
}

fn cff_private_hints(private: Option<&CffPrivateDict>) -> bool {
    let Some(private) = private else {
        return false;
    };
    for op in [
        6u16,     // blue_values
        7,        // other_blues
        8,        // family_blues
        9,        // family_other_blues
        10,       // std_hw
        11,       // std_vw
        0x0C0C,   // stem_snap_h
        0x0C0D,   // stem_snap_v
        0x0C09,   // blue_scale
        0x0C0A,   // blue_shift
        0x0C0B,   // blue_fuzz
    ] {
        match private.get(op) {
            Some(CffValue::Array(values)) => {
                if !values.is_empty() {
                    return true;
                }
            }
            Some(CffValue::Scalar(_)) => return true,
            None => {}
        }
    }
    false
}

fn cff1_hints_present(tables: &Tables) -> bool {
    let Some(raw) = find(tables, "CFF ") else {
        return false;
    };
    if raw.is_empty() {
        return false;
    }
    let Ok(cff) = Cff::parse(raw) else {
        return false;
    };
    // Ruby `cff.private_dict(0)`.
    let info = cff.top_dicts().get(0).and_then(|top| top.get(18));
    let private = match info {
        None => None,
        Some(CffValue::Array(values)) if values.len() >= 2 => {
            let (Some(CffNumber::Int(size)), Some(CffNumber::Int(offset))) =
                (values.first().copied(), values.get(1).copied())
            else {
                return false;
            };
            if size <= 0 || offset < 0 {
                None
            } else {
                let start = offset as usize;
                let raw_data = cff.raw_data();
                if start > raw_data.len() {
                    None
                } else {
                    let end = start.saturating_add(size as usize).min(raw_data.len());
                    match Cff::parse_private_dict(&raw_data[start..end]) {
                        Ok(private) => Some(private),
                        Err(_) => return false,
                    }
                }
            }
        }
        Some(_) => return false,
    };
    if cff_private_hints(private.as_ref()) {
        return true;
    }
    match cff.charstrings_index(0) {
        Ok(Some(charstrings)) => {
            if charstrings.iter().any(|bytes| type2_hints(bytes)) {
                return true;
            }
        }
        Ok(None) => {}
        Err(_) => return false,
    }
    cff.global_subr_index()
        .iter()
        .any(|bytes| type2_hints(bytes))
}

fn cff2_hints_present(tables: &Tables) -> bool {
    let Some(raw) = find(tables, "CFF2") else {
        return false;
    };
    if raw.is_empty() {
        return false;
    }
    let Ok(data) = cff2_hint_data(raw) else {
        return false;
    };
    let private = match data.private_dict(0) {
        Ok(private) => private,
        Err(_) => return false,
    };
    if cff_private_hints(private.as_ref()) {
        return true;
    }
    if let Some(charstrings) = &data.charstrings {
        if charstrings.iter().any(|bytes| type2_hints(bytes)) {
            return true;
        }
    }
    data.global_subrs
        .iter()
        .any(|bytes| type2_hints(bytes))
}

/// Lightweight Type 2 scan for hint operators (skips operand bytes).
pub(crate) fn type2_hints(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    let len = bytes.len();
    while i < len {
        let b = bytes[i];
        if b == 28 {
            i += 3;
        } else if b == 255 {
            i += 5;
        } else if b >= 32 {
            i += 1;
            if (247..=254).contains(&b) {
                i += 1;
            }
        } else {
            if matches!(b, 1 | 3 | 18 | 19 | 20 | 23) {
                return true;
            }
            i += if b == 12 { 2 } else { 1 };
        }
    }
    false
}
