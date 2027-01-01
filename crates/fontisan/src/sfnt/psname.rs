//! The PostScript name of a variable font's named instance (Adobe TN #5902).
//!
//! `name` ID 6 names the font's **default** instance, so every instance of a
//! variable font embeds under the same name: all the weights of Noto Sans KR
//! went into a PDF as `NotoSansKR-Thin`. The outlines were right; only the
//! name was wrong.
//!
//! Adapted from DesignCraft `crates/fonts/src/psname.rs` (commit f141dd47).
//! Copyright (c) 2026 ArtCraft Team and the DesignCraft contributors, licensed
//! under MIT; see `NOTICE`.

use super::font::Font;
use super::tables::{Name, NameRecord};
use super::variations::{Fvar, FvarAxis, FvarInstance};

/// Longest PostScript name `name` ID 6 may carry (OpenType), which is where
/// this name goes.
///
/// TN #5902 works to 127 characters and prescribes a "last resort" name past
/// that; the shorter limit here is the one that matters for a name written
/// into the font's own `name` table.
const MAX_LEN: usize = 63;

/// Axis values count as the same instance within this much (user units).
const AXIS_EPSILON: f32 = 1e-4;

/// Characters a shortened name's readable `prefix-subfamily` gets, the rest
/// going to the digest and the hyphen before it.
const VISIBLE: usize = MAX_LEN - DIGEST_LEN - 1;

/// A shortened name keeps at least this much of the prefix, so it still says
/// which family it is.
const PREFIX_MIN: usize = 8;

/// Hex characters the last-resort digest takes.
const DIGEST_LEN: usize = 8;

/// The `fvar` axis tag as its four bytes (the `FvarAxis::tag` string maps each
/// byte to one `char`).
fn axis_tag(axis: &FvarAxis) -> [u8; 4] {
    let mut tag = [b' '; 4];
    for (slot, c) in tag.iter_mut().zip(axis.tag.chars()) {
        *slot = (u32::from(c) & 0xFF) as u8;
    }
    tag
}

fn fixed_to_f32(raw: i32) -> f32 {
    raw as f32 / 65536.0
}

/// The value of `axis` at `coords` (its default when absent), inside the axis.
/// Compared, not `clamp`ed -- `fvar` is font data, and `f32::clamp` panics on a
/// range whose minimum is past its maximum.
fn effective(axis: &FvarAxis, coords: &[([u8; 4], f32)]) -> f32 {
    let tag = axis_tag(axis);
    let default = fixed_to_f32(axis.default_value_raw);
    let asked = coords
        .iter()
        .find(|(t, _)| *t == tag)
        .map_or(default, |(_, v)| *v);
    let (min, max) = (
        fixed_to_f32(axis.min_value_raw),
        fixed_to_f32(axis.max_value_raw),
    );
    if asked < min {
        min
    } else if asked > max {
        max
    } else {
        asked
    }
}

/// A user coordinate as `fvar`'s 16.16 fixed point. A value past `i32`
/// saturates and NaN is 0, as `as` does; neither reaches here from a font that
/// parsed.
fn to_fixed(v: f32) -> i32 {
    (f64::from(v) * 65536.0).round() as i32
}

/// The shortest decimal that reads back as the 16.16 value `v` (TN #5902 and
/// its appendix): no trailing zeroes, no decimal point for a whole number, `0`
/// for zero and no `+`. A value under one keeps the `0` before its point
/// (`0.5`), the zero the integer part needs, not padding.
fn fixed_decimal(v: i32) -> String {
    let x = f64::from(v) / 65536.0;
    // Sixteen fractional bits need at most six decimal places to come back exactly.
    for places in 0..=6 {
        let s = format!("{x:.places$}");
        let back = s.parse::<f64>().map(|b| (b * 65536.0).round() as i64);
        if back == Ok(i64::from(v)) {
            let s = if s.contains('.') {
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            } else {
                s
            };
            return if s == "-0" { "0".into() } else { s };
        }
    }
    format!("{x}")
}

/// FNV-1a over the whole `prefix-subfamily`, so two names that agree as far as
/// the limit still differ. Not a security property -- only that two different
/// strings rarely collide.
fn digest(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// The characters a PostScript name may hold: printable ASCII except the
/// delimiters `[](){}<>/%` and space (OpenType `name` ID 6). Used for a name
/// the font supplies itself.
fn legal(s: &str) -> String {
    s.chars()
        .filter(|c| {
            c.is_ascii_graphic()
                && !matches!(c, '[' | ']' | '(' | ')' | '{' | '}' | '<' | '>' | '/' | '%')
        })
        .collect()
}

/// ASCII letters and digits of `s`, which is what a PostScript name may hold
/// when built from family and subfamily parts.
fn keep(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).collect()
}

/// `s` at most [`MAX_LEN`] characters, cut on a character boundary (the name
/// is ASCII here, so this is a byte cut, but the font's own string need not
/// have been).
fn truncate(s: String) -> String {
    match s.char_indices().nth(MAX_LEN) {
        Some((at, _)) => s[..at].to_string(),
        None => s,
    }
}

/// `prefix-subfamily`, or, when that is past [`MAX_LEN`], both halves
/// shortened with a digest of the whole after them.
///
/// Both halves matter. The subfamily is what tells two instances of one family
/// apart, so cutting its end lets `Thin` and `Thin Italic` meet; the prefix is
/// what tells two families apart, so cutting *its* end lets `FamilyOne` and
/// `FamilyTwo` meet. Neither can be shortened on its own and stay unique, so a
/// name that does not fit keeps a readable piece of each and ends in a digest
/// of `prefix-subfamily` entire -- the shape TN #5902 prescribes as a "last
/// resort" name for an instance that cannot be named inside the limit.
fn join(prefix: &str, subfamily: &str) -> String {
    let whole = format!("{prefix}-{subfamily}");
    if whole.chars().count() <= MAX_LEN {
        return whole;
    }
    let sub_room = (VISIBLE - PREFIX_MIN - 1).min(subfamily.chars().count());
    let short_prefix: String = prefix.chars().take(VISIBLE - 1 - sub_room).collect();
    let short_subfamily: String = subfamily.chars().take(sub_room).collect();
    format!("{short_prefix}-{short_subfamily}-{:08x}", digest(&whole))
}

/// A `name` table string, preferring the US English Windows record a PDF
/// reader looks at (then Macintosh English, then Windows, Macintosh, any).
fn string(name: &Name, id: u16) -> Option<String> {
    let records = &name.records;
    let pick = |platform: Option<u16>, language: Option<u16>| -> Option<&NameRecord> {
        records.iter().find(|r| {
            r.name_id == id
                && platform.is_none_or(|p| r.platform_id == p)
                && language.is_none_or(|l| r.language_id == l)
        })
    };
    let record = pick(Some(3), Some(0x0409))
        .or_else(|| pick(Some(1), Some(0)))
        .or_else(|| pick(Some(3), None))
        .or_else(|| pick(Some(1), None))
        .or_else(|| records.iter().find(|r| r.name_id == id))?;
    let text = name.decode(record)?;
    (!text.trim().is_empty()).then_some(text)
}

/// TN #5902's family prefix: `name` ID 25, else the typographic family (ID 16),
/// else the family (ID 1), keeping ASCII letters and digits.
fn family_prefix(name: &Name) -> Option<String> {
    [25, 16, 1]
        .into_iter()
        .find_map(|id| string(name, id).map(|s| keep(&s)).filter(|s| !s.is_empty()))
}

/// TN #5902's name for a point no named instance covers: the family prefix,
/// then `_<value><tag>` for each axis away from its default, in `fvar` order
/// -- `AndreVar_900wght_5.5wdth`. Axes at their default are left out.
fn arbitrary_instance_name(fvar: &Fvar, name: &Name, coords: &[([u8; 4], f32)]) -> Option<String> {
    if fvar.axes.is_empty() {
        return None;
    }
    let prefix = family_prefix(name)?;
    let mut out = prefix.clone();
    for axis in &fvar.axes {
        let value = effective(axis, coords);
        let fixed = to_fixed(value);
        if fixed == to_fixed(fixed_to_f32(axis.default_value_raw)) {
            continue;
        }
        out.push('_');
        out.push_str(&fixed_decimal(fixed));
        // Trailing spaces are dropped from a tag (`ital`, `wd  `); anything
        // else not a letter or digit cannot be in the name either.
        out.push_str(&keep(&axis.tag));
    }
    if out == prefix {
        return string(name, 6)
            .map(|s| truncate(legal(&s)))
            .filter(|s| !s.is_empty());
    }
    if out.chars().count() <= MAX_LEN {
        return Some(out);
    }
    // TN #5902's last resort: the prefix, `-`, an identifier for this
    // instance, and `...`.
    let id = format!("{:08X}", digest(&out));
    let room = MAX_LEN - 1 - id.len() - 3;
    Some(format!(
        "{}-{id}...",
        prefix.chars().take(room).collect::<String>()
    ))
}

fn matches_instance(
    axes: &[FvarAxis],
    inst: &FvarInstance,
    coords: &[([u8; 4], f32)],
    tolerance: f32,
) -> bool {
    axes.iter()
        .zip(inst.coordinates_raw.iter())
        .all(|(axis, raw)| {
            let want = fixed_to_f32(*raw);
            (effective(axis, coords) - want).abs() <= tolerance
        })
}

/// The PostScript name for the instance of `font` at `coords`, or `None` for a
/// static font; the default point gets the file's `name` ID 6.
///
/// TN #5902: a named instance's own `postScriptNameID` wins; otherwise the
/// name is the family prefix (`name` ID 25, else the typographic family, else
/// the family -- OpenType reads a missing ID 16 as ID 1) joined to the
/// instance's subfamily with a hyphen, keeping only ASCII letters and digits.
/// A point no named instance covers is named by its axis values
/// ([`arbitrary_instance_name`]). No more than 63 characters either way, the
/// limit of the `name` ID 6 this goes into, where the note allows 127.
pub fn instance_postscript_name(font: &Font<'_>, coords: &[([u8; 4], f32)]) -> Option<String> {
    let fvar = font.fvar().ok().flatten()?;
    let name = font.name().ok().flatten()?;
    if fvar.axes.is_empty() {
        return None;
    }
    let instance = fvar
        .instances
        .iter()
        .find(|ni| matches_instance(&fvar.axes, ni, coords, 0.0))
        .or_else(|| {
            fvar.instances
                .iter()
                .find(|ni| matches_instance(&fvar.axes, ni, coords, AXIS_EPSILON))
        });
    let Some(instance) = instance else {
        return arbitrary_instance_name(&fvar, &name, coords);
    };
    // `fvar` writes 0xFFFF for "no PostScript name" (0 is the copyright notice's id).
    if let Some(id) = instance.postscript_name_id.filter(|id| *id != 0xFFFF) {
        if let Some(found) = string(&name, id) {
            // The font names this instance itself: use the name as it stands,
            // dropping only characters a PostScript name cannot hold.
            let kept = legal(&found);
            if !kept.is_empty() {
                return Some(truncate(kept));
            }
        }
    }
    let prefix = family_prefix(&name)?;
    let subfamily = string(&name, instance.name_id)
        .map(|s| keep(&s))
        .filter(|s| !s.is_empty())?;
    Some(join(&prefix, &subfamily))
}

impl Font<'_> {
    /// The PostScript name of the font's instance at `coords` (Adobe TN #5902):
    /// a named instance's name or one built from the axis values. `None` for a
    /// static font; the default point gets the file's `name` ID 6.
    pub fn instance_postscript_name(&self, coords: &[([u8; 4], f32)]) -> Option<String> {
        instance_postscript_name(self, coords)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{font_with_names, with_fvar};

    /// A variable font named like Noto Sans KR: a `wght` axis and four named
    /// instances, with the family prefix in name ID 25.
    fn variable(entries: &[(u16, &str)], instances: &[(u16, Option<u16>, Vec<f32>)]) -> Vec<u8> {
        let base = font_with_names(entries, &['A']).expect("a font with these names");
        with_fvar(&base, &[(*b"wght", 100.0, 100.0, 900.0, 256)], instances).expect("an fvar")
    }

    fn at(font: &[u8], weight: f32) -> Option<String> {
        let f = Font::from_bytes(font).expect("the fixture parses");
        f.instance_postscript_name(&[(*b"wght", weight)])
    }

    #[test]
    fn each_named_instance_has_its_own_postscript_name() {
        let font = variable(
            &[
                (1, "Noto Sans KR"),
                (6, "NotoSansKR-Thin"),
                (25, "NotoSansKR"),
                (257, "Thin"),
                (258, "Regular"),
                (259, "Bold"),
                (260, "Black"),
            ],
            &[
                (257, None, vec![100.0]),
                (258, None, vec![400.0]),
                (259, None, vec![700.0]),
                (260, None, vec![900.0]),
            ],
        );
        assert_eq!(at(&font, 100.0).as_deref(), Some("NotoSansKR-Thin"));
        assert_eq!(at(&font, 400.0).as_deref(), Some("NotoSansKR-Regular"));
        assert_eq!(at(&font, 700.0).as_deref(), Some("NotoSansKR-Bold"));
        assert_eq!(at(&font, 900.0).as_deref(), Some("NotoSansKR-Black"));
        assert_eq!(at(&font, 550.0).as_deref(), Some("NotoSansKR_550wght"));
    }

    #[test]
    fn an_instances_own_postscript_name_is_used_as_it_stands() {
        let font = variable(
            &[
                (1, "Pretendard Variable"),
                (6, "PretendardVariable-Regular"),
                (25, "PretendardVariable"),
                (257, "Bold"),
                (300, "Pretendard-Heavy"),
            ],
            &[(257, Some(300), vec![700.0])],
        );
        assert_eq!(at(&font, 700.0).as_deref(), Some("Pretendard-Heavy"));
        let odd = variable(
            &[
                (1, "Fixture"),
                (25, "Fixture"),
                (257, "Bold"),
                (300, "Fix (ture)/Bold+2_x"),
            ],
            &[(257, Some(300), vec![700.0])],
        );
        assert_eq!(at(&odd, 700.0).as_deref(), Some("FixtureBold+2_x"));
    }

    #[test]
    fn a_long_name_keeps_the_subfamily_that_tells_instances_apart() {
        let long_prefix = "P".repeat(70);
        let font = variable(
            &[
                (1, "Fixture"),
                (25, &long_prefix),
                (257, "CondensedExtraBoldItalic"),
                (258, "CondensedExtraBoldOblique"),
            ],
            &[(257, None, vec![700.0]), (258, None, vec![800.0])],
        );
        let (a, b) = (
            at(&font, 700.0).expect("a name"),
            at(&font, 800.0).expect("a name"),
        );
        assert!(
            a.len() <= MAX_LEN && b.len() <= MAX_LEN,
            "within the limit: {a}, {b}"
        );
        assert!(
            a.contains("-CondensedExtraBoldItalic-"),
            "the subfamily survives: {a}"
        );
        assert!(
            b.contains("-CondensedExtraBoldOblique-"),
            "the subfamily survives: {b}"
        );
        assert!(a.starts_with(&long_prefix[..8]) && b.starts_with(&long_prefix[..8]));
        assert_ne!(a, b);
    }

    #[test]
    fn the_english_record_is_preferred() {
        let base = crate::sfnt::testing::font_with("Fixture", &['A']).unwrap();
        let named = crate::sfnt::testing::with_names(
            &base,
            &[
                (3, 1, 0x0411, 1, "Fixture"),
                (3, 1, 0x0409, 1, "Fixture"),
                (3, 1, 0x0409, 25, "Fixture"),
                (3, 1, 0x0411, 257, "\u{592A}\u{5B57}"),
                (3, 1, 0x0409, 257, "Bold"),
            ],
        )
        .unwrap();
        let font = with_fvar(
            &named,
            &[(*b"wght", 100.0, 100.0, 900.0, 256)],
            &[(257, None, vec![700.0])],
        )
        .unwrap();
        let f = Font::from_bytes(&font).unwrap();
        assert_eq!(
            f.instance_postscript_name(&[(*b"wght", 700.0)]).as_deref(),
            Some("Fixture-Bold")
        );
    }

    #[test]
    fn an_instance_without_its_own_name_falls_back_to_the_generated_one() {
        let font = variable(
            &[
                (0, "Copyright 2026 Nobody"),
                (1, "Fixture"),
                (25, "Fixture"),
                (257, "Bold"),
                (258, "Black"),
                (300, "Fixture-TheBold"),
            ],
            &[
                (257, Some(300), vec![700.0]),
                (258, Some(0xFFFF), vec![900.0]),
            ],
        );
        assert_eq!(at(&font, 700.0).as_deref(), Some("Fixture-TheBold"));
        assert_eq!(at(&font, 900.0).as_deref(), Some("Fixture-Black"));
    }

    #[test]
    fn the_prefix_falls_back_and_the_name_is_sanitised() {
        let typographic = variable(
            &[(1, "Fixture"), (16, "Fixture Display"), (257, "Semi Bold")],
            &[(257, None, vec![600.0])],
        );
        assert_eq!(
            at(&typographic, 600.0).as_deref(),
            Some("FixtureDisplay-SemiBold")
        );
        let family_only = variable(
            &[(1, "Fixture (Beta)"), (257, "Extra Light")],
            &[(257, None, vec![200.0])],
        );
        assert_eq!(
            at(&family_only, 200.0).as_deref(),
            Some("FixtureBeta-ExtraLight")
        );
    }

    #[test]
    fn a_name_stays_within_the_limit() {
        let long = "L".repeat(80);
        let font = variable(
            &[(1, "Fixture"), (25, &long), (257, "Regular")],
            &[(257, None, vec![400.0])],
        );
        let name = at(&font, 400.0).expect("a name");
        assert!(name.len() <= MAX_LEN, "within the limit: {name}");
        assert!(name.contains("-Regular-"), "the subfamily is kept: {name}");
        assert!(name.starts_with(&long[..8]));
    }

    #[test]
    fn a_static_font_has_no_instance_name() {
        let base = font_with_names(&[(1, "Fixture"), (6, "Fixture-Regular")], &['A']).unwrap();
        let f = Font::from_bytes(&base).unwrap();
        assert_eq!(f.instance_postscript_name(&[]), None);
    }

    #[test]
    fn two_instances_closer_than_the_tolerance_keep_their_own_names() {
        let step = 1.0 / 65536.0;
        let base = font_with_names(
            &[
                (1, "Test"),
                (6, "Test-Regular"),
                (25, "Test"),
                (257, "Regular"),
                (258, "RegularPlus"),
            ],
            &['A'],
        )
        .expect("a font with these names");
        let font = with_fvar(
            &base,
            &[(*b"slnt", 0.0, 1.0, 2.0, 256)],
            &[(257, None, vec![1.0]), (258, None, vec![1.0 + step])],
        )
        .expect("an fvar");
        let slnt = |font: &[u8], v: f32| {
            let f = Font::from_bytes(font).expect("the fixture parses");
            f.instance_postscript_name(&[(*b"slnt", v)])
        };
        assert_ne!(1.0f32, 1.0 + step);
        assert_eq!(slnt(&font, 1.0).as_deref(), Some("Test-Regular"));
        assert_eq!(slnt(&font, 1.0 + step).as_deref(), Some("Test-RegularPlus"));
        assert_eq!(
            slnt(&font, 1.0 + step / 2.0).as_deref(),
            Some("Test-Regular")
        );
    }

    #[test]
    fn two_names_that_agree_as_far_as_the_limit_still_differ() {
        let head = "A".repeat(61);
        let (a, b) = (
            join("Family", &format!("{head}B")),
            join("Family", &format!("{head}C")),
        );
        assert_ne!(a, b);
        for len in [60, 62] {
            let sub = "A".repeat(len);
            let (one, two) = (join("FamilyOne", &sub), join("FamilyTwo", &sub));
            assert_ne!(one, two, "subfamily of {len}: {one} and {two}");
        }
        let long = "P".repeat(80);
        let (p, q) = (
            join(&format!("{long}A"), "Thin"),
            join(&format!("{long}B"), "Thin"),
        );
        assert_ne!(p, q);
        for name in [a, b, p, q, join("FamilyOne", &"A".repeat(62))] {
            assert!(
                name.chars().count() <= MAX_LEN,
                "{} characters: {name}",
                name.chars().count()
            );
            assert_eq!(legal(&name), name);
        }
        assert_eq!(join("NotoSansKR", "Thin"), "NotoSansKR-Thin");
        let exact = join("Family", &"A".repeat(MAX_LEN - "Family-".len()));
        assert_eq!(exact.chars().count(), MAX_LEN);
        assert!(exact.starts_with("Family-") && exact.ends_with('A'));
    }

    #[test]
    fn a_point_no_instance_names_is_named_by_its_axis_values() {
        let base =
            crate::sfnt::testing::font_with_names(&[(1, "Andre Var"), (16, "Andre Var")], &['A'])
                .expect("a font with these names");
        let font = with_fvar(
            &base,
            &[
                (*b"wght", -10.0, 400.0, 1000.0, 256),
                (*b"wdth", -10.0, 100.0, 200.0, 257),
            ],
            &[],
        )
        .expect("an fvar");
        let f = Font::from_bytes(&font).expect("the fixture parses");
        let name = |wght: f32, wdth: f32| {
            f.instance_postscript_name(&[(*b"wght", wght), (*b"wdth", wdth)])
        };
        assert_eq!(
            name(900.0, 5.5).as_deref(),
            Some("AndreVar_900wght_5.5wdth")
        );
        assert_eq!(
            name(-2.9, -1.4).as_deref(),
            Some("AndreVar_-2.9wght_-1.4wdth")
        );
        assert_eq!(name(900.0, 100.0).as_deref(), Some("AndreVar_900wght"));
        assert_eq!(name(400.0, 100.0), None);
        assert_eq!(name(5000.0, 100.0).as_deref(), Some("AndreVar_1000wght"));
        assert_eq!(
            f.instance_postscript_name(&[(*b"wdth", 150.0)]).as_deref(),
            Some("AndreVar_150wdth")
        );
        assert_eq!(fixed_decimal(0), "0");
        assert_eq!(fixed_decimal(to_fixed(0.5)), "0.5");
        assert_eq!(fixed_decimal(to_fixed(-2.9)), "-2.9");
        assert_eq!(fixed_decimal(1), "0.00002");
        assert_eq!(fixed_decimal(to_fixed(100.0)), "100");
        for v in [
            1,
            -1,
            3,
            32768,
            65535,
            65537,
            -190054,
            0x7fff_ffff,
            -0x7fff_ffff,
        ] {
            let s = fixed_decimal(v);
            assert_eq!(
                (s.parse::<f64>().unwrap() * 65536.0).round() as i64,
                i64::from(v),
                "{v} came back from {s}"
            );
            assert!(
                !s.ends_with('0') || !s.contains('.'),
                "no trailing zero: {s}"
            );
        }
    }

    #[test]
    fn a_point_too_long_to_describe_gets_the_last_resort_name() {
        let tags: Vec<[u8; 4]> = (0..12u8)
            .map(|i| [b'a', b'x', b'0' + i / 10, b'0' + i % 10])
            .collect();
        let axes: Vec<_> = tags.iter().map(|t| (*t, 0.0, 0.0, 1000.0, 256)).collect();
        let base =
            crate::sfnt::testing::font_with_names(&[(16, "Andre Var"), (25, "AndreVar")], &['A'])
                .expect("names");
        let font = with_fvar(&base, &axes, &[]).expect("an fvar");
        let f = Font::from_bytes(&font).expect("the fixture parses");
        let point = |v: f32| {
            f.instance_postscript_name(&tags.iter().map(|t| (*t, v)).collect::<Vec<_>>())
                .expect("a name")
        };
        let (a, b) = (point(123.25), point(456.5));
        for n in [&a, &b] {
            assert!(
                n.starts_with("AndreVar-") && n.ends_with("..."),
                "the last resort's shape: {n}"
            );
            assert!(n.chars().count() <= MAX_LEN);
            assert_eq!(legal(n), *n);
        }
        assert_ne!(a, b);
    }

    #[test]
    fn a_malformed_axis_range_does_not_panic() {
        let base = crate::sfnt::testing::font_with_names(&[(16, "Odd")], &['A']).expect("names");
        let font = with_fvar(&base, &[(*b"wght", 900.0, 400.0, 100.0, 256)], &[]).expect("an fvar");
        let f = Font::from_bytes(&font).expect("the fixture parses");
        let _ = f.instance_postscript_name(&[(*b"wght", 550.0)]);
        let _ = f.instance_postscript_name(&[(*b"wght", f32::NAN)]);
    }
}
