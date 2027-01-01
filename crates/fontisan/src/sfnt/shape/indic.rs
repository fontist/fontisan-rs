//! Indic shaping: syllable segmentation, initial and final reordering, and the
//! Indic feature sequence over the planned GSUB/GPOS engine.
//!
//! The shaper follows the OpenType Indic shaping model:
//!
//! * characters get the Indic syllabic category and positional category from
//!   UCD `IndicSyllabicCategory.txt` / `IndicPositionalCategory.txt` (the
//!   tables in [`super::unicode_data`]);
//! * a syllable machine (the HarfBuzz Indic grammar) splits the run into
//!   consonant, vowel, standalone, symbol and broken clusters;
//! * before the basic features, syllables are reordered: the base consonant
//!   is located (with `rphf`/`pref`/`blwf`/`pstf`/`vatu` lookups asked whether
//!   they would substitute the consonant), matras move to their positions,
//!   reph forms from an initial Ra + halant, and per-glyph feature masks are
//!   set (pre-base glyphs get `half`/`blwf`, post-base glyphs
//!   `blwf`/`abvf`/`pstf`);
//! * the basic features apply in order and individually (`nukt`, `akhn`,
//!   `rphf`, `rkrf`, `pref`, `blwf`, `abvf`, `half`, `pstf`, `vatu`, `cjct`);
//! * final reordering moves pre-base matras next to the base, moves the reph
//!   after the main consonant, moves pre-base-reordering Ra, and sets `init`
//!   for a left matra at a word start;
//! * the remaining features (`init`, `pres`, `abvs`, `blws`, `psts`, `haln`,
//!   plus the common features; `liga` is off as the Indic shaper requires)
//!   apply together.
//!
//! Normalization decompositions are not performed (fonts are expected to
//! cover their precomposed characters); canonical mark reordering does happen.

use std::collections::HashMap;

use unicode_script::{Script, UnicodeScript};

use super::super::font::Font;
use super::normalize::{self, CharItem};
use super::plan::{self, FeatureRequest, LayoutPlan, StageLookup};
use super::super::layout::Tag;
use super::text::{self, ShapeContext, TextGlyph};
use super::unicode_data;
use super::{build_shaper, FeatureSetting, Glyph, ShapeError, ShapeGlyphInput, ShapeOptions, Shaper, TableKind};

pub(crate) mod cat {
    pub(crate) const X: u8 = 0;
    pub(crate) const C: u8 = 1;
    pub(crate) const V: u8 = 2;
    pub(crate) const N: u8 = 3;
    pub(crate) const H: u8 = 4;
    pub(crate) const ZWNJ: u8 = 5;
    pub(crate) const ZWJ: u8 = 6;
    pub(crate) const M: u8 = 7;
    pub(crate) const SM: u8 = 8;
    pub(crate) const A: u8 = 9;
    pub(crate) const VD: u8 = 9;
    pub(crate) const PLACEHOLDER: u8 = 10;
    pub(crate) const DOTTEDCIRCLE: u8 = 11;
    pub(crate) const RS: u8 = 12;
    pub(crate) const MPST: u8 = 13;
    pub(crate) const REPHA: u8 = 14;
    pub(crate) const RA: u8 = 15;
    pub(crate) const CM: u8 = 16;
    pub(crate) const SYMBOL: u8 = 17;
    pub(crate) const CS: u8 = 18;
    pub(crate) const SAMPST: u8 = 57;
}

pub(crate) mod pos {
    pub(crate) const START: u8 = 0;
    pub(crate) const RA_TO_BECOME_REPH: u8 = 1;
    pub(crate) const PRE_M: u8 = 2;
    pub(crate) const PRE_C: u8 = 3;
    pub(crate) const BASE_C: u8 = 4;
    pub(crate) const AFTER_MAIN: u8 = 5;
    pub(crate) const ABOVE_C: u8 = 6;
    pub(crate) const BEFORE_SUB: u8 = 7;
    pub(crate) const BELOW_C: u8 = 8;
    pub(crate) const AFTER_SUB: u8 = 9;
    pub(crate) const BEFORE_POST: u8 = 10;
    pub(crate) const POST_C: u8 = 11;
    pub(crate) const AFTER_POST: u8 = 12;
    pub(crate) const SMVD: u8 = 13;
    pub(crate) const END: u8 = 14;
}

pub(crate) fn is_indic_script(script: Script) -> bool {
    matches!(
        script,
        Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Oriya
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
            | Script::Sinhala
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RephPosition {
    AfterMain,
    BeforeSub,
    AfterSub,
    BeforePost,
    AfterPost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RephMode {
    Implicit,
    Explicit,
    LogRepha,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlwfMode {
    PreAndPost,
    PostOnly,
}

#[derive(Clone, Copy)]
pub(crate) struct IndicConfig {
    pub script: Option<Script>,
    pub has_old_spec: bool,
    pub virama: u32,
    pub reph_pos: RephPosition,
    pub reph_mode: RephMode,
    pub blwf_mode: BlwfMode,
}

impl IndicConfig {
    const fn new(
        script: Option<Script>,
        has_old_spec: bool,
        virama: u32,
        reph_pos: RephPosition,
        reph_mode: RephMode,
        blwf_mode: BlwfMode,
    ) -> Self {
        Self {
            script,
            has_old_spec,
            virama,
            reph_pos,
            reph_mode,
            blwf_mode,
        }
    }
}

static INDIC_CONFIGS: &[IndicConfig] = &[
    IndicConfig::new(
        None,
        false,
        0,
        RephPosition::BeforePost,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Devanagari),
        true,
        0x094D,
        RephPosition::BeforePost,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Bengali),
        true,
        0x09CD,
        RephPosition::AfterSub,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Gurmukhi),
        true,
        0x0A4D,
        RephPosition::BeforeSub,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Gujarati),
        true,
        0x0ACD,
        RephPosition::BeforePost,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Oriya),
        true,
        0x0B4D,
        RephPosition::AfterMain,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Tamil),
        true,
        0x0BCD,
        RephPosition::AfterPost,
        RephMode::Implicit,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Telugu),
        true,
        0x0C4D,
        RephPosition::AfterPost,
        RephMode::Explicit,
        BlwfMode::PostOnly,
    ),
    IndicConfig::new(
        Some(Script::Kannada),
        true,
        0x0CCD,
        RephPosition::AfterPost,
        RephMode::Implicit,
        BlwfMode::PostOnly,
    ),
    IndicConfig::new(
        Some(Script::Malayalam),
        true,
        0x0D4D,
        RephPosition::AfterMain,
        RephMode::LogRepha,
        BlwfMode::PreAndPost,
    ),
    IndicConfig::new(
        Some(Script::Sinhala),
        false,
        0x0DCA,
        RephPosition::AfterPost,
        RephMode::Explicit,
        BlwfMode::PreAndPost,
    ),
];

fn config_for(script: Script) -> IndicConfig {
    INDIC_CONFIGS
        .iter()
        .skip(1)
        .find(|c| c.script == Some(script))
        .copied()
        .unwrap_or(INDIC_CONFIGS[0])
}

/// The feature requests of the Indic shaper (HarfBuzz's `INDIC_FEATURES`,
/// common and horizontal features, with `liga` disabled and the stages of
/// the pauses between them).
pub(crate) fn feature_requests(rtl: bool) -> Vec<FeatureRequest> {
    let mut reqs = vec![FeatureRequest::new(b"rvrn", 0)];
    if rtl {
        reqs.push(FeatureRequest::new(b"rtla", 1));
    } else {
        reqs.push(FeatureRequest::new(b"ltra", 1));
        reqs.push(FeatureRequest::new(b"ltrm", 1));
    }
    reqs.extend([
        FeatureRequest::new(b"locl", 2).per_syllable(),
        FeatureRequest::new(b"ccmp", 2).per_syllable(),
        FeatureRequest::new(b"nukt", 3).per_syllable(),
        FeatureRequest::new(b"akhn", 4).per_syllable(),
        FeatureRequest::new(b"rphf", 5).masked().per_syllable(),
        FeatureRequest::new(b"rkrf", 6).per_syllable(),
        FeatureRequest::new(b"pref", 7).masked().per_syllable(),
        FeatureRequest::new(b"blwf", 8).masked().per_syllable(),
        FeatureRequest::new(b"abvf", 9).masked().per_syllable(),
        FeatureRequest::new(b"half", 10).masked().per_syllable(),
        FeatureRequest::new(b"pstf", 11).masked().per_syllable(),
        FeatureRequest::new(b"vatu", 12).per_syllable(),
        FeatureRequest::new(b"cjct", 13).per_syllable(),
        FeatureRequest::new(b"init", 15).masked().per_syllable(),
        FeatureRequest::new(b"pres", 15).per_syllable(),
        FeatureRequest::new(b"abvs", 15).per_syllable(),
        FeatureRequest::new(b"blws", 15).per_syllable(),
        FeatureRequest::new(b"psts", 15).per_syllable(),
        FeatureRequest::new(b"haln", 15).per_syllable(),
    ]);
    // COMMON_FEATURES and HORIZONTAL_FEATURES.
    reqs.extend(
        [
            b"abvm", b"blwm", b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs", b"dist",
            b"kern", b"rclt",
        ]
        .into_iter()
        .map(|tag| FeatureRequest::new(tag, 15)),
    );
    reqs.push(FeatureRequest::new(b"liga", 15).disabled());
    reqs
}

// ---------------------------------------------------------------------------
// Syllable machine
// ---------------------------------------------------------------------------

/// Syllable kinds (low nibble of the syllable byte).
const SYL_CONSONANT: u8 = 0;
const SYL_VOWEL: u8 = 1;
const SYL_STANDALONE: u8 = 2;
const SYL_SYMBOL: u8 = 3;
const SYL_BROKEN: u8 = 4;
const SYL_NON_INDIC: u8 = 5;

pub(crate) struct Syllables {
    pub labels: Vec<u8>,
    pub has_broken: bool,
}

enum Node {
    Sym(u8),
    Seq(Vec<usize>),
    Alt(Vec<usize>),
    Opt(usize),
    Star(usize),
}

struct Grammar {
    nodes: Vec<Node>,
}

impl Grammar {
    fn add(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }
    fn sym(&mut self, v: u8) -> usize {
        self.add(Node::Sym(v))
    }
    fn seq(&mut self, items: &[usize]) -> usize {
        self.add(Node::Seq(items.to_vec()))
    }
    fn alt(&mut self, items: &[usize]) -> usize {
        self.add(Node::Alt(items.to_vec()))
    }
    fn opt(&mut self, item: usize) -> usize {
        self.add(Node::Opt(item))
    }
    fn star(&mut self, item: usize) -> usize {
        self.add(Node::Star(item))
    }
}

struct Root {
    /// `None` is the single-character SMPst rule.
    node: Option<usize>,
    kind: u8,
    broken: bool,
}

fn build_grammar() -> (Grammar, Vec<Root>) {
    let mut g = Grammar { nodes: Vec::new() };
    let c = {
        let x = g.sym(cat::C);
        let y = g.sym(cat::RA);
        g.alt(&[x, y])
    };
    let zwnj = g.sym(cat::ZWNJ);
    let zwj = g.sym(cat::ZWJ);
    let n_sym = g.sym(cat::N);
    let h = g.sym(cat::H);
    let m = g.sym(cat::M);
    let sm_sym = g.sym(cat::SM);
    let sampst = g.sym(cat::SAMPST);
    let a = g.sym(cat::A);
    let placeholder = g.sym(cat::PLACEHOLDER);
    let dotted = g.sym(cat::DOTTEDCIRCLE);
    let rs = g.sym(cat::RS);
    let repha = g.sym(cat::REPHA);
    let ra = g.sym(cat::RA);
    let cm = g.sym(cat::CM);
    let symbol = g.sym(cat::SYMBOL);
    let cs = g.sym(cat::CS);
    let v = g.sym(cat::V);

    // NOTE: in Rust, a variable cannot be used as a sym() argument; use
    // copies of the indices where a category value is needed twice.
    let n = {
        let inner_opt = {
            let rs_opt = {
                let z = g.opt(zwnj);
                g.seq(&[z, rs])
            };
            g.opt(rs_opt)
        };
        let n_opt = {
            let n2 = g.opt(n_sym);
            g.seq(&[n_sym, n2])
        };
        let n_opt = g.opt(n_opt);
        g.seq(&[inner_opt, n_opt])
    };
    let z = {
        let two = g.sym(cat::ZWNJ);
        let three = g.sym(cat::ZWJ);
        g.alt(&[three, two])
    };
    let reph = {
        let r = g.seq(&[ra, h]);
        g.alt(&[r, repha])
    };
    let sm = {
        let s = g.sym(cat::SM);
        g.alt(&[s, sampst])
    };

    let cn = {
        let zwj_opt = g.opt(zwj);
        let n_opt = g.opt(n);
        g.seq(&[c, zwj_opt, n_opt])
    };
    let symbol_node = {
        let n_opt = g.opt(n_sym);
        g.seq(&[symbol, n_opt])
    };
    let matra_group = {
        let z_star = g.star(z);
        // (M | sm? MPst)
        let sm_opt = g.opt(sm);
        let mpst = g.sym(cat::MPST);
        let mpst_path = g.seq(&[sm_opt, mpst]);
        let m_or = g.alt(&[m, mpst_path]);
        let n_opt = g.opt(n_sym);
        let h_opt = g.opt(h);
        g.seq(&[z_star, m_or, n_opt, h_opt])
    };
    let syllable_tail = {
        let sm2 = g.sym(cat::SM);
        let z_opt = g.opt(z);
        let sm_opt2 = g.opt(sm2);
        let zwnj_opt = g.opt(zwnj);
        let head = g.seq(&[z_opt, sm_sym, sm_opt2, zwnj_opt]);
        let head_opt = g.opt(head);
        let vd = g.sym(cat::VD);
        let a_vd = g.alt(&[a, vd]);
        let tail = g.star(a_vd);
        g.seq(&[head_opt, tail])
    };
    let halant_group = {
        let z_opt = g.opt(z);
        let zwj2 = g.sym(cat::ZWJ);
        let nn = g.sym(cat::N);
        let nn_opt = g.opt(nn);
        let zwj_n = g.seq(&[zwj2, nn_opt]);
        let zwj_n_opt = g.opt(zwj_n);
        g.seq(&[z_opt, h, zwj_n_opt])
    };
    let h_zwnj = g.seq(&[h, zwnj]);
    let final_halant_group = g.alt(&[halant_group, h_zwnj]);
    let medial_group = g.opt(cm);
    let halant_or_matra_group = {
        let matra_star = g.star(matra_group);
        g.alt(&[final_halant_group, matra_star])
    };
    let complex_tail = {
        let halant_cn = {
            let h2 = g.seq(&[halant_group, cn]);
            g.star(h2)
        };
        g.seq(&[halant_cn, medial_group, halant_or_matra_group, syllable_tail])
    };
    let consonant_syllable = {
        let head = {
            let r = g.alt(&[repha, cs]);
            g.opt(r)
        };
        g.seq(&[head, cn, complex_tail])
    };
    let vowel_syllable = {
        let reph_opt = g.opt(reph);
        let n_opt = g.opt(n);
        let tail = g.alt(&[zwj, complex_tail]);
        g.seq(&[reph_opt, v, n_opt, tail])
    };
    let standalone_cluster = {
        let repha_cs = {
            let r = g.alt(&[repha, cs]);
            g.opt(r)
        };
        let ph = g.seq(&[repha_cs, placeholder]);
        let reph_opt = g.opt(reph);
        let dc = g.seq(&[reph_opt, dotted]);
        let head = g.alt(&[ph, dc]);
        let n_opt = g.opt(n);
        g.seq(&[head, n_opt, complex_tail])
    };
    let symbol_cluster = g.seq(&[symbol_node, syllable_tail]);
    let broken_cluster = {
        let reph_opt = g.opt(reph);
        let n_opt = g.opt(n);
        g.seq(&[reph_opt, n_opt, complex_tail])
    };
    let roots = vec![
        Root {
            node: Some(consonant_syllable),
            kind: SYL_CONSONANT,
            broken: false,
        },
        Root {
            node: Some(vowel_syllable),
            kind: SYL_VOWEL,
            broken: false,
        },
        Root {
            node: Some(standalone_cluster),
            kind: SYL_STANDALONE,
            broken: false,
        },
        Root {
            node: Some(symbol_cluster),
            kind: SYL_SYMBOL,
            broken: false,
        },
        Root {
            node: None,
            kind: SYL_NON_INDIC,
            broken: false,
        },
        Root {
            node: Some(broken_cluster),
            kind: SYL_BROKEN,
            broken: true,
        },
    ];
    (g, roots)
}

const MAX_REACH: usize = 128;

fn reach(
    g: &Grammar,
    cats: &[u8],
    pos: usize,
    id: usize,
    limit: usize,
    memo: &mut HashMap<(usize, usize, usize), Vec<usize>>,
) -> Vec<usize> {
    let key = (id, pos, limit);
    if let Some(v) = memo.get(&key) {
        return v.clone();
    }
    let out = match &g.nodes[id] {
        Node::Sym(v) => {
            if pos < limit && cats.get(pos) == Some(v) {
                vec![pos + 1]
            } else {
                vec![]
            }
        }
        Node::Alt(children) => {
            let mut out = Vec::new();
            for &c in children {
                for e in reach(g, cats, pos, c, limit, memo) {
                    if !out.contains(&e) {
                        out.push(e);
                    }
                }
            }
            out.sort_unstable();
            out
        }
        Node::Seq(children) => {
            let mut cur = vec![pos];
            for &c in children {
                let mut next = Vec::new();
                for &p in &cur {
                    for e in reach(g, cats, p, c, limit, memo) {
                        if !next.contains(&e) {
                            next.push(e);
                        }
                    }
                }
                cur = next;
                if cur.is_empty() {
                    break;
                }
            }
            cur
        }
        Node::Opt(child) => {
            let mut out = vec![pos];
            for e in reach(g, cats, pos, *child, limit, memo) {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
            out
        }
        Node::Star(child) => {
            let mut out = vec![pos];
            let mut i = 0;
            while i < out.len() {
                let p = out[i];
                i += 1;
                for e in reach(g, cats, p, *child, limit, memo) {
                    if e > p && e <= limit && !out.contains(&e) {
                        out.push(e);
                    }
                }
            }
            out.sort_unstable();
            out
        }
    };
    memo.insert(key, out.clone());
    out
}

/// Run the syllable machine over the Indic categories of the run.
pub(crate) fn find_syllables(cats: &[u8]) -> Syllables {
    let (g, roots) = build_grammar();
    let mut memo: HashMap<(usize, usize, usize), Vec<usize>> = HashMap::new();
    let mut labels = vec![0u8; cats.len()];
    let mut serial = 1u8;
    let mut broken = false;
    let mut p = 0usize;
    while p < cats.len() {
        let limit = (p + MAX_REACH).min(cats.len());
        let mut best_len = 0usize;
        let mut best_kind = SYL_NON_INDIC;
        let mut best_broken = false;
        for root in &roots {
            let ends = match root.node {
                Some(node) => reach(&g, cats, p, node, limit, &mut memo),
                None => {
                    if cats[p] == cat::SAMPST {
                        vec![p + 1]
                    } else {
                        vec![]
                    }
                }
            };
            if let Some(&e) = ends.iter().max() {
                if e > p && e - p > best_len {
                    best_len = e - p;
                    best_kind = root.kind;
                    best_broken = root.broken;
                }
            }
        }
        if best_len == 0 {
            best_len = 1;
            best_kind = SYL_NON_INDIC;
            best_broken = false;
        }
        for slot in &mut labels[p..p + best_len] {
            *slot = (serial << 4) | best_kind;
        }
        serial += 1;
        if serial == 16 {
            serial = 1;
        }
        if best_broken {
            broken = true;
        }
        p += best_len;
    }
    Syllables {
        labels,
        has_broken: broken,
    }
}

// ---------------------------------------------------------------------------
// would_substitute (Indic consonant position and reph/pref checks)
// ---------------------------------------------------------------------------

fn coverage_contains(raw: &[u8], offset: u16, glyph: u16) -> bool {
    binary_cov(raw, offset, glyph)
}

fn binary_cov(data: &[u8], offset: u16, glyph: u16) -> bool {
    super::binary::coverage_index_at(data, offset, glyph).is_some()
}

fn class_of_at(data: &[u8], offset: u16, glyph: u16) -> u16 {
    match super::binary::class_def_at(data, offset) {
        Ok(def) => super::binary::class_of(def.as_ref(), glyph),
        Err(()) => 0,
    }
}

/// Whether any lookup in `lookups` would substitute the glyph sequence
/// `glyphs` (HarfBuzz's `would_substitute`; `zero_context` requires a rule
/// without backtrack/lookahead).
fn would_substitute(
    gsub: Option<&[u8]>,
    lookups: &[StageLookup],
    glyphs: &[u16],
    zero_context: bool,
) -> bool {
    let Some(gsub) = gsub else { return false };
    let Some(header) = super::binary::LayoutTableInfo::parse(gsub) else {
        return false;
    };
    for lookup in lookups {
        let Some(info) = super::binary::parse_lookup(gsub, header.lookup_list_offset, lookup.index)
        else {
            continue;
        };
        for chunk in info.subtables.chunks_exact(2) {
            let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if off == 0 {
                continue;
            }
            let Some(raw) = info.data.get(off..) else {
                continue;
            };
            let (subtype, sub) = if info.lookup_type == 7 {
                if super::binary::u16_at(raw, 0) != Some(1) {
                    continue;
                }
                let Some(ext_type) = super::binary::u16_at(raw, 2) else {
                    continue;
                };
                let Some(ext_off) = super::binary::u32_at(raw, 4).map(|v| v as usize) else {
                    continue;
                };
                let Some(actual) = raw.get(ext_off..) else {
                    continue;
                };
                (ext_type, actual)
            } else {
                (info.lookup_type, raw)
            };
            if subtable_would_apply(subtype, sub, glyphs, zero_context) {
                return true;
            }
        }
    }
    false
}

fn subtable_would_apply(subtype: u16, sub: &[u8], glyphs: &[u16], zero_context: bool) -> bool {
    let Some(&first) = glyphs.first() else {
        return false;
    };
    let u16_at = |at: usize| super::binary::u16_at(sub, at);
    match subtype {
        1 | 2 | 3 | 8 => {
            let Some(cov_off) = u16_at(2) else {
                return false;
            };
            coverage_contains(sub, cov_off, first)
        }
        4 => {
            // Ligature substitution: coverage of the first glyph, then a
            // LigatureSet whose ligatures match the remaining glyphs.
            let (Some(format), Some(cov_off), Some(set_count)) =
                (u16_at(0), u16_at(2), u16_at(4).map(usize::from))
            else {
                return false;
            };
            if format != 1 {
                return false;
            }
            let Some(index) = super::binary::coverage_index_at(sub, cov_off, first) else {
                return false;
            };
            if index >= set_count {
                return false;
            }
            let Some(at) = sub.get(6 + index * 2..6 + index * 2 + 2) else {
                return false;
            };
            let set_off = usize::from(u16::from_be_bytes([at[0], at[1]]));
            if set_off == 0 {
                return false;
            }
            let Some(set) = sub.get(set_off..) else {
                return false;
            };
            let Some(lig_count) = u16_at_in(set, 0).map(usize::from) else {
                return false;
            };
            let Some(offsets) = set.get(2..2 + lig_count * 2) else {
                return false;
            };
            for chunk in offsets.chunks_exact(2) {
                let lig_off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                if lig_off == 0 {
                    continue;
                }
                let Some(lig) = set.get(lig_off..) else {
                    continue;
                };
                let Some(comp_count) = u16_at_in(lig, 2).map(usize::from) else {
                    continue;
                };
                if comp_count != glyphs.len() {
                    continue;
                }
                let Some(comps) = lig.get(4..4 + (comp_count - 1) * 2) else {
                    continue;
                };
                let mut ok = true;
                for (i, c) in comps.chunks_exact(2).enumerate() {
                    let want = u16::from_be_bytes([c[0], c[1]]);
                    if glyphs.get(i + 1) != Some(&want) {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    return true;
                }
            }
            false
        }
        5 => context_would_apply(sub, glyphs, zero_context),
        6 => chain_context_would_apply(sub, glyphs, zero_context),
        _ => false,
    }
}

fn u16_at_in(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn context_would_apply(sub: &[u8], glyphs: &[u16], _zero_context: bool) -> bool {
    let Some(format) = u16_at_in(sub, 0) else {
        return false;
    };
    match format {
        1 => {
            let (Some(cov_off), Some(set_count)) = (u16_at_in(sub, 2), u16_at_in(sub, 4))
            else {
                return false;
            };
            let Some(index) = super::binary::coverage_index_at(sub, cov_off, glyphs[0]) else {
                return false;
            };
            if usize::from(index) >= usize::from(set_count) {
                return false;
            }
            let Some(at) = sub.get(6 + index * 2..6 + index * 2 + 2) else {
                return false;
            };
            let set_off = usize::from(u16::from_be_bytes([at[0], at[1]]));
            let Some(set) = sub.get(set_off..) else {
                return false;
            };
            let Some(rule_count) = u16_at_in(set, 0).map(usize::from) else {
                return false;
            };
            let Some(offsets) = set.get(2..2 + rule_count * 2) else {
                return false;
            };
            for chunk in offsets.chunks_exact(2) {
                let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                let Some(rule) = set.get(off..) else {
                    continue;
                };
                let Some(glyph_count) = u16_at_in(rule, 0).map(usize::from) else {
                    continue;
                };
                if glyph_count != glyphs.len() {
                    continue;
                }
                let Some(input) = rule.get(4..4 + (glyph_count - 1) * 2) else {
                    continue;
                };
                let ok = input.chunks_exact(2).enumerate().all(|(i, c)| {
                    glyphs.get(i + 1) == Some(&u16::from_be_bytes([c[0], c[1]]))
                });
                if ok {
                    return true;
                }
            }
            false
        }
        2 => {
            let (Some(cov_off), Some(cd_off), Some(set_count)) =
                (u16_at_in(sub, 2), u16_at_in(sub, 4), u16_at_in(sub, 6))
            else {
                return false;
            };
            if super::binary::coverage_index_at(sub, cov_off, glyphs[0]).is_none() {
                return false;
            }
            let class = class_of_at(sub, cd_off, glyphs[0]);
            if usize::from(class) >= usize::from(set_count) {
                return false;
            }
            let Some(at) = sub.get(8 + usize::from(class) * 2..8 + usize::from(class) * 2 + 2)
            else {
                return false;
            };
            let set_off = usize::from(u16::from_be_bytes([at[0], at[1]]));
            let Some(set) = sub.get(set_off..) else {
                return false;
            };
            let Some(rule_count) = u16_at_in(set, 0).map(usize::from) else {
                return false;
            };
            let Some(offsets) = set.get(2..2 + rule_count * 2) else {
                return false;
            };
            for chunk in offsets.chunks_exact(2) {
                let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                let Some(rule) = set.get(off..) else {
                    continue;
                };
                let Some(glyph_count) = u16_at_in(rule, 0).map(usize::from) else {
                    continue;
                };
                if glyph_count != glyphs.len() {
                    continue;
                }
                let Some(input) = rule.get(4..4 + (glyph_count - 1) * 2) else {
                    continue;
                };
                let ok = input.chunks_exact(2).enumerate().all(|(i, c)| {
                    glyphs.get(i + 1).is_some_and(|&g| {
                        class_of_at(sub, cd_off, g) == u16::from_be_bytes([c[0], c[1]])
                    })
                });
                if ok {
                    return true;
                }
            }
            false
        }
        3 => {
            let Some(glyph_count) = u16_at_in(sub, 2).map(usize::from) else {
                return false;
            };
            if glyph_count != glyphs.len() {
                return false;
            }
            let Some(offsets) = sub.get(6..6 + glyph_count * 2) else {
                return false;
            };
            offsets.chunks_exact(2).enumerate().all(|(i, c)| {
                let off = u16::from_be_bytes([c[0], c[1]]);
                glyphs
                    .get(i)
                    .is_some_and(|&g| super::binary::coverage_index_at(sub, off, g).is_some())
            })
        }
        _ => false,
    }
}

fn chain_context_would_apply(sub: &[u8], glyphs: &[u16], zero_context: bool) -> bool {
    let Some(format) = u16_at_in(sub, 0) else {
        return false;
    };
    match format {
        1 => {
            let (Some(cov_off), Some(set_count)) = (u16_at_in(sub, 2), u16_at_in(sub, 4))
            else {
                return false;
            };
            let Some(index) = super::binary::coverage_index_at(sub, cov_off, glyphs[0]) else {
                return false;
            };
            if usize::from(index) >= usize::from(set_count) {
                return false;
            }
            let Some(at) = sub.get(6 + index * 2..6 + index * 2 + 2) else {
                return false;
            };
            let set_off = usize::from(u16::from_be_bytes([at[0], at[1]]));
            let Some(set) = sub.get(set_off..) else {
                return false;
            };
            let Some(rule_count) = u16_at_in(set, 0).map(usize::from) else {
                return false;
            };
            let Some(offsets) = set.get(2..2 + rule_count * 2) else {
                return false;
            };
            for chunk in offsets.chunks_exact(2) {
                let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                let Some(rule) = set.get(off..) else {
                    continue;
                };
                // backtrackGlyphCount, backtrack glyphs
                let Some(bt_count) = u16_at_in(rule, 0).map(usize::from) else {
                    continue;
                };
                let mut p = 2 + bt_count * 2;
                let Some(input_count) = u16_at_in(rule, p).map(usize::from) else {
                    continue;
                };
                p += 2;
                let Some(input) = rule.get(p..p + (input_count.saturating_sub(1)) * 2) else {
                    continue;
                };
                p += (input_count.saturating_sub(1)) * 2;
                let Some(la_count) = u16_at_in(rule, p).map(usize::from) else {
                    continue;
                };
                if zero_context && (bt_count != 0 || la_count != 0) {
                    continue;
                }
                if input_count != glyphs.len() {
                    continue;
                }
                let ok = input.chunks_exact(2).enumerate().all(|(i, c)| {
                    glyphs.get(i + 1) == Some(&u16::from_be_bytes([c[0], c[1]]))
                });
                if ok {
                    return true;
                }
            }
            false
        }
        2 => {
            let (Some(cov_off), Some(bt_cd), Some(in_cd), Some(la_cd), Some(set_count)) = (
                u16_at_in(sub, 2),
                u16_at_in(sub, 4),
                u16_at_in(sub, 6),
                u16_at_in(sub, 8),
                u16_at_in(sub, 10),
            ) else {
                return false;
            };
            let _ = (bt_cd, la_cd);
            if super::binary::coverage_index_at(sub, cov_off, glyphs[0]).is_none() {
                return false;
            }
            let class = class_of_at(sub, in_cd, glyphs[0]);
            if usize::from(class) >= usize::from(set_count) {
                return false;
            }
            let Some(at) = sub.get(12 + usize::from(class) * 2..12 + usize::from(class) * 2 + 2)
            else {
                return false;
            };
            let set_off = usize::from(u16::from_be_bytes([at[0], at[1]]));
            let Some(set) = sub.get(set_off..) else {
                return false;
            };
            let Some(rule_count) = u16_at_in(set, 0).map(usize::from) else {
                return false;
            };
            let Some(offsets) = set.get(2..2 + rule_count * 2) else {
                return false;
            };
            for chunk in offsets.chunks_exact(2) {
                let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                let Some(rule) = set.get(off..) else {
                    continue;
                };
                let Some(bt_count) = u16_at_in(rule, 0).map(usize::from) else {
                    continue;
                };
                let mut p = 2 + bt_count * 2;
                let Some(input_count) = u16_at_in(rule, p).map(usize::from) else {
                    continue;
                };
                p += 2;
                let Some(input) = rule.get(p..p + (input_count.saturating_sub(1)) * 2) else {
                    continue;
                };
                p += (input_count.saturating_sub(1)) * 2;
                let Some(la_count) = u16_at_in(rule, p).map(usize::from) else {
                    continue;
                };
                if zero_context && (bt_count != 0 || la_count != 0) {
                    continue;
                }
                if input_count != glyphs.len() {
                    continue;
                }
                let ok = input.chunks_exact(2).enumerate().all(|(i, c)| {
                    glyphs.get(i + 1).is_some_and(|&g| {
                        class_of_at(sub, in_cd, g) == u16::from_be_bytes([c[0], c[1]])
                    })
                });
                if ok {
                    return true;
                }
            }
            false
        }
        3 => {
            let Some(bt_count) = u16_at_in(sub, 2).map(usize::from) else {
                return false;
            };
            let mut p = 4 + bt_count * 2;
            let Some(in_count) = u16_at_in(sub, p).map(usize::from) else {
                return false;
            };
            p += 2;
            let Some(in_offsets) = sub.get(p..p + in_count * 2) else {
                return false;
            };
            p += in_count * 2;
            let Some(la_count) = u16_at_in(sub, p).map(usize::from) else {
                return false;
            };
            if zero_context && (bt_count != 0 || la_count != 0) {
                return false;
            }
            if in_count != glyphs.len() {
                return false;
            }
            in_offsets.chunks_exact(2).enumerate().all(|(i, c)| {
                let off = u16::from_be_bytes([c[0], c[1]]);
                glyphs
                    .get(i)
                    .is_some_and(|&g| super::binary::coverage_index_at(sub, off, g).is_some())
            })
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Reordering helpers
// ---------------------------------------------------------------------------

fn cat_flag(c: u8) -> u32 {
    if c < 32 {
        1u32 << c
    } else {
        0
    }
}

fn is_one_of(g: &Glyph, flags: u32) -> bool {
    if g.ligated {
        return false;
    }
    cat_flag(g.indic_cat) & flags != 0
}

fn is_consonant(g: &Glyph) -> bool {
    let flags = cat_flag(cat::C)
        | cat_flag(cat::CS)
        | cat_flag(cat::RA)
        | cat_flag(cat::CM)
        | cat_flag(cat::V)
        | cat_flag(cat::PLACEHOLDER)
        | cat_flag(cat::DOTTEDCIRCLE);
    is_one_of(g, flags)
}

fn is_halant(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::H))
}

fn is_joiner(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::ZWJ) | cat_flag(cat::ZWNJ))
}

fn is_ra(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::RA))
}

fn is_repha(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::REPHA))
}

fn is_matra(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::M) | cat_flag(cat::MPST))
}

fn is_zwj(g: &Glyph) -> bool {
    is_one_of(g, cat_flag(cat::ZWJ))
}

fn ligated_and_didnt_multiply(g: &Glyph) -> bool {
    g.ligated && !g.multiplied
}

fn merge_clusters(glyphs: &mut [Glyph], start: usize, end: usize) {
    if end <= start + 1 || end > glyphs.len() {
        return;
    }
    let cluster = glyphs[start..end]
        .iter()
        .map(|g| g.cluster)
        .min()
        .unwrap_or(0);
    let mut start = start;
    let mut end = end;
    if glyphs[end - 1].cluster != cluster {
        while end < glyphs.len() && glyphs[end - 1].cluster == glyphs[end].cluster {
            end += 1;
        }
    }
    if glyphs[start].cluster != cluster {
        while start > 0 && glyphs[start - 1].cluster == glyphs[start].cluster {
            start -= 1;
        }
    }
    for g in &mut glyphs[start..end] {
        g.cluster = cluster;
    }
}

fn reverse_range(glyphs: &mut [Glyph], start: usize, end: usize) {
    if start < end {
        glyphs[start..end].reverse();
    }
}

struct ReorderCtx<'a> {
    gsub: Option<&'a [u8]>,
    config: IndicConfig,
    is_old_spec: bool,
    script: Script,
    zero_context: bool,
    rphf: &'a [StageLookup],
    pref: &'a [StageLookup],
    blwf: &'a [StageLookup],
    pstf: &'a [StageLookup],
    vatu: &'a [StageLookup],
    mask_rphf: u32,
    mask_pref: u32,
    mask_blwf: u32,
    mask_abvf: u32,
    mask_half: u32,
    mask_pstf: u32,
    mask_init: u32,
    virama_gid: Option<u16>,
}

fn update_consonant_positions(
    glyphs: &mut [Glyph],
    ctx: &ReorderCtx<'_>,
    _cmap: &HashMap<u32, u16>,
) {
    let Some(virama) = ctx.virama_gid else { return };
    for i in 0..glyphs.len() {
        if glyphs[i].indic_pos == pos::BASE_C {
            let consonant = glyphs[i].id;
            glyphs[i].indic_pos = consonant_position_from_face(ctx, consonant, virama);
        }
    }
}

fn consonant_position_from_face(ctx: &ReorderCtx<'_>, consonant: u16, virama: u16) -> u8 {
    let seq1 = [virama, consonant];
    let seq2 = [consonant, virama];
    let any = |lookups: &[StageLookup]| {
        would_substitute(ctx.gsub, lookups, &seq1, ctx.zero_context)
            || would_substitute(ctx.gsub, lookups, &seq2, ctx.zero_context)
    };
    if any(ctx.blwf) || any(ctx.vatu) {
        return pos::BELOW_C;
    }
    if any(ctx.pstf) {
        return pos::POST_C;
    }
    if any(ctx.pref) {
        return pos::POST_C;
    }
    pos::BASE_C
}

fn insert_dotted_circles(
    shaper: &mut Shaper<'_>,
    cmap: &HashMap<u32, u16>,
    has_broken: bool,
) -> bool {
    if !has_broken {
        return false;
    }
    let Some(dotted_gid) = cmap.get(&0x25CC).copied().filter(|&g| g != 0) else {
        return false;
    };
    let class = shaper.class_for(dotted_gid, 0);
    let gc = unicode_data::general_category(0x25CC);
    let mut out: Vec<Glyph> = Vec::with_capacity(shaper.glyphs.len());
    let mut last_syllable: u8 = 0;
    let mut idx = 0usize;
    while idx < shaper.glyphs.len() {
        let syllable = shaper.glyphs[idx].syllable;
        if last_syllable != syllable && (syllable & 0x0F) == SYL_BROKEN {
            last_syllable = syllable;
            // Insert the dotted circle after a possible Repha.
            while idx < shaper.glyphs.len()
                && shaper.glyphs[idx].syllable == last_syllable
                && shaper.glyphs[idx].indic_cat == cat::REPHA
            {
                out.push(shaper.glyphs[idx]);
                idx += 1;
            }
            if idx < shaper.glyphs.len() {
                let cur = shaper.glyphs[idx];
                let mut g = Glyph::new(dotted_gid, cur.cluster, class);
                g.mask = cur.mask;
                g.syllable = cur.syllable;
                g.indic_cat = cat::DOTTEDCIRCLE;
                g.indic_pos = pos::END;
                g.gc = gc;
                out.push(g);
            }
            continue;
        }
        out.push(shaper.glyphs[idx]);
        idx += 1;
    }
    shaper.glyphs = out;
    true
}

fn initial_reordering(
    shaper: &mut Shaper<'_>,
    ctx: &ReorderCtx<'_>,
    cmap: &HashMap<u32, u16>,
    syllables: &Syllables,
) {
    update_consonant_positions(&mut shaper.glyphs, ctx, cmap);
    insert_dotted_circles(shaper, cmap, syllables.has_broken);
    let len = shaper.glyphs.len();
    let mut start = 0usize;
    while start < len {
        let mut end = start + 1;
        while end < len && shaper.glyphs[end].syllable == shaper.glyphs[start].syllable {
            end += 1;
        }
        let kind = shaper.glyphs[start].syllable & 0x0F;
        match kind {
            SYL_CONSONANT | SYL_VOWEL | SYL_BROKEN | SYL_STANDALONE => {
                initial_reordering_consonant_syllable(ctx, &mut shaper.glyphs, start, end);
            }
            _ => {}
        }
        start = end;
    }
}

fn initial_reordering_consonant_syllable(
    ctx: &ReorderCtx<'_>,
    glyphs: &mut [Glyph],
    start: usize,
    end: usize,
) {
    // Kannada: Ra + Halant + ZWJ behaves like Ra + ZWJ + Halant.
    if ctx.script == Script::Kannada
        && start + 3 <= end
        && is_ra(&glyphs[start])
        && is_halant(&glyphs[start + 1])
        && is_zwj(&glyphs[start + 2])
    {
        merge_clusters(glyphs, start + 1, start + 3);
        glyphs.swap(start + 1, start + 2);
    }

    let mut base = end;
    let mut has_reph = false;

    {
        let mut limit = start;
        if ctx.mask_rphf != 0
            && start + 3 <= end
            && ((ctx.config.reph_mode == RephMode::Implicit && !is_joiner(&glyphs[start + 2]))
                || (ctx.config.reph_mode == RephMode::Explicit
                    && glyphs[start + 2].indic_cat == cat::ZWJ))
        {
            let g0 = glyphs[start].id;
            let g1 = glyphs[start + 1].id;
            let matched = if ctx.config.reph_mode == RephMode::Explicit {
                let g2 = glyphs[start + 2].id;
                would_substitute(ctx.gsub, ctx.rphf, &[g0, g1, g2], ctx.zero_context)
            } else {
                would_substitute(ctx.gsub, ctx.rphf, &[g0, g1], ctx.zero_context)
            } || would_substitute(ctx.gsub, ctx.rphf, &[g0, g1], ctx.zero_context);
            if matched {
                limit += 2;
                while limit < end && is_joiner(&glyphs[limit]) {
                    limit += 1;
                }
                base = start;
                has_reph = true;
            }
        } else if ctx.config.reph_mode == RephMode::LogRepha && is_repha(&glyphs[start]) {
            limit += 1;
            while limit < end && is_joiner(&glyphs[limit]) {
                limit += 1;
            }
            base = start;
            has_reph = true;
        }

        {
            let mut i = end;
            let mut seen_below = false;
            loop {
                i -= 1;
                if is_consonant(&glyphs[i]) {
                    if glyphs[i].indic_pos != pos::BELOW_C
                        && (glyphs[i].indic_pos != pos::POST_C || seen_below)
                    {
                        base = i;
                        break;
                    }
                    if glyphs[i].indic_pos == pos::BELOW_C {
                        seen_below = true;
                    }
                    base = i;
                } else if start < i
                    && glyphs[i].indic_cat == cat::ZWJ
                    && glyphs[i - 1].indic_cat == cat::H
                {
                    break;
                }
                if i <= limit {
                    break;
                }
            }
        }

        if has_reph && base == start && limit - base <= 2 {
            has_reph = false;
        }
    }

    for i in start..base {
        glyphs[i].indic_pos = glyphs[i].indic_pos.min(pos::PRE_C);
    }
    if base < end {
        glyphs[base].indic_pos = pos::BASE_C;
    }
    if has_reph {
        glyphs[start].indic_pos = pos::RA_TO_BECOME_REPH;
    }

    // Old-spec: move the first post-base halant after the last consonant.
    if ctx.is_old_spec {
        let disallow_double_halants = ctx.script == Script::Kannada;
        for i in base + 1..end {
            if glyphs[i].indic_cat == cat::H {
                let mut j = end - 1;
                while j > i {
                    if is_consonant(&glyphs[j])
                        || (disallow_double_halants && glyphs[j].indic_cat == cat::H)
                    {
                        break;
                    }
                    j -= 1;
                }
                if glyphs[j].indic_cat != cat::H && j > i {
                    let t = glyphs[i];
                    for k in 0..j - i {
                        glyphs[k + i] = glyphs[k + i + 1];
                    }
                    glyphs[j] = t;
                }
                break;
            }
        }
    }

    // Attach misc marks to the previous character so they move with it.
    {
        let mut last_pos = pos::START;
        for i in start..end {
            let ok = is_one_of(
                &glyphs[i],
                cat_flag(cat::ZWJ)
                    | cat_flag(cat::ZWNJ)
                    | cat_flag(cat::N)
                    | cat_flag(cat::RS)
                    | cat_flag(cat::CM)
                    | cat_flag(cat::H),
            );
            if ok {
                glyphs[i].indic_pos = last_pos;
                if glyphs[i].indic_cat == cat::H && glyphs[i].indic_pos == pos::PRE_M {
                    for j in (start + 1..=i).rev() {
                        if glyphs[j - 1].indic_pos != pos::PRE_M {
                            glyphs[i].indic_pos = glyphs[j - 1].indic_pos;
                            break;
                        }
                    }
                }
            } else if glyphs[i].indic_pos != pos::SMVD {
                if glyphs[i].indic_cat == cat::MPST
                    && i > start
                    && glyphs[i - 1].indic_cat == cat::SM
                {
                    let val = glyphs[i].indic_pos;
                    glyphs[i - 1].indic_pos = val;
                }
                last_pos = glyphs[i].indic_pos;
            }
        }
    }

    // Post-base consonants own what sits before them since the last consonant
    // or matra.
    {
        let mut last = base;
        for i in base + 1..end {
            if is_consonant(&glyphs[i]) {
                for j in last + 1..i {
                    if glyphs[j].indic_pos < pos::SMVD {
                        glyphs[j].indic_pos = glyphs[i].indic_pos;
                    }
                }
                last = i;
            } else if glyphs[i].indic_cat == cat::M || glyphs[i].indic_cat == cat::MPST {
                last = i;
            }
        }
    }

    // Sort by position, keeping the original indices in the syllable field
    // for the cluster merge below.
    {
        let syllable = glyphs[start].syllable;
        for i in start..end {
            glyphs[i].syllable = (i - start) as u8;
        }
        glyphs[start..end].sort_by_key(|g| g.indic_pos);

        let mut first_left_mantra = end;
        let mut last_left_mantra = end;
        base = end;
        for i in start..end {
            if glyphs[i].indic_pos == pos::BASE_C {
                base = i;
                break;
            } else if glyphs[i].indic_pos == pos::PRE_M {
                if first_left_mantra == end {
                    first_left_mantra = i;
                }
                last_left_mantra = i;
            }
        }

        if first_left_mantra < last_left_mantra {
            reverse_range(glyphs, first_left_mantra, last_left_mantra + 1);
            let mut i = first_left_mantra;
            for j in first_left_mantra..=last_left_mantra {
                if glyphs[j].indic_cat == cat::M || glyphs[j].indic_cat == cat::MPST {
                    reverse_range(glyphs, i, j + 1);
                    i = j + 1;
                }
            }
        }

        if ctx.is_old_spec || end - start > 127 {
            merge_clusters(glyphs, base, end);
        } else {
            for i in base..end {
                if glyphs[i].syllable != 255 {
                    let mut min = i;
                    let mut max = i;
                    let mut j = start + glyphs[i].syllable as usize;
                    while j != i {
                        min = min.min(j);
                        max = max.max(j);
                        let next = start + glyphs[j].syllable as usize;
                        glyphs[j].syllable = 255;
                        j = next;
                    }
                    merge_clusters(glyphs, base.max(min), max + 1);
                }
            }
        }

        for g in &mut glyphs[start..end] {
            g.syllable = syllable;
        }
    }

    // Setup masks.
    {
        for g in &mut glyphs[start..end] {
            if g.indic_pos != pos::RA_TO_BECOME_REPH {
                break;
            }
            g.mask |= ctx.mask_rphf;
        }

        let mut mask = ctx.mask_half;
        if !ctx.is_old_spec && ctx.config.blwf_mode == BlwfMode::PreAndPost {
            mask |= ctx.mask_blwf;
        }
        for g in &mut glyphs[start..base] {
            g.mask |= mask;
        }
        let post_mask = ctx.mask_blwf | ctx.mask_abvf | ctx.mask_pstf;
        for g in &mut glyphs[base + 1..end] {
            g.mask |= post_mask;
        }
    }

    if ctx.is_old_spec && ctx.script == Script::Devanagari {
        for i in start..base.saturating_sub(1) {
            if glyphs[i].indic_cat == cat::RA
                && glyphs[i + 1].indic_cat == cat::H
                && (i + 2 == base || glyphs[i + 2].indic_cat != cat::ZWJ)
            {
                glyphs[i].mask |= ctx.mask_blwf;
                glyphs[i + 1].mask |= ctx.mask_blwf;
            }
        }
    }

    let pref_len = 2;
    if ctx.mask_pref != 0 && base + pref_len < end {
        for i in base + 1..end - pref_len + 1 {
            let ids = [glyphs[i].id, glyphs[i + 1].id];
            if would_substitute(ctx.gsub, ctx.pref, &ids, ctx.zero_context) {
                glyphs[i].mask |= ctx.mask_pref;
                glyphs[i + 1].mask |= ctx.mask_pref;
                break;
            }
        }
    }

    // ZWJ/ZWNJ effects.
    for i in start + 1..end {
        if is_joiner(&glyphs[i]) {
            let non_joiner = glyphs[i].indic_cat == cat::ZWNJ;
            let mut j = i;
            loop {
                j -= 1;
                if non_joiner {
                    glyphs[j].mask &= !ctx.mask_half;
                }
                if j <= start || is_consonant(&glyphs[j]) {
                    break;
                }
            }
        }
    }
}

fn final_reordering(glyphs: &mut [Glyph], ctx: &ReorderCtx<'_>) {
    let len = glyphs.len();
    if len == 0 {
        return;
    }
    let mut start = 0usize;
    while start < len {
        let mut end = start + 1;
        while end < len && glyphs[end].syllable == glyphs[start].syllable {
            end += 1;
        }
        final_reordering_impl(glyphs, ctx, start, end);
        start = end;
    }
}

fn final_reordering_impl(glyphs: &mut [Glyph], ctx: &ReorderCtx<'_>, start: usize, end: usize) {
    if let Some(virama_glyph) = ctx.virama_gid {
        for g in &mut glyphs[start..end] {
            if g.id == virama_glyph && g.ligated && g.multiplied {
                g.indic_cat = cat::H;
                g.ligated = false;
                g.multiplied = false;
            }
        }
    }

    let mut try_pref = ctx.mask_pref != 0;

    let mut base = start;
    while base < end {
        if glyphs[base].indic_pos >= pos::BASE_C {
            if try_pref && base + 1 < end {
                for i in base + 1..end {
                    if glyphs[i].mask & ctx.mask_pref != 0 {
                        if !(glyphs[i].substituted && ligated_and_didnt_multiply(&glyphs[i])) {
                            base = i;
                            while base < end && is_halant(&glyphs[base]) {
                                base += 1;
                            }
                            if base < end {
                                glyphs[base].indic_pos = pos::BASE_C;
                            }
                            try_pref = false;
                        }
                        break;
                    }
                    if base == end {
                        break;
                    }
                }
            }
            if ctx.script == Script::Malayalam {
                let mut i = base + 1;
                while i < end {
                    while i < end && is_joiner(&glyphs[i]) {
                        i += 1;
                    }
                    if i == end || !is_halant(&glyphs[i]) {
                        break;
                    }
                    i += 1;
                    while i < end && is_joiner(&glyphs[i]) {
                        i += 1;
                    }
                    if i < end
                        && is_consonant(&glyphs[i])
                        && glyphs[i].indic_pos == pos::BELOW_C
                    {
                        base = i;
                        glyphs[base].indic_pos = pos::BASE_C;
                    }
                    i += 1;
                }
            }
            if start < base && glyphs[base].indic_pos > pos::BASE_C {
                base -= 1;
            }
            break;
        }
        base += 1;
    }

    if base == end && start < base && is_one_of(&glyphs[base - 1], cat_flag(cat::ZWJ)) {
        base -= 1;
    }

    if base < end {
        while start < base
            && is_one_of(
                &glyphs[base],
                cat_flag(cat::N) | cat_flag(cat::H),
            )
        {
            base -= 1;
        }
    }

    // Reorder matras.
    if start + 1 < end && start < base {
        let mut new_pos = if base == end { base - 2 } else { base - 1 };
        if ctx.script != Script::Malayalam && ctx.script != Script::Tamil {
            loop {
                while new_pos > start
                    && !is_one_of(
                        &glyphs[new_pos],
                        cat_flag(cat::M) | cat_flag(cat::MPST) | cat_flag(cat::H),
                    )
                {
                    new_pos -= 1;
                }
                if is_halant(&glyphs[new_pos]) && glyphs[new_pos].indic_pos != pos::PRE_M {
                    if new_pos + 1 < end && glyphs[new_pos + 1].indic_cat == cat::ZWJ {
                        if new_pos > start {
                            new_pos -= 1;
                            continue;
                        }
                    }
                } else {
                    new_pos = start;
                }
                break;
            }
        }

        if start < new_pos && glyphs[new_pos].indic_pos != pos::PRE_M {
            for i in (start + 1..=new_pos).rev() {
                if glyphs[i - 1].indic_pos == pos::PRE_M {
                    let old_pos = i - 1;
                    if old_pos < base && base <= new_pos {
                        base -= 1;
                    }
                    let tmp = glyphs[old_pos];
                    for k in 0..new_pos - old_pos {
                        glyphs[k + old_pos] = glyphs[k + old_pos + 1];
                    }
                    glyphs[new_pos] = tmp;
                    merge_clusters(glyphs, new_pos, end.min(base + 1));
                    new_pos -= 1;
                }
            }
        } else {
            for i in start..base {
                if glyphs[i].indic_pos == pos::PRE_M {
                    merge_clusters(glyphs, i, end.min(base + 1));
                    break;
                }
            }
        }
    }

    // Reorder reph.
    if start + 1 < end
        && glyphs[start].indic_pos == pos::RA_TO_BECOME_REPH
        && (glyphs[start].indic_cat == cat::REPHA) ^ ligated_and_didnt_multiply(&glyphs[start])
    {
        let mut new_reph_pos;
        'reph: {
            let reph_pos = ctx.config.reph_pos;
            if reph_pos != RephPosition::AfterPost {
                new_reph_pos = start + 1;
                while new_reph_pos < base && !is_halant(&glyphs[new_reph_pos]) {
                    new_reph_pos += 1;
                }
                if new_reph_pos < base && is_halant(&glyphs[new_reph_pos]) {
                    if new_reph_pos + 1 < base && is_joiner(&glyphs[new_reph_pos + 1]) {
                        new_reph_pos += 1;
                    }
                    break 'reph;
                }
                if reph_pos == RephPosition::AfterMain {
                    new_reph_pos = base;
                    while new_reph_pos + 1 < end
                        && glyphs[new_reph_pos + 1].indic_pos <= pos::AFTER_MAIN
                    {
                        new_reph_pos += 1;
                    }
                    if new_reph_pos < end {
                        break 'reph;
                    }
                }
                if reph_pos == RephPosition::AfterSub {
                    new_reph_pos = base;
                    while new_reph_pos + 1 < end
                        && !matches!(
                            glyphs[new_reph_pos + 1].indic_pos,
                            pos::POST_C | pos::AFTER_POST | pos::SMVD
                        )
                    {
                        new_reph_pos += 1;
                    }
                    if new_reph_pos < end {
                        break 'reph;
                    }
                }
            }
            new_reph_pos = start + 1;
            while new_reph_pos < base && !is_halant(&glyphs[new_reph_pos]) {
                new_reph_pos += 1;
            }
            if new_reph_pos < base && is_halant(&glyphs[new_reph_pos]) {
                if new_reph_pos + 1 < base && is_joiner(&glyphs[new_reph_pos + 1]) {
                    new_reph_pos += 1;
                }
                break 'reph;
            }
            {
                new_reph_pos = end - 1;
                while new_reph_pos > start && glyphs[new_reph_pos].indic_pos == pos::SMVD {
                    new_reph_pos -= 1;
                }
                if is_halant(&glyphs[new_reph_pos]) {
                    for g in &glyphs[base + 1..new_reph_pos] {
                        if g.indic_cat == cat::M || g.indic_cat == cat::MPST {
                            new_reph_pos -= 1;
                        }
                    }
                }
            }
            break 'reph;
        }

        merge_clusters(glyphs, start, new_reph_pos + 1);
        let reph = glyphs[start];
        for i in 0..new_reph_pos - start {
            glyphs[i + start] = glyphs[i + start + 1];
        }
        glyphs[new_reph_pos] = reph;
        if start < base && base <= new_reph_pos {
            base -= 1;
        }
    }

    // Reorder pre-base-reordering consonants.
    if try_pref && base + 1 < end {
        for i in base + 1..end {
            if glyphs[i].mask & ctx.mask_pref != 0 {
                if ligated_and_didnt_multiply(&glyphs[i]) {
                    let mut new_pos = base;
                    if ctx.script != Script::Malayalam && ctx.script != Script::Tamil {
                        while new_pos > start
                            && !is_one_of(
                                &glyphs[new_pos - 1],
                                cat_flag(cat::M) | cat_flag(cat::MPST) | cat_flag(cat::H),
                            )
                        {
                            new_pos -= 1;
                        }
                    }
                    if new_pos > start && is_halant(&glyphs[new_pos - 1]) {
                        if new_pos < end && is_joiner(&glyphs[new_pos]) {
                            new_pos += 1;
                        }
                    }
                    {
                        let old_pos = i;
                        merge_clusters(glyphs, new_pos, old_pos + 1);
                        let tmp = glyphs[old_pos];
                        for k in (0..old_pos - new_pos).rev() {
                            glyphs[k + new_pos + 1] = glyphs[k + new_pos];
                        }
                        glyphs[new_pos] = tmp;
                        if new_pos <= base && base < old_pos {
                            base += 1;
                        }
                    }
                }
                break;
            }
        }
    }

    // Apply 'init' to a left matra at a word start.
    if glyphs[start].indic_pos == pos::PRE_M {
        let word_start = start == 0 || !(1..=12).contains(&glyphs[start - 1].gc);
        if word_start {
            glyphs[start].mask |= ctx.mask_init;
        }
    }
}

// ---------------------------------------------------------------------------
// Text-layer entry point
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn glyph_inputs(
    cmap: &HashMap<u32, u16>,
    items: &[CharItem],
) -> Vec<ShapeGlyphInput> {
    items
        .iter()
        .map(|it| ShapeGlyphInput {
            glyph_id: u32::from(cmap.get(&it.cp).copied().filter(|&g| g != 0).unwrap_or(0)),
            cluster: it.cluster as u32,
        })
        .collect()
}

fn feature_mask(plan: &LayoutPlan, tag: &[u8; 4]) -> u32 {
    plan.feature_mask(tag)
}

/// Shape one Indic segment (already split at ranged-feature boundaries).
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_indic_segment(
    font: &Font<'_>,
    cmap: &HashMap<u32, u16>,
    options: &ShapeOptions,
    script: Script,
    text: &str,
    settings: &[FeatureSetting],
    local: &ShapeContext<'_>,
    map: &dyn Fn(char) -> char,
    rtl: bool,
) -> Result<Vec<TextGlyph>, ShapeError> {
    let mut items = normalize::text_items(text, map);
    normalize::form_clusters(&mut items, local.split_marks);
    normalize::reorder_combining_marks(&mut items, script);

    let mut cats = Vec::with_capacity(items.len());
    let mut positions = Vec::with_capacity(items.len());
    for it in &items {
        let (c, p) = unicode_data::indic_categories(it.cp);
        cats.push(c);
        positions.push(p);
    }
    let syllables = find_syllables(&cats);

    let gsub = font.table_data("GSUB").filter(|d| !d.is_empty());
    let gpos = font.table_data("GPOS").filter(|d| !d.is_empty());
    let requests = feature_requests(rtl);
    let coords: Vec<i32> = options
        .variations
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|&c| (c.clamp(-1.0, 1.0) * 16384.0).round() as i32)
        .collect();
    let candidates: Vec<Tag> = super::complex::script_candidates(script);
    let language = local.language.and_then(text::language_system_tag);
    let plan = plan::plan_layout(
        gsub,
        gpos,
        &candidates,
        language,
        &requests,
        settings,
        &coords,
        15,
    );

    let inputs = glyph_inputs(cmap, &items);
    let mut shaper = build_shaper(font, &inputs, options)?;
    shaper.rtl = rtl;
    for (i, glyph) in shaper.glyphs.iter_mut().enumerate() {
        glyph.mask = plan.global_mask;
        glyph.indic_cat = cats.get(i).copied().unwrap_or(0);
        glyph.indic_pos = positions.get(i).copied().unwrap_or(pos::END);
        glyph.syllable = syllables.labels.get(i).copied().unwrap_or(0);
        glyph.gc = items[i].general_category();
    }

    let config = config_for(script);
    let is_old_spec = config.has_old_spec
        && plan
            .gsub_script
            .is_none_or(|tag| tag[3] != b'2');
    let zero_context = is_old_spec && script != Script::Malayalam;
    let virama_gid = if config.virama != 0 {
        cmap
            .get(&config.virama)
            .copied()
            .filter(|&g| g != 0)
    } else {
        None
    };
    let rphf_lookups = plan.gsub_stage(5);
    let pref_lookups = plan.gsub_stage(7);
    let blwf_lookups = plan.gsub_stage(8);
    let pstf_lookups = plan.gsub_stage(11);
    let vatu_lookups = plan.gsub_stage(12);
    let ctx = ReorderCtx {
        gsub: shaper.gsub,
        config,
        is_old_spec,
        script,
        zero_context,
        rphf: rphf_lookups,
        pref: pref_lookups,
        blwf: blwf_lookups,
        pstf: pstf_lookups,
        vatu: vatu_lookups,
        mask_rphf: feature_mask(&plan, b"rphf"),
        mask_pref: feature_mask(&plan, b"pref"),
        mask_blwf: feature_mask(&plan, b"blwf"),
        mask_abvf: feature_mask(&plan, b"abvf"),
        mask_half: feature_mask(&plan, b"half"),
        mask_pstf: feature_mask(&plan, b"pstf"),
        mask_init: feature_mask(&plan, b"init"),
        virama_gid,
    };

    let apply_stages = |shaper: &mut Shaper<'_>, from: usize, to: usize| -> Result<(), ShapeError> {
        for stage in from..=to {
            for lookup in plan.gsub_stage(stage) {
                shaper.apply_lookup_masked(
                    TableKind::Gsub,
                    lookup.index,
                    lookup.mask,
                    lookup.per_syllable,
                )?;
            }
        }
        Ok(())
    };

    apply_stages(&mut shaper, 0, 1)?;
    apply_stages(&mut shaper, 2, 2)?;
    initial_reordering(&mut shaper, &ctx, cmap, &syllables);
    apply_stages(&mut shaper, 3, 13)?;
    final_reordering(&mut shaper.glyphs, &ctx);
    apply_stages(&mut shaper, 15, 15)?;

    shaper.check_glyph_limit()?;
    shaper.init_advances();
    for lookup in &plan.gpos_lookups {
        shaper.apply_lookup_masked(
            TableKind::Gpos,
            lookup.index,
            lookup.mask,
            lookup.per_syllable,
        )?;
    }
    shaper.zero_marks = false;
    shaper.finish()?;
    Ok(super::complex::finish_glyphs(&shaper, rtl))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn categories(s: &str) -> Vec<u8> {
        s.chars()
            .map(|c| unicode_data::indic_categories(c as u32).0)
            .collect()
    }

    fn kinds(s: &str) -> (Vec<u8>, bool) {
        let syl = find_syllables(&categories(s));
        let kinds = syl
            .labels
            .iter()
            .map(|label| label & 0x0F)
            .collect::<Vec<_>>();
        (kinds, syl.has_broken)
    }

    #[test]
    fn syllables_split_consonant_and_vowel_clusters() {
        // "नमस्ते दुनिया": न | म | स्ते | space | दु | नि | या
        let syllables = find_syllables(&categories("नमस्ते दुनिया"));
        assert!(!syllables.has_broken);
        let mut runs: Vec<(u8, usize)> = Vec::new();
        for &label in &syllables.labels {
            match runs.last_mut() {
                Some((last, n)) if *last == label => *n += 1,
                _ => runs.push((label, 1)),
            }
        }
        let kinds: Vec<u8> = runs.iter().map(|(label, _)| label & 0x0F).collect();
        let lens: Vec<usize> = runs.iter().map(|(_, n)| *n).collect();
        assert_eq!(
            kinds,
            vec![
                SYL_CONSONANT,
                SYL_CONSONANT,
                SYL_CONSONANT,
                SYL_NON_INDIC,
                SYL_CONSONANT,
                SYL_CONSONANT,
                SYL_CONSONANT,
            ]
        );
        assert_eq!(lens, vec![1, 1, 4, 1, 2, 2, 2]);
    }

    #[test]
    fn broken_cluster_is_flagged_for_a_dangling_mark() {
        let syl = find_syllables(&categories("\u{093E}"));
        assert!(syl.has_broken);
        assert_eq!(syl.labels[0] & 0x0F, SYL_BROKEN);
    }

    #[test]
    fn indic_feature_stages_follow_the_shaper_order() {
        let reqs = feature_requests(false);
        let stage = |tag: &[u8; 4]| {
            reqs.iter()
                .find(|r| r.tag == *tag)
                .map(|r| (r.stage, r.global, r.per_syllable, r.enabled))
        };
        assert_eq!(stage(b"nukt"), Some((3, true, true, true)));
        assert_eq!(stage(b"akhn"), Some((4, true, true, true)));
        assert_eq!(stage(b"rphf"), Some((5, false, true, true)));
        assert_eq!(stage(b"half"), Some((10, false, true, true)));
        assert_eq!(stage(b"cjct"), Some((13, true, true, true)));
        assert_eq!(stage(b"pres"), Some((15, true, true, true)));
        assert_eq!(stage(b"liga"), Some((15, true, false, false)));
    }
}

