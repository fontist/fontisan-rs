//! AAT layout for fonts without OpenType GSUB/GPOS: `morx`/`mort`
//! morphological substitution and `kern` state-machine kerning.
//!
//! The `morx` table chains carry feature-flag sets and subtables. Each
//! subtable is an extended state table (rearrangement, contextual, ligature,
//! insertion) or a lookup (non-contextual); the machine walks the glyphs in
//! logical order (reversing the buffer where a subtable's coverage asks for
//! it) and modifies glyphs in place. Deleted glyphs (`0xFFFF`) are removed at
//! the end with HarfBuzz's cluster merging.
//!
//! `mort` chains use legacy state tables with the same subtable kinds.
//!
//! `kern` kerning handles the Apple version 1 format-1 state machines
//! (horizontal and cross-stream), which is what GeezaPro and the other macOS
//! AAT fonts use; simple format 0/2/3 subtables and OpenType-format `kern`
//! (version 0) are not applied here (fonts with OpenType layout go through
//! GPOS instead).
//!
//! Fonts with OpenType GSUB/GPOS use the OpenType shapers, not `morx`/`mort`
//! (a documented divergence from HarfBuzz's morx-first rule; see
//! [`super::text`]).

use super::complex::ComplexRun;
use super::text::{self, TextGlyph};
use super::{ShapeError, ShapeLimit};

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(d: &[u8], at: usize) -> Option<i16> {
    u16_at(d, at).map(|v| v as i16)
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

// ---------------------------------------------------------------------------
// AAT lookup tables (LookupU16)
// ---------------------------------------------------------------------------

struct AatLookup<'a> {
    data: &'a [u8],
}

impl AatLookup<'_> {
    fn value(&self, gid: u16) -> Option<u16> {
        let d = self.data;
        match u16_at(d, 0)? {
            0 => {
                let idx = usize::from(gid);
                u16_at(d, 2 + idx * 2)
            }
            2 => {
                let n = usize::from(u16_at(d, 4)?);
                let segs = d.get(12..12 + n.checked_mul(6)?)?;
                // Segments are sorted by first glyph; find the last segment
                // whose first glyph is <= gid.
                let mut lo = 0usize;
                let mut hi = n;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let first = u16_at(segs, mid * 6 + 2)?;
                    if first <= gid {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo == 0 {
                    return None;
                }
                let i = lo - 1;
                let last = u16_at(segs, i * 6)?;
                let first = u16_at(segs, i * 6 + 2)?;
                let val = u16_at(segs, i * 6 + 4)?;
                (first <= gid && gid <= last).then_some(val)
            }
            4 => {
                let n = usize::from(u16_at(d, 4)?);
                let segs = d.get(12..12 + n.checked_mul(6)?)?;
                let mut lo = 0usize;
                let mut hi = n;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let first = u16_at(segs, mid * 6 + 2)?;
                    if first <= gid {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo == 0 {
                    return None;
                }
                let i = lo - 1;
                let last = u16_at(segs, i * 6)?;
                let first = u16_at(segs, i * 6 + 2)?;
                let value_offset = usize::from(u16_at(segs, i * 6 + 4)?);
                if gid < first || gid > last {
                    return None;
                }
                u16_at(d, value_offset + usize::from(gid - first) * 2)
            }
            6 => {
                let n = usize::from(u16_at(d, 4)?);
                let ents = d.get(12..12 + n.checked_mul(4)?)?;
                let mut lo = 0usize;
                let mut hi = n;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let g = u16_at(ents, mid * 4)?;
                    match g.cmp(&gid) {
                        core::cmp::Ordering::Less => lo = mid + 1,
                        core::cmp::Ordering::Greater => hi = mid,
                        core::cmp::Ordering::Equal => return u16_at(ents, mid * 4 + 2),
                    }
                }
                None
            }
            8 => {
                let first = u16_at(d, 2)?;
                let count = usize::from(u16_at(d, 4)?);
                let idx = usize::from(gid.checked_sub(first)?);
                if idx >= count {
                    None
                } else {
                    u16_at(d, 6 + idx * 2)
                }
            }
            10 => {
                let unit = usize::from(u16_at(d, 2)?);
                let first = u16_at(d, 4)?;
                let count = usize::from(u16_at(d, 6)?);
                let idx = usize::from(gid.checked_sub(first)?);
                if idx >= count {
                    return None;
                }
                let at = 8 + idx * unit;
                match unit {
                    1 => d.get(at).map(|&b| u16::from(b)),
                    2 => u16_at(d, at),
                    4 => u32_at(d, at).map(|v| v as u16),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// State tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Entry {
    new_state: u16,
    flags: u16,
    payload: [u8; 4],
}

impl Entry {
    fn payload_u16(&self, index: usize) -> u16 {
        let at = index * 2;
        if at + 2 <= self.payload.len() {
            u16::from_be_bytes([self.payload[at], self.payload[at + 1]])
        } else {
            0
        }
    }
}

struct Machine<'a> {
    n_classes: usize,
    class_table: &'a [u8],
    state_array: &'a [u8],
    entry_table: &'a [u8],
    entry_len: usize,
    /// Legacy state tables store `newState` as a byte offset; conversion
    /// needs the state array's offset from the table start.
    legacy_state_offset: Option<u16>,
}

impl<'a> Machine<'a> {
    /// Extended state table (morx subtables): 32-bit header, LookupU16 class
    /// table, u16 state array, entries of `entry_len` bytes.
    fn extended(payload: &'a [u8], entry_len: usize) -> Option<Self> {
        let n_classes = u32_at(payload, 0)? as usize;
        let class_off = u32_at(payload, 4)? as usize;
        let state_off = u32_at(payload, 8)? as usize;
        let entry_off = u32_at(payload, 12)? as usize;
        if n_classes == 0 || n_classes > 0x10000 {
            return None;
        }
        Some(Machine {
            n_classes,
            class_table: payload.get(class_off..)?,
            state_array: payload.get(state_off..)?,
            entry_table: payload.get(entry_off..)?,
            entry_len,
            legacy_state_offset: None,
        })
    }

    /// Legacy state table (kern format 1): 16-bit header, byte class array,
    /// byte state array, entries of `entry_len` bytes.
    fn legacy(payload: &'a [u8], entry_len: usize) -> Option<Self> {
        let n_classes = usize::from(u16_at(payload, 0)?);
        let class_off = usize::from(u16_at(payload, 2)?);
        let state_off = usize::from(u16_at(payload, 4)?);
        let entry_off = usize::from(u16_at(payload, 6)?);
        if n_classes == 0 || n_classes > 256 {
            return None;
        }
        let _ = class_off;
        Some(Machine {
            n_classes,
            class_table: payload.get(class_off..)?,
            state_array: payload.get(state_off..)?,
            entry_table: payload.get(entry_off..)?,
            entry_len,
            legacy_state_offset: Some(u16_at(payload, 4)?),
        })
    }

    fn class(&self, cache: &mut std::collections::HashMap<u16, u16>, gid: u16) -> u16 {
        if gid == 0xFFFF {
            return 2; // DELETED_GLYPH
        }
        if let Some(&c) = cache.get(&gid) {
            return c;
        }
        let class = if self.legacy_state_offset.is_some() {
            let first = u16_at(self.class_table, 0).unwrap_or(0);
            let count = u16_at(self.class_table, 2).unwrap_or(0);
            gid.checked_sub(first)
                .filter(|&i| i < count)
                .and_then(|i| self.class_table.get(4 + usize::from(i)).copied())
                .map(u16::from)
                .unwrap_or(1) // OUT_OF_BOUNDS
        } else {
            AatLookup {
                data: self.class_table,
            }
            .value(gid)
            .unwrap_or(1)
        };
        cache.insert(gid, class);
        class
    }

    fn entry(&self, state: u16, class: u16) -> Option<Entry> {
        let mut class = usize::from(class);
        if class >= self.n_classes {
            class = 1; // OUT_OF_BOUNDS
        }
        let state_ix = usize::from(state)
            .checked_mul(self.n_classes)?
            .checked_add(class)?;
        let (entry_ix, legacy) = match self.legacy_state_offset {
            None => (usize::from(u16_at(self.state_array, state_ix * 2)?), false),
            Some(_) => (usize::from(*self.state_array.get(state_ix)?), true),
        };
        let at = entry_ix.checked_mul(self.entry_len)?;
        let raw = self.entry_table.get(at..at + self.entry_len)?;
        let raw_new_state = u16_at(raw, 0)?;
        let new_state = if legacy {
            let off = i32::from(self.legacy_state_offset.unwrap_or(0));
            let diff = i32::from(raw_new_state) - off;
            if diff < 0 {
                return None;
            }
            u16::try_from(diff / self.n_classes as i32).ok()?
        } else {
            raw_new_state
        };
        let mut payload = [0u8; 4];
        let plen = self.entry_len.saturating_sub(4).min(4);
        payload[..plen].copy_from_slice(raw.get(4..4 + plen)?);
        Some(Entry {
            new_state,
            flags: u16_at(raw, 2)?,
            payload,
        })
    }
}

// ---------------------------------------------------------------------------
// Mutable glyph buffer for morx
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct AatGlyph {
    gid: u16,
    cluster: usize,
    deleted: bool,
}

struct AatBuffer {
    seq: Vec<AatGlyph>,
    /// Output prefix length: glyphs before `pos` are done, `seq[pos]` is the
    /// current input glyph.
    pos: usize,
    reversed: bool,
}

impl AatBuffer {
    fn new(glyphs: Vec<AatGlyph>) -> Self {
        Self {
            seq: glyphs,
            pos: 0,
            reversed: false,
        }
    }
    fn cur(&self) -> Option<AatGlyph> {
        self.seq.get(self.pos).copied()
    }
    fn move_to(&mut self, i: usize) -> bool {
        self.pos = i.min(self.seq.len());
        true
    }
    fn copy_glyph(&mut self) {
        if let Some(g) = self.cur() {
            self.seq.insert(self.pos, g);
            self.pos += 1;
        }
    }
    fn output_glyph(&mut self, gid: u16) {
        let base = match self.cur() {
            Some(g) => g,
            None => {
                if self.pos == 0 {
                    return;
                }
                self.seq[self.pos - 1]
            }
        };
        let mut g = base;
        g.gid = gid;
        g.deleted = gid == 0xFFFF;
        self.seq.insert(self.pos, g);
        self.pos += 1;
    }
    fn skip_glyph(&mut self) {
        if self.pos < self.seq.len() {
            self.seq.remove(self.pos);
        }
    }
    fn replace_glyph_adv(&mut self, gid: u16) {
        if let Some(g) = self.seq.get_mut(self.pos) {
            g.gid = gid;
            g.deleted = gid == 0xFFFF;
            self.pos += 1;
        }
    }
    fn delete_glyph(&mut self) {
        if let Some(g) = self.seq.get_mut(self.pos) {
            g.gid = 0xFFFF;
            g.deleted = true;
            self.pos += 1;
        }
    }
    fn replace_inplace(&mut self, i: usize, gid: u16) {
        if let Some(g) = self.seq.get_mut(i) {
            g.gid = gid;
            if gid == 0xFFFF {
                g.deleted = true;
            }
        }
    }
    fn reverse(&mut self) {
        self.seq.reverse();
        self.reversed = !self.reversed;
        self.pos = 0;
    }
    fn merge_clusters(&mut self, start: usize, end: usize) {
        if end <= start + 1 || end > self.seq.len() {
            return;
        }
        let cluster = self.seq[start..end]
            .iter()
            .map(|g| g.cluster)
            .min()
            .unwrap_or(0);
        let mut start = start;
        let mut end = end;
        if self.seq[end - 1].cluster != cluster {
            while end < self.seq.len() && self.seq[end - 1].cluster == self.seq[end].cluster {
                end += 1;
            }
        }
        if self.seq[start].cluster != cluster {
            while start > 0 && self.seq[start - 1].cluster == self.seq[start].cluster {
                start -= 1;
            }
        }
        for g in &mut self.seq[start..end] {
            g.cluster = cluster;
        }
    }
    fn merge_out_clusters(&mut self, start: usize, end: usize) {
        if end <= start + 1 || end > self.pos.min(self.seq.len()) {
            return;
        }
        let cluster = self.seq[start..end]
            .iter()
            .map(|g| g.cluster)
            .min()
            .unwrap_or(0);
        let mut start = start;
        let mut end = end;
        while start != 0 && self.seq[start - 1].cluster == self.seq[start].cluster {
            start -= 1;
        }
        while end < self.pos && self.seq[end - 1].cluster == self.seq[end].cluster {
            end += 1;
        }
        if end == self.pos && end > 0 {
            let last_cluster = self.seq[end - 1].cluster;
            let mut i = self.pos;
            while i < self.seq.len() && self.seq[i].cluster == last_cluster {
                self.seq[i].cluster = cluster;
                i += 1;
            }
        }
        for g in &mut self.seq[start..end] {
            g.cluster = cluster;
        }
    }
    fn remove_deleted(&mut self) {
        let mut j = 0usize;
        for i in 0..self.seq.len() {
            if self.seq[i].deleted {
                let cluster = self.seq[i].cluster;
                if i + 1 < self.seq.len() && cluster == self.seq[i + 1].cluster {
                    continue;
                }
                if j != 0 {
                    if cluster < self.seq[j - 1].cluster {
                        let old_cluster = self.seq[j - 1].cluster;
                        let mut k = j;
                        while k > 0 && self.seq[k - 1].cluster == old_cluster {
                            self.seq[k - 1].cluster = cluster;
                            k -= 1;
                        }
                    }
                    continue;
                }
                if i + 1 < self.seq.len() {
                    self.merge_clusters(i, i + 2);
                }
                continue;
            }
            if j != i {
                self.seq[j] = self.seq[i];
            }
            j += 1;
        }
        self.seq.truncate(j);
    }
}

trait MorphDriver {
    fn can_advance(&self, entry: &Entry) -> bool;
    fn transition(&mut self, buf: &mut AatBuffer, entry: &Entry);
}

fn drive(
    machine: &Machine<'_>,
    buf: &mut AatBuffer,
    driver: &mut dyn MorphDriver,
    ops: &mut usize,
    max_ops: usize,
) -> Result<(), ShapeError> {
    let mut class_cache = std::collections::HashMap::new();
    let mut state = 0u16;
    buf.pos = 0;
    loop {
        *ops += 1;
        if *ops > max_ops {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Operations));
        }
        let class = if buf.pos < buf.seq.len() {
            machine.class(&mut class_cache, buf.seq[buf.pos].gid)
        } else {
            0 // END_OF_TEXT
        };
        let Some(entry) = machine.entry(state, class) else {
            break;
        };
        let next_state = entry.new_state;
        driver.transition(buf, &entry);
        state = next_state;
        if buf.pos >= buf.seq.len() {
            break;
        }
        if driver.can_advance(&entry) {
            buf.pos += 1;
        }
    }
    Ok(())
}

// --- Rearrangement ---------------------------------------------------------

struct RearrangementDriver {
    start: usize,
    end: usize,
}

impl MorphDriver for RearrangementDriver {
    fn can_advance(&self, entry: &Entry) -> bool {
        entry.flags & 0x4000 == 0
    }

    fn transition(&mut self, buf: &mut AatBuffer, entry: &Entry) {
        let flags = entry.flags;
        if flags & 0x8000 != 0 {
            self.start = buf.pos;
        }
        if flags & 0x2000 != 0 {
            self.end = (buf.pos + 1).min(buf.seq.len());
        }
        let verb = flags & 0x000F;
        if verb == 0 || self.start >= self.end {
            return;
        }
        static MAP: [u8; 16] = [
            0x00, 0x10, 0x01, 0x11, 0x20, 0x30, 0x02, 0x03, 0x12, 0x13, 0x21, 0x31, 0x22, 0x32,
            0x23, 0x33,
        ];
        let m = MAP[usize::from(verb)];
        let l = usize::from(m >> 4).min(2);
        let r = usize::from(m & 0x0F).min(2);
        let reverse_l = (m >> 4) == 3;
        let reverse_r = (m & 0x0F) == 3;
        let range = self.end - self.start;
        if range < l + r || range > 64 {
            return;
        }
        buf.merge_clusters(self.start, (buf.pos + 1).min(buf.seq.len()));
        buf.merge_clusters(self.start, self.end);
        let mut tmp = [AatGlyph {
            gid: 0,
            cluster: 0,
            deleted: false,
        }; 4];
        tmp[..l].copy_from_slice(&buf.seq[self.start..self.start + l]);
        tmp[2..2 + r].copy_from_slice(&buf.seq[self.end - r..self.end]);
        let middle = range - l - r;
        match l.cmp(&r) {
            core::cmp::Ordering::Greater => {
                for i in 0..middle {
                    buf.seq[self.start + r + i] = buf.seq[self.start + l + i];
                }
            }
            core::cmp::Ordering::Less => {
                for i in (0..middle).rev() {
                    buf.seq[self.start + r + i] = buf.seq[self.start + l + i];
                }
            }
            core::cmp::Ordering::Equal => {}
        }
        buf.seq[self.start..self.start + r].copy_from_slice(&tmp[2..2 + r]);
        buf.seq[self.end - l..self.end].copy_from_slice(&tmp[..l]);
        if reverse_l && self.end >= 2 && self.end - 2 >= self.start {
            buf.seq.swap(self.end - 1, self.end - 2);
        }
        if reverse_r && self.start + 1 < self.end {
            buf.seq.swap(self.start, self.start + 1);
        }
    }
}

// --- Contextual ------------------------------------------------------------

struct ContextualDriver<'a> {
    payload: &'a [u8],
    lookups_offset: usize,
    /// mort contextual entries hold signed word offsets into the substitution
    /// array; morx entries hold lookup indices.
    mort: bool,
    mark_set: bool,
    mark: usize,
}

impl ContextualDriver<'_> {
    fn replacement(&self, arg: u16, glyph: u16) -> Option<u16> {
        if self.mort {
            let offset = i32::from(arg as i16);
            let word = offset.checked_add(i32::from(glyph))?;
            if word < 0 {
                return None;
            }
            let byte = usize::try_from(word).ok()?.checked_mul(2)?;
            return u16_at(self.payload, byte).filter(|&g| g != 0);
        }
        let rel = u32_at(self.payload, self.lookups_offset + usize::from(arg) * 4)? as usize;
        let table = self.payload.get(self.lookups_offset + rel..)?;
        AatLookup { data: table }.value(glyph)
    }
}

impl MorphDriver for ContextualDriver<'_> {
    fn can_advance(&self, entry: &Entry) -> bool {
        entry.flags & 0x4000 == 0
    }

    fn transition(&mut self, buf: &mut AatBuffer, entry: &Entry) {
        if buf.pos == buf.seq.len() && !self.mark_set {
            return;
        }
        let mark_arg = entry.payload_u16(0);
        let current_arg = entry.payload_u16(1);
        let mark_action = if self.mort {
            mark_arg != 0
        } else {
            mark_arg != 0xFFFF
        };
        let current_action = if self.mort {
            current_arg != 0
        } else {
            current_arg != 0xFFFF
        };
        if mark_action {
            if let Some(gid) = buf.seq.get(self.mark).map(|g| g.gid) {
                if let Some(r) = self.replacement(mark_arg, gid) {
                    buf.replace_inplace(self.mark, r);
                }
            }
        }
        if current_action && !buf.seq.is_empty() {
            let idx = buf.pos.min(buf.seq.len() - 1);
            if let Some(gid) = buf.seq.get(idx).map(|g| g.gid) {
                if let Some(r) = self.replacement(current_arg, gid) {
                    buf.replace_inplace(idx, r);
                }
            }
        }
        if entry.flags & 0x8000 != 0 {
            self.mark_set = true;
            self.mark = buf.pos;
        }
    }
}

// --- Insertion -------------------------------------------------------------

struct InsertionDriver<'a> {
    glyphs: &'a [u8],
    mark: usize,
}

impl InsertionDriver<'_> {
    fn glyph(&self, index: usize) -> Option<u16> {
        u16_at(self.glyphs, index * 2)
    }
}

impl MorphDriver for InsertionDriver<'_> {
    fn can_advance(&self, entry: &Entry) -> bool {
        entry.flags & 0x4000 == 0
    }

    fn transition(&mut self, buf: &mut AatBuffer, entry: &Entry) {
        let flags = entry.flags;
        let mark_loc = buf.pos;
        let marked_index = entry.payload_u16(1);
        if marked_index != 0xFFFF {
            let count = usize::from(flags & 0x001F);
            let before = flags & 0x0400 != 0;
            let end = buf.pos;
            if !buf.move_to(self.mark) {
                return;
            }
            if buf.pos < buf.seq.len() && !before {
                buf.copy_glyph();
            }
            for i in 0..count {
                let Some(g) = self.glyph(usize::from(marked_index) + i) else {
                    return;
                };
                buf.output_glyph(g);
            }
            if buf.pos < buf.seq.len() && !before {
                buf.skip_glyph();
            }
            if !buf.move_to(end + count) {
                return;
            }
        }
        if flags & 0x8000 != 0 {
            self.mark = mark_loc;
        }
        let current_index = entry.payload_u16(0);
        if current_index != 0xFFFF {
            let count = usize::from((flags & 0x03E0) >> 5);
            let before = flags & 0x0800 != 0;
            let end = buf.pos;
            if buf.pos < buf.seq.len() && !before {
                buf.copy_glyph();
            }
            for i in 0..count {
                let Some(g) = self.glyph(usize::from(current_index) + i) else {
                    return;
                };
                buf.output_glyph(g);
            }
            if buf.pos < buf.seq.len() && !before {
                buf.skip_glyph();
            }
            let target = if flags & 0x4000 != 0 {
                end
            } else {
                end + count
            };
            buf.move_to(target);
        }
    }
}

// --- Ligature --------------------------------------------------------------

enum LigatureTables<'a> {
    Morx {
        actions: &'a [u8],
        components: &'a [u8],
        ligatures: &'a [u8],
    },
    Mort {
        payload: &'a [u8],
    },
}

struct LigatureDriver<'a> {
    tables: LigatureTables<'a>,
    match_length: usize,
    match_positions: [usize; 64],
}

impl LigatureDriver<'_> {
    fn action_start(&self, entry: &Entry) -> Option<usize> {
        match self.tables {
            LigatureTables::Morx { .. } => {
                (entry.flags & 0x2000 != 0).then(|| usize::from(entry.payload_u16(0)))
            }
            LigatureTables::Mort { .. } => {
                let offset = entry.flags & 0x3FFF;
                (offset != 0).then_some(usize::from(offset))
            }
        }
    }
    fn action(&self, index: usize) -> Option<u32> {
        match self.tables {
            LigatureTables::Morx { actions, .. } => u32_at(actions, index * 4),
            LigatureTables::Mort { payload } => u32_at(payload, index),
        }
    }
    fn next_action(&self, index: usize) -> usize {
        match self.tables {
            LigatureTables::Morx { .. } => index + 1,
            LigatureTables::Mort { .. } => index + 4,
        }
    }
    fn component(&self, glyph: u32, offset: i32) -> Option<u16> {
        match self.tables {
            LigatureTables::Morx { components, .. } => {
                let index = i64::from(glyph) + i64::from(offset);
                if index < 0 {
                    return None;
                }
                u16_at(components, usize::try_from(index).ok()? * 2)
            }
            LigatureTables::Mort { payload } => {
                let word = i32::try_from(glyph).ok()?.checked_add(offset)?;
                let byte = usize::try_from(word).ok()?.checked_mul(2)?;
                u16_at(payload, byte)
            }
        }
    }
    fn ligature(&self, index: u32) -> Option<u16> {
        match self.tables {
            LigatureTables::Morx { ligatures, .. } => {
                u16_at(ligatures, usize::try_from(index).ok()? * 2)
            }
            LigatureTables::Mort { payload } => u16_at(payload, usize::try_from(index).ok()?),
        }
    }
}

impl MorphDriver for LigatureDriver<'_> {
    fn can_advance(&self, entry: &Entry) -> bool {
        entry.flags & 0x4000 == 0
    }

    fn transition(&mut self, buf: &mut AatBuffer, entry: &Entry) {
        if entry.flags & 0x8000 != 0 {
            if self.match_length != 0
                && self.match_positions[(self.match_length - 1) % 64] == buf.pos
            {
                self.match_length -= 1;
            }
            self.match_positions[self.match_length % 64] = buf.pos;
            self.match_length += 1;
        }
        let Some(mut action_idx) = self.action_start(entry) else {
            return;
        };
        let end = buf.pos;
        if self.match_length == 0 || buf.pos >= buf.seq.len() {
            return;
        }
        let mut cursor = self.match_length;
        let mut ligature_idx: u32 = 0;
        loop {
            if cursor == 0 {
                self.match_length = 0;
                break;
            }
            cursor -= 1;
            if !buf.move_to(self.match_positions[cursor % 64]) {
                return;
            }
            let Some(action) = self.action(action_idx) else {
                break;
            };
            let mut uoffset = action & 0x3FFF_FFFF;
            if uoffset & 0x2000_0000 != 0 {
                uoffset |= 0xC000_0000;
            }
            let offset = uoffset as i32;
            let cur_gid = buf.cur().map(|g| u32::from(g.gid)).unwrap_or(0);
            let Some(component) = self.component(cur_gid, offset) else {
                break;
            };
            let Some(next) = ligature_idx.checked_add(u32::from(component)) else {
                break;
            };
            ligature_idx = next;
            if action & (0x4000_0000 | 0x8000_0000) != 0 {
                let Some(lig) = self.ligature(ligature_idx) else {
                    break;
                };
                buf.replace_glyph_adv(lig);
                let lig_end = self.match_positions[(self.match_length - 1) % 64] + 1;
                while self.match_length - 1 > cursor {
                    self.match_length -= 1;
                    if !buf.move_to(self.match_positions[self.match_length % 64]) {
                        return;
                    }
                    buf.delete_glyph();
                }
                if !buf.move_to(lig_end) {
                    return;
                }
                buf.merge_out_clusters(self.match_positions[cursor % 64], buf.pos);
            }
            action_idx = self.next_action(action_idx);
            if action & 0x8000_0000 != 0 {
                break;
            }
        }
        let _ = buf.move_to(end);
    }
}

// ---------------------------------------------------------------------------
// morx
// ---------------------------------------------------------------------------

fn apply_morx(
    morx: &[u8],
    buf: &mut AatBuffer,
    rtl: bool,
    ops: &mut usize,
    max_ops: usize,
) -> Result<(), ShapeError> {
    let Some(_version) = u32_at(morx, 0) else {
        return Ok(());
    };
    let Some(num_chains) = u32_at(morx, 4) else {
        return Ok(());
    };
    let mut chain_at = 8usize;
    for _ in 0..num_chains {
        let Some(chain) = morx.get(chain_at..) else {
            break;
        };
        let Some(default_flags) = u32_at(chain, 0) else {
            break;
        };
        let Some(chain_len) = u32_at(chain, 4).map(|v| v as usize) else {
            break;
        };
        let Some(feature_count) = u32_at(chain, 8).map(|v| v as usize) else {
            break;
        };
        let Some(subtable_count) = u32_at(chain, 12).map(|v| v as usize) else {
            break;
        };
        if chain_len == 0 || chain_len > chain.len() {
            break;
        }
        let chain = chain.get(..chain_len).unwrap_or(chain);
        // Feature entries occupy 12 bytes each after the 16-byte chain
        // header; no AAT feature requests are mapped here, so the chain's
        // default flags stand (the subtable feature flags select subtables).
        let features_end = 16usize.saturating_add(feature_count.saturating_mul(12));
        let mut sub_at = features_end;
        // Chain boundary: restore logical order.
        if buf.reversed {
            buf.reverse();
        }
        for _ in 0..subtable_count {
            let Some(sub) = chain.get(sub_at..) else {
                break;
            };
            let Some(length) = u32_at(sub, 0).map(|v| v as usize) else {
                break;
            };
            if length < 12 || length > sub.len() {
                break;
            }
            let sub = &sub[..length];
            let coverage = u32_at(sub, 4).unwrap_or(0);
            let sub_feature_flags = u32_at(sub, 8).unwrap_or(0);
            if sub_feature_flags & default_flags == 0 {
                sub_at += length;
                continue;
            }
            let is_all_directions = coverage & 0x2000_0000 != 0;
            let is_vertical = coverage & 0x8000_0000 != 0;
            if !is_all_directions && is_vertical {
                sub_at += length;
                continue;
            }
            let is_logical = coverage & 0x1000_0000 != 0;
            let is_backwards = coverage & 0x4000_0000 != 0;
            let reverse = if is_logical {
                is_backwards
            } else {
                is_backwards != rtl
            };
            if reverse != buf.reversed {
                buf.reverse();
            }
            let payload = &sub[12..];
            match coverage & 0xFF {
                0 => {
                    if let Some(machine) = Machine::extended(payload, 4) {
                        let mut driver = RearrangementDriver { start: 0, end: 0 };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                1 => {
                    let lookups_offset = u32_at(payload, 16).unwrap_or(0) as usize;
                    if let Some(machine) = Machine::extended(payload, 8) {
                        let mut driver = ContextualDriver {
                            payload,
                            lookups_offset,
                            mort: false,
                            mark_set: false,
                            mark: 0,
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                2 => {
                    let actions_off = u32_at(payload, 16).unwrap_or(0) as usize;
                    let comps_off = u32_at(payload, 20).unwrap_or(0) as usize;
                    let ligs_off = u32_at(payload, 24).unwrap_or(0) as usize;
                    if let Some(machine) = Machine::extended(payload, 6) {
                        let mut driver = LigatureDriver {
                            tables: LigatureTables::Morx {
                                actions: payload.get(actions_off..).unwrap_or(&[]),
                                components: payload.get(comps_off..).unwrap_or(&[]),
                                ligatures: payload.get(ligs_off..).unwrap_or(&[]),
                            },
                            match_length: 0,
                            match_positions: [0; 64],
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                4 => {
                    let lookup = AatLookup { data: payload };
                    for i in 0..buf.seq.len() {
                        let gid = buf.seq[i].gid;
                        if gid != 0xFFFF {
                            if let Some(r) = lookup.value(gid) {
                                buf.seq[i].gid = r;
                                if r == 0xFFFF {
                                    buf.seq[i].deleted = true;
                                }
                            }
                        }
                    }
                }
                5 => {
                    let glyphs_off = u32_at(payload, 16).unwrap_or(0) as usize;
                    if let Some(machine) = Machine::extended(payload, 8) {
                        let mut driver = InsertionDriver {
                            glyphs: payload.get(glyphs_off..).unwrap_or(&[]),
                            mark: 0,
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                _ => {}
            }
            sub_at += length;
        }
        chain_at += chain_len;
    }
    if buf.reversed {
        buf.reverse();
    }
    buf.remove_deleted();
    Ok(())
}

// ---------------------------------------------------------------------------
// mort
// ---------------------------------------------------------------------------

fn apply_mort(
    mort: &[u8],
    buf: &mut AatBuffer,
    rtl: bool,
    ops: &mut usize,
    max_ops: usize,
) -> Result<(), ShapeError> {
    let Some(num_chains) = u32_at(mort, 4) else {
        return Ok(());
    };
    let mut chain_at = 8usize;
    for _ in 0..num_chains {
        let Some(chain) = mort.get(chain_at..) else {
            break;
        };
        let Some(default_flags) = u32_at(chain, 0) else {
            break;
        };
        let Some(chain_len) = u32_at(chain, 4).map(|v| v as usize) else {
            break;
        };
        let Some(feature_count) = u16_at(chain, 8).map(usize::from) else {
            break;
        };
        let Some(subtable_count) = u16_at(chain, 10).map(usize::from) else {
            break;
        };
        if chain_len == 0 || chain_len > chain.len() {
            break;
        }
        let chain = chain.get(..chain_len).unwrap_or(chain);
        let features_end = 12usize.saturating_add(feature_count.saturating_mul(12));
        let mut sub_at = features_end;
        if buf.reversed {
            buf.reverse();
        }
        for _ in 0..subtable_count {
            let Some(sub) = chain.get(sub_at..) else {
                break;
            };
            let Some(length) = u16_at(sub, 0).map(usize::from) else {
                break;
            };
            if length < 8 || length > sub.len() {
                break;
            }
            let sub = &sub[..length];
            let coverage = u16_at(sub, 2).unwrap_or(0);
            let sub_feature_flags = u32_at(sub, 4).unwrap_or(0);
            if sub_feature_flags & default_flags == 0 {
                sub_at += length;
                continue;
            }
            let is_all_directions = coverage & 0x2000 != 0;
            let is_vertical = coverage & 0x8000 != 0;
            if !is_all_directions && is_vertical {
                sub_at += length;
                continue;
            }
            let is_logical = coverage & 0x1000 != 0;
            let is_backwards = coverage & 0x4000 != 0;
            let reverse = if is_logical {
                is_backwards
            } else {
                is_backwards != rtl
            };
            if reverse != buf.reversed {
                buf.reverse();
            }
            let payload = &sub[8..];
            let format = coverage & 0xFF;
            match format {
                0 => {
                    if let Some(machine) = Machine::legacy(payload, 4) {
                        let mut driver = RearrangementDriver { start: 0, end: 0 };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                1 => {
                    if let Some(machine) = Machine::legacy(payload, 8) {
                        let mut driver = ContextualDriver {
                            payload,
                            lookups_offset: 0,
                            mort: true,
                            mark_set: false,
                            mark: 0,
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                2 => {
                    if let Some(machine) = Machine::legacy(payload, 4) {
                        let mut driver = LigatureDriver {
                            tables: LigatureTables::Mort { payload },
                            match_length: 0,
                            match_positions: [0; 64],
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                4 => {
                    let lookup = AatLookup { data: payload };
                    for i in 0..buf.seq.len() {
                        let gid = buf.seq[i].gid;
                        if gid != 0xFFFF {
                            if let Some(r) = lookup.value(gid) {
                                buf.seq[i].gid = r;
                                if r == 0xFFFF {
                                    buf.seq[i].deleted = true;
                                }
                            }
                        }
                    }
                }
                5 => {
                    let glyphs_off = u16_at(payload, 8).map(usize::from).unwrap_or(0);
                    if let Some(machine) = Machine::legacy(payload, 8) {
                        let mut driver = InsertionDriver {
                            glyphs: payload.get(glyphs_off..).unwrap_or(&[]),
                            mark: 0,
                        };
                        drive(&machine, buf, &mut driver, ops, max_ops)?;
                    }
                }
                _ => {}
            }
            sub_at += length;
        }
        chain_at += chain_len;
    }
    if buf.reversed {
        buf.reverse();
    }
    buf.remove_deleted();
    Ok(())
}

// ---------------------------------------------------------------------------
// AAT kern (version 1, format 1 state machines)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct KernGlyph {
    gid: u16,
    x_advance: i32,
    y_advance: i32,
    x_offset: i32,
    y_offset: i32,
    attach_type: u8,
    attach_chain: i32,
}

fn kern_class(
    machine: &Machine<'_>,
    cache: &mut std::collections::HashMap<u16, u16>,
    gid: u16,
) -> u16 {
    machine.class(cache, gid)
}

#[allow(clippy::too_many_arguments)]
fn kern_state_machine(
    machine: &Machine<'_>,
    payload: &[u8],
    glyphs: &mut [KernGlyph],
    cross: bool,
    ops: &mut usize,
    max_ops: usize,
) -> Result<bool, ShapeError> {
    let mut class_cache = std::collections::HashMap::new();
    let mut stack = [0usize; 8];
    let mut depth = 0usize;
    let mut state = 0u16;
    let mut idx = 0usize;
    let mut attached = false;
    loop {
        *ops += 1;
        if *ops > max_ops {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Operations));
        }
        let class = if idx < glyphs.len() {
            kern_class(machine, &mut class_cache, glyphs[idx].gid)
        } else {
            0 // END_OF_TEXT
        };
        let Some(entry) = machine.entry(state, class) else {
            break;
        };
        let flags = entry.flags;
        if flags & 0x8000 != 0 {
            // Push the current glyph onto the kerning stack.
            if depth < stack.len() {
                stack[depth] = idx;
                depth += 1;
            } else {
                depth = 0;
            }
        }
        if flags & 0x3FFF != 0 && depth != 0 {
            let mut value_offset = usize::from(flags & 0x3FFF);
            if let Some(mut value) = i16_at(payload, value_offset) {
                let mut last = false;
                while !last && depth != 0 {
                    depth -= 1;
                    let at = stack[depth];
                    let mut v = i32::from(value);
                    value_offset = value_offset.wrapping_add(2);
                    value = i16_at(payload, value_offset).unwrap_or(0);
                    if at >= glyphs.len() {
                        continue;
                    }
                    last = v & 1 != 0;
                    v &= !1;
                    if cross {
                        if v == -0x8000 {
                            glyphs[at].attach_type = 0;
                            glyphs[at].attach_chain = 0;
                            glyphs[at].y_offset = 0;
                        } else if glyphs[at].attach_type != 0 {
                            glyphs[at].y_offset = glyphs[at].y_offset.saturating_add(v);
                            attached = true;
                        }
                    } else {
                        glyphs[at].x_advance = glyphs[at].x_advance.saturating_add(v);
                        glyphs[at].x_offset = glyphs[at].x_offset.saturating_add(v);
                    }
                }
            } else {
                depth = 0;
            }
        }
        state = entry.new_state;
        if idx >= glyphs.len() {
            break;
        }
        if flags & 0x4000 == 0 {
            idx += 1;
        }
    }
    Ok(attached)
}

fn propagate_kern_offsets(glyphs: &mut [KernGlyph], i: usize, nesting: usize) {
    let chain = glyphs[i].attach_chain;
    let kind = glyphs[i].attach_type;
    glyphs[i].attach_chain = 0;
    if chain == 0 {
        return;
    }
    let j = i as isize + chain as isize;
    if j < 0 || j as usize >= glyphs.len() {
        return;
    }
    let j = j as usize;
    if nesting == 0 {
        return;
    }
    if glyphs[j].attach_chain != 0 {
        propagate_kern_offsets(glyphs, j, nesting - 1);
    }
    if kind == 2 {
        // Cursive attachment: accumulate the parent's vertical offset.
        glyphs[i].y_offset = glyphs[i].y_offset.saturating_add(glyphs[j].y_offset);
    }
}

fn apply_kern(
    kern: &[u8],
    glyphs: &mut [KernGlyph],
    rtl: bool,
    ops: &mut usize,
    max_ops: usize,
) -> Result<(), ShapeError> {
    // Apple kern version 1.0 has a 32-bit fixed version and a 32-bit table
    // count; the OpenType version 0 table (u16,u16) is not applied here.
    if u16_at(kern, 0) == Some(0) {
        return Ok(());
    }
    let Some(n_tables) = u32_at(kern, 4) else {
        return Ok(());
    };
    let mut at = 8usize;
    let mut reversed = false;
    let mut seen_cross = false;
    for _ in 0..n_tables {
        let Some(sub) = kern.get(at..) else {
            break;
        };
        let Some(length) = u32_at(sub, 0).map(|v| v as usize) else {
            break;
        };
        if length < 8 || length > sub.len() {
            break;
        }
        let sub = &sub[..length];
        let coverage = u16_at(sub, 4).unwrap_or(0);
        let payload = &sub[8..];
        at += length;
        let format = coverage & 0xFF;
        if coverage & 0x2000 != 0 {
            continue; // variation kerning
        }
        if coverage & 0x8000 != 0 {
            continue; // vertical
        }
        if format != 1 {
            continue;
        }
        let cross = coverage & 0x4000 != 0;
        if !seen_cross && cross {
            seen_cross = true;
            for g in glyphs.iter_mut() {
                g.attach_type = 2;
                g.attach_chain = if rtl { 1 } else { -1 };
            }
        }
        let reverse = rtl;
        if reverse != reversed {
            glyphs.reverse();
            reversed = !reversed;
        }
        if let Some(machine) = Machine::legacy(payload, 4) {
            kern_state_machine(&machine, payload, glyphs, cross, ops, max_ops)?;
        }
    }
    if reversed {
        glyphs.reverse();
    }
    if seen_cross {
        for i in 0..glyphs.len() {
            if glyphs[i].attach_chain != 0 {
                propagate_kern_offsets(glyphs, i, 64);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Text-layer entry point
// ---------------------------------------------------------------------------

/// Shape a run with an AAT font (`morx` + `kern`).
pub(crate) fn shape_run(run: &ComplexRun<'_, '_, '_>) -> Result<Vec<TextGlyph>, ShapeError> {
    let mut items = super::normalize::text_items(run.text, run.map);
    super::normalize::form_clusters(&mut items, run.context.split_marks);
    super::normalize::reorder_combining_marks(&mut items, run.script);

    let mut glyphs: Vec<AatGlyph> = items
        .iter()
        .map(|it| AatGlyph {
            gid: (run.cmap)(it.cp),
            cluster: it.cluster,
            deleted: false,
        })
        .collect();
    let max_ops = run
        .options
        .limits
        .max_operations
        .max(1_000_000)
        .saturating_mul(4);
    let mut ops = 0usize;
    if let Some(morx) = run.font.table_data("morx").filter(|d| !d.is_empty()) {
        let mut buf = AatBuffer::new(glyphs);
        apply_morx(morx, &mut buf, run.rtl, &mut ops, max_ops)?;
        glyphs = buf.seq;
    } else if let Some(mort) = run.font.table_data("mort").filter(|d| !d.is_empty()) {
        let mut buf = AatBuffer::new(glyphs);
        apply_mort(mort, &mut buf, run.rtl, &mut ops, max_ops)?;
        glyphs = buf.seq;
    }
    let hmtx = super::super::hmtx::HmtxAdvance::for_font(run.font);
    let mut kern_glyphs: Vec<KernGlyph> = glyphs
        .iter()
        .map(|g| KernGlyph {
            gid: g.gid,
            x_advance: hmtx
                .as_ref()
                .and_then(|h| h.advance_width(u32::from(g.gid)))
                .map(i32::from)
                .unwrap_or(0),
            y_advance: 0,
            x_offset: 0,
            y_offset: 0,
            attach_type: 0,
            attach_chain: 0,
        })
        .collect();
    if let Some(kern) = run.font.table_data("kern").filter(|d| !d.is_empty()) {
        apply_kern(kern, &mut kern_glyphs, run.rtl, &mut ops, max_ops)?;
    }

    let mut out: Vec<TextGlyph> = glyphs
        .iter()
        .zip(&kern_glyphs)
        .map(|(g, k)| TextGlyph {
            gid: g.gid,
            cluster: g.cluster,
            x_advance: k.x_advance,
            y_advance: k.y_advance,
            x_offset: k.x_offset,
            y_offset: k.y_offset,
            // An AAT font gets no tatweel positions from the shaper; its
            // letters decide where a tatweel may go.
            safe_tatweel_before: text::joined_at(run.text, g.cluster),
            rtl: run.rtl,
        })
        .collect();
    if run.rtl {
        // Logical cluster order with visual intra-cluster order (as the
        // consumer expects from the OpenType path).
        let mut i = 0;
        while i < out.len() {
            let mut j = i + 1;
            while j < out.len() && out[j].cluster == out[i].cluster {
                j += 1;
            }
            out[i..j].reverse();
            i = j;
        }
    }
    Ok(out)
}
