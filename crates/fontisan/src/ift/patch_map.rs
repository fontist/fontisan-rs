//! Patch Map Tables (`IFT ` and `IFTX`, W3C IFT §5.3, format 2).
//!
//! The parser implements "Interpret Patch Map" and "Interpret Patch Map
//! Entry": header validation, features and design space segments, child entry
//! references, numeric deltas / string IDs, patch format overrides, bias and
//! sparse bit set code points, URL expansion and the ignored flag.
//!
//! [`PatchMap::encode`] is the inverse (used by the encoder, the glyph keyed
//! patch application's "Remove Entries from a Patch Map" step and the encoder
//! API) and re-validates every invariant the decoder enforces.

use super::IftError;
use super::sparse::{self, BranchFactor};
use super::url_template::{self, EntryId};
use std::collections::BTreeSet;

/// Tag of the mandatory patch map table.
pub const IFT_TAG: [u8; 4] = *b"IFT ";
/// Tag of the optional second patch map table.
pub const IFTX_TAG: [u8; 4] = *b"IFTX";

/// Guards against a malicious entryCount (u24, up to 16.7M entries): the
/// interpreter stops above this many entries.
pub const MAX_ENTRY_COUNT: usize = 100_000;

/// 16-byte compatibility ID (`uint32 compatibilityId[4]` in the spec table,
/// i.e. four big-endian 32-bit words).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompatibilityId(pub [u8; 16]);

impl CompatibilityId {
    /// Build from four big-endian u32 words.
    pub fn from_u32s(values: [u32; 4]) -> Self {
        let mut out = [0u8; 16];
        for (i, v) in values.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        Self(out)
    }

    /// Lowercase hex, 32 characters.
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(32);
        for b in self.0 {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }
}

impl std::fmt::Display for CompatibilityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Patch format numbers (§6.1 Formats Summary).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PatchFormat {
    /// 1: Table Keyed, full invalidation.
    TableKeyedFull,
    /// 2: Table Keyed, partial invalidation.
    TableKeyedPartial,
    /// 3: Glyph Keyed, no invalidation.
    GlyphKeyed,
}

impl PatchFormat {
    pub fn from_code(code: u8) -> Result<Self, IftError> {
        match code {
            1 => Ok(Self::TableKeyedFull),
            2 => Ok(Self::TableKeyedPartial),
            3 => Ok(Self::GlyphKeyed),
            _ => Err(IftError::invalid(format!(
                "invalid patch format number {code}; expected 1, 2 or 3"
            ))),
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::TableKeyedFull => 1,
            Self::TableKeyedPartial => 2,
            Self::GlyphKeyed => 3,
        }
    }

    /// Table keyed formats are invalidating; glyph keyed is not.
    pub fn is_invalidating(self) -> bool {
        !matches!(self, Self::GlyphKeyed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TableKeyedFull => "table-keyed-full",
            Self::TableKeyedPartial => "table-keyed-partial",
            Self::GlyphKeyed => "glyph-keyed",
        }
    }
}

/// One design space segment: an inclusive range on one variation axis, using
/// the user axis scale (Fixed 16.16, stored as the raw `i32`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesignSpaceSegment {
    pub axis_tag: [u8; 4],
    pub start: i32,
    pub end: i32,
}

impl DesignSpaceSegment {
    pub fn start_f64(self) -> f64 {
        f64::from(self.start) / 65536.0
    }
    pub fn end_f64(self) -> f64 {
        f64::from(self.end) / 65536.0
    }
    fn overlaps(self, other: Self) -> bool {
        self.axis_tag == other.axis_tag && self.start <= other.end && other.start <= self.end
    }
}

/// A font subset definition: code points, layout feature tags and design space
/// segments (§3.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubsetDefinition {
    pub codepoints: BTreeSet<u32>,
    pub feature_tags: BTreeSet<[u8; 4]>,
    pub design_space: Vec<DesignSpaceSegment>,
}

impl SubsetDefinition {
    pub fn with_codepoints(points: impl IntoIterator<Item = u32>) -> Self {
        Self {
            codepoints: points.into_iter().collect(),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.codepoints.is_empty() && self.feature_tags.is_empty() && self.design_space.is_empty()
    }

    /// "Check entry intersection" part 1: `self` is the mapping entry's
    /// definition, `target` the subset definition being rendered. An empty set
    /// on the entry side is a wildcard; an empty set on the target side only
    /// matches an empty entry set.
    pub fn entry_intersects(&self, target: &SubsetDefinition) -> bool {
        let codepoints = self.codepoints.is_empty()
            || (!target.codepoints.is_empty()
                && self
                    .codepoints
                    .intersection(&target.codepoints)
                    .next()
                    .is_some());
        if !codepoints {
            return false;
        }
        let features = self.feature_tags.is_empty()
            || (!target.feature_tags.is_empty()
                && self
                    .feature_tags
                    .intersection(&target.feature_tags)
                    .next()
                    .is_some());
        if !features {
            return false;
        }
        self.design_space.is_empty()
            || (!target.design_space.is_empty()
                && self
                    .design_space
                    .iter()
                    .any(|a| target.design_space.iter().any(|b| a.overlaps(*b))))
    }
}

/// One interpreted patch map entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchMapEntry {
    pub subset_definition: SubsetDefinition,
    /// Expanded patch URLs: the first is the primary URL, the rest are preload
    /// URLs.
    pub urls: Vec<String>,
    /// The entry ID that produced each URL (parallel to `urls`).
    pub url_ids: Vec<EntryId>,
    pub patch_format: PatchFormat,
    pub ignored: bool,
    /// Indices into the patch map's entries array (always prior entries).
    pub child_entries: Vec<usize>,
    pub child_match_conjunctive: bool,
}

impl PatchMapEntry {
    /// Build a single-URL entry for a numeric ID, expanding `template`.
    pub fn single(
        definition: SubsetDefinition,
        id: EntryId,
        patch_format: PatchFormat,
        template: &[u8],
    ) -> Result<Self, IftError> {
        let url = url_template::expand(template, &id)?;
        Ok(Self {
            subset_definition: definition,
            urls: vec![url],
            url_ids: vec![id],
            patch_format,
            ignored: false,
            child_entries: Vec::new(),
            child_match_conjunctive: false,
        })
    }
}

/// A parsed `IFT ` or `IFTX` patch map table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchMap {
    pub tag: [u8; 4],
    pub format: u8,
    pub flags: u8,
    pub compatibility_id: CompatibilityId,
    pub default_patch_format: PatchFormat,
    pub url_template: Vec<u8>,
    pub cff_charstrings_offset: Option<u32>,
    pub cff2_charstrings_offset: Option<u32>,
    pub entries: Vec<PatchMapEntry>,
}

/// Little-endian-free big-endian cursor over parser input.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos.min(self.data.len())..]
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], IftError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| IftError::invalid("IFT patch map: truncated data"))?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, IftError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, IftError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u24(&mut self) -> Result<u32, IftError> {
        let b = self.take(3)?;
        Ok(u32::from_be_bytes([0, b[0], b[1], b[2]]))
    }

    fn i24(&mut self) -> Result<i32, IftError> {
        let b = self.take(3)?;
        let raw = u32::from_be_bytes([0, b[0], b[1], b[2]]);
        if raw & 0x80_0000 != 0 {
            Ok(raw as i32 - 0x100_0000)
        } else {
            Ok(raw as i32)
        }
    }

    fn u32(&mut self) -> Result<u32, IftError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, IftError> {
        Ok(self.u32()? as i32)
    }
}

fn push_u24(out: &mut Vec<u8>, value: u32) -> Result<(), IftError> {
    if value > 0xFF_FFFF {
        return Err(IftError::arg(format!(
            "value {value} does not fit a uint24"
        )));
    }
    out.extend_from_slice(&value.to_be_bytes()[1..]);
    Ok(())
}

fn push_i24(out: &mut Vec<u8>, value: i32) -> Result<(), IftError> {
    if !(-0x80_0000..=0x7F_FFFF).contains(&value) {
        return Err(IftError::arg(format!(
            "value {value} does not fit an int24"
        )));
    }
    out.extend_from_slice(&(value as u32).to_be_bytes()[1..]);
    Ok(())
}

impl PatchMap {
    /// Interpret a patch map table (`IFT ` or `IFTX`).
    pub fn parse(tag: [u8; 4], data: &[u8]) -> Result<Self, IftError> {
        let err = IftError::invalid;
        if data.len() < 35 {
            return Err(err(
                "IFT patch map: truncated header (needs at least 35 bytes)",
            ));
        }
        let mut r = Reader::new(data);
        let format = r.u8()?;
        if format != 2 {
            return Err(err(&format!(
                "IFT patch map: unsupported format {format} (expected 2)"
            )));
        }
        let reserved = r.u24()?;
        if reserved != 0 {
            return Err(err(&format!(
                "IFT patch map: reserved header bytes must be 0, got {reserved:#08x}"
            )));
        }
        let flags = r.u8()?;
        if flags & !0b11 != 0 {
            return Err(err(&format!(
                "IFT patch map: unknown flags {flags:#04x} (only bits 0 and 1 are defined)"
            )));
        }
        let cid_bytes = r.take(16)?;
        let mut cid = [0u8; 16];
        cid.copy_from_slice(cid_bytes);
        let compatibility_id = CompatibilityId(cid);
        let default_code = r.u8()?;
        let default_patch_format = PatchFormat::from_code(default_code)?;
        let entry_count = r.u24()? as usize;
        if entry_count > MAX_ENTRY_COUNT {
            return Err(err(&format!(
                "IFT patch map: entryCount {entry_count} exceeds the limit of {MAX_ENTRY_COUNT} entries"
            )));
        }
        let entries_offset = r.u32()? as usize;
        let id_string_offset = r.u32()? as usize;
        let url_template_length = usize::from(r.u16()?);
        let url_template = r.take(url_template_length)?.to_vec();
        let cff_charstrings_offset = if flags & 1 != 0 { Some(r.u32()?) } else { None };
        let cff2_charstrings_offset = if flags & 2 != 0 { Some(r.u32()?) } else { None };

        if entries_offset > data.len() {
            return Err(err(&format!(
                "IFT patch map: entries offset {entries_offset} is past the end of the table ({})",
                data.len()
            )));
        }
        if id_string_offset > data.len() {
            return Err(err(&format!(
                "IFT patch map: entryIdStringData offset {id_string_offset} is past the end of the table ({})",
                data.len()
            )));
        }

        let mut entries_reader = Reader::new(&data[entries_offset..]);
        let mut id_string_reader = (id_string_offset != 0).then(|| {
            let mut ir = Reader::new(&data[id_string_offset..]);
            ir.pos = 0;
            ir
        });
        let string_mode = id_string_reader.is_some();
        let mut last_id = if string_mode {
            EntryId::String(Vec::new())
        } else {
            EntryId::Numeric(0)
        };
        let mut entries: Vec<PatchMapEntry> = Vec::new();

        for _ in 0..entry_count {
            let flags = entries_reader.u8()?;
            if flags & 0x80 != 0 {
                return Err(err(
                    "IFT patch map entry: reserved formatFlags bit 7 must be 0",
                ));
            }

            let mut definition = SubsetDefinition::default();
            if flags & 0x01 != 0 {
                let feature_count = usize::from(entries_reader.u8()?);
                for _ in 0..feature_count {
                    let tag = entries_reader.take(4)?;
                    definition
                        .feature_tags
                        .insert([tag[0], tag[1], tag[2], tag[3]]);
                }
                let design_space_count = usize::from(entries_reader.u16()?);
                for _ in 0..design_space_count {
                    let tag = entries_reader.take(4)?;
                    let start = entries_reader.i32()?;
                    let end = entries_reader.i32()?;
                    if start > end {
                        return Err(err(&format!(
                            "IFT patch map entry: design space segment start {start} is greater than end {end}"
                        )));
                    }
                    definition.design_space.push(DesignSpaceSegment {
                        axis_tag: [tag[0], tag[1], tag[2], tag[3]],
                        start,
                        end,
                    });
                }
            }

            let mut child_entries = Vec::new();
            let mut child_match_conjunctive = false;
            if flags & 0x02 != 0 {
                let mmc = entries_reader.u8()?;
                child_match_conjunctive = mmc & 0x80 != 0;
                let count = usize::from(mmc & 0x7F);
                for _ in 0..count {
                    let index = entries_reader.u24()? as usize;
                    if index >= entries.len() {
                        return Err(err(&format!(
                            "IFT patch map entry: child entry index {index} is not a prior entry (only {} prior entries)",
                            entries.len()
                        )));
                    }
                    child_entries.push(index);
                }
            }

            let mut url_ids: Vec<EntryId> = Vec::new();
            let mut urls: Vec<String> = Vec::new();
            if flags & 0x04 != 0 {
                if !string_mode {
                    loop {
                        let raw = entries_reader.i24()?;
                        let more = raw & 1 != 0;
                        let delta = raw.div_euclid(2);
                        let last = match last_id {
                            EntryId::Numeric(n) => i64::from(n),
                            EntryId::String(_) => {
                                return Err(err("IFT patch map entry: numeric ID expected"));
                            }
                        };
                        let next = last + 1 + i64::from(delta);
                        if !(0..=i64::from(u32::MAX)).contains(&next) {
                            return Err(err(&format!(
                                "IFT patch map entry: computed entry ID {next} is out of range"
                            )));
                        }
                        last_id = EntryId::Numeric(next as u32);
                        urls.push(url_template::expand(&url_template, &last_id)?);
                        url_ids.push(last_id.clone());
                        if !more {
                            break;
                        }
                    }
                } else {
                    loop {
                        let raw = entries_reader.u24()?;
                        let more = raw & 0x80_0000 != 0;
                        let len = (raw & 0x7F_FFFF) as usize;
                        let id_reader = id_string_reader
                            .as_mut()
                            .expect("string_mode implies id string data");
                        let bytes = id_reader.take(len)?.to_vec();
                        last_id = EntryId::String(bytes);
                        urls.push(url_template::expand(&url_template, &last_id)?);
                        url_ids.push(last_id.clone());
                        if !more {
                            break;
                        }
                    }
                }
            } else {
                if !string_mode {
                    let last = match last_id {
                        EntryId::Numeric(n) => n,
                        EntryId::String(_) => {
                            return Err(err("IFT patch map entry: numeric ID expected"));
                        }
                    };
                    let next = last
                        .checked_add(1)
                        .ok_or_else(|| err("IFT patch map entry: entry ID overflow"))?;
                    last_id = EntryId::Numeric(next);
                }
                // String mode without bit 2 keeps the previous ID string (or
                // the empty string for the first entry).
                urls.push(url_template::expand(&url_template, &last_id)?);
                url_ids.push(last_id.clone());
            }

            let patch_format = if flags & 0x08 != 0 {
                PatchFormat::from_code(entries_reader.u8()?)?
            } else {
                default_patch_format
            };

            let bit4 = flags & 0x10 != 0;
            let bit5 = flags & 0x20 != 0;
            if bit4 || bit5 {
                let bias = match (bit4, bit5) {
                    (true, false) => 0u32,
                    (false, true) => u32::from(entries_reader.u16()?),
                    (true, true) => entries_reader.u24()?,
                    (false, false) => unreachable!("guarded by the if above"),
                };
                let (set, consumed) = sparse::decode(entries_reader.remaining(), bias)?;
                entries_reader.take(consumed)?;
                definition.codepoints.extend(set);
            }

            entries.push(PatchMapEntry {
                subset_definition: definition,
                urls,
                url_ids,
                patch_format,
                ignored: flags & 0x40 != 0,
                child_entries,
                child_match_conjunctive,
            });
        }

        Ok(Self {
            tag,
            format,
            flags,
            compatibility_id,
            default_patch_format,
            url_template,
            cff_charstrings_offset,
            cff2_charstrings_offset,
            entries,
        })
    }

    /// Encode the patch map table back to its binary form. All invariants the
    /// parser enforces are re-checked, including that every stored URL equals
    /// the expansion of the template with its stored ID.
    pub fn encode(&self) -> Result<Vec<u8>, IftError> {
        if self.entries.len() > MAX_ENTRY_COUNT {
            return Err(IftError::arg(format!(
                "IFT patch map: {} entries exceeds the limit of {MAX_ENTRY_COUNT}",
                self.entries.len()
            )));
        }
        if self.url_template.len() > usize::from(u16::MAX) {
            return Err(IftError::arg(
                "IFT patch map: urlTemplate is longer than 65535 bytes",
            ));
        }
        url_template::validate(&self.url_template)?;

        let string_mode = self
            .entries
            .iter()
            .flat_map(|e| e.url_ids.iter())
            .any(|id| matches!(id, EntryId::String(_)));
        if string_mode
            && self
                .entries
                .iter()
                .flat_map(|e| e.url_ids.iter())
                .any(|id| matches!(id, EntryId::Numeric(_)))
        {
            return Err(IftError::arg(
                "IFT patch map: cannot mix numeric and string entry IDs in one table",
            ));
        }

        let mut entries_bytes: Vec<u8> = Vec::new();
        let mut string_data: Vec<u8> = Vec::new();
        let mut last_numeric: u32 = 0;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.urls.is_empty() || entry.urls.len() != entry.url_ids.len() {
                return Err(IftError::arg(format!(
                    "IFT patch map entry {index}: must have one URL per entry ID and at least one URL"
                )));
            }
            for (url, id) in entry.urls.iter().zip(entry.url_ids.iter()) {
                let expanded = url_template::expand(&self.url_template, id)?;
                if &expanded != url {
                    return Err(IftError::arg(format!(
                        "IFT patch map entry {index}: URL {url:?} does not match template expansion {expanded:?}"
                    )));
                }
            }
            for &child in &entry.child_entries {
                if child >= index {
                    return Err(IftError::arg(format!(
                        "IFT patch map entry {index}: child index {child} must refer to a prior entry"
                    )));
                }
            }

            let mut flags = 0u8;
            let def = &entry.subset_definition;
            let has_features = !def.feature_tags.is_empty() || !def.design_space.is_empty();
            if has_features {
                flags |= 0x01;
            }
            if !entry.child_entries.is_empty() {
                if entry.child_entries.len() > 127 {
                    return Err(IftError::arg(format!(
                        "IFT patch map entry {index}: at most 127 child entries are allowed"
                    )));
                }
                flags |= 0x02;
            }
            flags |= 0x04;
            if entry.patch_format != self.default_patch_format {
                flags |= 0x08;
            }
            let has_codepoints = !def.codepoints.is_empty();
            let bias = def.codepoints.first().copied().unwrap_or(0);
            if has_codepoints {
                match bias {
                    0 => flags |= 0x10,
                    _ if bias <= 0xFFFF => flags |= 0x20,
                    _ => flags |= 0x30,
                }
            }
            if entry.ignored {
                flags |= 0x40;
            }

            entries_bytes.push(flags);
            if has_features {
                if def.feature_tags.len() > usize::from(u8::MAX) {
                    return Err(IftError::arg(format!(
                        "IFT patch map entry {index}: at most 255 feature tags are allowed"
                    )));
                }
                entries_bytes.push(def.feature_tags.len() as u8);
                for tag in &def.feature_tags {
                    entries_bytes.extend_from_slice(tag);
                }
                if def.design_space.len() > usize::from(u16::MAX) {
                    return Err(IftError::arg(format!(
                        "IFT patch map entry {index}: too many design space segments"
                    )));
                }
                entries_bytes.extend_from_slice(&(def.design_space.len() as u16).to_be_bytes());
                for seg in &def.design_space {
                    if seg.start > seg.end {
                        return Err(IftError::arg(format!(
                            "IFT patch map entry {index}: design space segment start {} is greater than end {}",
                            seg.start, seg.end
                        )));
                    }
                    entries_bytes.extend_from_slice(&seg.axis_tag);
                    entries_bytes.extend_from_slice(&seg.start.to_be_bytes());
                    entries_bytes.extend_from_slice(&seg.end.to_be_bytes());
                }
            }
            if !entry.child_entries.is_empty() {
                let mmc = (if entry.child_match_conjunctive {
                    0x80
                } else {
                    0
                }) | (entry.child_entries.len() as u8 & 0x7F);
                entries_bytes.push(mmc);
                for &child in &entry.child_entries {
                    push_u24(&mut entries_bytes, child as u32)?;
                }
            }

            // Entry IDs: always explicit (bit 2) for a lossless round trip.
            let last_url = entry.url_ids.len() - 1;
            for (i, id) in entry.url_ids.iter().enumerate() {
                let more = i < last_url;
                match id {
                    EntryId::Numeric(n) => {
                        let delta = i64::from(*n) - i64::from(last_numeric) - 1;
                        let raw = delta * 2;
                        if !(-0x80_0000..=0x7F_FFFE).contains(&raw) {
                            return Err(IftError::arg(format!(
                                "IFT patch map entry {index}: entry ID {n} delta {delta} does not fit an int24"
                            )));
                        }
                        let raw = if more { raw | 1 } else { raw };
                        push_i24(&mut entries_bytes, raw as i32)?;
                        last_numeric = *n;
                    }
                    EntryId::String(bytes) => {
                        if bytes.len() > 0x7F_FFFF {
                            return Err(IftError::arg(format!(
                                "IFT patch map entry {index}: ID string longer than 23 bits"
                            )));
                        }
                        let mut value = bytes.len() as u32;
                        if more {
                            value |= 0x80_0000;
                        }
                        push_u24(&mut entries_bytes, value)?;
                        string_data.extend_from_slice(bytes);
                    }
                }
            }

            if entry.patch_format != self.default_patch_format {
                entries_bytes.push(entry.patch_format.code());
            }

            if has_codepoints {
                match bias {
                    0 => {}
                    _ if bias <= 0xFFFF => {
                        entries_bytes.extend_from_slice(&(bias as u16).to_be_bytes());
                    }
                    _ => push_u24(&mut entries_bytes, bias)?,
                }
                let encoded = sparse::encode(&def.codepoints, bias, BranchFactor::B4)?;
                entries_bytes.extend_from_slice(&encoded);
            }
        }

        let mut header: Vec<u8> = Vec::new();
        header.push(2u8);
        header.extend_from_slice(&[0u8; 3]);
        let flags = u8::from(self.cff_charstrings_offset.is_some())
            | (u8::from(self.cff2_charstrings_offset.is_some()) << 1);
        header.push(flags);
        header.extend_from_slice(&self.compatibility_id.0);
        header.push(self.default_patch_format.code());
        push_u24(&mut header, self.entries.len() as u32)?;
        let entries_offset =
            (35 + self.url_template.len()
                + usize::from(self.cff_charstrings_offset.is_some()) * 4
                + usize::from(self.cff2_charstrings_offset.is_some()) * 4) as u32;
        header.extend_from_slice(&entries_offset.to_be_bytes());
        let id_string_offset = if string_mode {
            (entries_offset as usize + entries_bytes.len()) as u32
        } else {
            0
        };
        header.extend_from_slice(&id_string_offset.to_be_bytes());
        header.extend_from_slice(&(self.url_template.len() as u16).to_be_bytes());
        header.extend_from_slice(&self.url_template);
        if let Some(off) = self.cff_charstrings_offset {
            header.extend_from_slice(&off.to_be_bytes());
        }
        if let Some(off) = self.cff2_charstrings_offset {
            header.extend_from_slice(&off.to_be_bytes());
        }
        debug_assert_eq!(header.len(), entries_offset as usize);

        let mut out = header;
        out.extend_from_slice(&entries_bytes);
        if string_mode {
            out.extend_from_slice(&string_data);
        }
        Ok(out)
    }

    /// "Check entry intersection" for every entry against `target`, in entry
    /// order (children always reference prior entries so one pass suffices).
    fn intersection_flags(&self, target: &SubsetDefinition) -> Vec<bool> {
        let mut flags = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let intersects = if !entry.subset_definition.entry_intersects(target) {
                false
            } else if entry.child_entries.is_empty() {
                true
            } else if entry.child_match_conjunctive {
                entry
                    .child_entries
                    .iter()
                    .all(|&c| flags.get(c).copied().unwrap_or(false))
            } else {
                entry
                    .child_entries
                    .iter()
                    .any(|&c| flags.get(c).copied().unwrap_or(false))
            };
            flags.push(intersects);
        }
        flags
    }

    /// Indices of non-ignored entries that intersect `target`, in entry order.
    pub fn matching_entries(&self, target: &SubsetDefinition) -> Vec<usize> {
        self.intersection_flags(target)
            .into_iter()
            .enumerate()
            .filter(|(i, hit)| *hit && !self.entries[*i].ignored)
            .map(|(i, _)| i)
            .collect()
    }

    /// "Remove Entries from a Patch Map": set the ignored flag on every
    /// non-ignored entry whose first URL equals `url`. Returns whether any
    /// entry changed.
    pub fn mark_ignored_by_url(&mut self, url: &str) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if !entry.ignored && entry.urls.first().map(String::as_str) == Some(url) {
                entry.ignored = true;
                changed = true;
            }
        }
        changed
    }

    /// Table tag rendered for diagnostics (`"IFT "` or `"IFTX"`).
    pub fn tag_name(&self) -> String {
        String::from_utf8_lossy(&self.tag).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> PatchMap {
        let template = url_template::UrlTemplateBuilder::new()
            .literal("//foo.bar/")
            .unwrap()
            .id32()
            .build();
        PatchMap {
            tag: IFT_TAG,
            format: 2,
            flags: 0,
            compatibility_id: CompatibilityId::from_u32s([0, 0, 0, 1]),
            default_patch_format: PatchFormat::TableKeyedPartial,
            url_template: template,
            cff_charstrings_offset: None,
            cff2_charstrings_offset: None,
            entries: vec![],
        }
    }

    fn add(map: &mut PatchMap, cps: &[u32], id: u32) {
        let entry = PatchMapEntry::single(
            SubsetDefinition::with_codepoints(cps.iter().copied()),
            EntryId::Numeric(id),
            map.default_patch_format,
            &map.url_template,
        )
        .unwrap();
        map.entries.push(entry);
    }

    #[test]
    fn roundtrips_header_and_numeric_entries() {
        let mut m = map();
        m.entries.push(PatchMapEntry {
            subset_definition: SubsetDefinition::with_codepoints([0x61, 0x62, 0x7A]),
            urls: vec!["//foo.bar/1".into()],
            url_ids: vec![EntryId::Numeric(1)],
            patch_format: PatchFormat::GlyphKeyed,
            ignored: false,
            child_entries: vec![],
            child_match_conjunctive: false,
        });
        let url = url_template::expand(&m.url_template, &EntryId::Numeric(1)).unwrap();
        m.entries[0].urls = vec![url];
        let bytes = m.encode().unwrap();
        let parsed = PatchMap::parse(IFT_TAG, &bytes).unwrap();
        assert_eq!(parsed, m);
        assert_eq!(parsed.entries[0].urls[0], "//foo.bar/04");
    }

    #[test]
    fn roundtrips_bias_features_and_design_space() {
        let mut m = map();
        m.entries.push(PatchMapEntry {
            subset_definition: SubsetDefinition {
                codepoints: [0x4E00, 0x4E01, 0x4E02, 0x9FFF].into_iter().collect(),
                feature_tags: [*b"smcp", *b"liga"].into_iter().collect(),
                design_space: vec![DesignSpaceSegment {
                    axis_tag: *b"wght",
                    start: 400 << 16,
                    end: 700 << 16,
                }],
            },
            urls: vec!["//foo.bar/0C".into()],
            url_ids: vec![EntryId::Numeric(3)],
            patch_format: PatchFormat::TableKeyedPartial,
            ignored: false,
            child_entries: vec![],
            child_match_conjunctive: false,
        });
        let bytes = m.encode().unwrap();
        let parsed = PatchMap::parse(IFT_TAG, &bytes).unwrap();
        assert_eq!(
            parsed.entries[0].subset_definition,
            m.entries[0].subset_definition
        );
    }

    #[test]
    fn roundtrips_string_ids_and_multiple_urls() {
        let mut m = map();
        let template = url_template::UrlTemplateBuilder::new()
            .literal("//foo.bar/")
            .unwrap()
            .id32()
            .build();
        m.url_template = template;
        let id1 = EntryId::String(b"baz".to_vec());
        let id2 = EntryId::String(b"qux".to_vec());
        m.entries.push(PatchMapEntry {
            subset_definition: SubsetDefinition::with_codepoints([1]),
            urls: vec![
                url_template::expand(&m.url_template, &id1).unwrap(),
                url_template::expand(&m.url_template, &id2).unwrap(),
            ],
            url_ids: vec![id1, id2],
            patch_format: PatchFormat::TableKeyedPartial,
            ignored: false,
            child_entries: vec![],
            child_match_conjunctive: false,
        });
        let bytes = m.encode().unwrap();
        let parsed = PatchMap::parse(IFT_TAG, &bytes).unwrap();
        assert_eq!(parsed, m);
        assert_eq!(parsed.entries[0].urls.len(), 2);
    }

    #[test]
    fn roundtrips_child_entries_conjunctive_and_ignored() {
        let mut m = map();
        add(&mut m, &[1, 2], 1);
        add(&mut m, &[3], 2);
        m.entries[1].child_entries = vec![0];
        m.entries[1].child_match_conjunctive = true;
        m.entries[1].ignored = true;
        let bytes = m.encode().unwrap();
        let parsed = PatchMap::parse(IFT_TAG, &bytes).unwrap();
        assert_eq!(parsed.entries[1].child_entries, vec![0]);
        assert!(parsed.entries[1].child_match_conjunctive);
        assert!(parsed.entries[1].ignored);
    }

    #[test]
    fn intersection_follows_the_spec_table() {
        let mut m = map();
        add(&mut m, &[1, 2, 3], 1); // 0
        add(&mut m, &[4, 5, 6], 2); // 1
        m.entries[1].subset_definition = SubsetDefinition::with_codepoints([4, 5, 6]);
        // index 2: codepoints {1,2,3}, feature smcp
        let mut e2 = PatchMapEntry::single(
            SubsetDefinition {
                codepoints: [1, 2, 3].into_iter().collect(),
                ..SubsetDefinition::default()
            },
            EntryId::Numeric(3),
            PatchFormat::TableKeyedPartial,
            &m.url_template,
        )
        .unwrap();
        e2.subset_definition.feature_tags.insert(*b"smcp");
        m.entries.push(e2);
        // index 3: empty definition, children {0,1} conjunctive
        let mut e3 = PatchMapEntry::single(
            SubsetDefinition::default(),
            EntryId::Numeric(4),
            PatchFormat::TableKeyedPartial,
            &m.url_template,
        )
        .unwrap();
        e3.child_entries = vec![0, 1];
        e3.child_match_conjunctive = true;
        m.entries.push(e3);

        let target = SubsetDefinition::with_codepoints([2]);
        let flags = m.intersection_flags(&target);
        // Entry 2 requires the smcp feature; an empty target feature set does
        // not intersect a non-empty entry feature set.
        assert_eq!(flags, vec![true, false, false, false]);

        let target = SubsetDefinition {
            codepoints: [2, 6].into_iter().collect(),
            ..SubsetDefinition::default()
        };
        let flags = m.intersection_flags(&target);
        // entry 2 needs smcp, target has none -> does not intersect.
        assert_eq!(flags, vec![true, true, false, true]);
    }

    #[test]
    fn rejects_invalid_inputs() {
        let mut bad = map().encode().unwrap();
        bad[0] = 1;
        assert!(PatchMap::parse(IFT_TAG, &bad).is_err());

        let mut bad = map().encode().unwrap();
        bad[4] = 0b100;
        assert!(PatchMap::parse(IFT_TAG, &bad).is_err());

        // Truncated header.
        assert!(PatchMap::parse(IFT_TAG, &[2u8; 10]).is_err());

        // Bad default patch format (byte 24 after format+reserved+flags+cid).
        let mut bad = map().encode().unwrap();
        bad[21] = 9;
        assert!(PatchMap::parse(IFT_TAG, &bad).is_err());
    }
}
