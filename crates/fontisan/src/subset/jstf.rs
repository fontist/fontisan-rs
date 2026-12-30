//! JSTF (Justification) strategy, mirroring `Subset::TableStrategy::Jstf`.
//!
//! JSTF is rebuilt from its parsed structures:
//!   - ExtenderGlyph lists are filtered/remapped.
//!   - JstfMax lookup tables are subset through the GPOS layout subsetter.
//!   - JstfGSUBModList / JstfGPOSModList hold lookup indices into the
//!     GSUB/GPOS lookup lists, which are compacted and renumbered by the
//!     layout subsetter. Those lists cannot be remapped safely here, so they
//!     are dropped (their offsets become NULL).
//!   - Priorities / LangSys / Scripts that end up empty are pruned.
//!
//! The structure is rebuilt with freshly computed offsets so no stale glyph
//! ID or lookup index survives.

use super::raw_bytes::{byteslice, fail, fetch, p16, u16};
use super::{Mapping, SubsetError};

const TAG: &str = "JSTF";
const PRIORITY_OFFSETS: usize = 10;
const SHRINK_MAX_INDEX: usize = 4;
const EXTENSION_MAX_INDEX: usize = 9;

type LookupValidator<'a> = Option<&'a dyn Fn(&[u8]) -> Result<(), SubsetError>>;

struct Script {
    tag: [u8; 4],
    extender_glyphs: Vec<u16>,
    default_lang: Option<LangSys>,
    lang_systems: Vec<([u8; 4], LangSys)>,
}

struct LangSys {
    priorities: Vec<Priority>,
}

struct Priority {
    shrink: Option<JstfMax>,
    extension: Option<JstfMax>,
}

struct JstfMax {
    lookups: Vec<Vec<u8>>,
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Option<Vec<u8>>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let parsed = parse(raw, TAG, None)?;
    let scripts: Vec<([u8; 4], Vec<u8>)> = parsed
        .scripts
        .iter()
        .filter_map(|script| subset_script(script, mapping).map(|bytes| (script.tag, bytes)))
        .collect();
    if scripts.is_empty() {
        return Ok(None);
    }
    let header_size = 6 + scripts.len() * 6;
    let mut offsets = Vec::with_capacity(scripts.len());
    let mut pos = header_size;
    for script in &scripts {
        offsets.push(pos);
        pos += script.1.len();
    }
    let mut out = Vec::new();
    p16(&mut out, i64::from(parsed.major), TAG)?;
    p16(&mut out, i64::from(parsed.minor), TAG)?;
    p16(&mut out, scripts.len() as i64, TAG)?;
    for (i, (tag, _)) in scripts.iter().enumerate() {
        out.extend_from_slice(tag);
        p16(&mut out, offsets[i] as i64, TAG)?;
    }
    for (_, bytes) in scripts {
        out.extend_from_slice(&bytes);
    }
    Ok(Some(out))
}

pub(crate) fn validate(
    data: &[u8],
    num_glyphs: u32,
    lookup_validator: LookupValidator<'_>,
) -> Result<(), SubsetError> {
    let parsed = parse(data, TAG, lookup_validator)?;
    for script in &parsed.scripts {
        let mut prev: Option<u16> = None;
        for &gid in &script.extender_glyphs {
            if u32::from(gid) >= num_glyphs {
                return Err(fail(TAG, format!("extender glyph {gid} >= numGlyphs")));
            }
            if prev.is_some_and(|p| gid <= p) {
                return Err(fail(TAG, "extender glyphs not sorted"));
            }
            prev = Some(gid);
        }
    }
    Ok(())
}

struct Parsed {
    major: u16,
    minor: u16,
    scripts: Vec<Script>,
}

fn require_bytes(data: &[u8], abs: usize, len: usize, tag: &str) -> Result<(), SubsetError> {
    if abs.saturating_add(len) > data.len() {
        return Err(fail(
            tag,
            format!("range [{abs}, {}) outside table", abs.saturating_add(len)),
        ));
    }
    Ok(())
}

fn parse(
    data: &[u8],
    tag: &str,
    lookup_validator: LookupValidator<'_>,
) -> Result<Parsed, SubsetError> {
    if data.len() < 6 {
        return Err(fail(tag, "table too short"));
    }
    let major = u16(data, 0, tag)?;
    let minor = u16(data, 2, tag)?;
    if major != 1 || minor != 0 {
        return Err(fail(
            tag,
            format!("unsupported JSTF version {major}.{minor}"),
        ));
    }
    let count = usize::from(u16(data, 4, tag)?);
    require_bytes(data, 6, count * 6, tag)?;
    let mut scripts = Vec::with_capacity(count);
    for i in 0..count {
        let rec = 6 + i * 6;
        let tag_bytes: [u8; 4] = byteslice(data, rec, 4, tag)?
            .try_into()
            .map_err(|_| fail(tag, "short script tag"))?;
        let offset = usize::from(u16(data, rec + 4, tag)?);
        scripts.push(parse_script(
            data,
            offset,
            tag_bytes,
            tag,
            lookup_validator,
        )?);
    }
    Ok(Parsed {
        major,
        minor,
        scripts,
    })
}

fn parse_script(
    data: &[u8],
    abs: usize,
    script_tag: [u8; 4],
    tag: &str,
    lookup_validator: LookupValidator<'_>,
) -> Result<Script, SubsetError> {
    require_bytes(data, abs, 6, tag)?;
    let extender_off = usize::from(u16(data, abs, tag)?);
    let default_off = usize::from(u16(data, abs + 2, tag)?);
    let count = usize::from(u16(data, abs + 4, tag)?);
    require_bytes(data, abs, 6 + count * 6, tag)?;

    let extender_glyphs = if extender_off > 0 {
        parse_extender(data, abs + extender_off, tag)?
    } else {
        Vec::new()
    };
    let default_lang = if default_off > 0 {
        Some(parse_langsys(
            data,
            abs + default_off,
            tag,
            lookup_validator,
        )?)
    } else {
        None
    };
    let mut lang_systems = Vec::with_capacity(count);
    for i in 0..count {
        let rec = abs + 6 + i * 6;
        let lang_tag: [u8; 4] = byteslice(data, rec, 4, tag)?
            .try_into()
            .map_err(|_| fail(tag, "short lang tag"))?;
        let off = usize::from(u16(data, rec + 4, tag)?);
        if off == 0 {
            return Err(fail(tag, "null JstfLangSys offset"));
        }
        lang_systems.push((
            lang_tag,
            parse_langsys(data, abs + off, tag, lookup_validator)?,
        ));
    }
    Ok(Script {
        tag: script_tag,
        extender_glyphs,
        default_lang,
        lang_systems,
    })
}

fn parse_extender(data: &[u8], abs: usize, tag: &str) -> Result<Vec<u16>, SubsetError> {
    require_bytes(data, abs, 2, tag)?;
    let count = usize::from(u16(data, abs, tag)?);
    require_bytes(data, abs, 2 + count * 2, tag)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(u16(data, abs + 2 + i * 2, tag)?);
    }
    Ok(out)
}

fn parse_langsys(
    data: &[u8],
    abs: usize,
    tag: &str,
    lookup_validator: LookupValidator<'_>,
) -> Result<LangSys, SubsetError> {
    require_bytes(data, abs, 2, tag)?;
    let count = usize::from(u16(data, abs, tag)?);
    require_bytes(data, abs, 2 + count * 2, tag)?;
    let mut priorities = Vec::with_capacity(count);
    for i in 0..count {
        let off = usize::from(u16(data, abs + 2 + i * 2, tag)?);
        if off == 0 {
            return Err(fail(tag, "null JstfPriority offset"));
        }
        priorities.push(parse_priority(data, abs + off, tag, lookup_validator)?);
    }
    Ok(LangSys { priorities })
}

fn parse_priority(
    data: &[u8],
    abs: usize,
    tag: &str,
    lookup_validator: LookupValidator<'_>,
) -> Result<Priority, SubsetError> {
    require_bytes(data, abs, PRIORITY_OFFSETS * 2, tag)?;
    let mut offsets = Vec::with_capacity(PRIORITY_OFFSETS);
    for i in 0..PRIORITY_OFFSETS {
        offsets.push(usize::from(u16(data, abs + i * 2, tag)?));
    }
    let mut shrink = None;
    let mut extension = None;
    for (index, off) in offsets.iter().enumerate() {
        if *off == 0 {
            continue;
        }
        let target = abs + off;
        if index == SHRINK_MAX_INDEX || index == EXTENSION_MAX_INDEX {
            let parsed = parse_jstf_max(data, target, tag, lookup_validator)?;
            if index == SHRINK_MAX_INDEX {
                shrink = Some(parsed);
            } else {
                extension = Some(parsed);
            }
        } else {
            parse_mod_list(data, target, tag)?;
        }
    }
    Ok(Priority { shrink, extension })
}

fn parse_mod_list(data: &[u8], abs: usize, tag: &str) -> Result<(), SubsetError> {
    require_bytes(data, abs, 2, tag)?;
    let count = usize::from(u16(data, abs, tag)?);
    require_bytes(data, abs, 2 + count * 2, tag)?;
    Ok(())
}

fn parse_jstf_max(
    data: &[u8],
    abs: usize,
    tag: &str,
    lookup_validator: LookupValidator<'_>,
) -> Result<JstfMax, SubsetError> {
    require_bytes(data, abs, 2, tag)?;
    let count = usize::from(u16(data, abs, tag)?);
    require_bytes(data, abs, 2 + count * 2, tag)?;
    let mut lookups = Vec::with_capacity(count);
    for i in 0..count {
        let off = usize::from(u16(data, abs + 2 + i * 2, tag)?);
        if off == 0 {
            return Err(fail(tag, "null JstfMax lookup offset"));
        }
        let lookup_abs = abs + off;
        require_bytes(data, lookup_abs, 6, tag)?;
        let slice = data[lookup_abs..].to_vec();
        if let Some(validate) = lookup_validator {
            validate(&slice)?;
        }
        lookups.push(slice);
    }
    Ok(JstfMax { lookups })
}

fn subset_script(script: &Script, mapping: &Mapping) -> Option<Vec<u8>> {
    let extender: Vec<u16> = script
        .extender_glyphs
        .iter()
        .filter_map(|g| mapping.new_id(u32::from(*g)).map(|v| v as u16))
        .collect::<std::collections::BTreeSet<u16>>()
        .into_iter()
        .collect();
    let default_lang = subset_langsys(script.default_lang.as_ref(), mapping);
    let lang_systems: Vec<([u8; 4], Vec<u8>)> = script
        .lang_systems
        .iter()
        .filter_map(|(tag, lang)| subset_langsys(Some(lang), mapping).map(|b| (*tag, b)))
        .collect();
    if extender.is_empty() && default_lang.is_none() && lang_systems.is_empty() {
        return None;
    }
    let header_size = 6 + lang_systems.len() * 6;
    let mut pos = header_size;
    let mut extender_bytes: Option<Vec<u8>> = None;
    let mut extender_off = 0usize;
    if !extender.is_empty() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(extender.len() as u16).to_be_bytes());
        for g in &extender {
            bytes.extend_from_slice(&g.to_be_bytes());
        }
        extender_off = pos;
        pos += bytes.len();
        extender_bytes = Some(bytes);
    }
    let mut default_off = 0usize;
    if let Some(ref default) = default_lang {
        default_off = pos;
        pos += default.len();
    }
    let mut lang_offsets = Vec::with_capacity(lang_systems.len());
    for (_, bytes) in &lang_systems {
        lang_offsets.push(pos);
        pos += bytes.len();
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(extender_off as u16).to_be_bytes());
    out.extend_from_slice(&(default_off as u16).to_be_bytes());
    out.extend_from_slice(&(lang_systems.len() as u16).to_be_bytes());
    for (i, (tag, _)) in lang_systems.iter().enumerate() {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(lang_offsets[i] as u16).to_be_bytes());
    }
    if let Some(bytes) = extender_bytes {
        out.extend_from_slice(&bytes);
    }
    if let Some(bytes) = default_lang {
        out.extend_from_slice(&bytes);
    }
    for (_, bytes) in &lang_systems {
        out.extend_from_slice(bytes);
    }
    Some(out)
}

fn subset_langsys(lang: Option<&LangSys>, mapping: &Mapping) -> Option<Vec<u8>> {
    let lang = lang?;
    let priorities: Vec<Vec<u8>> = lang
        .priorities
        .iter()
        .filter_map(|prio| subset_priority(prio, mapping))
        .collect();
    if priorities.is_empty() {
        return None;
    }
    let header_size = 2 + priorities.len() * 2;
    let mut offsets = Vec::with_capacity(priorities.len());
    let mut pos = header_size;
    for bytes in &priorities {
        offsets.push(pos);
        pos += bytes.len();
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(priorities.len() as u16).to_be_bytes());
    for off in offsets {
        out.extend_from_slice(&(off as u16).to_be_bytes());
    }
    for bytes in &priorities {
        out.extend_from_slice(bytes);
    }
    Some(out)
}

fn subset_priority(prio: &Priority, mapping: &Mapping) -> Option<Vec<u8>> {
    let shrink_bytes = subset_jstf_max(prio.shrink.as_ref(), mapping);
    let extension_bytes = subset_jstf_max(prio.extension.as_ref(), mapping);
    if shrink_bytes.is_none() && extension_bytes.is_none() {
        return None;
    }
    let header_size = PRIORITY_OFFSETS * 2;
    let mut offsets = [0usize; PRIORITY_OFFSETS];
    let mut pos = header_size;
    if let Some(ref bytes) = shrink_bytes {
        offsets[SHRINK_MAX_INDEX] = pos;
        pos += bytes.len();
    }
    if let Some(ref bytes) = extension_bytes {
        offsets[EXTENSION_MAX_INDEX] = pos;
        pos += bytes.len();
        let _ = pos;
    }
    let mut out = Vec::new();
    for off in offsets {
        out.extend_from_slice(&(off as u16).to_be_bytes());
    }
    if let Some(bytes) = shrink_bytes {
        out.extend_from_slice(&bytes);
    }
    if let Some(bytes) = extension_bytes {
        out.extend_from_slice(&bytes);
    }
    Some(out)
}

fn subset_jstf_max(jstf_max: Option<&JstfMax>, mapping: &Mapping) -> Option<Vec<u8>> {
    let jstf_max = jstf_max?;
    let lookups: Vec<Vec<u8>> = jstf_max
        .lookups
        .iter()
        .filter_map(|slice| super::layout::subset_lookup_standalone(slice, mapping, true))
        .collect();
    if lookups.is_empty() {
        return None;
    }
    let header_size = 2 + lookups.len() * 2;
    let mut offsets = Vec::with_capacity(lookups.len());
    let mut pos = header_size;
    for bytes in &lookups {
        offsets.push(pos);
        pos += bytes.len();
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(lookups.len() as u16).to_be_bytes());
    for off in offsets {
        out.extend_from_slice(&(off as u16).to_be_bytes());
    }
    for bytes in &lookups {
        out.extend_from_slice(bytes);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subset::Mapping;

    #[test]
    fn malformed_jstf_fails_closed() {
        let err = validate(&[1, 0, 1, 0, 0, 0, 0, 0], 2, None).expect_err("version");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert!(err.message.starts_with("JSTF:"), "{}", err.message);

        // major 1, minor 0, one script record, but the table ends at 8 bytes.
        let mut data = vec![0, 1, 0, 0, 0, 1];
        data.extend_from_slice(&[0u8; 2]);
        let err = validate(&data, 2, None).expect_err("truncated script list");
        assert_eq!(err.message, "JSTF: range [6, 12) outside table");

        let err = subset(&Mapping { old_ids: vec![0] }, &[]).expect_err("empty");
        assert_eq!(err.message, "JSTF: table data is missing or empty");
    }
}
