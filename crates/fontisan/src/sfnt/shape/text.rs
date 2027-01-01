//! Text-level shaping over the GSUB/GPOS glyph-run engine.
//!
//! [`Font::shape_text`] maps a UTF-8 string to glyphs (clusters are byte
//! offsets into the string) and splits it into bidi and script runs; each run
//! is shaped with the matching OpenType script tag and language system, ranged
//! feature settings, and the InDesign-style presentation-ligature fallback.
//! [`Font::shape_text_vertical`] shapes upright text top to bottom: `vert` on
//! by default, advances from `vmtx`.
//!
//! # Complex-script shaping
//!
//! Runs of joining scripts (Arabic, Syriac, N'Ko, Mandaic, Mongolian, Adlam
//! and the other scripts in `arabic::is_joining_script`) and of the Indic
//! scripts (Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu,
//! Kannada, Malayalam, Sinhala) shape through the planned masked engine path:
//!
//! * **Arabic joining**: the Unicode Joining_Type state machine assigns each
//!   letter its OpenType joining form (`isol`, `init`, `medi`, `fina`, and
//!   the Syriac `fin2`/`fin3`/`med2`) as a per-glyph feature mask; the font's
//!   `rlig`/`ccmp`/`locl`/`rclt` lookups then form ligatures such as lam-alef.
//!   Joining reads `ShapeContext::before`/`after` (up to five characters on
//!   each side) so runs cut out of a word keep the right forms, and
//!   `safe_tatweel_before` comes from the joining machine. `unjoined` turns
//!   the joining forms, `rlig` and `calt` off.
//! * **Mark reordering**: combining marks are stably sorted by the standard
//!   modified combining class (Unicode canonical classes with the Hebrew,
//!   Arabic Shadda, Telugu, Thai, Lao and Tibetan permutations), with the
//!   Arabic TR53 modifier-mark and Hebrew meteg reordering rules. Marks share
//!   their base character's cluster by default (monotone graphemes);
//!   `ShapeContext::split_marks` gives every character a cluster of its own
//!   (`MonotoneCharacters`).
//! * **Indic reordering**: characters get their Indic syllabic and positional
//!   categories from UCD; a syllable machine splits the run; initial
//!   reordering finds the base consonant (asking the `rphf`/`pref`/`blwf`/
//!   `pstf`/`vatu` lookups whether they would substitute), moves matras and
//!   forms the reph; the basic features (`nukt`, `akhn`, `rphf`, `rkrf`,
//!   `pref`, `blwf`, `abvf`, `half`, `pstf`, `vatu`, `cjct`) apply masked in
//!   order; final reordering moves pre-base matras and reph and sets `init`
//!   for a word-initial left matra; then `init`, `pres`, `abvs`, `blws`,
//!   `psts`, `haln` and the common features apply (`liga` is off).
//! * **AAT `morx`/`mort`/`kern`**: fonts with a `morx` (or `mort`) table and
//!   no OpenType GSUB/GPOS (GeezaPro and the other AAT-only macOS fonts) shape
//!   through `morx`/`mort`: rearrangement, contextual, ligature,
//!   non-contextual and insertion subtables (extended state tables for
//!   `morx`, legacy state tables for `mort`), chain feature flags,
//!   direction/reversal coverage and deleted-glyph cluster merging; Apple
//!   `kern` version 1 format-1 state machines (horizontal and cross-stream)
//!   then kern the run.
//!
//! # Engine limits (documented, not silently approximated)
//!
//! * Unicode normalization (canonical decomposition and recomposition) is not
//!   performed: fonts are expected to cover their precomposed characters.
//!   Canonical combining-class reordering is performed.
//! * Khmer, Myanmar and USE (Universal Shaping Engine) reordering are not
//!   implemented; their scripts use the simple path.
//! * Complex-script shaping is horizontal: vertical shaping (`shape_text_vertical`)
//!   uses the simple path (no Arabic joining / Indic reordering / AAT).
//! * AAT fonts that also carry OpenType GSUB/GPOS use the OpenType shapers
//!   (not `morx`), a deliberate divergence from HarfBuzz's morx-first rule so
//!   our own OpenType complex shapers drive dual-layout fonts. `mort` chains
//!   are supported (legacy state tables); AAT user feature mapping
//!   (`feat`/`ltag`, e.g. `-liga` on an AAT font) is not applied (the chain's
//!   default flags stand). AAT `kern` applies format 1 state machines only
//!   (GeezaPro's format); simple format 0/2/3 subtables and `kerx` are not
//!   applied.
//! * Arabic fallback shaping (fonts without joining-form lookups get no
//!   presentation-form substitutions), the Arabic `stch` stretching
//!   post-processing and Unicode mirroring are not performed.
//! * Arabic contextual alternates are kept as given, except `calt` turned off
//!   over a letter with a kasra and a small meem (as InDesign does);
//!   `unjoined` turns the joining forms and `rlig`/`calt` off for joining
//!   scripts.
//! * Ranged features are applied by splitting a run into segments where the
//!   active feature set is uniform; a lookup never crosses a segment boundary,
//!   so kerning/ligatures can be lost where a range ends in the middle of a
//!   word. Joining still reads the segments around the cut through
//!   `before`/`after`. Without ranged features a run is shaped in one piece.
//! * A feature turned off for only some letters of a segment disables it for
//!   the whole segment (a feature needed on every letter, like `liga`, behaves
//!   as HarfBuzz); a feature turned on for only some letters is disabled for
//!   the segment.
//! * Language tags map a common subset of BCP 47 primary tags (and `zh-Hans` /
//!   `zh-Hant`) to OpenType language system tags; unknown tags leave the
//!   default LangSys.

use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;

use unicode_bidi::BidiClass;
use unicode_script::{Script, UnicodeScript};

use super::super::cmap::BestCmap;
use super::super::font::Font;
use super::super::hmtx::HmtxAdvance;
use super::super::layout::Tag;
use super::complex;
use super::normalize;
use super::{FeatureSetting, ShapeError, ShapeGlyphInput, ShapeLimits, ShapeOptions};

/// One positioned glyph of shaped text, in font units (y up).
///
/// Horizontal runs advance by `x_advance` (`y_advance` is 0) and the offsets
/// move the glyph from its pen position. Vertical runs advance down the line
/// by `-y_advance` (`x_advance` is 0); offsets are what GPOS moved the glyph
/// by from its vertical origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextGlyph {
    pub gid: u16,
    /// Byte offset in the shaped string of the cluster this glyph belongs to.
    pub cluster: usize,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    /// A tatweel can be inserted before this glyph (the Arabic joining state
    /// machine's decision, carried through substitutions; for AAT fonts the
    /// letters on either side of the cluster, [`joined_at`]). Always false
    /// for vertical shaping.
    pub safe_tatweel_before: bool,
    /// Direction used for shaping (right-to-left runs).
    pub rtl: bool,
}

/// A feature setting with a byte range in the text being shaped. A whole-text
/// feature has `start == 0` and `end == u32::MAX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangedFeature {
    pub tag: Tag,
    pub enabled: bool,
    pub start: u32,
    pub end: u32,
}

impl RangedFeature {
    /// A feature setting over bytes `start..end` of the shaped text.
    pub fn new(tag: Tag, enabled: bool, start: u32, end: u32) -> Self {
        Self {
            tag,
            enabled,
            start,
            end,
        }
    }

    /// A whole-text feature, on.
    pub fn on(tag: Tag) -> Self {
        Self::new(tag, true, 0, u32::MAX)
    }

    /// A whole-text feature, off.
    pub fn off(tag: Tag) -> Self {
        Self::new(tag, false, 0, u32::MAX)
    }

    /// Over the whole text (not a byte range)?
    pub fn is_global(&self) -> bool {
        self.start == 0 && self.end == u32::MAX
    }
}

/// An OpenType feature setting: `"liga"`, `"-kern"`, `"+ss01"`. `None` when
/// the tag is not four bytes.
pub fn feature(tag: &str) -> Option<RangedFeature> {
    let (enabled, t) = match tag.strip_prefix('-') {
        Some(r) => (false, r),
        None => (true, tag.strip_prefix('+').unwrap_or(tag)),
    };
    let b = t.as_bytes();
    if b.len() != 4 {
        return None;
    }
    Some(RangedFeature::new(
        [b[0], b[1], b[2], b[3]],
        enabled,
        0,
        u32::MAX,
    ))
}

/// `features` for the part `range` of the text they were given for: features
/// over the whole text stay as they are; one over a byte range is clipped to
/// `range` and counted from its start (or left out when it misses it).
pub fn features_in(features: &[RangedFeature], range: Range<usize>) -> Vec<RangedFeature> {
    let (a, b) = (
        u32::try_from(range.start).unwrap_or(u32::MAX),
        u32::try_from(range.end).unwrap_or(u32::MAX),
    );
    features
        .iter()
        .filter_map(|f| {
            if f.is_global() {
                return Some(*f);
            }
            let (s, e) = (f.start.max(a), f.end.min(b));
            (s < e).then(|| RangedFeature {
                start: s - a,
                end: e - a,
                ..*f
            })
        })
        .collect()
}

/// A strong right-to-left character (Hebrew, Arabic, …)?
pub fn is_rtl(c: char) -> bool {
    matches!(unicode_bidi::bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// Characters in the Arabic blocks, used to give a run of only combining
/// marks and tatweel the Arabic script.
fn in_arabic_block(c: char) -> bool {
    matches!(
        c,
        '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

/// The direction and script of one run of `text` (byte range, rtl flag, script).
fn direction_runs(text: &str) -> Vec<(Range<usize>, bool, Script)> {
    let info = unicode_bidi::BidiInfo::new(text, None);
    let mut runs = Vec::new();
    // Text with no letters of its own script (a tatweel with a vowel mark, as in
    // "( ـُـ )") takes the script of the block it comes from, so the font's
    // Arabic mark positioning applies.
    let mut script = text
        .chars()
        .map(|c| c.script())
        .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
        .unwrap_or(if text.chars().any(in_arabic_block) {
            Script::Arabic
        } else {
            Script::Common
        });
    let mut start = 0;
    let mut rtl = info.levels.first().is_some_and(|l| l.is_rtl());
    for (i, c) in text.char_indices() {
        let next_rtl = info.levels.get(i).is_some_and(|l| l.is_rtl());
        let next_script = match c.script() {
            Script::Common | Script::Inherited | Script::Unknown => script,
            s => s,
        };
        if i > start && (next_rtl != rtl || next_script != script) {
            runs.push((start..i, rtl, script));
            start = i;
        }
        rtl = next_rtl;
        script = next_script;
    }
    if start < text.len() {
        runs.push((start..text.len(), rtl, script));
    }
    runs
}

fn first_script(text: &str) -> Script {
    text.chars()
        .map(|c| c.script())
        .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
        .unwrap_or(if text.chars().any(in_arabic_block) {
            Script::Arabic
        } else {
            Script::Common
        })
}

/// What surrounds a run being shaped: its language (a BCP 47 tag such as `tr`
/// or `zh-Hant` that picks the font's localized forms, OpenType `locl`; `None`
/// or an unknown tag uses the font's defaults) and InDesign compatibility
/// switches. See the module docs for the engine limits.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShapeContext<'a> {
    pub before: &'a str,
    pub after: &'a str,
    pub language: Option<&'a str>,
    /// Give every character a cluster of its own (HarfBuzz
    /// `MonotoneCharacters`), so a style change on a combining mark can find
    /// each glyph's own character. Off by default, where combining marks
    /// share their base character's cluster (monotone graphemes).
    pub split_marks: bool,
    /// Letters of joining scripts (Arabic and the like) don't join: the joining
    /// forms, mandatory ligatures and contextual alternates are turned off.
    pub unjoined: bool,
}

/// The OpenType script tag for a Unicode script: the lowercase ISO 15924 short
/// name, with HarfBuzz's special cases (Hiragana -> `kana`, Lao -> `lao `, ...).
pub(super) fn script_tag(script: Script) -> Tag {
    match script {
        Script::Hiragana => *b"kana",
        Script::Lao => *b"lao ",
        Script::Yi => *b"yi  ",
        Script::Nko => *b"nko ",
        Script::Vai => *b"vai ",
        other => {
            let short = other.short_name();
            if short == "Zmth" {
                return *b"math";
            }
            let bytes = short.as_bytes();
            if bytes.len() == 4 {
                [
                    bytes[0].to_ascii_lowercase(),
                    bytes[1].to_ascii_lowercase(),
                    bytes[2].to_ascii_lowercase(),
                    bytes[3].to_ascii_lowercase(),
                ]
            } else {
                *b"DFLT"
            }
        }
    }
}

/// The OpenType language system tag for a BCP 47 language tag (a common
/// subset: the major languages fonts localize for). `None` for an unknown tag.
pub(super) fn language_system_tag(language: &str) -> Option<Tag> {
    let mut parts = language.trim().split(['-', '_']);
    let primary = parts.next()?.to_ascii_lowercase();
    match primary.as_str() {
        "zh" => {
            let traditional = parts
                .any(|p| matches!(p.to_ascii_lowercase().as_str(), "hant" | "tw" | "hk" | "mo"));
            Some(if traditional { *b"ZHT " } else { *b"ZHS " })
        }
        "en" => Some(*b"ENG "),
        "ja" => Some(*b"JAN "),
        "ko" => Some(*b"KOR "),
        "tr" => Some(*b"TRK "),
        "az" => Some(*b"AZE "),
        "crh" => Some(*b"CRT "),
        "gag" => Some(*b"GAG "),
        "kk" => Some(*b"KAZ "),
        "tt" => Some(*b"TAT "),
        "ru" => Some(*b"RUS "),
        "de" => Some(*b"DEU "),
        "fr" => Some(*b"FRA "),
        "es" => Some(*b"ESP "),
        "it" => Some(*b"ITA "),
        "pt" => Some(*b"PTG "),
        "nl" => Some(*b"NLD "),
        "pl" => Some(*b"PLK "),
        "sv" => Some(*b"SVE "),
        "da" => Some(*b"DAN "),
        "nb" | "no" => Some(*b"NOR "),
        "fi" => Some(*b"FIN "),
        "cs" => Some(*b"CSY "),
        "hu" => Some(*b"HUN "),
        "ro" => Some(*b"ROM "),
        "el" => Some(*b"ELL "),
        "he" => Some(*b"IWR "),
        "ar" => Some(*b"ARA "),
        "fa" => Some(*b"FAR "),
        "ur" => Some(*b"URD "),
        "hi" => Some(*b"HIN "),
        "th" => Some(*b"THA "),
        "vi" => Some(*b"VIT "),
        "id" => Some(*b"IND "),
        "ms" => Some(*b"MLY "),
        "tl" => Some(*b"TGL "),
        "uk" => Some(*b"UKR "),
        "bg" => Some(*b"BGR "),
        "sr" => Some(*b"SRB "),
        "hr" => Some(*b"HRV "),
        "sk" => Some(*b"SKY "),
        "sl" => Some(*b"SLV "),
        "et" => Some(*b"ETI "),
        "lv" => Some(*b"LVI "),
        "lt" => Some(*b"LTH "),
        "ca" => Some(*b"CAT "),
        "eu" => Some(*b"EUQ "),
        "gl" => Some(*b"GAL "),
        "cy" => Some(*b"WEL "),
        "ga" => Some(*b"IRI "),
        "is" => Some(*b"ISL "),
        "mk" => Some(*b"MKD "),
        "sq" => Some(*b"SQI "),
        "hy" => Some(*b"HYE "),
        "ka" => Some(*b"KAT "),
        "bn" => Some(*b"BEN "),
        "ta" => Some(*b"TAM "),
        "te" => Some(*b"TEL "),
        "ml" => Some(*b"MLR "),
        "kn" => Some(*b"KAN "),
        "gu" => Some(*b"GUJ "),
        "pa" => Some(*b"PAN "),
        "mr" => Some(*b"MAR "),
        "ne" => Some(*b"NEP "),
        "si" => Some(*b"SNH "),
        "my" => Some(*b"BRM "),
        "km" => Some(*b"KHM "),
        "lo" => Some(*b"LAO "),
        "mn" => Some(*b"MNG "),
        "bo" => Some(*b"TIB "),
        "ug" => Some(*b"UYG "),
        "ky" => Some(*b"KIR "),
        "uz" => Some(*b"UZB "),
        _ => None,
    }
}

/// Arabic letters that join the following letter (dual-joining).
pub fn joins_next(c: char) -> bool {
    matches!(
        c as u32,
        0x0626
            | 0x0628
            | 0x062A..=0x062E
            | 0x0633..=0x063F
            | 0x0641..=0x0647
            | 0x0649
            | 0x064A
            | 0x066E
            | 0x066F
            | 0x0678..=0x0687
            | 0x069A..=0x06BF
            | 0x06C1
            | 0x06CC
            | 0x06CE
            | 0x06D0
            | 0x06D1
            | 0x06FA..=0x06FC
    )
}

/// Arabic letters that join the preceding one (dual- or right-joining).
pub fn joins_prev(c: char) -> bool {
    joins_next(c)
        || matches!(
            c as u32,
            0x0622..=0x0625
                | 0x0627
                | 0x0629
                | 0x062F..=0x0632
                | 0x0648
                | 0x0671..=0x0673
                | 0x0675..=0x0677
                | 0x0688..=0x0699
                | 0x06C0
                | 0x06C3..=0x06CB
                | 0x06CD
                | 0x06CF
                | 0x06D2
                | 0x06D3
        )
}

/// Characters that joining passes over (joining type T in Unicode's
/// `ArabicShaping.txt`): the marks and format characters that the table doesn't
/// list with a joining type of their own.
fn joining_transparent(c: char) -> bool {
    // Listed as not joining (U) or as joining (the zero width joiner) though they are Cf.
    if matches!(
        c as u32,
        0x0600..=0x0605 | 0x06DD | 0x08E2 | 0x200C | 0x200D
    ) {
        return false;
    }
    match unicode_bidi::bidi_class(c) {
        BidiClass::NSM => true,
        BidiClass::BN => !c.is_control(),
        // Format characters with a class of their own: the Arabic letter mark,
        // the direction marks, embeddings and isolates, and the Syriac abbreviation mark.
        _ => matches!(
            c as u32,
            0x061C | 0x070F | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
        ),
    }
}

/// Whether the letters on either side of byte `at` of `text` join: the last
/// letter before it, past marks, joins forward and the one at it joins back.
/// Only `text` counts: the text before a run is not read.
pub fn joined_at(text: &str, at: usize) -> bool {
    let (Some(head), Some(next)) = (
        text.get(..at),
        text.get(at..).and_then(|t| t.chars().next()),
    ) else {
        return false;
    };
    let prev = head.chars().rev().find(|c| !joining_transparent(*c));
    prev.is_some_and(joins_next) && joins_prev(next)
}

/// Script-aware feature adjustments: joining scripts lose their joining forms
/// when `unjoined`; Arabic keeps `calt` off only over a letter with a kasra and
/// a small low or high meem (which the alternates would fuse into one glyph).
fn script_features<'f>(
    features: &'f [RangedFeature],
    script: Script,
    text: &str,
    unjoined: bool,
) -> Cow<'f, [RangedFeature]> {
    let joining = matches!(
        script,
        Script::Adlam
            | Script::Arabic
            | Script::Syriac
            | Script::Nko
            | Script::Mandaic
            | Script::Mongolian
    );
    if unjoined && joining {
        let mut v = features.to_vec();
        v.extend(
            [
                "-init", "-medi", "-fina", "-med2", "-fin2", "-fin3", "-rlig", "-calt",
            ]
            .into_iter()
            .filter_map(feature),
        );
        return Cow::Owned(v);
    }
    let calt = *b"calt";
    let off = |f: &RangedFeature| f.tag == calt && !f.enabled;
    if script != Script::Arabic || !features.iter().any(off) {
        return Cow::Borrowed(features);
    }
    let mut kept: Vec<RangedFeature> = features.iter().filter(|f| !off(f)).copied().collect();
    let clusters = kasra_meem_clusters(text);
    for f in features.iter().filter(|f| off(f)) {
        let over = clusters
            .iter()
            .filter(|c| (f.start as usize) < c.end && c.start < f.end as usize);
        kept.extend(over.map(|c| RangedFeature {
            start: f.start.max(c.start as u32),
            end: f.end.min(c.end as u32),
            ..*f
        }));
    }
    kept.into()
}

/// The bytes of `text` from each letter that has a kasra and then a small low
/// or high meem to the end of that meem. The shaper numbers a letter and its
/// marks as one cluster, at the letter.
fn kasra_meem_clusters(text: &str) -> Vec<Range<usize>> {
    let mark = |c: char| unicode_bidi::bidi_class(c) == BidiClass::NSM;
    let mut letter = 0;
    let mut kasra = false;
    let mut clusters = Vec::new();
    for (i, c) in text.char_indices() {
        if kasra && matches!(c, '\u{06ED}' | '\u{06E2}') {
            clusters.push(letter..i + c.len_utf8());
        }
        kasra = c == '\u{0650}';
        if !mark(c) {
            letter = i;
        }
    }
    clusters
}

/// The feature settings that apply to bytes `start..end` of a segment:
/// byte-range features override whole-text ones where they cover a byte. A
/// segment is split at range boundaries, so normally every byte agrees; when a
/// feature is off for any byte the segment takes it as off (a ligature needs
/// the feature on every letter).
pub(super) fn settings_for(
    features: &[RangedFeature],
    start: usize,
    end: usize,
) -> Vec<FeatureSetting> {
    let mut tags: Vec<Tag> = Vec::new();
    for f in features {
        if !tags.contains(&f.tag) {
            tags.push(f.tag);
        }
    }
    let mut out = Vec::new();
    for tag in tags {
        let global = features
            .iter()
            .rev()
            .find(|f| f.tag == tag && f.is_global())
            .map(|f| f.enabled);
        let mut any_on = false;
        let mut any_off = false;
        let mut any_setting = false;
        for byte in start..end {
            let value = features
                .iter()
                .rev()
                .find(|f| {
                    f.tag == tag
                        && !f.is_global()
                        && (f.start as usize) <= byte
                        && byte < (f.end as usize)
                })
                .map(|f| f.enabled)
                .or(global);
            if let Some(value) = value {
                any_setting = true;
                if value {
                    any_on = true;
                } else {
                    any_off = true;
                }
            }
        }
        if any_setting {
            out.push(FeatureSetting {
                tag,
                enabled: any_on && !any_off,
            });
        }
    }
    out
}

/// Is `liga` on for every byte of `start..end`? A feature applies to the bytes
/// of its range; the shaper ligates letters only when each of them has the
/// feature. A feature for the whole text sets the value everywhere, the last
/// one winning; ranged features then override it where they apply, the last
/// one winning.
fn liga_on(features: &[RangedFeature], start: usize, end: usize) -> bool {
    let liga = *b"liga";
    let global = features
        .iter()
        .rev()
        .find(|f| f.tag == liga && f.is_global())
        .is_none_or(|f| f.enabled);
    (start..end).all(|byte| {
        features
            .iter()
            .rev()
            .find(|f| {
                f.tag == liga
                    && !f.is_global()
                    && (f.start as usize) <= byte
                    && byte < (f.end as usize)
            })
            .map_or(global, |f| f.enabled)
    })
}

/// `features` of a text as they apply to a probe of two characters of it:
/// `pair` is the probe and `at` the bytes of its two characters in the text.
fn probe_features(features: &[RangedFeature], pair: &str, at: [usize; 2]) -> Vec<RangedFeature> {
    let mut out = Vec::with_capacity(features.len());
    for f in features {
        if f.is_global() {
            out.push(*f);
            continue;
        }
        for ((p, _), real) in pair.char_indices().zip(at) {
            if (f.start as usize) <= real && real < f.end as usize {
                out.push(RangedFeature {
                    start: p as u32,
                    end: p as u32 + 1,
                    ..*f
                });
            }
        }
    }
    out
}

/// Does `language` (a BCP 47 tag) write "i" and "ı" as two letters, so that
/// the dot tells them apart? Turkish and Azerbaijani do, and so do the Latin
/// alphabets of Crimean Tatar, Gagauz, Kazakh and Tatar.
fn tells_i_from_dotless_i(language: Option<&str>) -> bool {
    language
        .and_then(|tag| tag.split('-').next())
        .is_some_and(|primary| {
            ["tr", "az", "crh", "gag", "kk", "tt"]
                .iter()
                .any(|l| primary.eq_ignore_ascii_case(l))
        })
}

/// The standard ligatures a font has as presentation-form characters, longest
/// first: the letters and the character whose glyph is the ligature.
const PRESENTATION_LIGATURES: [(&str, char); 5] = [
    ("ffi", '\u{FB03}'),
    ("ffl", '\u{FB04}'),
    ("ff", '\u{FB00}'),
    ("fi", '\u{FB01}'),
    ("fl", '\u{FB02}'),
];

/// Replace each run of glyphs for the letters of a [`PRESENTATION_LIGATURES`]
/// entry, taking the longest entry whose character the font has, with that
/// character's glyph and its `advance`. The ligature takes the first letter's
/// cluster, as the shaper's own ligatures do. A ligature is substituted before
/// kerning, so the glyph before it is kerned against the ligature, and the
/// ligature against the glyph after it, rather than the letters against theirs
/// (`pair_kern` gives what shaping two characters kerns the first by, given
/// the bytes of the two in `text`). The glyph before keeps its other
/// adjustments. A run counts only if it is the letters themselves of `text`,
/// one glyph each in consecutive clusters, and nothing else belongs to the
/// run's last cluster. `enabled` says whether a run of the text (its start and
/// end byte) may be ligated.
#[allow(clippy::too_many_arguments)]
fn merge_presentation_ligatures(
    text: &str,
    glyphs: &mut Vec<TextGlyph>,
    map: &dyn Fn(char) -> char,
    glyph_of: impl Fn(char) -> Option<u16>,
    advance: impl Fn(u16) -> Option<i32>,
    pair_kern: impl Fn(&str, [usize; 2]) -> Option<i32>,
    enabled: impl Fn(usize, usize) -> bool,
) {
    let table: Vec<(&str, Vec<u16>, u16, char)> = PRESENTATION_LIGATURES
        .iter()
        .filter_map(|&(letters, lig)| {
            Some((
                letters,
                letters.chars().map(&glyph_of).collect::<Option<Vec<_>>>()?,
                glyph_of(lig)?,
                lig,
            ))
        })
        .collect();
    if table.is_empty() {
        return;
    }
    let mut out: Vec<TextGlyph> = Vec::with_capacity(glyphs.len());
    // The ligature just made, as the story byte it ends at and its character.
    let mut last_lig: Option<(usize, char)> = None;
    let mut i = 0;
    while i < glyphs.len() {
        let hit = table.iter().find(|(letters, base, _, _)| {
            let run = glyphs.get(i..i + base.len());
            run.is_some_and(|run| {
                let start = run[0].cluster;
                text.get(start..start + letters.len()) == Some(*letters)
                    && enabled(start, start + letters.len())
                    && run
                        .iter()
                        .zip(base)
                        .enumerate()
                        .all(|(k, (g, &b))| g.gid == b && g.cluster == start + k)
                    && glyphs
                        .get(i + base.len())
                        .is_none_or(|next| next.cluster != start + base.len() - 1)
            })
        });
        match hit {
            Some((letters, base, lig, lig_char)) => {
                let first = glyphs[i];
                let end = first.cluster + letters.len();
                if let Some(prev) = out.last_mut() {
                    if let Some((_, prev_lig)) =
                        last_lig.filter(|&(prev_end, _)| prev_end == first.cluster)
                    {
                        // The ligature made just before: it was kerned against
                        // the first letter of this run, and is kerned against
                        // this ligature instead.
                        let with_f =
                            pair_kern(&format!("{prev_lig}f"), [prev.cluster, first.cluster])
                                .unwrap_or(0);
                        let with_lig = pair_kern(
                            &format!("{prev_lig}{lig_char}"),
                            [prev.cluster, first.cluster],
                        )
                        .unwrap_or(0);
                        prev.x_advance += with_lig - with_f;
                    } else {
                        // The previous glyph, when it is the one character just
                        // before the first letter: its kerning against f gives
                        // way to its kerning against the ligature.
                        let before = text.get(prev.cluster..).and_then(|t| t.chars().next());
                        if let Some(c) = before
                            .filter(|c| prev.cluster + c.len_utf8() == first.cluster)
                            .map(map)
                        {
                            if let Some(with_f) =
                                pair_kern(&format!("{c}f"), [prev.cluster, first.cluster])
                            {
                                let with_lig = pair_kern(
                                    &format!("{c}{lig_char}"),
                                    [prev.cluster, first.cluster],
                                )
                                .unwrap_or(0);
                                prev.x_advance += with_lig - with_f;
                            }
                        }
                    }
                }
                // The ligature is kerned against the character after it.
                let after = text
                    .get(end..)
                    .and_then(|t| t.chars().next())
                    .map(map)
                    .and_then(|c| pair_kern(&format!("{lig_char}{c}"), [first.cluster, end]))
                    .unwrap_or(0);
                out.push(TextGlyph {
                    gid: *lig,
                    x_advance: advance(*lig).map_or(first.x_advance, |a| a + after),
                    x_offset: 0,
                    y_offset: 0,
                    ..first
                });
                last_lig = Some((end, *lig_char));
                i += base.len();
            }
            None => {
                out.push(glyphs[i]);
                last_lig = None;
                i += 1;
            }
        }
    }
    *glyphs = out;
}

/// Direct-mapped size of the text shaper's char -> glyph cache.
const GLYPH_CACHE_SIZE: usize = 256;

#[derive(Clone, Copy, Default)]
struct GlyphCacheEntry {
    /// Codepoint + 1 (`0` = empty slot).
    key: u32,
    gid: u32,
}

/// Cached cmap and hmtx lookups for one text-shaping call.
struct TextShaper<'f, 'b> {
    font: &'f Font<'b>,
    /// The caller's options (variations, limits) with the limits scaled for
    /// the text length when they are the default budget.
    options: ShapeOptions,
    /// Best Unicode cmap subtable lookup (format 12 preferred over format 4).
    cmap: BestCmap<'f>,
    glyph_cache: RefCell<[GlyphCacheEntry; GLYPH_CACHE_SIZE]>,
    hmtx: Option<HmtxAdvance<'f>>,
}

impl<'f, 'b> TextShaper<'f, 'b> {
    fn new(font: &'f Font<'b>, options: ShapeOptions) -> Self {
        Self {
            font,
            options,
            cmap: BestCmap::parse(font.table_data("cmap").unwrap_or(&[])),
            glyph_cache: RefCell::new([GlyphCacheEntry::default(); GLYPH_CACHE_SIZE]),
            hmtx: HmtxAdvance::for_font(font),
        }
    }

    fn glyph(&self, c: char) -> Option<u16> {
        let cp = c as u32;
        let key = cp + 1;
        let slot = (cp as usize).wrapping_mul(0x9E37_79B1) & (GLYPH_CACHE_SIZE - 1);
        let gid = {
            let mut cache = self.glyph_cache.borrow_mut();
            if cache[slot].key == key {
                cache[slot].gid
            } else {
                let gid = self.cmap.glyph(cp);
                cache[slot] = GlyphCacheEntry { key, gid };
                gid
            }
        };
        u16::try_from(gid).ok().filter(|&g| g != 0)
    }

    fn advance(&self, gid: u16) -> Option<i32> {
        self.hmtx
            .as_ref()
            .and_then(|h| h.advance_width(u32::from(gid)))
            .map(i32::from)
    }

    /// Glyph inputs of `text`: characters mapped through `map`, grapheme
    /// clusters formed (marks take their base's cluster unless `split_marks`),
    /// combining marks reordered by modified combining class, then mapped to
    /// glyph ids through the font's best cmap.
    fn inputs(
        &self,
        text: &str,
        map: &dyn Fn(char) -> char,
        split_marks: bool,
        script: Script,
    ) -> Vec<ShapeGlyphInput> {
        // ASCII has no marks and needs no reordering: keep the direct path
        // (and its speed) for Latin text.
        if text.is_ascii() {
            return text
                .char_indices()
                .map(|(i, c)| ShapeGlyphInput {
                    glyph_id: u32::from(self.glyph(map(c)).unwrap_or(0)),
                    cluster: i as u32,
                })
                .collect();
        }
        let mut items = normalize::text_items(text, map);
        normalize::form_clusters(&mut items, split_marks);
        normalize::reorder_combining_marks(&mut items, script);
        items
            .iter()
            .map(|it| ShapeGlyphInput {
                glyph_id: u32::from(
                    char::from_u32(it.cp)
                        .and_then(|c| self.glyph(c))
                        .unwrap_or(0),
                ),
                cluster: it.cluster as u32,
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_plain_settings(
        &self,
        text: &str,
        settings: &[FeatureSetting],
        map: &dyn Fn(char) -> char,
        rtl: bool,
        script: Script,
        context: ShapeContext<'_>,
        vertical: bool,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        let inputs = self.inputs(text, map, context.split_marks, script);
        let mut options = self.options.clone();
        options.script = Some(script_tag(script));
        options.language = context.language.and_then(language_system_tag);
        options.features = settings.to_vec();
        options.vertical = vertical;
        let shaped = self.font.shape_glyphs(&inputs, &options)?;
        Ok(shaped
            .glyphs
            .into_iter()
            .map(|g| TextGlyph {
                gid: g.glyph_id,
                cluster: g.cluster as usize,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
                x_offset: g.x_offset,
                y_offset: g.y_offset,
                safe_tatweel_before: false,
                rtl,
            })
            .collect())
    }

    /// Shaping a run with ranged features: split at feature range boundaries
    /// where the active settings change, shape each segment with global
    /// settings, and shift clusters back into the run.
    fn shape_ranged(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: &dyn Fn(char) -> char,
        rtl: bool,
        script: Script,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        let mut boundaries = vec![0usize, text.len()];
        for f in features {
            if !f.is_global() {
                for b in [f.start as usize, f.end as usize] {
                    if b > 0 && b < text.len() && text.is_char_boundary(b) {
                        boundaries.push(b);
                    }
                }
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut out = Vec::new();
        for w in boundaries.windows(2) {
            let (s, e) = (w[0], w[1]);
            if s >= e {
                continue;
            }
            let settings = settings_for(features, s, e);
            let mut seg = self.shape_plain_settings(
                &text[s..e],
                &settings,
                map,
                rtl,
                script,
                context,
                false,
            )?;
            for g in &mut seg {
                g.cluster += s;
            }
            out.extend(seg);
        }
        Ok(out)
    }

    /// The standard ligatures (ff, fi, fl, ffi, ffl) in Latin text, with
    /// Ligatures on, from the font's presentation-form glyphs (U+FB00 to
    /// U+FB04) when the font's own `liga` leaves them as letters. Monospaced
    /// fonts keep a column for each letter; languages that tell "i" from "ı"
    /// keep the dot of "fi".
    fn presentation_ligatures(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: &dyn Fn(char) -> char,
        script: Script,
        language: Option<&str>,
        glyphs: &mut Vec<TextGlyph>,
    ) {
        if script != Script::Latin {
            return;
        }
        let glyph = |c: char| self.glyph(c);
        let advance = |g: u16| self.advance(g);
        let width = |c: char| glyph(c).and_then(advance);
        // Measured, not read from the font's tables or name, which don't always say.
        if width('i').zip(width('m')).is_some_and(|(i, m)| i == m) {
            return;
        }
        let keep_dot = tells_i_from_dotless_i(language);
        merge_presentation_ligatures(
            text,
            glyphs,
            map,
            |c| glyph(c).filter(|_| !(keep_dot && matches!(c, '\u{FB01}' | '\u{FB03}'))),
            advance,
            |pair, at| {
                let probe = probe_features(features, pair, at);
                let settings = settings_for(&probe, 0, pair.len());
                let context = ShapeContext {
                    language,
                    ..ShapeContext::default()
                };
                match self.shape_plain_settings(
                    pair,
                    &settings,
                    &|c| c,
                    false,
                    script,
                    context,
                    false,
                ) {
                    Ok(v) => match v.as_slice() {
                        [first, _] => advance(first.gid).map(|a| first.x_advance - a),
                        _ => None,
                    },
                    Err(_) => None,
                }
            },
            |start, end| liga_on(features, start, end),
        );
    }

    fn shape_dir(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: &dyn Fn(char) -> char,
        rtl: bool,
        script: Script,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        let sf = script_features(features, script, text, context.unjoined);
        // Complex scripts (Arabic joining, Indic reordering, AAT morx/mort)
        // shape
        // through the planned masked engine path.
        let glyph_of =
            |cp: u32| -> u16 { char::from_u32(cp).and_then(|c| self.glyph(c)).unwrap_or(0) };
        let run = complex::ComplexRun {
            font: self.font,
            cmap: &glyph_of,
            text,
            features: &sf,
            map,
            rtl,
            script,
            context,
            options: self.options.clone(),
            vertical: false,
        };
        if let Some(glyphs) = complex::shape_run(&run)? {
            return Ok(glyphs);
        }
        let mut glyphs = self.shape_ranged(text, &sf, map, rtl, script, context)?;
        if !rtl {
            self.presentation_ligatures(text, &sf, map, script, context.language, &mut glyphs);
        }
        Ok(glyphs)
    }

    fn shape_with_context(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: &dyn Fn(char) -> char,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        let mut out = Vec::with_capacity(text.len());
        for (range, rtl, script) in direction_runs(text) {
            let local = ShapeContext {
                before: if range.start == 0 {
                    context.before
                } else {
                    &text[..range.start]
                },
                after: if range.end == text.len() {
                    context.after
                } else {
                    &text[range.end..]
                },
                language: context.language,
                split_marks: context.split_marks,
                unjoined: context.unjoined,
            };
            let local_features = features_in(features, range.clone());
            let mut glyphs = self.shape_dir(
                &text[range.clone()],
                &local_features,
                map,
                rtl,
                script,
                local,
            )?;
            for g in &mut glyphs {
                g.cluster += range.start;
            }
            out.extend(glyphs);
        }
        Ok(out)
    }

    /// The feature settings vertical text starts from: HarfBuzz's vertical
    /// default is the common set plus `vert`; the horizontal-only defaults
    /// (`ltra`, `ltrm`, `calt`, `clig`, `curs`, `dist`, `kern`, `liga`, `rclt`)
    /// are turned off, and `vert` is turned on. User settings applied after
    /// these override them (`-vert`, `+vkrn`, `+vpal`).
    fn vertical_defaults() -> Vec<FeatureSetting> {
        let mut v = Vec::new();
        for tag in [
            *b"ltra", *b"ltrm", *b"calt", *b"clig", *b"curs", *b"dist", *b"kern", *b"liga",
            *b"rclt",
        ] {
            v.push(FeatureSetting {
                tag,
                enabled: false,
            });
        }
        v.push(FeatureSetting {
            tag: *b"vert",
            enabled: true,
        });
        v
    }

    fn shape_vertical(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: &dyn Fn(char) -> char,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        let script = first_script(text);
        let mut boundaries = vec![0usize, text.len()];
        for f in features {
            if !f.is_global() {
                for b in [f.start as usize, f.end as usize] {
                    if b > 0 && b < text.len() && text.is_char_boundary(b) {
                        boundaries.push(b);
                    }
                }
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut out = Vec::new();
        for w in boundaries.windows(2) {
            let (s, e) = (w[0], w[1]);
            if s >= e {
                continue;
            }
            let mut settings = Self::vertical_defaults();
            settings.extend(settings_for(features, s, e));
            let mut seg = self.shape_plain_settings(
                &text[s..e],
                &settings,
                map,
                false,
                script,
                context,
                true,
            )?;
            for g in &mut seg {
                g.cluster += s;
            }
            out.extend(seg);
        }
        Ok(out)
    }
}

/// The caller's options with the default work limits scaled for a text of
/// `text_len` UTF-8 bytes; explicit limits are used as given.
fn scaled_options(options: &ShapeOptions, text_len: usize) -> ShapeOptions {
    let mut scaled = options.clone();
    if scaled.limits == ShapeLimits::default() {
        scaled.limits = ShapeLimits::for_input(text_len);
    }
    scaled
}

impl Font<'_> {
    /// Shape `text` with the font's GSUB and GPOS tables: UTF-8 to glyphs and
    /// byte-offset clusters, split into bidi and script runs, ranged features
    /// applied, the InDesign presentation-ligature fallback for LTR Latin
    /// runs. `map` substitutes characters (e.g. uppercase for All Caps) while
    /// clusters stay byte offsets in `text`. See the module docs for the
    /// engine limits.
    ///
    /// The default work limits scale with the text length; use
    /// [`Font::shape_text_with_options`] to pass variation coordinates or tune
    /// the limits.
    pub fn shape_text(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: impl Fn(char) -> char,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        self.shape_text_with_options(text, features, map, context, &ShapeOptions::new())
    }

    /// [`Font::shape_text`] with explicit [`ShapeOptions`]: `variations` are
    /// the normalized `fvar` coordinates used for FeatureVariations, GPOS
    /// variation data and HVAR advance deltas (see
    /// [`Font::normalize_variations`]); `limits` tune the work budget (the
    /// default budget is scaled for `text.len()` bytes, an explicit
    /// [`ShapeLimits`] is used as given). Script, language and vertical mode
    /// are derived from the text and `context`.
    pub fn shape_text_with_options(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: impl Fn(char) -> char,
        context: ShapeContext<'_>,
        options: &ShapeOptions,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        TextShaper::new(self, scaled_options(options, text.len()))
            .shape_with_context(text, features, &map, context)
    }

    /// Shape upright text top to bottom: `vert` on by default, vertical
    /// advances from `vmtx` (else one em, with VVAR advance deltas when
    /// variations are given) as negative `y_advance`, `x_advance` zero.
    /// `text` is shaped as one run (not split into direction runs).
    pub fn shape_text_vertical(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: impl Fn(char) -> char,
        context: ShapeContext<'_>,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        self.shape_text_vertical_with_options(text, features, map, context, &ShapeOptions::new())
    }

    /// [`Font::shape_text_vertical`] with explicit [`ShapeOptions`]
    /// (`variations` and `limits`, as in [`Font::shape_text_with_options`]).
    pub fn shape_text_vertical_with_options(
        &self,
        text: &str,
        features: &[RangedFeature],
        map: impl Fn(char) -> char,
        context: ShapeContext<'_>,
        options: &ShapeOptions,
    ) -> Result<Vec<TextGlyph>, ShapeError> {
        TextShaper::new(self, scaled_options(options, text.len()))
            .shape_vertical(text, features, &map, context)
    }
}

/// Shape `text` with `font` (see [`Font::shape_text`]).
pub fn shape_text(
    font: &Font<'_>,
    text: &str,
    features: &[RangedFeature],
    map: impl Fn(char) -> char,
    context: ShapeContext<'_>,
) -> Result<Vec<TextGlyph>, ShapeError> {
    font.shape_text(text, features, map, context)
}

/// Shape `text` vertically with `font` (see [`Font::shape_text_vertical`]).
pub fn shape_text_vertical(
    font: &Font<'_>,
    text: &str,
    features: &[RangedFeature],
    map: impl Fn(char) -> char,
    context: ShapeContext<'_>,
) -> Result<Vec<TextGlyph>, ShapeError> {
    font.shape_text_vertical(text, features, map, context)
}

/// Shape `text` with `font` and explicit options (see
/// [`Font::shape_text_with_options`]).
pub fn shape_text_with_options(
    font: &Font<'_>,
    text: &str,
    features: &[RangedFeature],
    map: impl Fn(char) -> char,
    context: ShapeContext<'_>,
    options: &ShapeOptions,
) -> Result<Vec<TextGlyph>, ShapeError> {
    font.shape_text_with_options(text, features, map, context, options)
}

/// Shape `text` vertically with `font` and explicit options (see
/// [`Font::shape_text_vertical_with_options`]).
pub fn shape_text_vertical_with_options(
    font: &Font<'_>,
    text: &str,
    features: &[RangedFeature],
    map: impl Fn(char) -> char,
    context: ShapeContext<'_>,
    options: &ShapeOptions,
) -> Result<Vec<TextGlyph>, ShapeError> {
    font.shape_text_vertical_with_options(text, features, map, context, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Features over a byte range follow the text into the part being shaped:
    /// clipped to it and counted from its start; features over the whole text
    /// stay whole.
    #[test]
    fn ranged_features_follow_their_part() {
        let tag = *b"liga";
        let whole = RangedFeature::new(tag, false, 0, u32::MAX);
        let ranged = RangedFeature::new(tag, false, 4, 10);
        let got = features_in(&[whole, ranged], 6..20);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].start, got[0].end), (0, u32::MAX));
        assert_eq!((got[1].start, got[1].end), (0, 4));
        assert!(features_in(&[ranged], 10..20).is_empty());
        assert!(features_in(&[ranged], 12..20).is_empty());
    }

    #[test]
    fn feature_parser_accepts_prefixes_and_four_byte_tags() {
        assert_eq!(feature("liga"), Some(RangedFeature::on(*b"liga")));
        assert_eq!(feature("+ss01"), Some(RangedFeature::on(*b"ss01")));
        assert_eq!(feature("-kern"), Some(RangedFeature::off(*b"kern")));
        assert_eq!(feature("abc"), None);
        assert_eq!(feature(""), None);
    }

    #[test]
    fn unjoined_scripts_lose_their_joining_features() {
        for script in [
            Script::Adlam,
            Script::Arabic,
            Script::Syriac,
            Script::Nko,
            Script::Mandaic,
            Script::Mongolian,
        ] {
            let tags: Vec<_> = script_features(&[], script, "", true)
                .iter()
                .map(|f| (f.tag, f.enabled))
                .collect();
            assert!(
                tags.contains(&(*b"fina", false)) && tags.contains(&(*b"rlig", false)),
                "{script:?}: {tags:?}"
            );
        }
        assert!(script_features(&[], Script::Latin, "", true).is_empty());
    }

    #[test]
    fn arabic_keeps_contextual_alternates() {
        let off = feature("-calt").unwrap();
        let liga = feature("-liga").unwrap();
        let tags = |s: Script| {
            script_features(&[off, liga], s, "", false)
                .iter()
                .map(|f| (f.tag, f.enabled))
                .collect::<Vec<_>>()
        };
        assert_eq!(tags(Script::Arabic), vec![(liga.tag, false)]);
        assert_eq!(
            tags(Script::Latin),
            vec![(off.tag, false), (liga.tag, false)]
        );
    }

    #[test]
    fn calt_stays_off_over_a_kasra_with_a_small_low_meem() {
        let off = feature("-calt").unwrap();
        let kept = |text: &str, f: RangedFeature| {
            script_features(&[f], Script::Arabic, text, false)
                .iter()
                .any(|f| f.tag == *b"calt" && !f.enabled)
        };
        // Noon, kasra, small low meem (U+06ED) or small high meem (U+06E2).
        assert!(kept("\u{0646}\u{0650}\u{06ED}", off));
        assert!(kept("\u{0646}\u{0650}\u{06E2}", off));
        assert!(!kept("\u{0646}\u{0650}", off));
        let text = "\u{0628}\u{0646}\u{0651}\u{0650}\u{06ED}\u{0628}";
        let ranges: Vec<_> = script_features(&[off], Script::Arabic, text, false)
            .iter()
            .map(|f| f.start as usize..f.end as usize)
            .collect();
        let (noon, next) = (
            text.find('\u{0646}').unwrap(),
            text.rfind('\u{0628}').unwrap(),
        );
        assert!(
            !ranges.is_empty()
                && ranges
                    .iter()
                    .all(|r| r.contains(&noon) && !r.contains(&0) && !r.contains(&next)),
            "{ranges:?}"
        );
        assert!(kept(
            "\u{0646}\u{0650}\u{06ED}",
            RangedFeature::new(*b"calt", false, 2, 4)
        ));
        assert!(!kept(
            "\u{0646}\u{0650}\u{0646}\u{06ED}",
            RangedFeature::new(*b"calt", false, 2, 4)
        ));
    }

    #[test]
    fn a_tatweel_with_a_mark_is_an_arabic_run() {
        for text in ["\u{0640}\u{064F}", "( \u{0640}\u{064F}\u{0640} )"] {
            let runs = direction_runs(text);
            assert!(
                runs.iter().any(|r| r.2 == Script::Arabic),
                "{text:?}: {runs:?}"
            );
        }
        assert!(
            direction_runs("( - )")
                .iter()
                .all(|r| r.2 == Script::Common)
        );
    }

    #[test]
    fn arabic_script_runs_do_not_inherit_the_hebrew_shaper() {
        let text = "אב بب";
        let runs = direction_runs(text);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], (0..5, true, Script::Hebrew));
        assert_eq!(runs[1], (5..text.len(), true, Script::Arabic));
    }

    #[test]
    fn letters_join_past_marks_and_format_characters_but_only_within_the_run() {
        let text = "\u{643}\u{64E}\u{61C}\u{897}\u{644}";
        assert!(joined_at(text, text.rfind('\u{644}').unwrap()));
        let text = "\u{643}\u{6DD}\u{644}";
        assert!(!joined_at(text, text.rfind('\u{644}').unwrap()));
        assert!(!joined_at("\u{644}", 0));
    }

    #[test]
    fn script_tags_follow_harfbuzz() {
        assert_eq!(script_tag(Script::Latin), *b"latn");
        assert_eq!(script_tag(Script::Arabic), *b"arab");
        assert_eq!(script_tag(Script::Hebrew), *b"hebr");
        assert_eq!(script_tag(Script::Hiragana), *b"kana");
        assert_eq!(script_tag(Script::Katakana), *b"kana");
        assert_eq!(script_tag(Script::Han), *b"hani");
        assert_eq!(language_system_tag("tr"), Some(*b"TRK "));
        assert_eq!(language_system_tag("tr-TR"), Some(*b"TRK "));
        assert_eq!(language_system_tag("zh-Hant"), Some(*b"ZHT "));
        assert_eq!(language_system_tag("zh-Hans"), Some(*b"ZHS "));
        assert_eq!(language_system_tag("not a tag"), None);
    }

    #[test]
    fn settings_turn_liga_off_only_where_a_range_disables_it() {
        let liga = *b"liga";
        let all_off = [RangedFeature::off(liga)];
        let settings = settings_for(&all_off, 0, 3);
        assert_eq!(
            settings,
            vec![FeatureSetting {
                tag: liga,
                enabled: false
            }]
        );
        let ranged = [RangedFeature::new(liga, false, 0, 2)];
        // Byte 0..2 off, 2..4 on (default): the segment sees the off setting.
        let settings = settings_for(&ranged, 0, 2);
        assert!(!settings[0].enabled);
        let settings = settings_for(&ranged, 2, 4);
        assert!(
            settings.is_empty(),
            "no setting where the range does not apply"
        );
        // A global on with a later ranged off still off over the range.
        let mixed = [
            RangedFeature::on(liga),
            RangedFeature::new(liga, false, 3, 5),
        ];
        assert!(!settings_for(&mixed, 3, 5)[0].enabled);
        assert!(settings_for(&mixed, 0, 3)[0].enabled);
    }

    #[test]
    fn liga_off_for_part_of_the_text_leaves_only_those_letters_unligated() {
        let liga =
            |enabled: bool, start: u32, end: u32| RangedFeature::new(*b"liga", enabled, start, end);
        assert!(liga_on(&[], 0, 2));
        assert!(!liga_on(&[liga(false, 0, 2)], 0, 2));
        assert!(liga_on(&[liga(false, 0, 2)], 2, 3));
        assert!(!liga_on(&[liga(false, 0, u32::MAX)], 0, 2));
        assert!(!liga_on(&[liga(false, 1, 2)], 0, 2));
        assert!(liga_on(&[liga(false, 0, u32::MAX), liga(true, 3, 5)], 3, 5));
        assert!(!liga_on(
            &[liga(false, 0, 2), liga(true, 0, u32::MAX)],
            0,
            2
        ));
    }

    #[test]
    fn the_kerning_probe_takes_the_features_of_the_bytes_it_stands_for() {
        let liga =
            |enabled: bool, start: u32, end: u32| RangedFeature::new(*b"liga", enabled, start, end);
        let global = liga(true, 0, u32::MAX);
        let got = probe_features(
            &[global, liga(false, 8, 9), liga(false, 0, 3)],
            "Vf",
            [7, 8],
        );
        assert_eq!(got, vec![global, liga(false, 1, 2)]);
    }

    fn fake_glyph(c: char) -> Option<u16> {
        Some(match c {
            'o' => 1,
            'c' => 2,
            'e' => 3,
            'n' => 4,
            't' => 5,
            'f' => 10,
            'i' => 11,
            'l' => 12,
            '\u{FB00}' => 20,
            '\u{FB01}' => 21,
            '\u{FB02}' => 22,
            '\u{FB03}' => 23,
            '\u{FB04}' => 24,
            _ => return None,
        })
    }

    fn fake_glyphs(text: &str) -> Vec<TextGlyph> {
        text.char_indices()
            .map(|(i, c)| TextGlyph {
                gid: fake_glyph(c).unwrap_or(99),
                cluster: i,
                x_advance: 600,
                y_advance: 0,
                x_offset: 0,
                y_offset: 0,
                safe_tatweel_before: false,
                rtl: false,
            })
            .collect()
    }

    fn fake_advance(gid: u16) -> Option<i32> {
        Some(if gid >= 20 { 500 + i32::from(gid) } else { 600 })
    }

    fn fake_kern(_: &str, _: [usize; 2]) -> Option<i32> {
        None
    }

    fn merged(text: &str, has: impl Fn(char) -> bool) -> Vec<(u16, usize, i32)> {
        let mut g = fake_glyphs(text);
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| has(c) || c.is_ascii()),
            fake_advance,
            fake_kern,
            |_, _| true,
        );
        g.iter().map(|g| (g.gid, g.cluster, g.x_advance)).collect()
    }

    fn merged_with(text: &str, features: &[RangedFeature]) -> Vec<(u16, usize, i32)> {
        let mut g = fake_glyphs(text);
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            fake_glyph,
            fake_advance,
            fake_kern,
            |a, b| liga_on(features, a, b),
        );
        g.iter().map(|g| (g.gid, g.cluster, g.x_advance)).collect()
    }

    #[test]
    fn liga_off_for_part_of_the_text_leaves_only_those_letters_unligated_2() {
        let liga =
            |enabled: bool, start: u32, end: u32| RangedFeature::new(*b"liga", enabled, start, end);
        assert_eq!(
            merged_with("fi fi", &[liga(false, 0, 2)]),
            vec![(10, 0, 600), (11, 1, 600), (99, 2, 600), (21, 3, 521)]
        );
        assert_eq!(merged_with("fi fi", &[liga(false, 0, u32::MAX)]).len(), 5);
        assert_eq!(merged_with("fi", &[liga(false, 1, 2)]).len(), 2);
        assert_eq!(merged_with("fi fi", &[]).len(), 3);
        assert_eq!(
            merged_with("fi fi", &[liga(false, 0, u32::MAX), liga(true, 3, 5)]),
            vec![(10, 0, 600), (11, 1, 600), (99, 2, 600), (21, 3, 521)]
        );
        assert_eq!(
            merged_with("fi fi", &[liga(false, 0, 2), liga(true, 0, u32::MAX)]).len(),
            4
        );
    }

    #[test]
    fn a_font_with_all_five_presentation_forms_sets_them_longest_first() {
        assert_eq!(
            merged("office", |_| true),
            vec![(1, 0, 600), (23, 1, 523), (2, 4, 600), (3, 5, 600)]
        );
        assert_eq!(merged("ffl", |_| true), vec![(24, 0, 524)]);
        assert_eq!(merged("off", |_| true), vec![(1, 0, 600), (20, 1, 520)]);
        assert_eq!(
            merged("fine", |_| true),
            vec![(21, 0, 521), (4, 2, 600), (3, 3, 600)]
        );
        assert_eq!(merged("flow", |_| true)[0], (22, 0, 522));
    }

    #[test]
    fn a_font_with_only_fi_and_fl_sets_those_and_leaves_ff_as_letters() {
        let only = |c: char| matches!(c, '\u{FB01}' | '\u{FB02}');
        assert_eq!(
            merged("office", only),
            vec![
                (1, 0, 600),
                (10, 1, 600),
                (21, 2, 521),
                (2, 4, 600),
                (3, 5, 600)
            ]
        );
        assert_eq!(merged("ff", only).len(), 2);
    }

    #[test]
    fn the_glyph_before_a_ligature_loses_its_kerning_against_the_first_letter() {
        let text = "offi";
        let mut g = fake_glyphs(text);
        g[1].x_advance = 560;
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| c.is_ascii() || matches!(c, '\u{FB01}' | '\u{FB02}')),
            fake_advance,
            |pair, _| (pair == "ff").then_some(-40),
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(1, 600), (10, 600), (21, 521)]
        );
        let mut g = fake_glyphs("ft");
        g[0].x_advance = 560;
        merge_presentation_ligatures(
            "ft",
            &mut g,
            &|c| c,
            fake_glyph,
            fake_advance,
            |_, _| Some(-40),
            |_, _| true,
        );
        assert_eq!(g[0].x_advance, 560);
    }

    #[test]
    fn the_glyph_before_a_ligature_keeps_the_adjustments_of_its_own_pair() {
        let text = "AVfi";
        let mut g = fake_glyphs(text);
        g[1].x_advance = 600 - 30 - 20;
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| c.is_ascii() || c == '\u{FB01}'),
            fake_advance,
            |pair, _| (pair == "Vf").then_some(-20),
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(99, 600), (99, 570), (21, 521)]
        );
        let mut g = fake_glyphs("ofi");
        g[0].x_advance = 580;
        merge_presentation_ligatures(
            "ofi",
            &mut g,
            &|c| c,
            fake_glyph,
            fake_advance,
            |pair, _| (pair == "of").then_some(-40),
            |_, _| true,
        );
        assert_eq!(g[0].x_advance, 620);
        let text = "of\u{0301}fi";
        let mut g = fake_glyphs(text);
        g.remove(2);
        g[1].x_advance = 580;
        let before = g[1].x_advance;
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            fake_glyph,
            fake_advance,
            |pair, _| match pair {
                "ff" => Some(-40),
                "f\u{FB01}" => Some(-10),
                _ => None,
            },
            |_, _| true,
        );
        assert_eq!(g[1].x_advance, before);
    }

    #[test]
    fn a_ligature_is_kerned_against_its_neighbours_not_the_letters_against_theirs() {
        let text = "Vfi.";
        let mut g = fake_glyphs(text);
        g[0].x_advance = 600 - 20;
        g[2].x_advance = 600 - 25;
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| c.is_ascii() || c == '\u{FB01}'),
            fake_advance,
            |pair, _| match pair {
                "Vf" => Some(-20),
                "V\u{FB01}" => Some(-15),
                "\u{FB01}." => Some(-25),
                _ => None,
            },
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(99, 585), (21, 521 - 25), (99, 600)]
        );
    }

    #[test]
    fn a_ligature_next_to_a_ligature_is_kerned_against_it_not_against_the_f() {
        let text = "fifi";
        let mut g = fake_glyphs(text);
        g[1].x_advance = 600 - 25;
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| c.is_ascii() || c == '\u{FB01}'),
            fake_advance,
            |pair, _| match pair {
                "\u{FB01}f" => Some(-25),
                "\u{FB01}\u{FB01}" => Some(-10),
                _ => None,
            },
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(21, 521 - 10), (21, 521)]
        );
    }

    #[test]
    fn the_neighbours_of_a_ligature_are_kerned_as_the_shaper_saw_them_after_the_character_mapping()
    {
        let map = |c: char| if c == 'V' { 'A' } else { c };
        let has = |c: char| fake_glyph(c).filter(|_| c.is_ascii() || c == '\u{FB01}');
        let kern = |pair: &str, _: [usize; 2]| match pair {
            "\u{FB01}A" => Some(-30),
            "Af" => Some(-20),
            "A\u{FB01}" => Some(-15),
            _ => Some(-99),
        };
        let text = "fiV";
        let mut g = fake_glyphs(text);
        merge_presentation_ligatures(text, &mut g, &map, has, fake_advance, kern, |_, _| true);
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(21, 521 - 30), (99, 600)]
        );
        let text = "Vfi";
        let mut g = fake_glyphs(text);
        g[0].x_advance = 600 - 20;
        merge_presentation_ligatures(text, &mut g, &map, has, fake_advance, kern, |_, _| true);
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_advance)).collect::<Vec<_>>(),
            vec![(99, 600 - 20 + (-15 + 20)), (21, 521)]
        );
    }

    #[test]
    fn a_run_is_not_merged_when_a_mark_still_belongs_to_its_last_cluster() {
        let text = "ff\u{0331}";
        let glyphs = || {
            let mut g = fake_glyphs("ff");
            g.push(TextGlyph {
                gid: 50,
                cluster: 1,
                ..g[1]
            });
            g
        };
        let mut g = glyphs();
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            fake_glyph,
            fake_advance,
            fake_kern,
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| g.gid).collect::<Vec<_>>(),
            vec![10, 10, 50]
        );
        let mut plain = fake_glyphs("ff");
        merge_presentation_ligatures(
            "ff",
            &mut plain,
            &|c| c,
            fake_glyph,
            fake_advance,
            fake_kern,
            |_, _| true,
        );
        assert_eq!(plain.iter().map(|g| g.gid).collect::<Vec<_>>(), vec![20]);
        let mut more = fake_glyphs("ffe");
        merge_presentation_ligatures(
            "ffe",
            &mut more,
            &|c| c,
            fake_glyph,
            fake_advance,
            fake_kern,
            |_, _| true,
        );
        assert_eq!(more.iter().map(|g| g.gid).collect::<Vec<_>>(), vec![20, 3]);
    }

    #[test]
    fn other_f_pairs_and_other_letters_stay_letters() {
        assert_eq!(merged("ft", |_| true).len(), 2);
        assert_eq!(merged("fine", |_| false).len(), 4);
        assert_eq!(merged("fine", |_| false)[0], (10, 0, 600));
    }

    #[test]
    fn a_ligature_is_not_set_across_a_joiner_or_for_other_letters() {
        let text = "f\u{200c}i";
        let mut g = fake_glyphs(text);
        g.remove(1);
        merge_presentation_ligatures(
            text,
            &mut g,
            &|c| c,
            fake_glyph,
            |_| Some(500),
            fake_kern,
            |_, _| true,
        );
        assert_eq!(g.len(), 2, "clusters 0 and 4 are not adjacent");
        let mut g = fake_glyphs("ffi");
        g[1].x_offset = -18;
        merge_presentation_ligatures(
            "ffi",
            &mut g,
            &|c| c,
            |c| fake_glyph(c).filter(|_| c.is_ascii() || c == '\u{FB01}'),
            fake_advance,
            fake_kern,
            |_, _| true,
        );
        assert_eq!(
            g.iter().map(|g| (g.gid, g.x_offset)).collect::<Vec<_>>(),
            vec![(10, 0), (21, 0)]
        );
        let mut g = fake_glyphs("FI");
        g[0].gid = 10;
        g[1].gid = 11;
        merge_presentation_ligatures(
            "FI",
            &mut g,
            &|c| c,
            fake_glyph,
            |_| Some(500),
            fake_kern,
            |_, _| true,
        );
        assert_eq!(g.len(), 2, "the text is not the letters f and i");
    }

    // ---- font-level shaping with the synthetic fixture ----------------------

    use crate::sfnt::Font;

    #[test]
    fn shaping_produces_clusters_and_advances() {
        let bytes = crate::sfnt::testing::font_with("Shape", &['H', 'e', 'l', 'o']).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let g = font
            .shape_text("Hello", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!(g.len(), 5);
        assert_eq!(
            g.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert!(g.iter().all(|g| g.x_advance > 0 && g.gid != 0));
        assert!(g.iter().all(|g| g.y_advance == 0 && !g.rtl));
    }

    #[test]
    fn mapping_keeps_clusters() {
        let bytes = crate::sfnt::testing::font_mapping(
            "Map",
            &[('a', 'a'), ('b', 'b'), ('A', 'A'), ('B', 'B')],
        )
        .unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let g = font
            .shape_text(
                "ab",
                &[],
                |c| c.to_ascii_uppercase(),
                ShapeContext::default(),
            )
            .unwrap();
        assert_eq!(g[0].gid as u32, font.glyph_for('A'));
        assert_eq!(g[1].gid as u32, font.glyph_for('B'));
        assert_eq!(g[1].cluster, 1);
    }

    /// f, i, l, m and the five presentation forms, each with a glyph of its own
    /// (mapped onto the base face's glyphs, whose advances differ: m is wide).
    const PROPORTIONAL: [(char, char); 9] = [
        ('f', 'a'),
        ('i', 'b'),
        ('l', 'c'),
        ('m', 'm'),
        ('\u{FB00}', 'd'),
        ('\u{FB01}', 'e'),
        ('\u{FB02}', 'g'),
        ('\u{FB03}', 'h'),
        ('\u{FB04}', 'k'),
    ];

    fn glyphs_in(glyphs: &[(char, char)], text: &str, language: &str) -> usize {
        let bytes = crate::sfnt::testing::font_mapping("DC Test Forms", glyphs).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        font.shape_text(
            text,
            &[],
            |c| c,
            ShapeContext {
                language: Some(language),
                ..ShapeContext::default()
            },
        )
        .unwrap()
        .len()
    }

    #[test]
    fn a_language_with_a_dotless_i_keeps_the_dot_of_fi() {
        for language in ["tr", "tr-TR", "az", "crh"] {
            assert_eq!(glyphs_in(&PROPORTIONAL, "fi", language), 2, "{language}");
            assert_eq!(glyphs_in(&PROPORTIONAL, "ffi", language), 2, "{language}");
            assert_eq!(glyphs_in(&PROPORTIONAL, "fl", language), 1, "{language}");
        }
        assert_eq!(glyphs_in(&PROPORTIONAL, "fi", "en-US"), 1);
        assert_eq!(glyphs_in(&PROPORTIONAL, "ffi", "en-US"), 1);
        assert_eq!(glyphs_in(&PROPORTIONAL, "office", "en-US"), 4);
    }

    #[test]
    fn a_monospaced_font_keeps_a_column_for_each_letter() {
        let monospaced = PROPORTIONAL.map(|(c, _)| (c, 'a'));
        for text in ["ff", "fi", "fl", "ffi", "ffl"] {
            assert_eq!(glyphs_in(&monospaced, text, "en-US"), text.len(), "{text}");
            assert_eq!(glyphs_in(&PROPORTIONAL, text, "en-US"), 1, "{text}");
        }
    }

    #[test]
    fn a_font_without_liga_gets_the_presentation_ligature_fallback() {
        // The fixture has no GSUB: one glyph per letter, then fi becomes U+FB01's
        // glyph and ffi U+FB03's; -liga turns the fallback off.
        let bytes = crate::sfnt::testing::font_mapping("DC Test Forms", &PROPORTIONAL).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let g = font
            .shape_text("office", &[], |c| c, ShapeContext::default())
            .unwrap();
        let gids: Vec<u16> = g.iter().map(|g| g.gid).collect();
        assert_eq!(gids.len(), 4);
        // o, ffi (U+FB03's glyph), c, e.
        assert_eq!(gids[1], font.glyph_for('\u{FB03}') as u16);
        assert_eq!(
            g.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 1, 4, 5]
        );
        let off = font
            .shape_text(
                "ffi",
                &[feature("-liga").unwrap()],
                |c| c,
                ShapeContext::default(),
            )
            .unwrap();
        assert_eq!(off.len(), 3);
        assert_eq!(off[0].gid, font.glyph_for('f') as u16);
    }

    fn font_gid(c: char) -> u16 {
        (1 + (c as u32 - 0x20)) as u16
    }

    #[test]
    fn vertical_shaping_reads_vmtx_through_the_fixture() {
        let base =
            crate::sfnt::testing::font_mapping("Vertical", &[('X', 'X'), ('O', 'O')]).unwrap();
        let o_gid = font_gid('O');
        let bytes =
            crate::sfnt::testing::with_vmtx(&base, (1000, 120), &[(o_gid, 1024, 100)]).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let v = font
            .shape_text_vertical("XO", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(
            v.iter()
                .map(|g| (g.cluster, g.x_advance, g.y_advance, g.x_offset, g.y_offset))
                .collect::<Vec<_>>(),
            vec![(0, 0, -1000, 0, 0), (1, 0, -1024, 0, 0)]
        );
        // A font without vmtx advances one em down the line.
        let plain = crate::sfnt::testing::font_with("No Vmtx", &['X']).unwrap();
        let font = Font::from_bytes(&plain).unwrap();
        let v = font
            .shape_text_vertical("X", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!((v[0].x_advance, v[0].y_advance), (0, -1000));
    }

    #[test]
    fn combining_marks_share_or_split_clusters() {
        let bytes =
            crate::sfnt::testing::font_mapping("Marks", &[('a', 'a'), ('\u{0301}', 'b')]).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let combined = font
            .shape_text("a\u{0301}", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!(
            combined.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 0]
        );
        let split = font
            .shape_text(
                "a\u{0301}",
                &[],
                |c| c,
                ShapeContext {
                    split_marks: true,
                    ..ShapeContext::default()
                },
            )
            .unwrap();
        assert_eq!(
            split.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn safe_tatweel_before_marks_joining_positions() {
        let bytes =
            crate::sfnt::testing::font_mapping("Arabic", &[('ب', 'b'), ('ـ', 'c')]).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        let glyphs = font
            .shape_text("بب", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!(glyphs.len(), 2);
        // Between the two letters a tatweel can be inserted; not before the
        // first letter of the run.
        assert!(!glyphs[0].safe_tatweel_before);
        assert!(glyphs[1].safe_tatweel_before);
        // A non-joining neighbour is not an insertion point.
        let glyphs = font
            .shape_text("اب", &[], |c| c, ShapeContext::default())
            .unwrap();
        assert_eq!(glyphs.len(), 2);
        assert!(glyphs.iter().all(|g| !g.safe_tatweel_before));
    }
}
