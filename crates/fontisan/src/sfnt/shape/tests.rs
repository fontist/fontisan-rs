//! Unit tests for layout application, built from synthetic GSUB/GPOS/GDEF
//! tables and minimal sfnt containers.

use super::*;
use crate::sfnt::{Font, ShapeError, ShapeLimit, ShapeLimits, ShapeOptions};

// ---------------------------------------------------------------------------
// Binary builders
// ---------------------------------------------------------------------------

#[derive(Default)]
struct B(Vec<u8>);

impl B {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    fn reserve16(&mut self) -> usize {
        let at = self.0.len();
        self.0.extend_from_slice(&[0, 0]);
        at
    }
    fn reserve32(&mut self) -> usize {
        let at = self.0.len();
        self.0.extend_from_slice(&[0, 0, 0, 0]);
        at
    }
    fn patch16(&mut self, at: usize, v: u16) {
        self.0[at..at + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn patch32(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn append(&mut self, child: &[u8]) -> usize {
        let at = self.0.len();
        self.0.extend_from_slice(child);
        at
    }
    fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

fn cov1(glyphs: &[u16]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.u16(glyphs.len() as u16);
    for &g in glyphs {
        b.u16(g);
    }
    b.into_vec()
}

fn cov2(ranges: &[(u16, u16, u16)]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    b.u16(ranges.len() as u16);
    for &(s, e, idx) in ranges {
        b.u16(s);
        b.u16(e);
        b.u16(idx);
    }
    b.into_vec()
}

fn class1(start: u16, classes: &[u16]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.u16(start);
    b.u16(classes.len() as u16);
    for &c in classes {
        b.u16(c);
    }
    b.into_vec()
}

fn class2(ranges: &[(u16, u16, u16)]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    b.u16(ranges.len() as u16);
    for &(s, e, c) in ranges {
        b.u16(s);
        b.u16(e);
        b.u16(c);
    }
    b.into_vec()
}

// ---------------------------------------------------------------------------
// GSUB subtable builders
// ---------------------------------------------------------------------------

fn single_f1(glyphs: &[u16], delta: i16) -> Vec<u8> {
    single_f1_cov(&cov1(glyphs), delta)
}

fn single_f1_cov(cov: &[u8], delta: i16) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.i16(delta);
    let cov_off = b.append(cov);
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn single_f2(glyphs: &[u16], subs: &[u16]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    let cov_slot = b.reserve16();
    b.u16(subs.len() as u16);
    for &s in subs {
        b.u16(s);
    }
    let cov_off = b.append(&cov1(glyphs));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn multiple_subst(glyphs: &[u16], sequences: &[&[u16]]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(sequences.len() as u16);
    let seq_slots: Vec<usize> = (0..sequences.len()).map(|_| b.reserve16()).collect();
    for (slot, seq) in seq_slots.iter().zip(sequences) {
        let mut sb = B::new();
        sb.u16(seq.len() as u16);
        for &g in *seq {
            sb.u16(g);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(glyphs));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn alternate_subst(glyphs: &[u16], alternates: &[&[u16]]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(alternates.len() as u16);
    let slots: Vec<usize> = (0..alternates.len()).map(|_| b.reserve16()).collect();
    for (slot, alts) in slots.iter().zip(alternates) {
        let mut sb = B::new();
        sb.u16(alts.len() as u16);
        for &g in *alts {
            sb.u16(g);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(glyphs));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

/// `ligatures[i]` is the ordered list of `(ligatureGlyph, components[1..])`
/// for `glyphs[i]`.
fn ligature_subst(glyphs: &[u16], ligatures: &[&[(u16, &[u16])]]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(ligatures.len() as u16);
    let set_slots: Vec<usize> = (0..ligatures.len()).map(|_| b.reserve16()).collect();
    for (slot, ligs) in set_slots.iter().zip(ligatures) {
        let mut sb = B::new();
        sb.u16(ligs.len() as u16);
        let lig_slots: Vec<usize> = (0..ligs.len()).map(|_| sb.reserve16()).collect();
        for (lig_slot, (lig_glyph, components)) in lig_slots.into_iter().zip(*ligs) {
            let mut lb = B::new();
            lb.u16(*lig_glyph);
            lb.u16(components.len() as u16 + 1);
            for &c in *components {
                lb.u16(c);
            }
            let off = sb.append(&lb.into_vec());
            sb.patch16(lig_slot, off as u16);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(glyphs));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn records_bytes(records: &[(u16, u16)]) -> Vec<u8> {
    let mut b = B::new();
    for &(seq, lookup) in records {
        b.u16(seq);
        b.u16(lookup);
    }
    b.into_vec()
}

type ContextRule<'a> = (&'a [u16], &'a [(u16, u16)]);
type ContextRuleList<'a> = &'a [ContextRule<'a>];
type CursiveAnchorPair = (Option<Vec<u8>>, Option<Vec<u8>>);

fn context_f1_sets(cover: &[u16], sets: &[ContextRuleList<'_>]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(sets.len() as u16);
    let set_slots: Vec<usize> = (0..sets.len()).map(|_| b.reserve16()).collect();
    for (slot, rules) in set_slots.iter().zip(sets) {
        let mut sb = B::new();
        sb.u16(rules.len() as u16);
        let rule_slots: Vec<usize> = (0..rules.len()).map(|_| sb.reserve16()).collect();
        for (rule_slot, (input, records)) in rule_slots.into_iter().zip(*rules) {
            let mut rb = B::new();
            rb.u16(input.len() as u16 + 1);
            rb.u16(records.len() as u16);
            for &g in *input {
                rb.u16(g);
            }
            rb.bytes(&records_bytes(records));
            let off = sb.append(&rb.into_vec());
            sb.patch16(rule_slot, off as u16);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(cover));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn context_f2_sets(cover: &[u16], class_def: &[u8], sets: &[ContextRuleList<'_>]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    let cov_slot = b.reserve16();
    let class_slot = b.reserve16();
    b.u16(sets.len() as u16);
    let set_slots: Vec<usize> = (0..sets.len()).map(|_| b.reserve16()).collect();
    for (slot, rules) in set_slots.iter().zip(sets) {
        let mut sb = B::new();
        sb.u16(rules.len() as u16);
        let rule_slots: Vec<usize> = (0..rules.len()).map(|_| sb.reserve16()).collect();
        for (rule_slot, (input, records)) in rule_slots.into_iter().zip(*rules) {
            let mut rb = B::new();
            rb.u16(input.len() as u16 + 1);
            rb.u16(records.len() as u16);
            for &g in *input {
                rb.u16(g);
            }
            rb.bytes(&records_bytes(records));
            let off = sb.append(&rb.into_vec());
            sb.patch16(rule_slot, off as u16);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(cover));
    b.patch16(cov_slot, cov_off as u16);
    let class_off = b.append(class_def);
    b.patch16(class_slot, class_off as u16);
    b.into_vec()
}

fn context_f3(coverages: &[Vec<u8>], records: &[(u16, u16)]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(3);
    b.u16(coverages.len() as u16);
    b.u16(records.len() as u16);
    let slots: Vec<usize> = (0..coverages.len()).map(|_| b.reserve16()).collect();
    b.bytes(&records_bytes(records));
    for (slot, cov) in slots.into_iter().zip(coverages) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    b.into_vec()
}

#[derive(Clone, Copy)]
struct ChainRuleSpec<'a> {
    backtrack: &'a [u16],
    input: &'a [u16],
    lookahead: &'a [u16],
    records: &'a [(u16, u16)],
}

fn chain_rule_bytes(rule: &ChainRuleSpec<'_>) -> Vec<u8> {
    let mut b = B::new();
    b.u16(rule.backtrack.len() as u16);
    for &g in rule.backtrack {
        b.u16(g);
    }
    b.u16(rule.input.len() as u16 + 1);
    for &g in rule.input {
        b.u16(g);
    }
    b.u16(rule.lookahead.len() as u16);
    for &g in rule.lookahead {
        b.u16(g);
    }
    b.u16(rule.records.len() as u16);
    b.bytes(&records_bytes(rule.records));
    b.into_vec()
}

fn chain_f1_sets(cover: &[u16], sets: &[&[ChainRuleSpec<'_>]]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(sets.len() as u16);
    let set_slots: Vec<usize> = (0..sets.len()).map(|_| b.reserve16()).collect();
    for (slot, rules) in set_slots.iter().zip(sets) {
        let mut sb = B::new();
        sb.u16(rules.len() as u16);
        let rule_slots: Vec<usize> = (0..rules.len()).map(|_| sb.reserve16()).collect();
        for (rule_slot, rule) in rule_slots.into_iter().zip(*rules) {
            let off = sb.append(&chain_rule_bytes(rule));
            sb.patch16(rule_slot, off as u16);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(cover));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn chain_f2_sets(
    cover: &[u16],
    bt_def: &[u8],
    in_def: &[u8],
    la_def: &[u8],
    sets: &[&[ChainRuleSpec<'_>]],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    let cov_slot = b.reserve16();
    let bt_slot = b.reserve16();
    let in_slot = b.reserve16();
    let la_slot = b.reserve16();
    b.u16(sets.len() as u16);
    let set_slots: Vec<usize> = (0..sets.len()).map(|_| b.reserve16()).collect();
    for (slot, rules) in set_slots.iter().zip(sets) {
        let mut sb = B::new();
        sb.u16(rules.len() as u16);
        let rule_slots: Vec<usize> = (0..rules.len()).map(|_| sb.reserve16()).collect();
        for (rule_slot, rule) in rule_slots.into_iter().zip(*rules) {
            let off = sb.append(&chain_rule_bytes(rule));
            sb.patch16(rule_slot, off as u16);
        }
        let off = b.append(&sb.into_vec());
        b.patch16(*slot, off as u16);
    }
    let cov_off = b.append(&cov1(cover));
    b.patch16(cov_slot, cov_off as u16);
    let off = b.append(bt_def);
    b.patch16(bt_slot, off as u16);
    let off = b.append(in_def);
    b.patch16(in_slot, off as u16);
    let off = b.append(la_def);
    b.patch16(la_slot, off as u16);
    b.into_vec()
}

fn chain_f3(
    backtrack: &[Vec<u8>],
    input: &[Vec<u8>],
    lookahead: &[Vec<u8>],
    records: &[(u16, u16)],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(3);
    b.u16(backtrack.len() as u16);
    let bt_slots: Vec<usize> = (0..backtrack.len()).map(|_| b.reserve16()).collect();
    b.u16(input.len() as u16);
    let in_slots: Vec<usize> = (0..input.len()).map(|_| b.reserve16()).collect();
    b.u16(lookahead.len() as u16);
    let la_slots: Vec<usize> = (0..lookahead.len()).map(|_| b.reserve16()).collect();
    b.u16(records.len() as u16);
    b.bytes(&records_bytes(records));
    for (slot, cov) in bt_slots.into_iter().zip(backtrack) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    for (slot, cov) in in_slots.into_iter().zip(input) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    for (slot, cov) in la_slots.into_iter().zip(lookahead) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    b.into_vec()
}

fn reverse_chain(
    cover: &[u16],
    backtrack: &[Vec<u8>],
    lookahead: &[Vec<u8>],
    substitutes: &[u16],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(backtrack.len() as u16);
    let bt_slots: Vec<usize> = (0..backtrack.len()).map(|_| b.reserve16()).collect();
    b.u16(lookahead.len() as u16);
    let la_slots: Vec<usize> = (0..lookahead.len()).map(|_| b.reserve16()).collect();
    b.u16(substitutes.len() as u16);
    for &s in substitutes {
        b.u16(s);
    }
    for (slot, cov) in bt_slots.into_iter().zip(backtrack) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    for (slot, cov) in la_slots.into_iter().zip(lookahead) {
        let off = b.append(cov);
        b.patch16(slot, off as u16);
    }
    let cov_off = b.append(&cov1(cover));
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn extension_subtable(ext_type: u16, inner: &[u8]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.u16(ext_type);
    let slot = b.reserve32();
    let off = b.append(inner);
    b.patch32(slot, off as u32);
    b.into_vec()
}

// ---------------------------------------------------------------------------
// GPOS subtable builders
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DeviceSpec {
    Variation {
        outer: u16,
        inner: u16,
    },
    Hinting {
        start: u16,
        end: u16,
        format: u16,
        values: &'static [u16],
    },
}

impl DeviceSpec {
    fn bytes(&self) -> Vec<u8> {
        let mut b = B::new();
        match self {
            Self::Variation { outer, inner } => {
                b.u16(*outer);
                b.u16(*inner);
                b.u16(0x8000);
            }
            Self::Hinting {
                start,
                end,
                format,
                values,
            } => {
                b.u16(*start);
                b.u16(*end);
                b.u16(*format);
                for &v in *values {
                    b.u16(v);
                }
            }
        }
        b.into_vec()
    }
}

#[derive(Clone, Copy, Default)]
struct ValueSpec {
    x_placement: Option<i16>,
    y_placement: Option<i16>,
    x_advance: Option<i16>,
    y_advance: Option<i16>,
    x_pla_device: Option<DeviceSpec>,
    y_pla_device: Option<DeviceSpec>,
    x_adv_device: Option<DeviceSpec>,
    y_adv_device: Option<DeviceSpec>,
}

impl ValueSpec {
    fn format(&self) -> u16 {
        let mut f = 0u16;
        if self.x_placement.is_some() {
            f |= 0x0001;
        }
        if self.y_placement.is_some() {
            f |= 0x0002;
        }
        if self.x_advance.is_some() {
            f |= 0x0004;
        }
        if self.y_advance.is_some() {
            f |= 0x0008;
        }
        if self.x_pla_device.is_some() {
            f |= 0x0010;
        }
        if self.y_pla_device.is_some() {
            f |= 0x0020;
        }
        if self.x_adv_device.is_some() {
            f |= 0x0040;
        }
        if self.y_adv_device.is_some() {
            f |= 0x0080;
        }
        f
    }

    /// Write the record fields selected by `format` into `b`; fields not set
    /// on the spec are written as zero. Returns device offsets to patch once
    /// the device tables have been appended to the same builder.
    fn write_with_format(&self, b: &mut B, format: u16) -> Vec<(usize, DeviceSpec)> {
        let mut dev = Vec::new();
        for bit in [0x0001u16, 0x0002, 0x0004, 0x0008] {
            if format & bit == 0 {
                continue;
            }
            let v = match bit {
                0x0001 => self.x_placement,
                0x0002 => self.y_placement,
                0x0004 => self.x_advance,
                0x0008 => self.y_advance,
                _ => None,
            }
            .unwrap_or(0);
            b.i16(v);
        }
        for (bit, spec) in [
            (0x0010u16, self.x_pla_device),
            (0x0020, self.y_pla_device),
            (0x0040, self.x_adv_device),
            (0x0080, self.y_adv_device),
        ] {
            if format & bit == 0 {
                continue;
            }
            match spec {
                Some(d) => dev.push((b.reserve16(), d)),
                None => b.u16(0),
            }
        }
        dev
    }
}

fn append_devices(b: &mut B, dev: &[(usize, DeviceSpec)]) {
    for (slot, spec) in dev {
        let off = b.append(&spec.bytes());
        b.patch16(*slot, off as u16);
    }
}

fn single_pos_f1(cover: &[u8], value: &ValueSpec) -> Vec<u8> {
    let format = value.format();
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(format);
    let dev = value.write_with_format(&mut b, format);
    append_devices(&mut b, &dev);
    let cov_off = b.append(cover);
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn single_pos_f2(cover: &[u8], values: &[ValueSpec]) -> Vec<u8> {
    let format = values.iter().fold(0u16, |acc, v| acc | v.format());
    let mut b = B::new();
    b.u16(2);
    let cov_slot = b.reserve16();
    b.u16(format);
    b.u16(values.len() as u16);
    let mut dev_all = Vec::new();
    for v in values {
        dev_all.extend(v.write_with_format(&mut b, format));
    }
    append_devices(&mut b, &dev_all);
    let cov_off = b.append(cover);
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn pair_set(records: &[(u16, ValueSpec, ValueSpec)], vf1: u16, vf2: u16) -> Vec<u8> {
    let mut b = B::new();
    b.u16(records.len() as u16);
    let mut dev_all = Vec::new();
    for (second, v1, v2) in records {
        b.u16(*second);
        dev_all.extend(v1.write_with_format(&mut b, vf1));
        dev_all.extend(v2.write_with_format(&mut b, vf2));
    }
    append_devices(&mut b, &dev_all);
    b.into_vec()
}

fn pair_pos_f1(cover: &[u8], vf1: u16, vf2: u16, pair_sets: &[Vec<u8>]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(vf1);
    b.u16(vf2);
    b.u16(pair_sets.len() as u16);
    let set_slots: Vec<usize> = (0..pair_sets.len()).map(|_| b.reserve16()).collect();
    for (slot, set) in set_slots.into_iter().zip(pair_sets) {
        let off = b.append(set);
        b.patch16(slot, off as u16);
    }
    let cov_off = b.append(cover);
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

#[allow(clippy::too_many_arguments)]
fn pair_pos_f2(
    cover: &[u8],
    vf1: u16,
    vf2: u16,
    class_def1: &[u8],
    class_def2: &[u8],
    class1_count: u16,
    class2_count: u16,
    records: &[Vec<(ValueSpec, ValueSpec)>],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(2);
    let cov_slot = b.reserve16();
    b.u16(vf1);
    b.u16(vf2);
    let cd1_slot = b.reserve16();
    let cd2_slot = b.reserve16();
    b.u16(class1_count);
    b.u16(class2_count);
    let mut dev_all = Vec::new();
    for class1 in records {
        assert_eq!(class1.len(), usize::from(class2_count));
        for (v1, v2) in class1 {
            dev_all.extend(v1.write_with_format(&mut b, vf1));
            dev_all.extend(v2.write_with_format(&mut b, vf2));
        }
    }
    append_devices(&mut b, &dev_all);
    let cov_off = b.append(cover);
    b.patch16(cov_slot, cov_off as u16);
    let off = b.append(class_def1);
    b.patch16(cd1_slot, off as u16);
    let off = b.append(class_def2);
    b.patch16(cd2_slot, off as u16);
    b.into_vec()
}

fn anchor(x: i16, y: i16) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.i16(x);
    b.i16(y);
    b.into_vec()
}

fn anchor_f3(x: i16, y: i16, x_dev: Option<DeviceSpec>, y_dev: Option<DeviceSpec>) -> Vec<u8> {
    let mut b = B::new();
    b.u16(3);
    b.i16(x);
    b.i16(y);
    let x_slot = b.reserve16();
    let y_slot = b.reserve16();
    if let Some(d) = x_dev {
        let off = b.append(&d.bytes());
        b.patch16(x_slot, off as u16);
    }
    if let Some(d) = y_dev {
        let off = b.append(&d.bytes());
        b.patch16(y_slot, off as u16);
    }
    b.into_vec()
}

fn cursive_pos(cover: &[u8], records: &[CursiveAnchorPair]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let cov_slot = b.reserve16();
    b.u16(records.len() as u16);
    let slots: Vec<(usize, usize)> = records
        .iter()
        .map(|_| (b.reserve16(), b.reserve16()))
        .collect();
    for ((entry_slot, exit_slot), (entry, exit)) in slots.into_iter().zip(records) {
        if let Some(a) = entry {
            let off = b.append(a);
            b.patch16(entry_slot, off as u16);
        }
        if let Some(a) = exit {
            let off = b.append(a);
            b.patch16(exit_slot, off as u16);
        }
    }
    let cov_off = b.append(cover);
    b.patch16(cov_slot, cov_off as u16);
    b.into_vec()
}

fn mark_array(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = B::new();
    out.u16(records.len() as u16);
    let mut slots = Vec::new();
    for (class, _) in records {
        out.u16(*class);
        slots.push(out.reserve16());
    }
    for ((_, anchor_bytes), slot) in records.iter().zip(slots) {
        let off = out.append(anchor_bytes);
        out.patch16(slot, off as u16);
    }
    out.into_vec()
}

/// `rows[row][class]` is an optional anchor.
fn anchor_matrix(rows: &[Vec<Option<Vec<u8>>>], class_count: usize) -> Vec<u8> {
    let mut out = B::new();
    out.u16(rows.len() as u16);
    let mut slots = Vec::new();
    for row in rows {
        assert_eq!(row.len(), class_count);
        for _ in 0..class_count {
            slots.push(out.reserve16());
        }
    }
    let mut idx = 0usize;
    for row in rows {
        for cell in row {
            if let Some(a) = cell {
                let off = out.append(a);
                out.patch16(slots[idx], off as u16);
            }
            idx += 1;
        }
    }
    out.into_vec()
}

fn mark_base_pos(
    mark_cov: &[u8],
    base_cov: &[u8],
    class_count: u16,
    mark_array: &[u8],
    base_array: &[u8],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let mark_cov_slot = b.reserve16();
    let base_cov_slot = b.reserve16();
    b.u16(class_count);
    let mark_array_slot = b.reserve16();
    let base_array_slot = b.reserve16();
    let off = b.append(mark_array);
    b.patch16(mark_array_slot, off as u16);
    let off = b.append(base_array);
    b.patch16(base_array_slot, off as u16);
    let off = b.append(mark_cov);
    b.patch16(mark_cov_slot, off as u16);
    let off = b.append(base_cov);
    b.patch16(base_cov_slot, off as u16);
    b.into_vec()
}

fn mark_lig_pos(
    mark_cov: &[u8],
    lig_cov: &[u8],
    class_count: u16,
    mark_array: &[u8],
    ligature_attaches: &[Vec<u8>],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let mark_cov_slot = b.reserve16();
    let lig_cov_slot = b.reserve16();
    b.u16(class_count);
    let mark_array_slot = b.reserve16();
    let lig_array_slot = b.reserve16();
    let off = b.append(mark_array);
    b.patch16(mark_array_slot, off as u16);
    let mut la = B::new();
    la.u16(ligature_attaches.len() as u16);
    let slots: Vec<usize> = (0..ligature_attaches.len())
        .map(|_| la.reserve16())
        .collect();
    for (slot, attach) in slots.into_iter().zip(ligature_attaches) {
        let off = la.append(attach);
        la.patch16(slot, off as u16);
    }
    let off = b.append(&la.into_vec());
    b.patch16(lig_array_slot, off as u16);
    let off = b.append(mark_cov);
    b.patch16(mark_cov_slot, off as u16);
    let off = b.append(lig_cov);
    b.patch16(lig_cov_slot, off as u16);
    b.into_vec()
}

fn mark_mark_pos(
    mark1_cov: &[u8],
    mark2_cov: &[u8],
    class_count: u16,
    mark1_array: &[u8],
    mark2_array: &[u8],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let m1_cov_slot = b.reserve16();
    let m2_cov_slot = b.reserve16();
    b.u16(class_count);
    let m1_array_slot = b.reserve16();
    let m2_array_slot = b.reserve16();
    let off = b.append(mark1_array);
    b.patch16(m1_array_slot, off as u16);
    let off = b.append(mark2_array);
    b.patch16(m2_array_slot, off as u16);
    let off = b.append(mark1_cov);
    b.patch16(m1_cov_slot, off as u16);
    let off = b.append(mark2_cov);
    b.patch16(m2_cov_slot, off as u16);
    b.into_vec()
}

// ---------------------------------------------------------------------------
// Layout table builders
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct LangSysDef {
    required: u16,
    features: Vec<u16>,
}

impl LangSysDef {
    fn new(features: &[u16]) -> Self {
        Self {
            required: 0xFFFF,
            features: features.to_vec(),
        }
    }
    fn required(mut self, index: u16) -> Self {
        self.required = index;
        self
    }
    fn bytes(&self) -> Vec<u8> {
        let mut b = B::new();
        b.u16(0);
        b.u16(self.required);
        b.u16(self.features.len() as u16);
        for &f in &self.features {
            b.u16(f);
        }
        b.into_vec()
    }
}

#[derive(Clone, Default)]
struct ScriptDef {
    default: Option<LangSysDef>,
    langs: Vec<([u8; 4], LangSysDef)>,
}

impl ScriptDef {
    fn new(default: Option<LangSysDef>) -> Self {
        Self {
            default,
            langs: Vec::new(),
        }
    }
    fn lang(mut self, tag: &[u8; 4], lang_sys: LangSysDef) -> Self {
        self.langs.push((*tag, lang_sys));
        self
    }
    fn bytes(&self) -> Vec<u8> {
        let mut out = B::new();
        let default_slot = out.reserve16();
        out.u16(self.langs.len() as u16);
        let mut offsets = Vec::new();
        for (tag, _) in &self.langs {
            out.bytes(tag);
            offsets.push(out.reserve16());
        }
        if let Some(def) = &self.default {
            let off = out.append(&def.bytes());
            out.patch16(default_slot, off as u16);
        }
        for ((_, lang), slot) in self.langs.iter().zip(offsets) {
            let off = out.append(&lang.bytes());
            out.patch16(slot, off as u16);
        }
        out.into_vec()
    }
}

fn script_list(scripts: &[([u8; 4], ScriptDef)]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(scripts.len() as u16);
    let mut offsets = Vec::new();
    for (tag, _) in scripts {
        b.bytes(tag);
        offsets.push(b.reserve16());
    }
    for ((_, script), slot) in scripts.iter().zip(offsets) {
        let off = b.append(&script.bytes());
        b.patch16(slot, off as u16);
    }
    b.into_vec()
}

fn feature_table(lookups: &[u16]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(0);
    b.u16(lookups.len() as u16);
    for &l in lookups {
        b.u16(l);
    }
    b.into_vec()
}

fn feature_list(features: &[([u8; 4], Vec<u16>)]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(features.len() as u16);
    let mut offsets = Vec::new();
    for (tag, _) in features {
        b.bytes(tag);
        offsets.push(b.reserve16());
    }
    for ((_, lookups), slot) in features.iter().zip(offsets) {
        let off = b.append(&feature_table(lookups));
        b.patch16(slot, off as u16);
    }
    b.into_vec()
}

struct LookupDef {
    lookup_type: u16,
    flag: u16,
    mark_filtering_set: Option<u16>,
    subtables: Vec<Vec<u8>>,
}

impl LookupDef {
    fn new(lookup_type: u16) -> Self {
        Self {
            lookup_type,
            flag: 0,
            mark_filtering_set: None,
            subtables: Vec::new(),
        }
    }
    fn flag(mut self, flag: u16) -> Self {
        self.flag = flag;
        self
    }
    fn mark_set(mut self, set: u16) -> Self {
        self.flag |= 0x0010;
        self.mark_filtering_set = Some(set);
        self
    }
    fn sub(mut self, subtable: Vec<u8>) -> Self {
        self.subtables.push(subtable);
        self
    }
    fn bytes(&self) -> Vec<u8> {
        let mut b = B::new();
        b.u16(self.lookup_type);
        b.u16(self.flag);
        b.u16(self.subtables.len() as u16);
        let slots: Vec<usize> = (0..self.subtables.len()).map(|_| b.reserve16()).collect();
        if self.flag & 0x0010 != 0 {
            b.u16(self.mark_filtering_set.unwrap_or(0));
        }
        for (slot, sub) in slots.into_iter().zip(&self.subtables) {
            let off = b.append(sub);
            b.patch16(slot, off as u16);
        }
        b.into_vec()
    }
}

fn lookup_list(lookups: &[LookupDef]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(lookups.len() as u16);
    let slots: Vec<usize> = (0..lookups.len()).map(|_| b.reserve16()).collect();
    for (slot, lookup) in slots.into_iter().zip(lookups) {
        let off = b.append(&lookup.bytes());
        b.patch16(slot, off as u16);
    }
    b.into_vec()
}

struct FvRecordDef {
    conditions: Vec<(u16, i16, i16)>,
    substitutions: Vec<(u16, Vec<u16>)>,
}

fn feature_variations(records: &[FvRecordDef]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.u16(0);
    b.u32(records.len() as u32);
    let mut rec_slots = Vec::new();
    for _ in records {
        rec_slots.push((b.reserve32(), b.reserve32()));
    }
    for (rec, (cs_slot, fs_slot)) in records.iter().zip(rec_slots) {
        let mut cs = B::new();
        cs.u16(rec.conditions.len() as u16);
        let cond_slots: Vec<usize> = (0..rec.conditions.len()).map(|_| cs.reserve32()).collect();
        for ((axis, min, max), slot) in rec.conditions.iter().zip(cond_slots) {
            let mut c = B::new();
            c.u16(1);
            c.u16(*axis);
            c.i16(*min);
            c.i16(*max);
            let off = cs.append(&c.into_vec());
            cs.patch32(slot, off as u32);
        }
        let cs_bytes = cs.into_vec();
        let off = b.append(&cs_bytes);
        b.patch32(cs_slot, off as u32);

        let mut fs = B::new();
        fs.u32(0x0001_0000);
        fs.u16(rec.substitutions.len() as u16);
        let mut sub_slots = Vec::new();
        for (feature_index, _) in &rec.substitutions {
            fs.u16(*feature_index);
            sub_slots.push(fs.reserve32());
        }
        for ((_, lookups), slot) in rec.substitutions.iter().zip(sub_slots) {
            let off = fs.append(&feature_table(lookups));
            fs.patch32(slot, off as u32);
        }
        let fs_bytes = fs.into_vec();
        let off = b.append(&fs_bytes);
        b.patch32(fs_slot, off as u32);
    }
    b.into_vec()
}

struct LayoutDef {
    minor: u16,
    scripts: Vec<([u8; 4], ScriptDef)>,
    features: Vec<([u8; 4], Vec<u16>)>,
    lookups: Vec<LookupDef>,
    feature_variations: Option<Vec<u8>>,
}

impl LayoutDef {
    fn new() -> Self {
        Self {
            minor: 0,
            scripts: Vec::new(),
            features: Vec::new(),
            lookups: Vec::new(),
            feature_variations: None,
        }
    }
    fn build(&self) -> Vec<u8> {
        let mut b = B::new();
        b.u16(1);
        b.u16(self.minor);
        let sl_slot = b.reserve16();
        let fl_slot = b.reserve16();
        let ll_slot = b.reserve16();
        let fv_slot = if self.minor >= 1 {
            Some(b.reserve32())
        } else {
            None
        };
        let sl_off = b.append(&script_list(&self.scripts));
        b.patch16(sl_slot, sl_off as u16);
        let fl_off = b.append(&feature_list(&self.features));
        b.patch16(fl_slot, fl_off as u16);
        let ll_off = b.append(&lookup_list(&self.lookups));
        b.patch16(ll_slot, ll_off as u16);
        if let (Some(slot), Some(fv)) = (fv_slot, &self.feature_variations) {
            let off = b.append(fv);
            b.patch32(slot, off as u32);
        }
        b.into_vec()
    }
}

fn gdef(
    glyph_class: Option<Vec<u8>>,
    mark_attach_class: Option<Vec<u8>>,
    mark_sets: &[Vec<u8>],
    item_var_store: Option<Vec<u8>>,
) -> Vec<u8> {
    let minor = if item_var_store.is_some() {
        3
    } else if !mark_sets.is_empty() {
        2
    } else {
        0
    };
    let mut b = B::new();
    b.u16(1);
    b.u16(minor);
    let gc_slot = b.reserve16();
    b.u16(0); // attach list
    b.u16(0); // lig caret list
    let ma_slot = b.reserve16();
    let ms_slot = if minor >= 2 {
        Some(b.reserve16())
    } else {
        None
    };
    let ivs_slot = if minor >= 3 {
        Some(b.reserve32())
    } else {
        None
    };
    if let Some(c) = &glyph_class {
        let off = b.append(c);
        b.patch16(gc_slot, off as u16);
    }
    if let Some(c) = &mark_attach_class {
        let off = b.append(c);
        b.patch16(ma_slot, off as u16);
    }
    if let Some(slot) = ms_slot {
        if !mark_sets.is_empty() {
            let mut ms = B::new();
            ms.u16(1);
            ms.u16(mark_sets.len() as u16);
            let cov_slots: Vec<usize> = (0..mark_sets.len()).map(|_| ms.reserve32()).collect();
            for (slot, cov) in cov_slots.into_iter().zip(mark_sets) {
                let off = ms.append(cov);
                ms.patch32(slot, off as u32);
            }
            let off = b.append(&ms.into_vec());
            b.patch16(slot, off as u16);
        }
    }
    if let (Some(slot), Some(store)) = (ivs_slot, &item_var_store) {
        let off = b.append(store);
        b.patch32(slot, off as u32);
    }
    b.into_vec()
}

fn encode_var_data(
    region_indices: &[u16],
    word_count: u16,
    long_words: bool,
    rows: &[Vec<i32>],
) -> Vec<u8> {
    let mut b = B::new();
    b.u16(rows.len() as u16);
    b.u16(word_count | if long_words { 0x8000 } else { 0 });
    b.u16(region_indices.len() as u16);
    for &r in region_indices {
        b.u16(r);
    }
    for row in rows {
        for (k, _) in region_indices.iter().enumerate() {
            let v = row.get(k).copied().unwrap_or(0);
            if long_words {
                if k < usize::from(word_count) {
                    b.u32(v as u32);
                } else {
                    b.u16(v as u16);
                }
            } else if k < usize::from(word_count) {
                b.u16(v as u16);
            } else {
                b.u8(v as u8);
            }
        }
    }
    b.into_vec()
}

fn item_var_store(axis_count: u16, regions: &[Vec<(i16, i16, i16)>], datas: &[Vec<u8>]) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    let rl_slot = b.reserve32();
    b.u16(datas.len() as u16);
    let data_slots: Vec<usize> = (0..datas.len()).map(|_| b.reserve32()).collect();
    let mut rl = B::new();
    rl.u16(axis_count);
    rl.u16(regions.len() as u16);
    for region in regions {
        assert_eq!(region.len(), usize::from(axis_count));
        for &(s, p, e) in region {
            rl.i16(s);
            rl.i16(p);
            rl.i16(e);
        }
    }
    let off = b.append(&rl.into_vec());
    b.patch32(rl_slot, off as u32);
    for (slot, data) in data_slots.into_iter().zip(datas) {
        let off = b.append(data);
        b.patch32(slot, off as u32);
    }
    b.into_vec()
}

// ---------------------------------------------------------------------------
// Minimal sfnt container with hhea / maxp / hmtx
// ---------------------------------------------------------------------------

const NUM_GLYPHS: u16 = 16;

fn advance(gid: u16) -> i32 {
    100 + 10 * i32::from(gid)
}

fn hhea_bytes(num_metrics: u16) -> Vec<u8> {
    let mut b = B::new();
    b.i32(0x0001_0000);
    b.i16(800);
    b.i16(-200);
    b.i16(0);
    b.u16(1000);
    for _ in 0..11 {
        b.i16(0);
    }
    b.u16(num_metrics);
    assert_eq!(b.0.len(), 36);
    b.into_vec()
}

fn maxp_bytes(num_glyphs: u16) -> Vec<u8> {
    let mut b = B::new();
    b.i32(0x0000_5000);
    b.u16(num_glyphs);
    b.into_vec()
}

fn hmtx_bytes() -> Vec<u8> {
    let mut b = B::new();
    for gid in 0..NUM_GLYPHS {
        b.u16(advance(gid) as u16);
        b.i16(0);
    }
    b.into_vec()
}

fn sfnt(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut header = vec![0u8, 1, 0, 0];
    header.extend((tables.len() as u16).to_be_bytes());
    header.extend([0u8; 6]);
    let mut offset = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for (tag, bytes) in tables {
        header.extend_from_slice(tag);
        header.extend(0u32.to_be_bytes());
        header.extend((offset as u32).to_be_bytes());
        header.extend((bytes.len() as u32).to_be_bytes());
        offset += bytes.len();
        body.extend_from_slice(bytes);
    }
    header.extend(body);
    header
}

/// Minimal font with hhea/maxp/hmtx and the extra `tables` (GSUB/GPOS/GDEF).
fn font_with(extra: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"hhea", hhea_bytes(NUM_GLYPHS)),
        (*b"maxp", maxp_bytes(NUM_GLYPHS)),
        (*b"hmtx", hmtx_bytes()),
    ];
    tables.extend(extra.iter().cloned());
    sfnt(&tables)
}

fn shape(
    font: &[u8],
    glyphs: &[u32],
    options: &ShapeOptions,
) -> Result<Vec<ShapedGlyph>, ShapeError> {
    let font = Font::from_bytes(font).map_err(ShapeError::Font)?;
    font.shape(glyphs, options).map(|r| r.glyphs)
}

fn shape_ids(font: &[u8], glyphs: &[u32], options: &ShapeOptions) -> Vec<u16> {
    shape(font, glyphs, options)
        .unwrap()
        .into_iter()
        .map(|g| g.glyph_id)
        .collect()
}

fn build_gsub(feature_tag: &[u8; 4], lookups: Vec<LookupDef>) -> Vec<u8> {
    let mut def = LayoutDef::new();
    let indices: Vec<u16> = (0..lookups.len() as u16).collect();
    for lookup in lookups {
        def.lookups.push(lookup);
    }
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&indices)))));
    def.features.push((*feature_tag, indices));
    def.build()
}

fn build_gpos(feature_tag: &[u8; 4], lookups: Vec<LookupDef>) -> Vec<u8> {
    build_gsub(feature_tag, lookups)
}

fn latn() -> ShapeOptions {
    ShapeOptions::new().with_script(*b"latn")
}

fn ids(glyphs: &[ShapedGlyph]) -> Vec<u16> {
    glyphs.iter().map(|g| g.glyph_id).collect()
}

// ---------------------------------------------------------------------------
// GSUB tests
// ---------------------------------------------------------------------------

#[test]
fn gsub_single_and_alternate_lookup_formats() {
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1))); // 1 -> 2
    def.lookups
        .push(LookupDef::new(1).sub(single_f2(&[3, 4], &[5, 6]))); // 3 -> 5, 4 -> 6
    def.lookups
        .push(LookupDef::new(3).sub(alternate_subst(&[7], &[&[8, 9]]))); // 7 -> 8 (first)
    def.lookups
        .push(LookupDef::new(1).sub(single_f1_cov(&cov2(&[(2, 2, 0)]), 5))); // 2 -> 7
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0, 1])))));
    def.features.push((*b"liga", vec![0, 1, 2]));
    def.features.push((*b"salt", vec![3]));
    let gsub = def.build();
    let font = font_with(&[(*b"GSUB", gsub)]);

    // Default features: liga enabled; salt disabled.
    let out = shape(&font, &[1, 3, 4, 7], &latn()).unwrap();
    assert_eq!(ids(&out), vec![2, 5, 6, 8]);
    assert_eq!(out[0].x_advance, advance(2));
    assert_eq!(out[1].x_advance, advance(5));
    assert_eq!(out[2].x_advance, advance(6));
    assert_eq!(out[3].x_advance, advance(8));

    // Explicitly disabling liga leaves the run untouched.
    let out = shape(&font, &[1, 3, 4, 7], &latn().with_feature(*b"liga", false)).unwrap();
    assert_eq!(ids(&out), vec![1, 3, 4, 7]);

    // User-enabled salt applies lookup 3 after liga maps 1 -> 2, so 2 -> 7.
    let out = shape(&font, &[1], &latn().with_feature(*b"salt", true)).unwrap();
    assert_eq!(ids(&out), vec![7]);
}

#[test]
fn gsub_lookup_order_is_ascending_lookup_index() {
    // The feature lists lookups out of order [1, 0]; application must sort by
    // lookup index: 1 -> 2 (lookup 0) then 2 -> 3 (lookup 1).
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1)));
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[2], 1)));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    def.features.push((*b"liga", vec![1, 0]));
    let font = font_with(&[(*b"GSUB", def.build())]);
    assert_eq!(shape_ids(&font, &[1], &latn()), vec![3]);
}

#[test]
fn gsub_rvrn_runs_in_its_own_first_stage() {
    // rvrn (lookup 2: 1 -> 5) applies before liga (lookups 0, 1: 1 -> 2 -> 3).
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1)));
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[2], 1)));
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 4)));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0, 1])))));
    def.features.push((*b"liga", vec![0, 1]));
    def.features.push((*b"rvrn", vec![2]));
    let font = font_with(&[(*b"GSUB", def.build())]);
    assert_eq!(shape_ids(&font, &[1], &latn()), vec![5]);
    // Disabling rvrn falls back to plain lookup-index order: 1 -> 2 -> 3.
    let out = shape_ids(&font, &[1], &latn().with_feature(*b"rvrn", false));
    assert_eq!(out, vec![3]);
}

#[test]
fn gsub_multiple_substitution_expand_delete_and_in_place() {
    let gsub = build_gsub(
        b"liga",
        vec![LookupDef::new(2).sub(multiple_subst(&[1, 2, 6], &[&[3, 4, 5], &[], &[7]]))],
    );
    let font = font_with(&[(*b"GSUB", gsub)]);
    let out = shape(&font, &[1, 9, 2, 8], &latn()).unwrap();
    assert_eq!(ids(&out), vec![3, 4, 5, 9, 8]);
    assert_eq!(
        out.iter().map(|g| g.cluster).collect::<Vec<_>>(),
        vec![0, 0, 0, 1, 3]
    );
    assert_eq!(out[0].x_advance, advance(3));
    assert_eq!(out[3].x_advance, advance(9));

    // A single-glyph sequence replaces in place (keeps the cluster).
    let out = shape(&font, &[6], &latn()).unwrap();
    assert_eq!(ids(&out), vec![7]);
    assert_eq!(out[0].cluster, 0);
}

#[test]
fn gsub_ligature_longest_first_and_marks_between_components() {
    let gdef = gdef(
        Some(class1(1, &[1, 1, 3, 3, 1, 2, 0, 0, 0, 2, 3])),
        None,
        &[],
        None,
    );
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(4)
                .flag(0x0008) // IgnoreMarks
                .sub(ligature_subst(&[1], &[&[(10, &[2, 5]), (10, &[2])]])),
        ],
    );
    let font = font_with(&[(*b"GDEF", gdef), (*b"GSUB", gsub)]);

    // The longer ligature (1 + 2 + 5) is listed first and wins.
    let out = shape(&font, &[1, 2, 5], &latn()).unwrap();
    assert_eq!(ids(&out), vec![10]);
    assert_eq!(out[0].x_advance, advance(10));

    // Without the IgnoreMarks flag, the intervening mark 3 blocks the match.
    let plain = build_gsub(
        b"liga",
        vec![LookupDef::new(4).sub(ligature_subst(&[1], &[&[(10, &[2])]]))],
    );
    let plain_font = font_with(&[(*b"GSUB", plain)]);
    assert_eq!(shape_ids(&plain_font, &[1, 3, 2], &latn()), vec![1, 3, 2]);

    // With IgnoreMarks the mark is skipped, kept after the ligature, its
    // cluster merges to the span minimum, and (GDEF mark) its advance is
    // zeroed.
    let out = shape(&font, &[1, 3, 2], &latn()).unwrap();
    assert_eq!(ids(&out), vec![10, 3]);
    assert_eq!(out[0].cluster, 0);
    assert_eq!(out[1].cluster, 0);
    assert_eq!(out[1].x_advance, 0);
}

#[test]
fn gsub_lookup_flags_ignore_base_and_ligature() {
    // GDEF classes: glyph 5 base (1), glyph 6 ligature (2); glyphs 1/2 are
    // unclassified so IgnoreBaseGlyphs does not skip the lookup's first glyph.
    let gdef = gdef(Some(class1(5, &[1, 2])), None, &[], None);
    let lig = |flag: u16| {
        font_with(&[
            (*b"GDEF", gdef.clone()),
            (
                *b"GSUB",
                build_gsub(
                    b"liga",
                    vec![
                        LookupDef::new(4)
                            .flag(flag)
                            .sub(ligature_subst(&[1], &[&[(10, &[2])]])),
                    ],
                ),
            ),
        ])
    };
    // IgnoreBaseGlyphs skips the intervening base glyph 5.
    assert_eq!(shape_ids(&lig(0x0002), &[1, 5, 2], &latn()), vec![10, 5]);
    assert_eq!(shape_ids(&lig(0), &[1, 5, 2], &latn()), vec![1, 5, 2]);
    // IgnoreLigatures skips the intervening ligature glyph 6.
    assert_eq!(shape_ids(&lig(0x0004), &[1, 6, 2], &latn()), vec![10, 6]);
    assert_eq!(shape_ids(&lig(0), &[1, 6, 2], &latn()), vec![1, 6, 2]);
}

#[test]
fn gsub_mark_filtering_set_and_mark_attachment_type_flags() {
    // Glyphs 1,2 base; 3 mark attach class 5 (in mark set 0);
    // 4 mark attach class 6 (in mark set 1).
    let gdef = gdef(
        Some(class1(1, &[1, 1, 3, 3])),
        Some(class1(3, &[5, 6])),
        &[cov1(&[3]), cov1(&[4])],
        None,
    );
    let lig = |lookup: LookupDef| {
        font_with(&[
            (*b"GDEF", gdef.clone()),
            (
                *b"GSUB",
                build_gsub(
                    b"liga",
                    vec![lookup.sub(ligature_subst(&[1], &[&[(10, &[2])]]))],
                ),
            ),
        ])
    };
    // UseMarkFilteringSet(0): glyph 3 is in the set (not skipped), glyph 4 is
    // outside it (skipped).
    let font = lig(LookupDef::new(4).mark_set(0));
    assert_eq!(shape_ids(&font, &[1, 3, 2], &latn()), vec![1, 3, 2]);
    assert_eq!(shape_ids(&font, &[1, 4, 2], &latn()), vec![10, 4]);

    // Invalid mark filtering set index (5) clears UseMarkFilteringSet; with
    // IgnoreMarks also set, marks are still skipped.
    let font = lig(LookupDef::new(4).flag(0x0008).mark_set(5));
    assert_eq!(shape_ids(&font, &[1, 3, 2], &latn()), vec![10, 3]);

    // MarkAttachmentType = 5: only marks of attachment class 5 are matched;
    // other marks are skipped.
    let font = lig(LookupDef::new(4).flag(0x0500));
    assert_eq!(shape_ids(&font, &[1, 3, 2], &latn()), vec![1, 3, 2]);
    assert_eq!(shape_ids(&font, &[1, 4, 2], &latn()), vec![10, 4]);
}

#[test]
fn gsub_contextual_formats_1_2_3() {
    // Format 1: input [1,2,3] -> record seq 0 applies nested lookup 1 (1 -> 5).
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(5).sub(context_f1_sets(&[1], &[&[(&[2, 3], &[(0, 1)])]])),
            LookupDef::new(1).sub(single_f1(&[1], 4)),
        ],
    );
    // build_gsub enables every lookup in the feature; keep only lookup 0 as a
    // top-level feature so lookup 1 is reached only through the record.
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[1, 2, 3], &latn()), vec![5, 2, 3]);
    assert_eq!(shape_ids(&font, &[1, 2, 4], &latn()), vec![1, 2, 4]);

    // Format 2: classes; rule input sequence [class 1], record seq 1 applies
    // nested lookup 1 (2 -> 6).
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(5).sub(context_f2_sets(
                &[1],
                &class1(1, &[1, 1]),
                &[&[], &[(&[1], &[(1, 1)])]],
            )),
            LookupDef::new(1).sub(single_f1(&[2], 4)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[1, 2], &latn()), vec![1, 6]);
    assert_eq!(shape_ids(&font, &[1, 3], &latn()), vec![1, 3]);

    // Format 3: coverage per input glyph; record seq 1 applies lookup 1
    // (2 -> 7).
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(5).sub(context_f3(&[cov1(&[1]), cov1(&[2])], &[(1, 1)])),
            LookupDef::new(1).sub(single_f1(&[2], 5)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[1, 2], &latn()), vec![1, 7]);
    assert_eq!(shape_ids(&font, &[1, 3], &latn()), vec![1, 3]);
    assert_eq!(shape_ids(&font, &[2, 1], &latn()), vec![2, 1]);
}

#[test]
fn gsub_chained_contextual_formats_1_2_3() {
    let rule = ChainRuleSpec {
        backtrack: &[3],
        input: &[2],
        lookahead: &[4],
        records: &[(1, 1)],
    };
    // Format 1: glyph ids for backtrack/input/lookahead.
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(6).sub(chain_f1_sets(&[1], &[&[rule]])),
            LookupDef::new(1).sub(single_f1(&[2], 6)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 4], &latn()), vec![3, 1, 8, 4]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 5], &latn()), vec![3, 1, 2, 5]);
    assert_eq!(shape_ids(&font, &[5, 1, 2, 4], &latn()), vec![5, 1, 2, 4]);

    // Format 2: class-based backtrack/input/lookahead; record seq 0 maps
    // 1 -> 9.
    let rule2 = ChainRuleSpec {
        backtrack: &[1],
        input: &[2],
        lookahead: &[1],
        records: &[(0, 1)],
    };
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(6).sub(chain_f2_sets(
                &[1],
                &class1(3, &[1]),
                &class1(1, &[1, 2]),
                &class1(4, &[1]),
                &[&[], &[rule2]],
            )),
            LookupDef::new(1).sub(single_f1(&[1], 8)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 4], &latn()), vec![3, 9, 2, 4]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 5], &latn()), vec![3, 1, 2, 5]);

    // Format 3: coverage per backtrack/input/lookahead glyph.
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(6).sub(chain_f3(
                &[cov1(&[3])],
                &[cov1(&[1]), cov1(&[2])],
                &[cov1(&[4])],
                &[(1, 1)],
            )),
            LookupDef::new(1).sub(single_f1(&[2], 9)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 4], &latn()), vec![3, 1, 11, 4]);
    assert_eq!(shape_ids(&font, &[3, 1, 2, 5], &latn()), vec![3, 1, 2, 5]);

    // With IgnoreMarks, an intervening mark is skipped for input matching (and
    // backtrack/lookahead), staying in place.
    let gdef = gdef(Some(class1(11, &[3])), None, &[], None); // glyph 11 mark
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(6).flag(0x0008).sub(chain_f3(
                &[cov1(&[3])],
                &[cov1(&[1]), cov1(&[2])],
                &[cov1(&[4])],
                &[(1, 1)],
            )),
            LookupDef::new(1).sub(single_f1(&[2], 9)),
        ],
    );
    let font = font_with(&[
        (*b"GDEF", gdef),
        (*b"GSUB", only_feature_lookup(gsub, b"liga", &[0])),
    ]);
    assert_eq!(
        shape_ids(&font, &[3, 1, 11, 2, 4], &latn()),
        vec![3, 1, 11, 11, 4]
    );
}

#[test]
fn gsub_reverse_chain_runs_backwards_and_handles_context() {
    // Coverage 1 -> 2, 2 -> 3; lookahead must be glyph 2.
    let lookup = LookupDef::new(8).sub(reverse_chain(&[1, 2], &[], &[cov1(&[2])], &[2, 3]));
    let gsub = build_gsub(b"liga", vec![lookup]);
    let font = font_with(&[(*b"GSUB", gsub)]);
    // Backwards: index 2 (glyph 2, no lookahead) stays; index 1 (glyph 2,
    // lookahead glyph 2) -> 3; index 0 (glyph 1, lookahead now 3) does not
    // match. A forward pass would have produced [2, 3, 2].
    assert_eq!(shape_ids(&font, &[1, 2, 2], &latn()), vec![1, 3, 2]);

    // Backtrack + lookahead: 3 [1->2] 4 only.
    let lookup = LookupDef::new(8).sub(reverse_chain(&[1], &[cov1(&[3])], &[cov1(&[4])], &[2]));
    let font = font_with(&[(*b"GSUB", build_gsub(b"liga", vec![lookup]))]);
    assert_eq!(shape_ids(&font, &[3, 1, 4], &latn()), vec![3, 2, 4]);
    assert_eq!(shape_ids(&font, &[3, 1, 5], &latn()), vec![3, 1, 5]);
    assert_eq!(shape_ids(&font, &[5, 1, 4], &latn()), vec![5, 1, 4]);
}

#[test]
fn gsub_extension_lookup_wraps_single_substitution() {
    let lookup = LookupDef::new(7).sub(extension_subtable(1, &single_f1(&[1], 3)));
    let font = font_with(&[(*b"GSUB", build_gsub(b"liga", vec![lookup]))]);
    assert_eq!(shape_ids(&font, &[1, 2], &latn()), vec![4, 2]);
}

#[test]
fn script_language_and_feature_resolution() {
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1))); // 1->2
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 2))); // 1->3
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 3))); // 1->4
    def.features.push((*b"liga", vec![0]));
    def.features.push((*b"salt", vec![1]));
    def.features.push((*b"liga", vec![2]));
    def.scripts.push((
        *b"latn",
        ScriptDef::new(Some(LangSysDef::new(&[0]))).lang(b"TRK ", LangSysDef::new(&[1])),
    ));
    def.scripts
        .push((*b"DFLT", ScriptDef::new(Some(LangSysDef::new(&[2])))));
    let font = font_with(&[(*b"GSUB", def.build())]);

    // latn default LangSys: liga -> 2.
    assert_eq!(shape_ids(&font, &[1], &latn()), vec![2]);
    // No script requested falls back to DFLT -> lookup 2 -> 4.
    assert_eq!(shape_ids(&font, &[1], &ShapeOptions::new()), vec![4]);
    // Unknown script falls back to DFLT as well.
    assert_eq!(
        shape_ids(&font, &[1], &ShapeOptions::new().with_script(*b"grek")),
        vec![4]
    );
    // Named language LangSys TRK lists only salt (not a default feature).
    let trk = latn().with_language(*b"TRK ");
    assert_eq!(shape_ids(&font, &[1], &trk), vec![1]);
    assert_eq!(
        shape_ids(&font, &[1], &trk.with_feature(*b"salt", true)),
        vec![3]
    );
    // Unknown language falls back to the default LangSys (liga -> 2).
    assert_eq!(
        shape_ids(&font, &[1], &latn().with_language(*b"XXX ")),
        vec![2]
    );
    // Unknown user language with no default LangSys yields no features.
    let mut no_default = LayoutDef::new();
    no_default
        .lookups
        .push(LookupDef::new(1).sub(single_f1(&[1], 1)));
    no_default.features.push((*b"liga", vec![0]));
    no_default.scripts.push((*b"latn", ScriptDef::new(None)));
    let font2 = font_with(&[(*b"GSUB", no_default.build())]);
    assert_eq!(shape_ids(&font2, &[1], &latn()), vec![1]);

    // Fallback chain `dflt` then `latn` when DFLT is absent.
    let mut dflt = LayoutDef::new();
    dflt.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1))); // 1->2
    dflt.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 2))); // 1->3
    dflt.features.push((*b"liga", vec![0]));
    dflt.features.push((*b"liga", vec![1]));
    dflt.scripts
        .push((*b"dflt", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    dflt.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[1])))));
    let font3 = font_with(&[(*b"GSUB", dflt.build())]);
    assert_eq!(
        shape_ids(&font3, &[1], &ShapeOptions::new().with_script(*b"grek")),
        vec![2]
    );

    let mut only_latn = LayoutDef::new();
    only_latn
        .lookups
        .push(LookupDef::new(1).sub(single_f1(&[1], 2))); // 1->3
    only_latn.features.push((*b"liga", vec![0]));
    only_latn
        .scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    let font4 = font_with(&[(*b"GSUB", only_latn.build())]);
    assert_eq!(
        shape_ids(&font4, &[1], &ShapeOptions::new().with_script(*b"grek")),
        vec![3]
    );
}

#[test]
fn required_feature_always_applies() {
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1))); // 1->2
    def.features.push((*b"zzzz", vec![0]));
    def.scripts.push((
        *b"latn",
        ScriptDef::new(Some(LangSysDef::new(&[]).required(0))),
    ));
    let font = font_with(&[(*b"GSUB", def.build())]);
    assert_eq!(shape_ids(&font, &[1], &latn()), vec![2]);
    // A user setting cannot disable the required feature.
    assert_eq!(
        shape_ids(&font, &[1], &latn().with_feature(*b"zzzz", false)),
        vec![2]
    );
}

// ---------------------------------------------------------------------------
// GPOS tests
// ---------------------------------------------------------------------------

#[test]
fn gpos_single_pos_formats_and_value_fields() {
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(1).sub(single_pos_f1(
        &cov1(&[1]),
        &ValueSpec {
            x_placement: Some(5),
            y_placement: Some(-3),
            x_advance: Some(-20),
            y_advance: Some(7),
            ..Default::default()
        },
    )));
    def.lookups.push(LookupDef::new(1).sub(single_pos_f2(
        &cov1(&[2, 3]),
        &[
            ValueSpec {
                x_advance: Some(-30),
                ..Default::default()
            },
            ValueSpec {
                x_placement: Some(9),
                ..Default::default()
            },
        ],
    )));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    def.features.push((*b"kern", vec![0, 1]));
    let font = font_with(&[(*b"GPOS", def.build())]);

    let out = shape(&font, &[1, 2, 3], &latn()).unwrap();
    assert_eq!(out[0].x_offset, 5);
    assert_eq!(out[0].y_offset, -3);
    assert_eq!(out[0].x_advance, advance(1) - 20);
    assert_eq!(out[0].y_advance, 0); // yAdvance is not applied horizontally
    assert_eq!(out[1].x_advance, advance(2) - 30);
    assert_eq!(out[1].x_offset, 0);
    assert_eq!(out[2].x_offset, 9);
    assert_eq!(out[2].x_advance, advance(3));
}

#[test]
fn gpos_pair_pos_format_1_and_scan_advance() {
    let v1 = ValueSpec {
        x_advance: Some(-30),
        ..Default::default()
    };
    let v2 = ValueSpec {
        x_placement: Some(4),
        x_advance: Some(-10),
        ..Default::default()
    };
    let set = pair_set(
        &[(2, v1, ValueSpec::default()), (3, v2, ValueSpec::default())],
        0x0005,
        0x0000,
    );
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(2).sub(pair_pos_f1(
        &cov1(&[1]),
        0x0005, // xPlacement | xAdvance
        0x0000,
        &[set],
    )));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    def.features.push((*b"kern", vec![0]));
    let font = font_with(&[(*b"GPOS", def.build())]);

    let out = shape(&font, &[1, 2, 3], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1) - 30);
    assert_eq!(out[1].x_advance, advance(2));
    assert_eq!(out[2].x_advance, advance(3));

    let out = shape(&font, &[1, 3], &latn()).unwrap();
    assert_eq!(out[0].x_offset, 4);
    assert_eq!(out[0].x_advance, advance(1) - 10);
    assert_eq!(out[1].x_advance, advance(3));

    // With a non-zero ValueFormat2 the second glyph is skipped as a pair
    // start; with ValueFormat2 == 0 it is re-examined as the next first glyph.
    let vf2_nonzero = font_with(&[(
        *b"GPOS",
        build_gpos(
            b"kern",
            vec![LookupDef::new(2).sub(pair_pos_f1(
                &cov1(&[1]),
                0x0004,
                0x0004,
                &[pair_set(
                    &[
                        (
                            1,
                            ValueSpec {
                                x_advance: Some(-20),
                                ..Default::default()
                            },
                            ValueSpec {
                                x_advance: Some(-5),
                                ..Default::default()
                            },
                        ),
                        (
                            2,
                            ValueSpec {
                                x_advance: Some(-50),
                                ..Default::default()
                            },
                            ValueSpec::default(),
                        ),
                    ],
                    0x0004,
                    0x0004,
                )],
            ))],
        ),
    )]);
    let out = shape(&vf2_nonzero, &[1, 1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1) - 20);
    assert_eq!(out[1].x_advance, advance(1) - 5);
    assert_eq!(out[2].x_advance, advance(2));

    let vf2_zero = font_with(&[(
        *b"GPOS",
        build_gpos(
            b"kern",
            vec![LookupDef::new(2).sub(pair_pos_f1(
                &cov1(&[1]),
                0x0004,
                0x0000,
                &[pair_set(
                    &[
                        (
                            1,
                            ValueSpec {
                                x_advance: Some(-20),
                                ..Default::default()
                            },
                            ValueSpec::default(),
                        ),
                        (
                            2,
                            ValueSpec {
                                x_advance: Some(-50),
                                ..Default::default()
                            },
                            ValueSpec::default(),
                        ),
                    ],
                    0x0004,
                    0x0000,
                )],
            ))],
        ),
    )]);
    let out = shape(&vf2_zero, &[1, 1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1) - 20);
    assert_eq!(out[1].x_advance, advance(1) - 50);
    assert_eq!(out[2].x_advance, advance(2));
}

#[test]
fn gpos_pair_pos_format_2_class_records() {
    let record11 = (
        ValueSpec {
            x_advance: Some(-40),
            ..Default::default()
        },
        ValueSpec {
            x_advance: Some(-10),
            ..Default::default()
        },
    );
    let zero = (ValueSpec::default(), ValueSpec::default());
    let gpos = build_gpos(
        b"kern",
        vec![LookupDef::new(2).sub(pair_pos_f2(
            &cov1(&[1]),
            0x0004,
            0x0004,
            &class1(1, &[1]),    // glyph 1 -> class 1
            &class1(2, &[1, 1]), // glyphs 2,3 -> class 1
            2,
            2,
            &[vec![zero, zero], vec![zero, record11]],
        ))],
    );
    let font = font_with(&[(*b"GPOS", gpos)]);
    let out = shape(&font, &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1) - 40);
    assert_eq!(out[1].x_advance, advance(2) - 10);

    // Class 2 of glyph 4 is uncovered -> zero record, no adjustments.
    let out = shape(&font, &[1, 4], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1));
    assert_eq!(out[1].x_advance, advance(4));
}

#[test]
fn gpos_cursive_attachment_direction_and_right_to_left_flag() {
    let records = [
        (None, Some(anchor(100, 50))), // glyph 1: exit anchor
        (Some(anchor(20, 10)), None),  // glyph 2: entry anchor
    ];
    let make = |flag: u16| {
        font_with(&[(
            *b"GPOS",
            build_gpos(
                b"curs",
                vec![
                    LookupDef::new(3)
                        .flag(flag)
                        .sub(cursive_pos(&cov1(&[1, 2]), &records)),
                ],
            ),
        )])
    };
    // LTR (flag 0): current glyph is the child attached to the previous glyph.
    let out = shape(&make(0), &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, 100);
    assert_eq!(out[0].x_offset, 0);
    assert_eq!(out[0].y_offset, 0);
    assert_eq!(out[1].x_advance, 100);
    assert_eq!(out[1].x_offset, -20);
    assert_eq!(out[1].y_offset, 40);

    // RightToLeft lookup flag: previous glyph is the child attached to the
    // current glyph, and the cross offset is not negated.
    let out = shape(&make(0x0001), &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, 100);
    assert_eq!(out[0].y_offset, -40);
    assert_eq!(out[1].x_advance, 100);
    assert_eq!(out[1].x_offset, -20);
    assert_eq!(out[1].y_offset, 0);
}

#[test]
fn gpos_mark_to_base_and_mark_advance_zeroing() {
    let gdef = gdef(Some(class2(&[(1, 1, 1), (2, 3, 3)])), None, &[], None);
    // Glyphs 2 and 3 are marks (class 3); glyph 1 is a base.
    let gpos = build_gpos(
        b"mark",
        vec![LookupDef::new(4).sub(mark_base_pos(
            &cov1(&[2]),
            &cov1(&[1]),
            1,
            &mark_array(&[(0, anchor(10, 20))]),
            &anchor_matrix(&[vec![Some(anchor(100, 200))]], 1),
        ))],
    );
    let font = font_with(&[(*b"GDEF", gdef.clone()), (*b"GPOS", gpos)]);
    let out = shape(&font, &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].glyph_id, 1);
    assert_eq!(out[0].x_advance, advance(1));
    assert_eq!(out[1].glyph_id, 2);
    assert_eq!(out[1].x_advance, 0); // GDEF mark advance zeroed
    assert_eq!(out[1].x_offset, -20); // 90 - base advance 110
    assert_eq!(out[1].y_offset, 180); // 200 - 20

    // The backwards base search ignores marks (mark 3 attaches across mark 2).
    let gpos = build_gpos(
        b"mark",
        vec![LookupDef::new(4).sub(mark_base_pos(
            &cov1(&[3]),
            &cov1(&[1]),
            1,
            &mark_array(&[(0, anchor(0, 0))]),
            &anchor_matrix(&[vec![Some(anchor(100, 200))]], 1),
        ))],
    );
    let font = font_with(&[(*b"GDEF", gdef), (*b"GPOS", gpos)]);
    let out = shape(&font, &[1, 2, 3], &latn()).unwrap();
    assert_eq!(out[1].x_advance, 0);
    assert_eq!(out[1].x_offset, 0);
    assert_eq!(out[2].x_advance, 0);
    assert_eq!(out[2].x_offset, -10); // 100 - base advance 110
    assert_eq!(out[2].y_offset, 200);
}

#[test]
fn gpos_mark_to_mark_and_offset_propagation() {
    let gdef = gdef(Some(class1(1, &[1, 3, 3])), None, &[], None);
    let mut def = LayoutDef::new();
    def.lookups.push(LookupDef::new(4).sub(mark_base_pos(
        &cov1(&[2]),
        &cov1(&[1]),
        1,
        &mark_array(&[(0, anchor(10, 20))]),
        &anchor_matrix(&[vec![Some(anchor(100, 200))]], 1),
    )));
    def.lookups.push(LookupDef::new(6).sub(mark_mark_pos(
        &cov1(&[3]),
        &cov1(&[2]),
        1,
        &mark_array(&[(0, anchor(5, 15))]),
        &anchor_matrix(&[vec![Some(anchor(12, 25))]], 1),
    )));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0, 1])))));
    def.features.push((*b"mark", vec![0]));
    def.features.push((*b"mkmk", vec![1]));
    let font = font_with(&[(*b"GDEF", gdef), (*b"GPOS", def.build())]);
    let out = shape(&font, &[1, 2, 3], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1));
    assert_eq!(out[1].x_advance, 0);
    assert_eq!(out[1].x_offset, -20);
    assert_eq!(out[1].y_offset, 180);
    assert_eq!(out[2].x_advance, 0);
    assert_eq!(out[2].x_offset, -13); // 7 + (-20) - 0
    assert_eq!(out[2].y_offset, 190); // (25 - 15) + 180
}

#[test]
fn gpos_mark_to_ligature_component_selection() {
    // GDEF: glyphs 1,2 base; 10 ligature; 11 mark.
    let gdef = gdef(
        Some(class1(1, &[1, 1, 0, 0, 0, 0, 0, 0, 0, 2, 3])),
        None,
        &[],
        None,
    );
    let attaches = vec![anchor_matrix(
        &[vec![Some(anchor(100, 100))], vec![Some(anchor(200, 300))]],
        1,
    )];
    let gpos = build_gpos(
        b"mark",
        vec![LookupDef::new(5).sub(mark_lig_pos(
            &cov1(&[11]),
            &cov1(&[10]),
            1,
            &mark_array(&[(0, anchor(0, 0))]),
            &attaches,
        ))],
    );
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(4)
                .flag(0x0008) // IgnoreMarks
                .sub(ligature_subst(&[1], &[&[(10, &[2])]])),
        ],
    );
    let font = font_with(&[
        (*b"GDEF", gdef.clone()),
        (*b"GSUB", gsub),
        (*b"GPOS", gpos.clone()),
    ]);

    // GSUB ligates 1 + 2 across mark 11; the mark receives the ligature id
    // and component 1, so MarkToLigature picks the first component anchor.
    let out = shape(&font, &[1, 11, 2], &latn()).unwrap();
    assert_eq!(ids(&out), vec![10, 11]);
    assert_eq!(out[0].cluster, 0);
    assert_eq!(out[1].cluster, 0);
    assert_eq!(out[0].x_advance, advance(10));
    assert_eq!(out[1].x_advance, 0);
    assert_eq!(out[1].x_offset, 100 - advance(10));
    assert_eq!(out[1].y_offset, 100);

    // Without ligature props (plain input [10, 11]), a mark attaches to the
    // last component.
    let font = font_with(&[(*b"GDEF", gdef), (*b"GPOS", gpos)]);
    let out = shape(&font, &[10, 11], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(10));
    assert_eq!(out[1].x_advance, 0);
    assert_eq!(out[1].x_offset, 200 - advance(10));
    assert_eq!(out[1].y_offset, 300);
}

#[test]
fn gpos_contextual_and_extension_lookups() {
    // ContextPos format 2 with a nested SinglePos on the second glyph.
    let gpos = build_gpos(
        b"kern",
        vec![
            LookupDef::new(7).sub(context_f2_sets(
                &[1],
                &class1(1, &[1, 1]),
                &[&[], &[(&[1], &[(1, 1)])]],
            )),
            LookupDef::new(1).sub(single_pos_f1(
                &cov1(&[2]),
                &ValueSpec {
                    x_advance: Some(-25),
                    ..Default::default()
                },
            )),
        ],
    );
    let font = font_with(&[(*b"GPOS", only_feature_lookup(gpos, b"kern", &[0]))]);
    let out = shape(&font, &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(1));
    assert_eq!(out[1].x_advance, advance(2) - 25);
    let out = shape(&font, &[1, 3], &latn()).unwrap();
    assert_eq!(out[1].x_advance, advance(3));

    // ChainContextPos format 3 with lookahead and a nested xPlacement.
    let gpos = build_gpos(
        b"kern",
        vec![
            LookupDef::new(8).sub(chain_f3(&[], &[cov1(&[1])], &[cov1(&[2])], &[(0, 1)])),
            LookupDef::new(1).sub(single_pos_f1(
                &cov1(&[1]),
                &ValueSpec {
                    x_placement: Some(7),
                    ..Default::default()
                },
            )),
        ],
    );
    let font = font_with(&[(*b"GPOS", only_feature_lookup(gpos, b"kern", &[0]))]);
    let out = shape(&font, &[1, 2], &latn()).unwrap();
    assert_eq!(out[0].x_offset, 7);
    let out = shape(&font, &[1, 3], &latn()).unwrap();
    assert_eq!(out[0].x_offset, 0);

    // ExtensionPos (lookup type 9) wrapping SinglePos.
    let gpos = build_gpos(
        b"kern",
        vec![LookupDef::new(9).sub(extension_subtable(
            1,
            &single_pos_f1(
                &cov1(&[4]),
                &ValueSpec {
                    x_advance: Some(-15),
                    ..Default::default()
                },
            ),
        ))],
    );
    let font = font_with(&[(*b"GPOS", gpos)]);
    let out = shape(&font, &[4, 5], &latn()).unwrap();
    assert_eq!(out[0].x_advance, advance(4) - 15);
    assert_eq!(out[1].x_advance, advance(5));
}

// ---------------------------------------------------------------------------
// FeatureVariations and variation coordinates
// ---------------------------------------------------------------------------

fn f2dot14(v: f32) -> i16 {
    (v * 16384.0).round() as i16
}

#[test]
fn gsub_feature_variations_condition_records() {
    let mut def = LayoutDef::new();
    def.minor = 1;
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 1))); // 1->2 default
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 2))); // 1->3 rec 0
    def.lookups.push(LookupDef::new(1).sub(single_f1(&[1], 3))); // 1->4 rec 1
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    def.features.push((*b"liga", vec![0]));
    def.feature_variations = Some(feature_variations(&[
        FvRecordDef {
            conditions: vec![(0, f2dot14(-0.5), f2dot14(0.5))],
            substitutions: vec![(0, vec![1])],
        },
        FvRecordDef {
            conditions: vec![(0, f2dot14(0.5), f2dot14(1.0))],
            substitutions: vec![(0, vec![2])],
        },
    ]));
    let font = font_with(&[(*b"GSUB", def.build())]);

    let at = |coords: Option<Vec<f32>>| {
        let mut opts = latn();
        opts.variations = coords;
        shape_ids(&font, &[1], &opts)
    };
    // Default (all zero) and the inclusive edges of record 0.
    assert_eq!(at(None), vec![3]);
    assert_eq!(at(Some(vec![0.0])), vec![3]);
    assert_eq!(at(Some(vec![-0.5])), vec![3]);
    // 0.5 is the inclusive upper edge of record 0, which wins over record 1.
    assert_eq!(at(Some(vec![0.5])), vec![3]);
    // Record 1 matches from just above 0.5 through 1.0.
    assert_eq!(at(Some(vec![0.6])), vec![4]);
    assert_eq!(at(Some(vec![1.0])), vec![4]);
    // Outside every condition: original feature table.
    assert_eq!(at(Some(vec![-0.6])), vec![2]);
    assert_eq!(at(Some(vec![-1.0])), vec![2]);
}

#[test]
fn feature_variations_missing_substitution_and_gpos_table() {
    // A matching record whose FeatureTableSubstitution has no entry for the
    // feature leaves the original lookups in place. Applied to GPOS feature
    // variations (minor version 1).
    let mut def = LayoutDef::new();
    def.minor = 1;
    def.lookups.push(LookupDef::new(1).sub(single_pos_f1(
        &cov1(&[1]),
        &ValueSpec {
            x_advance: Some(-10),
            ..Default::default()
        },
    )));
    def.lookups.push(LookupDef::new(1).sub(single_pos_f1(
        &cov1(&[1]),
        &ValueSpec {
            x_advance: Some(-50),
            ..Default::default()
        },
    )));
    def.scripts
        .push((*b"latn", ScriptDef::new(Some(LangSysDef::new(&[0])))));
    def.features.push((*b"kern", vec![0]));
    def.feature_variations = Some(feature_variations(&[
        FvRecordDef {
            conditions: vec![(0, f2dot14(0.5), f2dot14(1.0))],
            substitutions: vec![(0, vec![1])],
        },
        FvRecordDef {
            conditions: vec![(0, f2dot14(-1.0), f2dot14(0.4))],
            substitutions: vec![(7, vec![1])], // no record for feature 0
        },
    ]));
    let font = font_with(&[(*b"GPOS", def.build())]);
    let adv = |coords: Option<Vec<f32>>| {
        let mut opts = latn();
        opts.variations = coords;
        shape(&font, &[1], &opts).unwrap()[0].x_advance
    };
    // Below 0.5 the second record matches but does not substitute feature 0.
    assert_eq!(adv(None), advance(1) - 10);
    assert_eq!(adv(Some(vec![0.75])), advance(1) - 50);
}

#[test]
fn item_variation_store_packing_scalars_and_rounding() {
    let regions = vec![
        vec![(0, 4096, 8192)], // peak 0.25, support [0, 0.5]
        vec![(0, 8192, 8192)], // peak 0.5, support [0, 0.5]
    ];
    let data0 = encode_var_data(&[0], 1, false, &[vec![100], vec![-40], vec![33]]);
    let data1 = encode_var_data(&[0, 1], 1, true, &[vec![1000, -20]]);
    let data2 = encode_var_data(&[0], 0, false, &[vec![-42]]);
    let data3 = encode_var_data(&[0], 1, false, &[vec![-33]]);
    let store = item_var_store(1, &regions, &[data0, data1, data2, data3]);
    let gdef_bytes = gdef(None, None, &[], Some(store));

    let make = |outer: u16, inner: u16| {
        font_with(&[
            (*b"GDEF", gdef_bytes.clone()),
            (
                *b"GPOS",
                build_gpos(
                    b"kern",
                    vec![LookupDef::new(1).sub(single_pos_f1(
                        &cov1(&[1]),
                        &ValueSpec {
                            x_advance: Some(10),
                            x_adv_device: Some(DeviceSpec::Variation { outer, inner }),
                            ..Default::default()
                        },
                    ))],
                ),
            ),
        ])
    };
    let adv = |font: &[u8], coords: Option<Vec<f32>>| {
        let mut opts = latn();
        opts.variations = coords;
        shape(font, &[1], &opts).unwrap()[0].x_advance
    };

    // data0, inner 1: delta -40 with region0 scalar.
    let f = make(0, 1);
    assert_eq!(adv(&f, Some(vec![0.25])), advance(1) + 10 - 40);
    assert_eq!(adv(&f, Some(vec![0.125])), advance(1) + 10 - 20);
    assert_eq!(adv(&f, Some(vec![0.375])), advance(1) + 10 - 20);
    assert_eq!(adv(&f, Some(vec![0.6])), advance(1) + 10);
    assert_eq!(adv(&f, None), advance(1) + 10);
    // Short 16-bit row, inner 0 (delta 100).
    assert_eq!(adv(&make(0, 0), Some(vec![0.25])), advance(1) + 10 + 100);
    // Rounding: 33 * 0.5 = 16.5 rounds away from zero to 17.
    assert_eq!(adv(&make(0, 2), Some(vec![0.125])), advance(1) + 10 + 17);
    // Long-word row: 1000 * 1.0 + (-20) * 0.5 = 990.
    assert_eq!(adv(&make(1, 0), Some(vec![0.25])), advance(1) + 10 + 990);
    // 8-bit delta packing: -42.
    assert_eq!(adv(&make(2, 0), Some(vec![0.25])), advance(1) + 10 - 42);

    // Hinting device tables (formats 1-3) contribute zero (no ppem input).
    let hint = font_with(&[(
        *b"GPOS",
        build_gpos(
            b"kern",
            vec![LookupDef::new(1).sub(single_pos_f1(
                &cov1(&[1]),
                &ValueSpec {
                    x_advance: Some(10),
                    x_adv_device: Some(DeviceSpec::Hinting {
                        start: 10,
                        end: 10,
                        format: 1,
                        values: &[0xFFFF],
                    }),
                    ..Default::default()
                },
            ))],
        ),
    )]);
    assert_eq!(adv(&hint, Some(vec![0.25])), advance(1) + 10);

    // A truncated GDEF ItemVariationStore is ignored (no delta, no panic).
    let broken = gdef(None, None, &[], Some(vec![0, 1, 0, 0]));
    let font = font_with(&[
        (*b"GDEF", broken),
        (
            *b"GPOS",
            build_gpos(
                b"kern",
                vec![LookupDef::new(1).sub(single_pos_f1(
                    &cov1(&[1]),
                    &ValueSpec {
                        x_advance: Some(10),
                        x_adv_device: Some(DeviceSpec::Variation { outer: 0, inner: 1 }),
                        ..Default::default()
                    },
                ))],
            ),
        ),
    ]);
    assert_eq!(adv(&font, Some(vec![0.25])), advance(1) + 10);
}

#[test]
fn anchor_format_3_variation_rounds_anchor_difference() {
    // Base anchor x: 100 + 33 * 0.5 = 116.5; mark anchor x: 10 - 33 * 0.5 =
    // -6.5. The difference 123.0 is rounded once, after the subtraction.
    let regions = vec![vec![(0, 4096, 8192)]];
    let data_pos = encode_var_data(&[0], 1, false, &[vec![33]]);
    let data_neg = encode_var_data(&[0], 1, false, &[vec![-33]]);
    let store = item_var_store(1, &regions, &[data_pos, data_neg]);
    let gdef = gdef(Some(class1(1, &[1, 3])), None, &[], Some(store));
    let gpos = build_gpos(
        b"mark",
        vec![LookupDef::new(4).sub(mark_base_pos(
            &cov1(&[2]),
            &cov1(&[1]),
            1,
            &mark_array(&[(
                0,
                anchor_f3(
                    10,
                    0,
                    Some(DeviceSpec::Variation { outer: 1, inner: 0 }),
                    None,
                ),
            )]),
            &anchor_matrix(
                &[vec![Some(anchor_f3(
                    100,
                    0,
                    Some(DeviceSpec::Variation { outer: 0, inner: 0 }),
                    None,
                ))]],
                1,
            ),
        ))],
    );
    let font = font_with(&[(*b"GDEF", gdef), (*b"GPOS", gpos)]);
    let out = shape(&font, &[1, 2], &latn().with_variations(vec![0.125])).unwrap();
    // x_offset = round(123.0) - base advance 110 = 13 (per-anchor rounding
    // would produce 14); y_offset = 0.
    assert_eq!(out[1].x_offset, 13);
    assert_eq!(out[1].y_offset, 0);
}

// ---------------------------------------------------------------------------
// HVAR / VVAR advance variation deltas
// ---------------------------------------------------------------------------

/// An `HVAR` or `VVAR` table: version 1.0, store offset, advance mapping
/// offset, then zero side-bearing/origin mapping offsets. Both tables share
/// this header layout up to the advance mapping at offset 8.
fn metric_var_table(store: &[u8], advance_map: Option<&[u8]>) -> Vec<u8> {
    let mut b = B::new();
    b.u16(1);
    b.u16(0);
    let store_slot = b.reserve32();
    let map_slot = b.reserve32();
    b.u32(0);
    b.u32(0);
    b.u32(0);
    let so = b.append(store);
    b.patch32(store_slot, so as u32);
    if let Some(m) = advance_map {
        let mo = b.append(m);
        b.patch32(map_slot, mo as u32);
    }
    b.into_vec()
}

/// A format 0 DeltaSetIndexMap with entryFormat 1 (2-bit inner index,
/// 1-byte entries: `outer << 2 | inner`).
fn delta_set_index_map(entries: &[u8]) -> Vec<u8> {
    let mut m = vec![0u8, 1];
    m.extend_from_slice(&(entries.len() as u16).to_be_bytes());
    m.extend_from_slice(entries);
    m
}

#[test]
fn hvar_and_vvar_apply_advance_deltas() {
    // One region peaking at normalized 0.25 (F2Dot14 4096), support [0, 0.5].
    let regions = vec![vec![(0, 4096, 8192)]];
    // HVAR implicit mapping (advance map offset 0): outer 0, inner = glyph id.
    let mut rows: Vec<Vec<i32>> = vec![vec![0]; usize::from(NUM_GLYPHS)];
    rows[1] = vec![100];
    rows[2] = vec![-40];
    let hvar_store = item_var_store(1, &regions, &[encode_var_data(&[0], 1, false, &rows)]);
    let hvar_font = font_with(&[(*b"HVAR", metric_var_table(&hvar_store, None))]);
    let adv = |font: &[u8], coords: Option<Vec<f32>>, gid: u32| {
        let mut opts = latn();
        opts.variations = coords;
        shape(font, &[gid], &opts).unwrap()[0].x_advance
    };
    assert_eq!(adv(&hvar_font, None, 1), advance(1));
    assert_eq!(adv(&hvar_font, Some(vec![0.0]), 1), advance(1));
    // Full region scalar: +100 / -40; half scalar at 0.125: +50 / -20.
    assert_eq!(adv(&hvar_font, Some(vec![0.25]), 1), advance(1) + 100);
    assert_eq!(adv(&hvar_font, Some(vec![0.25]), 2), advance(2) - 40);
    assert_eq!(adv(&hvar_font, Some(vec![0.125]), 1), advance(1) + 50);
    assert_eq!(adv(&hvar_font, Some(vec![0.125]), 2), advance(2) - 20);
    // Glyphs with no delta stay at their hmtx advance.
    assert_eq!(adv(&hvar_font, Some(vec![0.25]), 0), advance(0));

    // VVAR with an explicit DeltaSetIndexMap: gid 1 -> (outer 1, inner 0),
    // every other glyph -> (0, 0) (zero delta).
    let mut rows0: Vec<Vec<i32>> = vec![vec![0]; usize::from(NUM_GLYPHS)];
    rows0[0] = vec![0];
    let store = item_var_store(
        1,
        &regions,
        &[
            encode_var_data(&[0], 1, false, &rows0),
            encode_var_data(&[0], 1, false, &[vec![30]]),
        ],
    );
    let mut entries = vec![0u8; usize::from(NUM_GLYPHS)];
    entries[1] = 1 << 2;
    let vvar = metric_var_table(&store, Some(&delta_set_index_map(&entries)));
    let base = crate::sfnt::testing::with_vmtx(&font_with(&[]), (1000, 0), &[]).unwrap();
    let vvar_font = crate::sfnt::testing::with_table(&base, *b"VVAR", vvar).unwrap();
    let vadv = |font: &[u8], coords: Option<Vec<f32>>, gid: u32| {
        let mut opts = latn().with_vertical(true);
        opts.variations = coords;
        shape(font, &[gid], &opts).unwrap()[0].y_advance
    };
    // Advance height 1000 + 30 -> y_advance -(1030).
    assert_eq!(vadv(&vvar_font, Some(vec![0.25]), 1), -1030);
    assert_eq!(vadv(&vvar_font, None, 1), -1000);
    assert_eq!(vadv(&vvar_font, Some(vec![0.25]), 2), -1000);
}

#[test]
fn long_runs_scale_the_operation_budget() {
    // Ten lookups over a 64 KB run: about 2M operation charges, which the
    // fixed 1,000,000 default budget rejected (LimitExceeded(Operations)).
    let lookups: Vec<LookupDef> = (0..10)
        .map(|_| LookupDef::new(1).sub(single_f1(&[66], 0)))
        .collect();
    let gsub = build_gsub(b"liga", lookups);
    let base = crate::sfnt::testing::font_mapping("Long Run", &[('a', 'a')]).unwrap();
    let font_bytes = crate::sfnt::testing::with_table(&base, *b"GSUB", gsub).unwrap();
    let font = Font::from_bytes(&font_bytes).unwrap();
    let text = "a".repeat(64 * 1024);
    assert_eq!(text.len(), 65_536);
    let glyphs = font
        .shape_text_with_options(
            &text,
            &[],
            |c| c,
            ShapeContext::default(),
            &ShapeOptions::new(),
        )
        .unwrap();
    assert_eq!(glyphs.len(), 65_536);
    assert!(glyphs.iter().all(|g| g.gid == 66));
    let scaled = ShapeLimits::for_input(text.len());
    assert!(scaled.max_operations > ShapeLimits::default().max_operations);
    assert_eq!(
        scaled.max_operations,
        ShapeLimits::default().max_operations + text.len() * ShapeLimits::OPERATIONS_PER_INPUT
    );
    assert_eq!(ShapeLimits::for_input(0), ShapeLimits::default());
    // Explicit limits are not scaled: a tiny budget still aborts.
    let tiny = ShapeOptions::new().with_limits(ShapeLimits {
        max_operations: 5,
        ..ShapeLimits::default()
    });
    assert_eq!(
        font.shape_text_with_options("aaaa", &[], |c| c, ShapeContext::default(), &tiny)
            .unwrap_err(),
        ShapeError::LimitExceeded(ShapeLimit::Operations)
    );
}

// ---------------------------------------------------------------------------
// Bounds and malformed-table robustness
// ---------------------------------------------------------------------------

#[test]
fn limits_reject_cyclic_context_recursion() {
    // Lookup 0 is a context lookup whose record recurses into lookup 0.
    let gsub = build_gsub(
        b"liga",
        vec![LookupDef::new(5).sub(context_f3(&[cov1(&[1])], &[(0, 0)]))],
    );
    let font = font_with(&[(*b"GSUB", gsub)]);
    let opts = latn().with_limits(ShapeLimits {
        max_nesting: 4,
        ..ShapeLimits::default()
    });
    let err = shape(&font, &[1], &opts).unwrap_err();
    assert_eq!(err, ShapeError::LimitExceeded(ShapeLimit::Nesting));
}

#[test]
fn limits_reject_record_glyph_lookup_and_operation_budgets() {
    // Record cap: five records, cap three.
    let records: Vec<(u16, u16)> = (0..5).map(|_| (0, 1)).collect();
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(5).sub(context_f3(&[cov1(&[10])], &records)),
            LookupDef::new(1).sub(single_f1(&[10], 0)),
        ],
    );
    let font = font_with(&[(*b"GSUB", only_feature_lookup(gsub, b"liga", &[0]))]);
    let opts = latn().with_limits(ShapeLimits {
        max_records: 3,
        ..ShapeLimits::default()
    });
    assert_eq!(
        shape(&font, &[10], &opts).unwrap_err(),
        ShapeError::LimitExceeded(ShapeLimit::Records)
    );

    // Glyph cap after MultipleSubst expansion (1 -> 5 with cap 3).
    let gsub = build_gsub(
        b"liga",
        vec![LookupDef::new(2).sub(multiple_subst(&[1], &[&[3, 4, 5, 6, 7]]))],
    );
    let font = font_with(&[(*b"GSUB", gsub)]);
    let opts = latn().with_limits(ShapeLimits {
        max_glyphs: 3,
        ..ShapeLimits::default()
    });
    assert_eq!(
        shape(&font, &[1], &opts).unwrap_err(),
        ShapeError::LimitExceeded(ShapeLimit::Glyphs)
    );

    // Lookup cap: one feature with two lookups, cap one.
    let gsub = build_gsub(
        b"liga",
        vec![
            LookupDef::new(1).sub(single_f1(&[1], 1)),
            LookupDef::new(1).sub(single_f1(&[2], 1)),
        ],
    );
    let font = font_with(&[(*b"GSUB", gsub)]);
    let opts = latn().with_limits(ShapeLimits {
        max_lookups: 1,
        ..ShapeLimits::default()
    });
    assert_eq!(
        shape(&font, &[1], &opts).unwrap_err(),
        ShapeError::LimitExceeded(ShapeLimit::Lookups)
    );

    // Operation budget: a long run exceeds a tiny budget.
    let font = font_with(&[(
        *b"GSUB",
        build_gsub(b"liga", vec![LookupDef::new(1).sub(single_f1(&[9], 1))]),
    )]);
    let opts = latn().with_limits(ShapeLimits {
        max_operations: 5,
        ..ShapeLimits::default()
    });
    let run = vec![8u32; 50];
    assert_eq!(
        shape(&font, &run, &opts).unwrap_err(),
        ShapeError::LimitExceeded(ShapeLimit::Operations)
    );

    // Glyph ids outside the 16-bit range are rejected.
    assert_eq!(
        shape(&font_with(&[]), &[70_000], &latn()).unwrap_err(),
        ShapeError::InvalidGlyph(70_000)
    );
}

#[test]
fn malformed_layout_tables_are_skipped_without_panicking() {
    // Short header, offsets past EOF, truncated subtable, huge counts.
    let cases: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"GSUB", vec![0, 1, 0, 0]),
        (*b"GSUB", vec![0, 1, 0, 0, 0, 20, 0, 30, 0, 40]),
        (
            *b"GSUB",
            vec![0, 1, 0, 0, 0, 14, 0, 0, 0, 14, 0, 1, 0, 0, 0, 1],
        ),
        (
            *b"GPOS",
            vec![0, 1, 0, 0, 0, 14, 0, 0, 0, 14, 0, 1, 0, 0, 0, 1],
        ),
        (
            *b"GPOS",
            vec![0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255],
        ),
        (*b"GDEF", vec![0, 1, 0, 3, 0, 4, 0, 0]),
        (*b"GDEF", vec![0, 2]),
    ];
    for (tag, bytes) in cases {
        let font = font_with(&[(tag, bytes)]);
        let out = shape(&font, &[1, 2], &latn()).unwrap();
        assert_eq!(ids(&out), vec![1, 2], "{tag:?}");
        assert_eq!(out[0].x_advance, advance(1));
    }

    // Deterministic pseudo-random table bytes: shaping terminates and never
    // panics (a work-limit rejection is acceptable).
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state
    };
    for _ in 0..200 {
        let mut gsub = vec![0u8; 40 + (next() % 200) as usize];
        let mut gpos = gsub.clone();
        let mut gdef = gsub.clone();
        for b in gsub.iter_mut() {
            *b = next() as u8;
        }
        for b in gpos.iter_mut() {
            *b = next() as u8;
        }
        for b in gdef.iter_mut() {
            *b = next() as u8;
        }
        // Keep the sfnt table headers shape-like often enough to reach
        // deeper parsing paths.
        if next() % 2 == 0 {
            gsub[0] = 0;
            gsub[1] = 1;
            gsub[2] = 0;
            gsub[3] = 0;
        }
        let font = font_with(&[(*b"GSUB", gsub), (*b"GPOS", gpos), (*b"GDEF", gdef)]);
        match shape(&font, &[1, 2, 3], &latn()) {
            Ok(_) | Err(ShapeError::LimitExceeded(_)) => {}
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
}

/// Rebuild a layout table so its single feature lists only `lookups` (used
/// where a nested lookup must not also run as a top-level feature lookup).
fn only_feature_lookup(layout: Vec<u8>, tag: &[u8; 4], lookups: &[u16]) -> Vec<u8> {
    // The layouts built by `build_gsub`/`build_gpos` put the feature list at
    // offset 6; parse it back, then patch the single feature table's lookup
    // indices in place when the count is unchanged, otherwise rebuild via the
    // generic LayoutDef cannot recover lookups. Simpler: locate the feature
    // table and shrink its count using a fresh layout.
    let data = layout;
    let feature_list_off = u16::from_be_bytes([data[6], data[7]]) as usize;
    let feature_off = {
        let rec = feature_list_off + 2;
        let tag_found = &data[rec..rec + 4] == tag;
        assert!(tag_found);
        u16::from_be_bytes([data[rec + 4], data[rec + 5]]) as usize
    };
    let ft = feature_list_off + feature_off;
    let old_count = u16::from_be_bytes([data[ft + 2], data[ft + 3]]) as usize;
    assert_eq!(old_count, lookups.len() + (old_count - lookups.len()));
    let mut out = data.clone();
    out[ft + 2..ft + 4].copy_from_slice(&(lookups.len() as u16).to_be_bytes());
    for (i, &l) in lookups.iter().enumerate() {
        let at = ft + 4 + i * 2;
        out[at..at + 2].copy_from_slice(&l.to_be_bytes());
    }
    out
}
