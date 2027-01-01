//! GSUB / GPOS script and feature enumeration (card 1f-core), reproducing the
//! Ruby reference's `Tables::Gsub` / `Tables::Gpos` quirks:
//!
//! * the header is five u16, then `table_data` is everything after it, and every
//!   offset is table-relative, so a slice is `table_data[(off - 10)..]` with Ruby
//!   `String#[]` semantics (a negative start counts from the END, a start past
//!   the end is `nil`, a start at the end is `""`);
//! * every failure inside `scripts` / `features` (a short read) yields `[]`, and
//!   partial results are lost;
//! * building the table itself fails on fewer than 10 bytes (as the other 1c
//!   records do) and an empty table is the all-zero record.
use std::collections::{HashMap, HashSet};

use super::cursor::Cursor;
use super::error::Error;
use super::font::Font;

/// A four-byte OpenType tag, compared and sorted as raw bytes (Ruby binary strings).
pub type Tag = [u8; 4];

/// One script tag with its feature tags.
pub type ScriptFeatures = Vec<(Tag, Vec<Tag>)>;

const HEADER: usize = 10;

/// `GSUB` or `GPOS` (identical layouts for what the audit reads).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutTable {
    pub major_version: u16,
    pub minor_version: u16,
    pub script_list_offset: u16,
    pub feature_list_offset: u16,
    pub lookup_list_offset: u16,
    table_data: Vec<u8>,
}

/// Ruby `data[start..]`: `None` when the start is out of range.
fn rb_from(data: &[u8], start: i64) -> Option<&[u8]> {
    let len = data.len() as i64;
    let at = if start < 0 { len + start } else { start };
    if at < 0 || at > len {
        None
    } else {
        Some(&data[at as usize..])
    }
}

/// Like `rb_from`, but also `None` for an empty slice (the Ruby `nil? || empty?` guard).
fn non_empty(data: &[u8], start: i64) -> Option<&[u8]> {
    rb_from(data, start).filter(|s| !s.is_empty())
}

/// `count` x (tag, offset). The whole run is length-checked up front, so a
/// hostile count fails in O(1) instead of after reading every remaining byte.
fn read_records(c: &mut Cursor, count: u16) -> Result<Vec<(Tag, u16)>, Error> {
    let run = c.bytes(usize::from(count) * 6)?;
    Ok(run
        .chunks_exact(6)
        .map(|r| (r[..4].try_into().unwrap(), u16::from_be_bytes([r[4], r[5]])))
        .collect())
}

/// `ScriptList` / `FeatureList`: u16 count, then `count` x (tag, offset).
fn tag_list(data: &[u8]) -> Result<Vec<(Tag, u16)>, Error> {
    let mut c = Cursor::new(data, 0);
    let count = c.u16()?;
    read_records(&mut c, count)
}

/// Work units one `script_features` call may spend, per byte of table. A
/// well-formed font spends a small fraction of one unit per byte; only a table
/// whose scripts each re-walk thousands of LangSys records (every script is
/// otherwise independent, so the work is scripts x table length) can exhaust
/// it, and then the remaining scripts read as "failed" (`[]`), the same
/// outcome as any other bad read.
const WORK_PER_BYTE: usize = 2;

/// Spends `n` units; `Err` (a failed read) once the budget is gone.
fn spend(budget: &mut usize, n: usize) -> Result<(), Error> {
    match budget.checked_sub(n) {
        Some(left) => {
            *budget = left;
            Ok(())
        }
        None => Cursor::new(&[], 0).u16().map(|_| ()),
    }
}

/// Collects the distinct feature indices of many `LangSys` tables in first-seen
/// order without re-reading shared bytes.
///
/// A `LangSys` index array is a run of u16 words at a fixed byte parity inside
/// the script table, so overlapping arrays (a hostile font can point tens of
/// thousands of records at overlapping 64K-entry arrays) read the same words
/// again and again. Each word is read once: `skip` is a "next unread
/// slot" union-find per parity (slot = byte position / 2). A skipped word was
/// already collected earlier, so the result and its first-seen order are
/// exactly those of reading every array in full.
///
/// All state is sparse (hash maps keyed by the slots actually touched), so
/// building one costs nothing and a collector's memory is proportional to the
/// words it read, never to the table length: a table with tens of thousands of
/// scripts must not pay a table-sized allocation per script.
#[derive(Default)]
struct IndexCollector {
    /// `skip[parity][slot]`: absent while the slot is unread, else the next slot to try.
    skip: [HashMap<usize, usize>; 2],
    seen: HashSet<u16>,
    out: Vec<u16>,
}

impl IndexCollector {
    fn find(&mut self, parity: usize, slot: usize) -> usize {
        let skip = &mut self.skip[parity];
        let mut root = slot;
        while let Some(&next) = skip.get(&root) {
            root = next;
        }
        let mut cur = slot;
        while cur != root {
            let next = skip[&cur];
            skip.insert(cur, root);
            cur = next;
        }
        root
    }

    /// `LangSys`: reserved u16, required index u16, count u16, `count` x u16,
    /// read at `data[offset..]`; `Err` on a short read, as `Cursor` would.
    fn add(&mut self, data: &[u8], offset: usize, budget: &mut usize) -> Result<(), Error> {
        let mut c = Cursor::new(&data[offset..], 0);
        c.u16()?;
        c.u16()?;
        let count = usize::from(c.u16()?);
        c.bytes(count * 2)?;
        spend(budget, 1)?;
        let first = offset + 6;
        let parity = first & 1;
        let (lo, hi) = (first >> 1, (first + 2 * count) >> 1);
        let mut slot = self.find(parity, lo);
        while slot < hi {
            let pos = slot * 2 + parity;
            spend(budget, 1)?;
            let index = u16::from_be_bytes([data[pos], data[pos + 1]]);
            if self.seen.insert(index) {
                self.out.push(index);
            }
            self.skip[parity].insert(slot, slot + 1);
            slot = self.find(parity, slot + 1);
        }
        Ok(())
    }
}

impl LayoutTable {
    /// Parse a table body (the bytes `font.table("GSUB")` holds).
    pub fn from_bytes(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        Ok(Self {
            major_version: c.u16()?,
            minor_version: c.u16()?,
            script_list_offset: c.u16()?,
            feature_list_offset: c.u16()?,
            lookup_list_offset: c.u16()?,
            table_data: c.rest().to_vec(),
        })
    }

    fn script_list_data(&self) -> Option<&[u8]> {
        non_empty(
            &self.table_data,
            i64::from(self.script_list_offset) - HEADER as i64,
        )
    }

    /// Script tags in record order (duplicates kept); `[]` on any failure.
    pub fn scripts(&self) -> Vec<Tag> {
        if self.script_list_offset == 0 {
            return vec![];
        }
        self.script_list_data()
            .and_then(|d| tag_list(d).ok())
            .map(|r| r.into_iter().map(|(t, _)| t).collect())
            .unwrap_or_default()
    }

    /// Feature indices of one script record: its default LangSys and every
    /// LangSys record, deduplicated in first-seen order. `Err` on a short read.
    fn feature_indices(list: &[u8], offset: u16, budget: &mut usize) -> Result<Vec<u16>, Error> {
        let Some(data) = non_empty(list, i64::from(offset)) else {
            return Ok(vec![]);
        };
        let mut c = Cursor::new(data, 0);
        let default_offset = c.u16()?;
        let count = c.u16()?;
        spend(budget, usize::from(count))?;
        let langs = read_records(&mut c, count)?;
        let mut indices = IndexCollector::default();
        if default_offset != 0 {
            if let Some(d) = non_empty(data, i64::from(default_offset)) {
                indices.add(data, data.len() - d.len(), budget)?;
            }
        }
        for (_, off) in langs {
            if let Some(d) = non_empty(data, i64::from(off)) {
                indices.add(data, data.len() - d.len(), budget)?;
            }
        }
        Ok(indices.out)
    }

    /// Feature tags of one script record (unique, in index order); `[]` on any failure.
    fn record_features(
        list: &[u8],
        offset: u16,
        features: &[(Tag, u16)],
        budget: &mut usize,
    ) -> Vec<Tag> {
        let indices = Self::feature_indices(list, offset, budget).unwrap_or_default();
        let mut seen = HashSet::new();
        indices
            .into_iter()
            .filter_map(|i| features.get(usize::from(i)))
            .filter(|(tag, _)| seen.insert(*tag))
            .map(|&(tag, _)| tag)
            .collect()
    }

    /// The parsed FeatureList records, `None` when `features()` must yield `[]`.
    fn feature_records(&self) -> Option<Vec<(Tag, u16)>> {
        if self.script_list_offset == 0 || self.feature_list_offset == 0 {
            return None;
        }
        let list = non_empty(
            &self.table_data,
            i64::from(self.feature_list_offset) - HEADER as i64,
        )?;
        tag_list(list).ok()
    }

    /// Feature tags enabled for `script` (unique, in index order); `[]` on any failure.
    pub fn features(&self, script: &Tag) -> Vec<Tag> {
        let (Some(features), Some(list)) = (self.feature_records(), self.script_list_data()) else {
            return vec![];
        };
        let Ok(scripts) = tag_list(list) else {
            return vec![];
        };
        // One script is bounded by the table itself (<= length/6 records and
        // <= length/2 distinct words), so a lone lookup needs no budget.
        let mut unlimited = usize::MAX;
        match scripts.iter().find(|(t, _)| t == script) {
            Some(&(_, offset)) => Self::record_features(list, offset, &features, &mut unlimited),
            None => vec![],
        }
    }

    /// `scripts()` paired with `features(script)` for each, in record order
    /// (duplicates kept). The ScriptList and FeatureList are parsed once and
    /// each distinct tag is resolved once (the first record of a tag decides),
    /// and the total LangSys work is capped at `WORK_PER_BYTE` x the table
    /// length (see there), so the cost is linear in the table, not
    /// scripts x table length as calling `features` per script would be.
    pub fn script_features(&self) -> ScriptFeatures {
        self.script_features_metered().0
    }

    /// `script_features()` plus `(units used, budget)`; lets a test assert how
    /// far real fonts sit from the cutoff.
    #[doc(hidden)]
    pub fn script_features_metered(&self) -> (ScriptFeatures, (usize, usize)) {
        let total = self.table_data.len().saturating_mul(WORK_PER_BYTE);
        if self.script_list_offset == 0 {
            return (vec![], (0, total));
        }
        let Some(list) = self.script_list_data() else {
            return (vec![], (0, total));
        };
        let Ok(scripts) = tag_list(list) else {
            return (vec![], (0, total));
        };
        let features = self.feature_records();
        let mut memo: HashMap<Tag, Vec<Tag>> = HashMap::new();
        let mut budget = total;
        let out = scripts
            .iter()
            .map(|&(tag, offset)| {
                let f = memo.entry(tag).or_insert_with(|| match &features {
                    Some(fs) => Self::record_features(list, offset, fs, &mut budget),
                    None => vec![],
                });
                (tag, f.clone())
            })
            .collect();
        (out, (total - budget, total))
    }

    /// The FeatureList records paired with their Feature table (`None` when
    /// the record's Feature cannot be read); `[]` without a FeatureList or on
    /// malformed data.
    pub fn feature_entries(&self) -> Vec<(Tag, Option<FeatureTable>)> {
        if self.feature_list_offset == 0 {
            return vec![];
        }
        let Some(list) = non_empty(
            &self.table_data,
            i64::from(self.feature_list_offset) - HEADER as i64,
        ) else {
            return vec![];
        };
        let Ok(records) = tag_list(list) else {
            return vec![];
        };
        records
            .into_iter()
            .map(|(tag, offset)| {
                let feature =
                    non_empty(list, i64::from(offset)).and_then(|d| FeatureTable::parse(d).ok());
                (tag, feature)
            })
            .collect()
    }

    /// Every feature tag in the FeatureList, in record order; `[]` on failure.
    pub fn feature_tags(&self) -> Vec<Tag> {
        if self.feature_list_offset == 0 {
            return vec![];
        }
        let Some(list) = non_empty(
            &self.table_data,
            i64::from(self.feature_list_offset) - HEADER as i64,
        ) else {
            return vec![];
        };
        tag_list(list)
            .map(|r| r.into_iter().map(|(tag, _)| tag).collect())
            .unwrap_or_default()
    }

    /// Every LangSysRecord tag in the ScriptList, in record order; `[]` on
    /// any failure (all or nothing, like the Ruby helper).
    pub fn lang_sys_tags(&self) -> Vec<Tag> {
        self.try_lang_sys_tags().unwrap_or_default()
    }

    fn try_lang_sys_tags(&self) -> Result<Vec<Tag>, Error> {
        if self.script_list_offset == 0 {
            return Ok(vec![]);
        }
        let Some(list) = self.script_list_data() else {
            return Ok(vec![]);
        };
        let mut out = Vec::new();
        for (_, offset) in tag_list(list)? {
            let Some(data) = non_empty(list, i64::from(offset)) else {
                continue;
            };
            let mut c = Cursor::new(data, 0);
            c.u16()?; // defaultLangSysOffset
            let count = c.u16()?;
            out.extend(read_records(&mut c, count)?.into_iter().map(|(t, _)| t));
        }
        Ok(out)
    }

    /// Lookup types in the LookupList; an Extension lookup (type 9)
    /// contributes its subtables' extensionLookupType. `[]` on failure.
    pub fn lookup_types(&self) -> Vec<u16> {
        self.try_lookup_types().unwrap_or_default()
    }

    fn try_lookup_types(&self) -> Result<Vec<u16>, Error> {
        if self.lookup_list_offset == 0 {
            return Ok(vec![]);
        }
        let Some(data) = non_empty(
            &self.table_data,
            i64::from(self.lookup_list_offset) - HEADER as i64,
        ) else {
            return Ok(vec![]);
        };
        let mut c = Cursor::new(data, 0);
        let count = usize::from(c.u16()?);
        let records = c.bytes(count * 2)?;
        let mut out = Vec::new();
        for record in records.chunks_exact(2) {
            let offset = u16::from_be_bytes([record[0], record[1]]);
            let Some(lookup) = non_empty(data, i64::from(offset)) else {
                continue;
            };
            let mut lc = Cursor::new(lookup, 0);
            let lookup_type = lc.u16()?;
            lc.u16()?; // lookupFlag
            let subtables = usize::from(lc.u16()?);
            let sub_offsets = lc.bytes(subtables * 2)?;
            if lookup_type == EXTENSION_LOOKUP_TYPE {
                for sub in sub_offsets.chunks_exact(2) {
                    let so = u16::from_be_bytes([sub[0], sub[1]]);
                    if let Some(table) = non_empty(lookup, i64::from(so)) {
                        if let Some(t) = table.get(2..4) {
                            out.push(u16::from_be_bytes([t[0], t[1]]));
                        }
                    }
                }
            } else {
                out.push(lookup_type);
            }
        }
        Ok(out)
    }
}

/// Lookup type of an Extension lookup (GSUB and GPOS share the number).
pub const EXTENSION_LOOKUP_TYPE: u16 = 9;

/// One Feature table: the feature parameters offset (0 = no parameters) and
/// the lookup indices the feature enables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureTable {
    pub feature_params_offset: u16,
    pub lookup_indices: Vec<u16>,
}

impl FeatureTable {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let feature_params_offset = c.u16()?;
        let count = usize::from(c.u16()?);
        let run = c.bytes(count * 2)?;
        let lookup_indices = run
            .chunks_exact(2)
            .map(|r| u16::from_be_bytes([r[0], r[1]]))
            .collect();
        Ok(Self {
            feature_params_offset,
            lookup_indices,
        })
    }
}

/// `LayoutCommon::ScriptRecord`: a 4-byte script tag and its offset within
/// the ScriptList.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptRecord {
    pub script_tag: Tag,
    pub script_offset: u16,
}

/// `LayoutCommon::ScriptList`: the ScriptRecords in the ScriptList table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptList {
    pub script_records: Vec<ScriptRecord>,
}

impl ScriptList {
    /// `ScriptList.read(data)` (BinData failure rules through [`Cursor`]).
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let count = c.u16()?;
        let records = read_records(&mut c, count)?;
        Ok(Self {
            script_records: records
                .into_iter()
                .map(|(script_tag, script_offset)| ScriptRecord {
                    script_tag,
                    script_offset,
                })
                .collect(),
        })
    }

    /// `script_records.map(&:script_tag)`.
    pub fn script_tags(&self) -> Vec<Tag> {
        self.script_records.iter().map(|r| r.script_tag).collect()
    }
}

/// `LayoutCommon::LangSysRecord`: a language-system tag and its offset within
/// the Script table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LangSysRecord {
    pub lang_sys_tag: Tag,
    pub lang_sys_offset: u16,
}

/// `LayoutCommon::Script`: the default LangSys offset and the LangSysRecords.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    pub default_lang_sys_offset: u16,
    pub lang_sys_records: Vec<LangSysRecord>,
}

impl Script {
    /// `Script.read(data)`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let default_lang_sys_offset = c.u16()?;
        let count = c.u16()?;
        let records = read_records(&mut c, count)?;
        Ok(Self {
            default_lang_sys_offset,
            lang_sys_records: records
                .into_iter()
                .map(|(lang_sys_tag, lang_sys_offset)| LangSysRecord {
                    lang_sys_tag,
                    lang_sys_offset,
                })
                .collect(),
        })
    }
}

/// `LayoutCommon::LangSys`: the resolved feature indices of one language
/// system (the reserved `lookupOrder` offset is kept as a typed field).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LangSys {
    pub lookup_order_offset: u16,
    pub required_feature_index: u16,
    pub feature_indices: Vec<u16>,
}

impl LangSys {
    /// `LangSys.read(data)`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let lookup_order_offset = c.u16()?;
        let required_feature_index = c.u16()?;
        let count = usize::from(c.u16()?);
        let run = c.bytes(count * 2)?;
        Ok(Self {
            lookup_order_offset,
            required_feature_index,
            feature_indices: run
                .chunks_exact(2)
                .map(|r| u16::from_be_bytes([r[0], r[1]]))
                .collect(),
        })
    }
}

/// `LayoutCommon::FeatureRecord`: a feature tag and its offset within the
/// FeatureList.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureRecord {
    pub feature_tag: Tag,
    pub feature_offset: u16,
}

/// `LayoutCommon::FeatureList`: the FeatureRecords in the FeatureList table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureList {
    pub feature_records: Vec<FeatureRecord>,
}

impl FeatureList {
    /// `FeatureList.read(data)`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let count = c.u16()?;
        let records = read_records(&mut c, count)?;
        Ok(Self {
            feature_records: records
                .into_iter()
                .map(|(feature_tag, feature_offset)| FeatureRecord {
                    feature_tag,
                    feature_offset,
                })
                .collect(),
        })
    }

    /// `feature_records.map(&:feature_tag)`.
    pub fn feature_tags(&self) -> Vec<Tag> {
        self.feature_records.iter().map(|r| r.feature_tag).collect()
    }
}

/// `LayoutCommon::LookupRecord`: a Lookup offset within the LookupList.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupRecord {
    pub lookup_offset: u16,
}

/// `LayoutCommon::LookupList`: the LookupRecords of the LookupList table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LookupList {
    pub lookup_records: Vec<LookupRecord>,
}

impl LookupList {
    /// `LookupList.read(data)`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let count = usize::from(c.u16()?);
        let run = c.bytes(count * 2)?;
        Ok(Self {
            lookup_records: run
                .chunks_exact(2)
                .map(|r| LookupRecord {
                    lookup_offset: u16::from_be_bytes([r[0], r[1]]),
                })
                .collect(),
        })
    }
}

/// `LayoutCommon::Lookup`: type, flag and the subtable offsets (the Ruby
/// record stops here; `markFilteringSet` is not part of it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lookup {
    pub lookup_type: u16,
    pub lookup_flag: u16,
    pub subtable_offsets: Vec<u16>,
}

impl Lookup {
    /// `Lookup.read(data)`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let lookup_type = c.u16()?;
        let lookup_flag = c.u16()?;
        let count = usize::from(c.u16()?);
        let run = c.bytes(count * 2)?;
        Ok(Self {
            lookup_type,
            lookup_flag,
            subtable_offsets: run
                .chunks_exact(2)
                .map(|r| u16::from_be_bytes([r[0], r[1]]))
                .collect(),
        })
    }
}

impl LayoutTable {
    fn feature_list_bytes(&self) -> Option<&[u8]> {
        if self.feature_list_offset == 0 {
            return None;
        }
        non_empty(
            &self.table_data,
            i64::from(self.feature_list_offset) - HEADER as i64,
        )
    }

    fn lookup_list_bytes(&self) -> Option<&[u8]> {
        if self.lookup_list_offset == 0 {
            return None;
        }
        non_empty(
            &self.table_data,
            i64::from(self.lookup_list_offset) - HEADER as i64,
        )
    }

    /// The typed ScriptList (`None` without a readable ScriptList section).
    pub fn script_list(&self) -> Option<ScriptList> {
        ScriptList::parse(self.script_list_data()?).ok()
    }

    /// The Script table a ScriptRecord points at.
    pub fn script(&self, record: &ScriptRecord) -> Option<Script> {
        let list = self.script_list_data()?;
        Script::parse(non_empty(list, i64::from(record.script_offset))?).ok()
    }

    /// The LangSys table at `lang_sys_offset` inside the Script table a
    /// ScriptRecord points at.
    pub fn lang_sys(&self, record: &ScriptRecord, lang_sys_offset: u16) -> Option<LangSys> {
        let list = self.script_list_data()?;
        let script = non_empty(list, i64::from(record.script_offset))?;
        LangSys::parse(non_empty(script, i64::from(lang_sys_offset))?).ok()
    }

    /// The typed FeatureList (`None` without a readable FeatureList section).
    pub fn feature_list(&self) -> Option<FeatureList> {
        FeatureList::parse(self.feature_list_bytes()?).ok()
    }

    /// The Feature table a FeatureRecord points at.
    pub fn feature(&self, record: &FeatureRecord) -> Option<FeatureTable> {
        let list = self.feature_list_bytes()?;
        FeatureTable::parse(non_empty(list, i64::from(record.feature_offset))?).ok()
    }

    /// The raw Feature table bytes a FeatureRecord points at (starting at the
    /// table's own `featureParamsOffset` field). Additive helper for readers
    /// that interpret the feature parameters (e.g. stylistic set UI names).
    pub fn feature_bytes(&self, record: &FeatureRecord) -> Option<&[u8]> {
        let list = self.feature_list_bytes()?;
        non_empty(list, i64::from(record.feature_offset))
    }

    /// The typed LookupList (`None` without a readable LookupList section).
    pub fn lookup_list(&self) -> Option<LookupList> {
        LookupList::parse(self.lookup_list_bytes()?).ok()
    }

    /// The Lookup table a LookupRecord points at.
    pub fn lookup(&self, record: &LookupRecord) -> Option<Lookup> {
        let list = self.lookup_list_bytes()?;
        Lookup::parse(non_empty(list, i64::from(record.lookup_offset))?).ok()
    }
}

impl Font<'_> {
    /// `font.table("GSUB")`: `Err` when the mode gates it out or it is too short.
    pub fn gsub(&self) -> Result<Option<LayoutTable>, Error> {
        self.parsed("GSUB", LayoutTable::from_bytes)
    }

    /// `font.table("GPOS")`.
    pub fn gpos(&self) -> Result<Option<LayoutTable>, Error> {
        self.parsed("GPOS", LayoutTable::from_bytes)
    }
}

#[cfg(test)]
mod typed_tests {
    use super::*;

    fn sample_table() -> Vec<u8> {
        let mut d = vec![0u8; 10];
        let script_list_off = d.len() as u16;
        d.extend([0, 1]); // ScriptList: scriptCount 1
        d.extend(*b"latn");
        d.extend(8u16.to_be_bytes());
        let script_at = d.len();
        d.extend([0u8; 10]); // Script placeholder: default offset, count, record
        let lang_sys_at = d.len();
        d.extend([0, 0, 0xff, 0xff, 0, 2, 0, 0, 0, 1]); // LangSys: [0, 1]
        let lang_sys_off = (lang_sys_at - script_at) as u16;
        d[script_at..script_at + 2].copy_from_slice(&lang_sys_off.to_be_bytes());
        d[script_at + 2..script_at + 4].copy_from_slice(&1u16.to_be_bytes());
        d[script_at + 4..script_at + 8].copy_from_slice(b"dflt");
        d[script_at + 8..script_at + 10].copy_from_slice(&lang_sys_off.to_be_bytes());
        let feature_list_off = d.len() as u16;
        d.extend([0, 1]);
        d.extend(*b"kern");
        d.extend(8u16.to_be_bytes());
        d.extend([0, 0, 0, 1, 0, 0]); // Feature: params 0, one lookup index 0
        let lookup_list_off = d.len() as u16;
        d.extend([0, 1]);
        d.extend(4u16.to_be_bytes());
        d.extend([0, 2, 0, 0, 0, 1, 0, 8]); // Lookup: type 2, flag 0, one subtable at 8
        d[4..6].copy_from_slice(&script_list_off.to_be_bytes());
        d[6..8].copy_from_slice(&feature_list_off.to_be_bytes());
        d[8..10].copy_from_slice(&lookup_list_off.to_be_bytes());
        d
    }

    #[test]
    fn resolves_typed_script_feature_and_lookup_tables() {
        let t = LayoutTable::from_bytes(&sample_table()).unwrap();
        let list = t.script_list().unwrap();
        assert_eq!(list.script_tags(), vec![*b"latn"]);
        let record = list.script_records[0];
        let script = t.script(&record).unwrap();
        assert_eq!(script.lang_sys_records[0].lang_sys_tag, *b"dflt");
        let lang = t.lang_sys(&record, script.default_lang_sys_offset).unwrap();
        assert_eq!(lang.required_feature_index, 0xFFFF);
        assert_eq!(lang.feature_indices, vec![0, 1]);
        let fl = t.feature_list().unwrap();
        assert_eq!(fl.feature_tags(), vec![*b"kern"]);
        let feature = t.feature(&fl.feature_records[0]).unwrap();
        assert_eq!(feature.lookup_indices, vec![0]);
        let ll = t.lookup_list().unwrap();
        let lookup = t.lookup(&ll.lookup_records[0]).unwrap();
        assert_eq!((lookup.lookup_type, lookup.lookup_flag), (2, 0));
        assert_eq!(lookup.subtable_offsets, vec![8]);
        // The older tag-level helpers agree.
        assert_eq!(t.scripts(), vec![*b"latn"]);
        assert_eq!(t.features(b"latn"), vec![*b"kern"]);
        assert_eq!(t.lookup_types(), vec![2]);
    }

    #[test]
    fn absent_sections_are_none() {
        let t = LayoutTable::from_bytes(&[0, 1, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert!(t.script_list().is_none());
        assert!(t.feature_list().is_none());
        assert!(t.lookup_list().is_none());
    }
}
