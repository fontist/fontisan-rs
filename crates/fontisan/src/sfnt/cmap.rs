//! `cmap` as Ruby reads it (`Fontisan::Tables::Cmap`): ONE subtable chosen by
//! (3,10), then (3,1), then the first platform-0 record, only formats 4 and 12
//! are decoded, and gid 0 is dropped. read-fonts decodes the subtables; the
//! selection is Ruby's own, not skrifa's `Charmap` (docs/substrate.md, 1b).
use super::cursor::Cursor;
use super::error::Error;
use super::font::Font;

const MAX_CODEPOINT: u32 = 0x10_FFFF;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cmap {
    pub version: u16,
    pub num_tables: u16,
    data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    platform_id: u16,
    encoding_id: u16,
    offset: u32,
}

fn be16(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Ruby's `parse_format_4`: the declared `length` (not the table's end) bounds the
/// four segment arrays, a subtable declaring more than the cmap holds is dropped, and
/// a segment whose arrays were cut short by that bound is skipped (Ruby raises
/// NoMethodError there; the fix makes it a skip on both tiers).
fn format4(d: &[u8], m: &mut Vec<(u32, u32)>) {
    if d.len() < 14 {
        return;
    }
    let (Some(length), Some(x2)) = (be16(d, 2), be16(d, 6)) else {
        return;
    };
    let length = length as usize;
    if length > d.len() {
        return;
    }
    let seg_count = x2 as usize / 2;
    let read_array = |start: usize| -> Vec<u16> {
        (0..seg_count)
            .map(|i| start + i * 2)
            .take_while(|o| o + 2 <= length)
            .filter_map(|o| be16(d, o))
            .collect()
    };
    let ends = read_array(14);
    // reservedPad sits after the end codes, whether or not they were all read.
    let starts = read_array(14 + seg_count * 2 + 2);
    let deltas = read_array(14 + seg_count * 4 + 2);
    let range_pos = 14 + seg_count * 6 + 2;
    let ranges = read_array(range_pos);
    // Ruby maps segment by segment, code by code, a later segment overwriting an
    // earlier one, so thousands of overlapping full-range segments are quadratic.
    // Same result in one pass: walk the segments last to first and fill only codes no
    // later segment has claimed (`find`). A code that maps to glyph 0 or past the
    // table is never stored, so it does not claim; for a range-offset segment the
    // glyph array only gets further out as the code grows, so the first code past
    // `length` ends that segment.
    let usable = |i: usize| match (starts.get(i), ends.get(i), deltas.get(i), ranges.get(i)) {
        (Some(&s), Some(&e), Some(_), Some(_)) if s != 0xFFFF && s <= e => Some((s, e)),
        _ => None,
    };
    let mut prev_end: Option<u16> = None;
    let mut disjoint = true;
    for (s, e) in (0..seg_count).filter_map(usable) {
        if prev_end.is_some_and(|p| s <= p) {
            disjoint = false;
            break;
        }
        prev_end = Some(e);
    }
    let mut claims = Claims::new(disjoint, 0x1_0000);
    let order: Box<dyn Iterator<Item = usize>> = if disjoint {
        Box::new(0..seg_count)
    } else {
        Box::new((0..seg_count).rev())
    };
    for i in order {
        let (Some(&start), Some(&end), Some(&delta), Some(&range)) =
            (starts.get(i), ends.get(i), deltas.get(i), ranges.get(i))
        else {
            continue;
        };
        if start == 0xFFFF {
            continue;
        }
        let mut code = start as u32;
        while code <= end as u32 {
            let c = claims.find(code);
            if c > end as u32 {
                break;
            }
            let cc = c as u16;
            let glyph = if range == 0 {
                cc.wrapping_add(delta)
            } else {
                let at = range_pos + i * 2 + range as usize + (cc - start) as usize * 2;
                if at + 2 > length {
                    break;
                }
                match be16(d, at) {
                    Some(0) | None => {
                        code = c + 1;
                        continue;
                    }
                    Some(g) => g.wrapping_add(delta),
                }
            };
            if glyph != 0 {
                m.push((c, glyph as u32));
                claims.claim(c);
            }
            code = c + 1;
        }
    }
    claims.finish(m);
}

/// Ruby's `parse_format_12`: a declared `length` past the cmap drops the subtable,
/// groups are read while they fit in `length`, and a group's end is clamped to
/// U+10FFFF.
fn format12(d: &[u8], m: &mut Vec<(u32, u32)>) {
    if d.len() < 16 {
        return;
    }
    let (Some(length), Some(groups)) = (be32(d, 4), be32(d, 12)) else {
        return;
    };
    let length = length as usize;
    if length > d.len() {
        return;
    }
    // Ruby maps every group code by code, a later group overwriting an earlier one.
    // Overlapping groups, each spanning most of the codepoint range, make that
    // quadratic (fuzz: ~13 s debug for 3k groups). Same result in one pass: walk the
    // groups last to first and fill only codes no later group has claimed, found
    // through a "next unclaimed code" union-find.
    let mut spans = Vec::new();
    let mut off = 16usize;
    for _ in 0..groups {
        if off + 12 > length {
            break;
        }
        let (Some(start), Some(end), Some(gid)) =
            (be32(d, off), be32(d, off + 4), be32(d, off + 8))
        else {
            break;
        };
        spans.push((start, end.min(MAX_CODEPOINT), gid));
        off += 12;
    }
    let mut prev_end: Option<u32> = None;
    let mut disjoint = true;
    for &(start, end, _) in spans.iter().filter(|s| s.0 <= s.1) {
        if prev_end.is_some_and(|p| start <= p) {
            disjoint = false;
            break;
        }
        prev_end = Some(end);
    }
    let mut claims = if spans.iter().any(|s| s.0 <= s.1) {
        Claims::new(disjoint, MAX_CODEPOINT + 1)
    } else {
        Claims::Disjoint
    };
    let order: Box<dyn Iterator<Item = &(u32, u32, u32)>> = if disjoint {
        Box::new(spans.iter())
    } else {
        Box::new(spans.iter().rev())
    };
    for &(start, end, gid) in order {
        if start > end {
            continue;
        }
        // Glyph 0 is never stored, so it must not claim its code for earlier groups.
        let mut code = if gid == 0 { start + 1 } else { start };
        while code <= end {
            let c = claims.find(code);
            if c > end {
                break;
            }
            m.push((
                c,
                (gid as u64 + (c - start) as u64).min(u32::MAX as u64) as u32,
            ));
            claims.claim(c);
            code = c + 1;
        }
    }
    claims.finish(m);
}

/// Codes already claimed by a later segment or group. Ordinary fonts list their
/// segments ascending and disjoint; then nothing can be overwritten, so no claim
/// table is allocated (it is 4.4 MB for format 12) and the walk goes forward.
enum Claims {
    Disjoint,
    Overlap(Vec<u32>),
}

impl Claims {
    fn new(disjoint: bool, size: u32) -> Self {
        if disjoint {
            Claims::Disjoint
        } else {
            Claims::Overlap((0..=size).collect())
        }
    }

    fn find(&mut self, x: u32) -> u32 {
        match self {
            Claims::Disjoint => x,
            Claims::Overlap(next) => find(next, x),
        }
    }

    fn claim(&mut self, c: u32) {
        if let Claims::Overlap(next) = self {
            next[c as usize] = c + 1;
        }
    }

    /// Restore ascending code order after a last-to-first walk.
    fn finish(&self, m: &mut [(u32, u32)]) {
        if matches!(self, Claims::Overlap(_)) {
            m.sort_unstable_by_key(|&(c, _)| c);
        }
    }
}

/// Union-find root: the smallest unclaimed code at or above `x` (path halving).
fn find(next: &mut [u32], mut x: u32) -> u32 {
    while next[x as usize] != x {
        let p = next[x as usize];
        next[x as usize] = next[p as usize];
        x = next[x as usize];
    }
    x
}

/// The encoding-record preference for the best Unicode cmap subtable:
/// Windows UCS-4 and Unicode full (format 12) over Windows BMP (format 4),
/// then the Unicode BMP encodings (`fontTools.getBestCmap` order).
const BEST_PREFERENCE: [(u16, Option<u16>); 8] = [
    (3, Some(10)),
    (0, Some(6)),
    (0, Some(4)),
    (3, Some(1)),
    (0, Some(3)),
    (0, Some(2)),
    (0, Some(1)),
    (0, Some(0)),
];

/// Ranking of a candidate subtable for the best Unicode cmap: format 12
/// subtables win over format 4 ones, then the [`BEST_PREFERENCE`] order,
/// then any remaining record in record order.
fn best_rank(platform: u16, encoding: u16, format: u16) -> (u8, u16, u8) {
    let format_rank = match format {
        12 => 0,
        4 => 1,
        _ => 2,
    };
    let pref = BEST_PREFERENCE
        .iter()
        .position(|&(p, e)| p == platform && e.is_none_or(|e| e == encoding))
        .unwrap_or(BEST_PREFERENCE.len());
    (format_rank, pref as u16, 0)
}

fn read_records(data: &[u8], num_tables: u16) -> Vec<Record> {
    let mut out = Vec::new();
    let mut off = 4;
    for _ in 0..num_tables {
        if off + 8 > data.len() {
            break;
        }
        let d = &data[off..off + 8];
        out.push(Record {
            platform_id: u16::from_be_bytes([d[0], d[1]]),
            encoding_id: u16::from_be_bytes([d[2], d[3]]),
            offset: u32::from_be_bytes([d[4], d[5], d[6], d[7]]),
        });
        off += 8;
    }
    out
}

fn raw_subtable<'a>(data: &'a [u8], r: &Record) -> Option<&'a [u8]> {
    let off = r.offset as usize;
    (off < data.len()).then(|| &data[off..])
}

/// The best Unicode cmap encoding record (`(record, subtable format)`) of raw
/// `cmap` table bytes: format 12 `(0,4)` / `(3,10)` over format 4 `(3,1)`,
/// both formats decoded by this module; `None` when no record holds a format 4
/// or 12 subtable.
fn best_record(data: &[u8]) -> Option<(Record, u16)> {
    if data.len() < 4 {
        return None;
    }
    let num_tables = u16::from_be_bytes([data[2], data[3]]);
    let mut best: Option<((u8, u16, u8), Record, u16)> = None;
    for r in read_records(data, num_tables) {
        let Some(sub) = raw_subtable(data, &r) else {
            continue;
        };
        let Some(format) = be16(sub, 0) else {
            continue;
        };
        if !matches!(format, 4 | 12) {
            continue;
        }
        let rank = best_rank(r.platform_id, r.encoding_id, format);
        if best.as_ref().is_none_or(|(b, _, _)| rank < *b) {
            best = Some((rank, r, format));
        }
    }
    best.map(|(_, r, f)| (r, f))
}

/// Decode the best Unicode cmap subtable of raw `cmap` table bytes into
/// sorted `(codepoint, glyph)` pairs (gid 0 dropped).
fn decode_best(data: &[u8]) -> Vec<(u32, u32)> {
    let Some((r, format)) = best_record(data) else {
        return Vec::new();
    };
    let Some(sub) = raw_subtable(data, &r) else {
        return Vec::new();
    };
    let mut m: Vec<(u32, u32)> = Vec::new();
    match format {
        4 => format4(sub, &mut m),
        12 => format12(sub, &mut m),
        _ => {}
    }
    m
}

struct Seg4 {
    start: u16,
    end: u16,
    delta: u16,
    range: u16,
    index: usize,
}

enum BestKind<'a> {
    /// A well-formed, sorted, disjoint format 4 subtable.
    Format4 {
        sub: &'a [u8],
        segs: Vec<Seg4>,
        range_pos: usize,
        length: usize,
    },
    /// A well-formed, sorted, disjoint format 12 subtable: `count` 12-byte
    /// groups starting at byte 16.
    Format12 { sub: &'a [u8], count: usize },
    /// A format 4 subtable the fast path rejected (unsorted, overlapping or
    /// malformed): looked up per code with Ruby's last-nonzero-wins rule
    /// instead of decoding the whole table for each glyph.
    Format4Raw { sub: &'a [u8], length: usize },
    /// A format 12 subtable the fast path rejected: same per-code lookup.
    Format12Raw { sub: &'a [u8], length: usize },
    /// Any other selected subtable: the decoded mapping, binary searched.
    Decoded(Vec<(u32, u32)>),
}

fn format4_raw_kind(sub: &[u8]) -> BestKind<'_> {
    let Some(length) = be16(sub, 2).map(usize::from) else {
        return BestKind::Decoded(Vec::new());
    };
    if sub.len() < 14 || length > sub.len() {
        return BestKind::Decoded(Vec::new());
    }
    BestKind::Format4Raw { sub, length }
}

fn format12_raw_kind(sub: &[u8]) -> BestKind<'_> {
    let Some(length) = be32(sub, 4).map(|v| v as usize) else {
        return BestKind::Decoded(Vec::new());
    };
    if sub.len() < 16 || length > sub.len() {
        return BestKind::Decoded(Vec::new());
    }
    BestKind::Format12Raw { sub, length }
}

/// Ruby's format 4 mapping of one code: the last segment (in table order)
/// that yields a non-zero glyph wins; a zero result does not overwrite an
/// earlier mapping.
fn format4_raw_glyph(sub: &[u8], length: usize, cp: u32) -> u32 {
    let Some(seg_count) = be16(sub, 6).map(|v| usize::from(v) / 2) else {
        return 0;
    };
    let fits = |start: usize| length.saturating_sub(start) / 2;
    let starts_at = 14 + seg_count * 2 + 2;
    let deltas_at = 14 + seg_count * 4 + 2;
    let range_pos = 14 + seg_count * 6 + 2;
    let usable = seg_count
        .min(fits(14))
        .min(fits(starts_at))
        .min(fits(deltas_at))
        .min(fits(range_pos));
    let cc = cp as u16;
    for i in (0..usable).rev() {
        let (Some(start), Some(end), Some(delta), Some(range)) = (
            be16(sub, starts_at + i * 2),
            be16(sub, 14 + i * 2),
            be16(sub, deltas_at + i * 2),
            be16(sub, range_pos + i * 2),
        ) else {
            continue;
        };
        if start == 0xFFFF || start > end || cp < u32::from(start) || cp > u32::from(end) {
            continue;
        }
        let glyph = if range == 0 {
            cc.wrapping_add(delta)
        } else {
            let at = range_pos + i * 2 + usize::from(range) + usize::from(cc - start) * 2;
            if at + 2 > length {
                continue;
            }
            match be16(sub, at) {
                Some(0) | None => 0,
                Some(g) => g.wrapping_add(delta),
            }
        };
        if glyph != 0 {
            return u32::from(glyph);
        }
    }
    0
}

/// Ruby's format 12 mapping of one code: the last group (in table order)
/// that yields a non-zero glyph wins; glyph id 0 never claims its code.
fn format12_raw_glyph(sub: &[u8], length: usize, cp: u32) -> u32 {
    let Some(count) = be32(sub, 12).map(|v| v as usize) else {
        return 0;
    };
    let actual = count.min(length.saturating_sub(16) / 12);
    for i in (0..actual).rev() {
        let off = 16 + i * 12;
        let (Some(start), Some(end), Some(gid)) =
            (be32(sub, off), be32(sub, off + 4), be32(sub, off + 8))
        else {
            continue;
        };
        let end = end.min(MAX_CODEPOINT);
        if cp < start || cp > end {
            continue;
        }
        let glyph = (u64::from(gid) + u64::from(cp - start)).min(u64::from(u32::MAX)) as u32;
        if glyph != 0 {
            return glyph;
        }
    }
    0
}

/// A borrowed lookup over the best Unicode cmap subtable of `cmap` table bytes
/// (the [`Cmap::mappings`] selection without its Ruby-parity quirks), used by
/// `Font::glyph_for` and the text shaper so a lookup does not decode the whole
/// map on every call.
pub(crate) struct BestCmap<'a> {
    kind: Option<BestKind<'a>>,
}

impl<'a> BestCmap<'a> {
    pub(crate) fn parse(data: &'a [u8]) -> Self {
        let Some((r, format)) = best_record(data) else {
            return Self { kind: None };
        };
        let Some(sub) = raw_subtable(data, &r) else {
            return Self { kind: None };
        };
        let kind = match format {
            12 => parse_format12_lookup(sub).unwrap_or_else(|| format12_raw_kind(sub)),
            4 => parse_format4_lookup(sub).unwrap_or_else(|| format4_raw_kind(sub)),
            _ => BestKind::Decoded(Vec::new()),
        };
        Self { kind: Some(kind) }
    }

    /// Glyph id for `cp` (0 = unmapped), matching the decoded mapping of the
    /// best subtable.
    pub(crate) fn glyph(&self, cp: u32) -> u32 {
        match &self.kind {
            None => 0,
            Some(BestKind::Format12 { sub, count }) => {
                // Groups are sorted and disjoint: find the last group whose
                // startCharCode is <= cp. Only the start code is read during
                // the search; the end and glyph id once a group is found.
                let Some(groups) = sub.get(16..16 + count * 12) else {
                    return 0;
                };
                let start_at = |i: usize| -> u32 {
                    let at = i * 12;
                    u32::from_be_bytes([groups[at], groups[at + 1], groups[at + 2], groups[at + 3]])
                };
                let mut lo = 0usize;
                let mut hi = *count;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if start_at(mid) <= cp {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                let Some(i) = lo.checked_sub(1) else {
                    return 0;
                };
                let at = i * 12;
                let start = start_at(i);
                let end = u32::from_be_bytes([
                    groups[at + 4],
                    groups[at + 5],
                    groups[at + 6],
                    groups[at + 7],
                ])
                .min(MAX_CODEPOINT);
                if cp > end {
                    return 0;
                }
                let gid = u32::from_be_bytes([
                    groups[at + 8],
                    groups[at + 9],
                    groups[at + 10],
                    groups[at + 11],
                ]);
                let gid = (u64::from(gid) + u64::from(cp - start)).min(u64::from(u32::MAX));
                if gid == 0 { 0 } else { gid as u32 }
            }
            Some(BestKind::Format4 {
                sub,
                segs,
                range_pos,
                length,
            }) => {
                if cp > u32::from(u16::MAX) {
                    return 0;
                }
                let code = cp as u16;
                let i = segs.partition_point(|s| s.end < code);
                let Some(seg) = segs.get(i) else {
                    return 0;
                };
                if code < seg.start {
                    return 0;
                }
                let glyph = if seg.range == 0 {
                    code.wrapping_add(seg.delta)
                } else {
                    let at = range_pos
                        + seg.index * 2
                        + usize::from(seg.range)
                        + usize::from(code - seg.start) * 2;
                    if at + 2 > *length {
                        return 0;
                    }
                    match be16(sub, at) {
                        Some(0) | None => return 0,
                        Some(g) => g.wrapping_add(seg.delta),
                    }
                };
                u32::from(glyph)
            }
            Some(BestKind::Format4Raw { sub, length }) => format4_raw_glyph(sub, *length, cp),
            Some(BestKind::Format12Raw { sub, length }) => format12_raw_glyph(sub, *length, cp),
            Some(BestKind::Decoded(m)) => m
                .binary_search_by_key(&cp, |&(c, _)| c)
                .ok()
                .map_or(0, |i| m[i].1),
        }
    }
}

/// Parse a format 12 subtable into sorted disjoint groups; `None` (fall back to
/// the decoded mapping) when the table is malformed, unsorted or overlapping.
fn parse_format12_lookup(sub: &[u8]) -> Option<BestKind<'_>> {
    if sub.len() < 16 {
        return None;
    }
    let length = be32(sub, 4)? as usize;
    if length > sub.len() {
        return None;
    }
    let count = be32(sub, 12)? as usize;
    // Groups are read while they fit inside the declared length; a hostile
    // count cannot allocate past the table and the loop is bounded by it.
    let mut actual = 0usize;
    let mut off = 16usize;
    let mut prev_end: Option<u32> = None;
    for _ in 0..count {
        if off + 12 > length {
            break;
        }
        let start = be32(sub, off)?;
        let end = be32(sub, off + 4)?.min(MAX_CODEPOINT);
        if start > end {
            return None;
        }
        if prev_end.is_some_and(|p| start <= p) {
            return None;
        }
        prev_end = Some(end);
        actual += 1;
        off += 12;
    }
    Some(BestKind::Format12 { sub, count: actual })
}

/// Parse a format 4 subtable into sorted disjoint segments; `None` (fall back
/// to the decoded mapping) when the table is malformed, unsorted or overlapping.
fn parse_format4_lookup(sub: &[u8]) -> Option<BestKind<'_>> {
    if sub.len() < 14 {
        return None;
    }
    let length = usize::from(be16(sub, 2)?);
    if length > sub.len() {
        return None;
    }
    let seg_count = usize::from(be16(sub, 6)?) / 2;
    let read_count = |start: usize| -> usize {
        (0..seg_count)
            .map(|i| start + i * 2)
            .take_while(|o| o + 2 <= length)
            .count()
    };
    let n_ends = read_count(14);
    let starts_at = 14 + seg_count * 2 + 2;
    let deltas_at = 14 + seg_count * 4 + 2;
    let range_pos = 14 + seg_count * 6 + 2;
    let n_starts = read_count(starts_at);
    let n_deltas = read_count(deltas_at);
    let n_ranges = read_count(range_pos);
    let usable = n_ends.min(n_starts).min(n_deltas).min(n_ranges);
    let mut segs = Vec::with_capacity(usable);
    let mut prev_end: Option<u16> = None;
    for i in 0..usable {
        let start = be16(sub, starts_at + i * 2)?;
        let end = be16(sub, 14 + i * 2)?;
        let delta = be16(sub, deltas_at + i * 2)?;
        let range = be16(sub, range_pos + i * 2)?;
        if start == 0xFFFF || start > end {
            continue;
        }
        if prev_end.is_some_and(|p| start <= p) {
            return None;
        }
        prev_end = Some(end);
        segs.push(Seg4 {
            start,
            end,
            delta,
            range,
            index: i,
        });
    }
    Some(BestKind::Format4 {
        sub,
        segs,
        range_pos,
        length,
    })
}

/// Sorted inclusive codepoint ranges of sorted `(codepoint, glyph)` pairs,
/// merging adjacent codepoints.
fn ranges_of(m: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &(cp, _) in m {
        match out.last_mut() {
            Some(last) if last.1.checked_add(1) == Some(cp) => last.1 = cp,
            _ => out.push((cp, cp)),
        }
    }
    out
}

/// The best Unicode cmap mapping of raw `cmap` table bytes (format 12 over
/// format 4), sorted `(codepoint, glyph)` pairs.
pub(crate) fn best_mappings_of(data: &[u8]) -> Vec<(u32, u32)> {
    decode_best(data)
}

/// Sorted inclusive coverage ranges of raw `cmap` table bytes through the best
/// Unicode cmap.
pub(crate) fn coverage_ranges_of(data: &[u8]) -> Vec<(u32, u32)> {
    ranges_of(&decode_best(data))
}

impl Cmap {
    pub(crate) fn parse(raw: &[u8]) -> Result<Self, Error> {
        if raw.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(raw, 0);
        Ok(Self {
            version: c.u16()?,
            num_tables: c.u16()?,
            data: raw.to_vec(),
        })
    }

    /// Encoding records, stopping at the first one that does not fit.
    fn records(&self) -> Vec<Record> {
        read_records(&self.data, self.num_tables)
    }

    /// The record's subtable bytes, `None` when the offset is past the table.
    fn subtable(&self, r: &Record) -> Option<&[u8]> {
        raw_subtable(&self.data, r)
    }

    /// Every encoding record's decoded mapping, in record order, for the
    /// records that hold a format 4 or 12 subtable: `(format, mappings)`.
    /// Records with another format or an offset past the table are skipped.
    pub fn subtable_maps(&self) -> Vec<(u16, Vec<(u32, u32)>)> {
        let mut out = Vec::new();
        for r in self.records() {
            let Some(sub) = self.subtable(&r) else {
                continue;
            };
            if sub.len() < 2 {
                continue;
            }
            let format = u16::from_be_bytes([sub[0], sub[1]]);
            let mut m: Vec<(u32, u32)> = Vec::new();
            match format {
                4 => format4(sub, &mut m),
                12 => format12(sub, &mut m),
                _ => continue,
            }
            out.push((format, m));
        }
        out
    }

    /// Distinct subtable formats over all records, ascending.
    pub fn subtable_formats(&self) -> Vec<u16> {
        let mut f: Vec<u16> = self
            .records()
            .iter()
            .filter_map(|r| self.subtable(r))
            .filter(|s| s.len() >= 2)
            .map(|s| u16::from_be_bytes([s[0], s[1]]))
            .collect();
        f.sort_unstable();
        f.dedup();
        f
    }

    /// Sorted unique codepoints mapped to a nonzero glyph by the chosen subtable.
    pub fn codepoints(&self) -> Vec<u32> {
        self.mappings().into_iter().map(|(c, _)| c).collect()
    }

    /// `Cmap#unicode_mappings`: (codepoint, glyph) pairs of the chosen subtable
    /// with a nonzero glyph, sorted by codepoint, one pair per codepoint.
    pub fn mappings(&self) -> Vec<(u32, u32)> {
        let recs = self.records();
        let pick = |p: u16, e: Option<u16>| {
            recs.iter()
                .find(|r| r.platform_id == p && e.is_none_or(|e| r.encoding_id == e))
                .and_then(|r| self.subtable(r))
        };
        let Some(sub) = pick(3, Some(10))
            .or_else(|| pick(3, Some(1)))
            .or_else(|| pick(0, None))
        else {
            return Vec::new();
        };
        let mut m: Vec<(u32, u32)> = Vec::new();
        match sub.get(0..2).map(|b| u16::from_be_bytes([b[0], b[1]])) {
            Some(4) => format4(sub, &mut m),
            Some(12) => format12(sub, &mut m),
            _ => {}
        }
        m
    }

    /// `(codepoint, glyph)` pairs of the best Unicode cmap subtable: a format
    /// 12 `(3,10)` / `(0,4)` subtable wins over a format 4 `(3,1)` one (the
    /// fontTools/skrifa selection), unlike [`Cmap::mappings`] which reproduces
    /// the Ruby reference's `(3,10) -> (3,1) -> platform 0` order. Sorted by
    /// codepoint, gid 0 dropped.
    pub fn best_mappings(&self) -> Vec<(u32, u32)> {
        decode_best(&self.data)
    }

    /// Distinct codepoints of the best Unicode cmap subtable.
    pub fn best_codepoints(&self) -> Vec<u32> {
        self.best_mappings().into_iter().map(|(c, _)| c).collect()
    }
}

// ---- structural audit view (`CmapCheck`) --------------------------------

/// The `cmap` header as the structural `cmap` audit reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CmapAuditHeader {
    pub version: u16,
    pub num_tables: u16,
}

/// One format 12 group (`startCharCode`, `endCharCode`; the glyph id is not
/// part of the structural check).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CmapGroup {
    pub start_char_code: u32,
    pub end_char_code: u32,
}

/// A subtable header as the structural `cmap` audit sees it (including the
/// reference's `numGroups`-at-bytes-10..14 quirk).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CmapSubtable {
    /// The subtable offset is past the table end (fewer than 2 bytes there).
    OffsetBeyondEnd,
    /// The format word is readable but the fixed header for that format does
    /// not fit in the table (the check stays silent).
    HeaderTruncated,
    Format0 {
        truncated: bool,
    },
    Format4 {
        seg_count_x2: u16,
        seg_count: usize,
        last_end: Option<u16>,
        reserved_pad: Option<u16>,
    },
    Format6 {
        first: u16,
        count: u16,
        truncated: bool,
    },
    Format12 {
        num_groups: u32,
        groups: Vec<CmapGroup>,
    },
    Format14,
    Unknown(u16),
}

/// One encoding record and its subtable view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmapEncodingRecord {
    pub platform_id: u16,
    pub encoding_id: u16,
    pub subtable_offset: u32,
    pub subtable: CmapSubtable,
}

/// The `cmap` table parsed for the structural audit: header (when at least
/// 4 bytes exist), encoding records (`None` when the record array does not
/// fit — Ruby's `Array.new { break }` returning nil) and typed subtable
/// headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmapAudit {
    pub byte_len: usize,
    pub header: Option<CmapAuditHeader>,
    pub records: Option<Vec<CmapEncodingRecord>>,
}

fn audit_u16(raw: &[u8], at: usize) -> Option<u16> {
    raw.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn audit_u32(raw: &[u8], at: usize) -> Option<u32> {
    raw.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn audit_subtable(raw: &[u8], off: usize) -> CmapSubtable {
    let Some(format) = audit_u16(raw, off) else {
        return CmapSubtable::OffsetBeyondEnd;
    };
    match format {
        0 => CmapSubtable::Format0 {
            truncated: off.saturating_add(262) > raw.len(),
        },
        4 => {
            if off.saturating_add(14) > raw.len() {
                return CmapSubtable::HeaderTruncated;
            }
            let seg_count_x2 = audit_u16(raw, off + 6).unwrap();
            let seg_count = usize::from(seg_count_x2) / 2;
            let end_codes_start = off + 14;
            let last_end =
                if seg_count > 0 && end_codes_start.saturating_add(seg_count * 2) <= raw.len() {
                    audit_u16(raw, end_codes_start + (seg_count - 1) * 2)
                } else {
                    None
                };
            let pad_off = end_codes_start.saturating_add(seg_count * 2);
            let reserved_pad = if pad_off.saturating_add(2) <= raw.len() {
                audit_u16(raw, pad_off)
            } else {
                None
            };
            CmapSubtable::Format4 {
                seg_count_x2,
                seg_count,
                last_end,
                reserved_pad,
            }
        }
        6 => {
            if off.saturating_add(10) > raw.len() {
                return CmapSubtable::HeaderTruncated;
            }
            let first = audit_u16(raw, off + 6).unwrap();
            let count = audit_u16(raw, off + 8).unwrap();
            let truncated = off.saturating_add(10) + usize::from(count) * 2 > raw.len();
            CmapSubtable::Format6 {
                first,
                count,
                truncated,
            }
        }
        12 => {
            if off.saturating_add(16) > raw.len() {
                return CmapSubtable::HeaderTruncated;
            }
            // Ruby unpacks the format 12 header with "nnNnN": numGroups is
            // the u32 at bytes 10..14 (a reference quirk).
            let num_groups = audit_u32(raw, off + 10).unwrap();
            let groups_start = off + 16;
            let n = usize::try_from(num_groups).unwrap_or(usize::MAX);
            let groups = match n
                .checked_mul(12)
                .and_then(|len| groups_start.checked_add(len))
            {
                Some(end) if n > 0 && end <= raw.len() => (0..n)
                    .map(|g| {
                        let at = groups_start + g * 12;
                        CmapGroup {
                            start_char_code: audit_u32(raw, at).unwrap(),
                            end_char_code: audit_u32(raw, at + 4).unwrap(),
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            CmapSubtable::Format12 { num_groups, groups }
        }
        14 => CmapSubtable::Format14,
        other => CmapSubtable::Unknown(other),
    }
}

impl CmapAudit {
    fn parse(data: &[u8]) -> Self {
        if data.len() < 4 {
            return Self {
                byte_len: data.len(),
                header: None,
                records: None,
            };
        }
        let version = audit_u16(data, 0).unwrap();
        let num_tables = audit_u16(data, 2).unwrap();
        let count = usize::from(num_tables);
        let records = if 4 + 8 * count > data.len() {
            None
        } else {
            Some(
                (0..count)
                    .map(|i| {
                        let o = 4 + 8 * i;
                        let subtable_offset = audit_u32(data, o + 4).unwrap();
                        CmapEncodingRecord {
                            platform_id: audit_u16(data, o).unwrap(),
                            encoding_id: audit_u16(data, o + 2).unwrap(),
                            subtable_offset,
                            subtable: audit_subtable(data, subtable_offset as usize),
                        }
                    })
                    .collect(),
            )
        };
        Self {
            byte_len: data.len(),
            header: Some(CmapAuditHeader {
                version,
                num_tables,
            }),
            records,
        }
    }
}

impl Font<'_> {
    /// The `cmap` table as the structural audit reads it; `None` when the
    /// table is absent or its data is unreadable.
    pub fn cmap_audit(&self) -> Option<CmapAudit> {
        self.table_data("cmap").map(CmapAudit::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fuzz finding (1j-parsers): one format 12 group spanning the whole u32 range
    /// made `codepoints()` run for minutes and allocate without bound.
    #[test]
    fn format_12_group_spanning_u32_is_bounded() {
        let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        raw.extend_from_slice(&[0, 12, 0, 0]); // format 12, reserved
        raw.extend_from_slice(&28u32.to_be_bytes()); // length
        raw.extend_from_slice(&0u32.to_be_bytes()); // language
        raw.extend_from_slice(&1u32.to_be_bytes()); // one group
        for v in [0u32, u32::MAX, 1] {
            raw.extend_from_slice(&v.to_be_bytes());
        }
        let cps = Cmap::parse(&raw).unwrap().codepoints();
        assert_eq!(cps.len(), 0x11_0000);
        assert_eq!(cps.last(), Some(&0x10_FFFF));
    }

    /// fuzz finding (font_tables, mutated SourceSans3): thousands of overlapping
    /// format 12 groups, each spanning the codepoint range, must not be walked code
    /// by code per group, and must still give the last-group-wins mapping.
    #[test]
    fn format_12_overlapping_groups_are_linear_and_last_wins() {
        let groups: u32 = 6000;
        let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        raw.extend_from_slice(&[0, 12, 0, 0]);
        raw.extend_from_slice(&(16 + 12 * groups).to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        raw.extend_from_slice(&groups.to_be_bytes());
        for g in 0..groups {
            for v in [0u32, 0x10_FFFF, 1 + g] {
                raw.extend_from_slice(&v.to_be_bytes());
            }
        }
        let t = std::time::Instant::now();
        let m = Cmap::parse(&raw).unwrap().mappings();
        assert!(t.elapsed().as_secs() < 10, "took {:?}", t.elapsed());
        assert_eq!(m.len(), 0x11_0000);
        assert_eq!(m[0], (0, groups));
        assert_eq!(m[0x10_FFFF], (0x10_FFFF, groups + 0x10_FFFF));
    }

    /// Disjoint groups listed out of order take the claim table and still come out
    /// ascending; disjoint ascending groups skip it and agree.
    #[test]
    fn format_12_disjoint_groups_sort_by_code_either_way() {
        let build = |groups: &[[u32; 3]]| {
            let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
            raw.extend_from_slice(&[0, 12, 0, 0]);
            raw.extend_from_slice(&(16 + 12 * groups.len() as u32).to_be_bytes());
            raw.extend_from_slice(&0u32.to_be_bytes());
            raw.extend_from_slice(&(groups.len() as u32).to_be_bytes());
            for v in groups.iter().flatten() {
                raw.extend_from_slice(&v.to_be_bytes());
            }
            Cmap::parse(&raw).unwrap().mappings()
        };
        let want = vec![(1, 11), (2, 12), (20, 4), (21, 5), (22, 6)];
        assert_eq!(build(&[[1, 2, 11], [20, 22, 4]]), want);
        assert_eq!(build(&[[20, 22, 4], [1, 2, 11]]), want);
    }

    /// A glyph-0 code in a later group leaves the earlier group's mapping in place.
    #[test]
    fn format_12_glyph_zero_does_not_erase_earlier_group() {
        let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        raw.extend_from_slice(&[0, 12, 0, 0]);
        raw.extend_from_slice(&(16u32 + 24).to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        raw.extend_from_slice(&2u32.to_be_bytes());
        for v in [10u32, 12, 100, 10, 11, 0] {
            raw.extend_from_slice(&v.to_be_bytes());
        }
        let m = Cmap::parse(&raw).unwrap().mappings();
        assert_eq!(m, vec![(10, 100), (11, 1), (12, 102)]);
    }

    /// Format 4 with the most full-range segments its u16 length allows: must be
    /// linear in the table, with the last segment winning.
    #[test]
    fn format_4_overlapping_segments_are_linear_and_last_wins() {
        let segs: Vec<(u16, u16, u16)> = (0..8000u16).map(|i| (0, 0xFFFE, i + 1)).collect();
        let raw = format4_cmap(&segs, None);
        let t = std::time::Instant::now();
        let m = Cmap::parse(&raw).unwrap().mappings();
        assert!(t.elapsed().as_secs() < 10, "took {:?}", t.elapsed());
        // The last segment (delta 8000) wins: code 0 -> 8000, 0xFFFE wraps to 7998.
        // Code 57536 would be glyph 0 there, so the one before it (delta 7999) keeps it.
        assert_eq!(m[0], (0, 8000));
        assert_eq!(m.last(), Some(&(0xFFFE, 7998)));
        assert_eq!(m[57536], (57536, 65535));
        assert_eq!(m.len(), 0xFFFF);
    }

    /// Format 4 subtable for the segments `(start, end, delta)` plus the 0xFFFF
    /// terminator, in a cmap with one (3,1) record.
    fn format4_cmap(segs: &[(u16, u16, u16)], declared_len: Option<u16>) -> Vec<u8> {
        let n = segs.len() + 1;
        let mut sub = vec![0, 4, 0, 0, 0, 0];
        sub.extend_from_slice(&((n * 2) as u16).to_be_bytes());
        sub.extend_from_slice(&[0; 6]);
        for s in segs {
            sub.extend_from_slice(&s.1.to_be_bytes());
        }
        sub.extend_from_slice(&[0xFF, 0xFF, 0, 0]);
        for s in segs {
            sub.extend_from_slice(&s.0.to_be_bytes());
        }
        sub.extend_from_slice(&[0xFF, 0xFF]);
        for s in segs {
            sub.extend_from_slice(&s.2.to_be_bytes());
        }
        sub.extend_from_slice(&[0, 1]);
        sub.extend_from_slice(&vec![0; n * 2]);
        let len = declared_len.unwrap_or(sub.len() as u16);
        sub[2..4].copy_from_slice(&len.to_be_bytes());
        let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        raw.extend_from_slice(&sub);
        raw
    }

    #[test]
    fn format_4_maps_through_the_delta() {
        let raw = format4_cmap(&[(0x41, 0x43, 1)], None);
        assert_eq!(
            Cmap::parse(&raw).unwrap().mappings(),
            vec![(0x41, 0x42), (0x42, 0x43), (0x43, 0x44)]
        );
    }

    /// `cmap` table with explicit `(platform, encoding, subtable)` records.
    fn cmap_with(records: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut raw = vec![0, 0];
        raw.extend_from_slice(&(records.len() as u16).to_be_bytes());
        let mut off = 4 + 8 * records.len();
        let mut body = Vec::new();
        for (platform, encoding, sub) in records {
            raw.extend_from_slice(&platform.to_be_bytes());
            raw.extend_from_slice(&encoding.to_be_bytes());
            raw.extend_from_slice(&(off as u32).to_be_bytes());
            off += sub.len();
            body.extend_from_slice(sub);
        }
        raw.extend_from_slice(&body);
        raw
    }

    /// A format 12 subtable with one group per `(start, end, gid)`.
    fn format12_sub(groups: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut sub = vec![0, 12, 0, 0];
        let len = 16 + 12 * groups.len() as u32;
        sub.extend_from_slice(&len.to_be_bytes());
        sub.extend_from_slice(&0u32.to_be_bytes());
        sub.extend_from_slice(&(groups.len() as u32).to_be_bytes());
        for &(start, end, gid) in groups {
            sub.extend_from_slice(&start.to_be_bytes());
            sub.extend_from_slice(&end.to_be_bytes());
            sub.extend_from_slice(&gid.to_be_bytes());
        }
        sub
    }

    #[test]
    fn best_mappings_prefers_format_12_over_format_4() {
        let f4 = format4_cmap(&[(0x41, 0x43, 1)], None);
        let f4_sub = f4[12..].to_vec();
        // (3,1) format 4 maps A..C to 0x42..; (0,4) format 12 maps A to 5 and
        // a supplementary codepoint to 41317.
        let raw = cmap_with(&[
            (3, 1, f4_sub.clone()),
            (
                0,
                4,
                format12_sub(&[(0x41, 0x41, 5), (0x20021, 0x20021, 41317)]),
            ),
        ]);
        let cmap = Cmap::parse(&raw).unwrap();
        // Ruby-parity selection is unchanged: (3,1) format 4 wins.
        assert_eq!(
            cmap.mappings(),
            vec![(0x41, 0x42), (0x42, 0x43), (0x43, 0x44)]
        );
        // Best Unicode cmap: format 12 (0,4) beats format 4 (3,1).
        assert_eq!(cmap.best_mappings(), vec![(0x41, 5), (0x20021, 41317)]);
        let best = BestCmap::parse(&raw);
        assert_eq!(best.glyph(0x41), 5);
        assert_eq!(best.glyph(0x20021), 41317);
        assert_eq!(best.glyph(0x42), 0);
        assert_eq!(best.glyph(0x10FFFF), 0);

        // A (3,10) format 12 subtable beats (0,4) format 12.
        let raw = cmap_with(&[
            (0, 4, format12_sub(&[(0x41, 0x41, 5)])),
            (3, 10, format12_sub(&[(0x41, 0x41, 9)])),
            (3, 1, f4_sub),
        ]);
        let cmap = Cmap::parse(&raw).unwrap();
        assert_eq!(cmap.best_mappings(), vec![(0x41, 9)]);
        assert_eq!(BestCmap::parse(&raw).glyph(0x41), 9);
    }

    #[test]
    fn best_cmap_falls_back_to_decoded_overlapping_tables() {
        // Overlapping format 12 groups: later group wins. The fast lookup
        // refuses the unsorted/overlapping table and binary searches the
        // decoded mapping instead.
        let raw = cmap_with(&[(3, 10, format12_sub(&[(0x41, 0x45, 10), (0x43, 0x47, 20)]))]);
        let cmap = Cmap::parse(&raw).unwrap();
        let want = cmap.best_mappings();
        assert_eq!(want.len(), 7);
        let best = BestCmap::parse(&raw);
        for cp in 0x40..=0x48 {
            let decoded = want.iter().find(|&&(c, _)| c == cp).map_or(0, |&(_, g)| g);
            assert_eq!(best.glyph(cp), decoded, "U+{cp:04X}");
        }

        // Overlapping format 4 segments (last wins) also take the fallback.
        let f4 = format4_cmap(&[(0, 0xFFFE, 1), (0x41, 0x43, 2)], None);
        let best = BestCmap::parse(&f4);
        let mappings = Cmap::parse(&f4).unwrap().best_mappings();
        for cp in [0u32, 0x40, 0x41, 0x42, 0x43, 0x44, 0xFFFD] {
            let decoded = mappings
                .iter()
                .find(|&&(c, _)| c == cp)
                .map_or(0, |&(_, g)| g);
            assert_eq!(best.glyph(cp), decoded, "U+{cp:04X}");
        }
    }

    /// flip_cmap: a subtable declaring more bytes than the cmap holds is dropped, as
    /// Ruby's `parse_format_4` does (read-fonts decoded it anyway: 5 codepoints vs 0).
    #[test]
    fn format_4_declaring_more_than_the_table_holds_maps_nothing() {
        let raw = format4_cmap(&[(0x41, 0x43, 1)], Some(0xFF40));
        assert!(Cmap::parse(&raw).unwrap().mappings().is_empty());
    }

    /// flip_cmap: a segCountX2 larger than the arrays inside the declared length
    /// leaves segments without an idRangeOffset; Ruby raised NoMethodError, both
    /// tiers now skip those segments and keep the complete ones.
    #[test]
    fn format_4_with_a_segment_count_past_its_arrays_skips_the_cut_segments() {
        let mut raw = format4_cmap(&[(0x41, 0x41, 1)], None);
        let x2 = 12 + 6;
        raw[x2..x2 + 2].copy_from_slice(&200u16.to_be_bytes());
        assert!(Cmap::parse(&raw).unwrap().mappings().is_empty());
    }

    #[test]
    fn format_12_declaring_more_than_the_table_holds_maps_nothing() {
        let mut raw = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        raw.extend_from_slice(&[0, 12, 0, 0]);
        raw.extend_from_slice(&0xFFFFu32.to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        raw.extend_from_slice(&1u32.to_be_bytes());
        for v in [0x41u32, 0x41, 1] {
            raw.extend_from_slice(&v.to_be_bytes());
        }
        assert!(Cmap::parse(&raw).unwrap().mappings().is_empty());
    }
}
