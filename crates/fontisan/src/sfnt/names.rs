//! Face name facts and name-normalisation helpers.
//!
//! Typographic over legacy names (name IDs 16/17 over 1/2), WWS names (21/22),
//! localized family and style aliases, legacy family-split detection, and the
//! normalisation / trait inference helpers fontists use to match style names.
//!
//! Adapted from DesignCraft `crates/fonts` (`fontdb/names.rs`, `fontdb/face.rs`,
//! commit f141dd47). Copyright (c) 2026 ArtCraft Team and the DesignCraft
//! contributors, licensed under MIT; see `NOTICE`.

use super::font::Font;
use super::tables::{Name, NameRecord};

/// `name` ID 1: Family Name (legacy / RIBBI family).
pub const FAMILY_NAME: u16 = 1;
/// `name` ID 2: Subfamily Name (legacy / RIBBI subfamily).
pub const SUBFAMILY_NAME: u16 = 2;
/// `name` ID 4: Full Font Name.
pub const FULL_NAME: u16 = 4;
/// `name` ID 6: PostScript Name.
pub const POSTSCRIPT_NAME: u16 = 6;
/// `name` ID 16: Typographic Family Name.
pub const TYPOGRAPHIC_FAMILY_NAME: u16 = 16;
/// `name` ID 17: Typographic Subfamily Name.
pub const TYPOGRAPHIC_SUBFAMILY_NAME: u16 = 17;
/// `name` ID 21: WWS Family Name.
pub const WWS_FAMILY_NAME: u16 = 21;
/// `name` ID 22: WWS Subfamily Name.
pub const WWS_SUBFAMILY_NAME: u16 = 22;
/// `name` ID 25: Variations PostScript Name Prefix.
pub const VARIATIONS_POSTSCRIPT_NAME_PREFIX: u16 = 25;

/// Characters kept of one decoded name: a name record can be 64 KB, and a font has
/// many of them. A real family or style name is far shorter.
pub const MAX_NAME_CHARS: usize = 256;

/// Most records examined for one name id (a hostile name table may list thousands).
const MAX_RECORDS: usize = 256;

/// `name` capped at [`MAX_NAME_CHARS`] characters.
fn capped(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().take(MAX_NAME_CHARS) {
        out.push(c);
    }
    out
}

/// Does this record's language rank as English (US) for [`Name::english_or_first`]?
fn language_rank(r: &NameRecord) -> u8 {
    // skrifa's `english_or_first`: "en-US" wins outright; "en" (Macintosh
    // English) comes next; then a record with no language (Unicode platform);
    // then the first record seen.
    let tag = read_fonts::tables::name::language_id_to_bcp47(r.platform_id, r.language_id);
    match tag {
        Some("en-US") => 3,
        Some("en") => 2,
        None if r.platform_id == 0 => 1,
        None => 0,
        _ => 0,
    }
}

impl Name {
    /// The best record for `id` by skrifa's `english_or_first` ranking, if any.
    fn best_record(&self, id: u16) -> Option<NameRecord> {
        let mut best: Option<(u8, NameRecord)> = None;
        let mut seen = 0usize;
        for r in &self.records {
            if r.name_id != id {
                continue;
            }
            if seen >= MAX_RECORDS {
                break;
            }
            seen += 1;
            let rank = language_rank(r);
            if rank == 3 {
                return Some(*r);
            }
            if best.is_none_or(|(best_rank, _)| rank > best_rank) {
                best = Some((rank, *r));
            }
        }
        best.map(|(_, r)| r)
    }

    /// The decoded (and capped) records for `id`, in record order, whether or
    /// not their language is English; undecodable records are left out.
    pub fn localized_strings(&self, id: u16) -> Vec<String> {
        let mut out = Vec::new();
        for r in self
            .records
            .iter()
            .filter(|r| r.name_id == id)
            .take(MAX_RECORDS)
        {
            if let Some(s) = self.decode(r) {
                out.push(capped(&s));
            }
        }
        out
    }

    /// The English (US first) or first record's string for `id`, capped at
    /// [`MAX_NAME_CHARS`] characters. An empty string is returned as `Some`
    /// here and filtered by [`Name::name`].
    pub fn english_or_first(&self, id: u16) -> Option<String> {
        let record = self.best_record(id)?;
        self.decode(&record).map(|s| capped(&s))
    }

    /// The first of `ids` that has a non-empty English-or-first string
    /// (`font.localized_strings(id).english_or_first()` in DesignCraft).
    pub fn name(&self, ids: &[u16]) -> Option<String> {
        ids.iter()
            .find_map(|&id| self.english_or_first(id).filter(|s| !s.is_empty()))
    }

    /// Every localized (non-whitespace) string for `ids`, capped, sorted and
    /// deduplicated; at most 256 records are examined.
    pub fn aliases(&self, ids: &[u16]) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut seen = 0usize;
        'outer: for &id in ids {
            for r in self.records.iter().filter(|r| r.name_id == id) {
                if seen >= MAX_RECORDS {
                    break 'outer;
                }
                seen += 1;
                if let Some(s) = self.decode(r) {
                    let s = capped(&s);
                    if !s.chars().all(char::is_whitespace) {
                        names.push(s);
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Only discard legacy style aliases when comparable family names disagree.
    /// Missing translations cannot establish that the name IDs describe
    /// different families: a legacy family (ID 1) and the typographic family
    /// (ID 16) are compared per language, and a language present in both that
    /// disagrees marks a split. Translations for languages the other family
    /// name lacks never establish one.
    pub fn legacy_family_differs(&self) -> bool {
        /// The language a record's string is in, for comparing two families.
        fn language(r: &NameRecord) -> Option<&'static str> {
            read_fonts::tables::name::language_id_to_bcp47(r.platform_id, r.language_id)
        }
        let legacy: Vec<(Option<&'static str>, String)> = self
            .records
            .iter()
            .filter(|r| r.name_id == FAMILY_NAME)
            .take(MAX_RECORDS)
            .filter_map(|r| {
                let value = self.decode(r).map(|s| capped(&s))?;
                (!value.trim().is_empty()).then(|| (language(r), value))
            })
            .collect();
        for r in self
            .records
            .iter()
            .filter(|r| r.name_id == TYPOGRAPHIC_FAMILY_NAME)
            .take(MAX_RECORDS)
        {
            let Some(value) = self.decode(r).map(|s| capped(&s)) else {
                continue;
            };
            if value.trim().is_empty() {
                continue;
            }
            let mut comparable = legacy
                .iter()
                .filter(|(lang, _)| *lang == language(r))
                .peekable();
            // Alternate records for this language may match, but a translation
            // for a different language cannot override a demonstrated split.
            if comparable.peek().is_some()
                && !comparable.any(|(_, legacy_value)| value.eq_ignore_ascii_case(legacy_value))
            {
                return true;
            }
        }
        false
    }

    /// WWS family and style names (name IDs 21 and 22), only when the WWS
    /// family exists and differs from `family` / `style`. A missing WWS
    /// subfamily defaults to "Regular".
    pub fn wws_names(&self, family: &str, style: &str) -> Option<(String, String)> {
        let wf = self.name(&[WWS_FAMILY_NAME])?;
        let ws = self
            .name(&[WWS_SUBFAMILY_NAME])
            .unwrap_or_else(|| "Regular".into());
        (!wf.eq_ignore_ascii_case(family) || !ws.eq_ignore_ascii_case(style)).then_some((wf, ws))
    }

    /// The face's name facts, or `None` without a family name.
    pub fn face_names(&self) -> Option<FaceNames> {
        let family = self.name(&[TYPOGRAPHIC_FAMILY_NAME, FAMILY_NAME])?;
        let style = self
            .name(&[TYPOGRAPHIC_SUBFAMILY_NAME, SUBFAMILY_NAME])
            .unwrap_or_else(|| "Regular".into());
        let legacy_family_split = self.legacy_family_differs();
        let has_typographic_subfamily = self.name(&[TYPOGRAPHIC_SUBFAMILY_NAME]).is_some();
        // A legacy subfamily (name ID 2) names the face within its RIBBI family
        // (ID 1). When that family isn't the typographic one, its "Regular" is no
        // style of this family: a document asking for a Regular the family lacks
        // must see it missing.
        let style_ids: &[u16] = if legacy_family_split && has_typographic_subfamily {
            &[TYPOGRAPHIC_SUBFAMILY_NAME]
        } else {
            &[TYPOGRAPHIC_SUBFAMILY_NAME, SUBFAMILY_NAME]
        };
        let wws = self.wws_names(&family, &style);
        Some(FaceNames {
            family,
            style,
            legacy_family: self.name(&[FAMILY_NAME]),
            legacy_style: self.name(&[SUBFAMILY_NAME]),
            legacy_family_split,
            wws,
            family_aliases: self.aliases(&[TYPOGRAPHIC_FAMILY_NAME, FAMILY_NAME]),
            style_aliases: self.aliases(style_ids),
            full_name: self.name(&[FULL_NAME]),
            postscript_name: self.name(&[POSTSCRIPT_NAME]),
        })
    }
}

/// A face's name facts, read from its `name` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaceNames {
    /// Typographic family (ID 16) else legacy family (ID 1), English or first.
    pub family: String,
    /// Typographic style (ID 17) else legacy style (ID 2), `"Regular"` when absent.
    pub style: String,
    /// Legacy (RIBBI) family name, ID 1, when present.
    pub legacy_family: Option<String>,
    /// Legacy (RIBBI) style name, ID 2, when present.
    pub legacy_style: Option<String>,
    /// Whether the legacy family (ID 1) and typographic family (ID 16) disagree
    /// in a language they share (a "Legacy Sans Black" in "Legacy Sans" split).
    pub legacy_family_split: bool,
    /// WWS family and style names (IDs 21/22) when they differ from `family`/`style`.
    pub wws: Option<(String, String)>,
    /// Localized family names (IDs 16 and 1), sorted and deduplicated, capped.
    pub family_aliases: Vec<String>,
    /// Localized style names (IDs 17 and 2; only 17 on a legacy family split).
    pub style_aliases: Vec<String>,
    /// Full font name (ID 4), English or first.
    pub full_name: Option<String>,
    /// PostScript name (ID 6), English or first.
    pub postscript_name: Option<String>,
}

impl Font<'_> {
    /// The face's name facts from its `name` table; `None` when it has no
    /// readable family name (or the loading mode gates the table out).
    pub fn face_names(&self) -> Option<FaceNames> {
        let name = self.name().ok().flatten()?;
        name.face_names()
    }

    /// Weight and italic of the face (see [`FaceTraits`]).
    pub fn traits(&self) -> FaceTraits {
        face_traits(self)
    }
}

/// Weight and italic of the default face: OS/2 `usWeightClass` when positive
/// (else `head.macStyle` bold, else the style name's weight), and italic from
/// OS/2 `fsSelection` italic/oblique, `head.macStyle` italic, a non-zero
/// `post` italic angle, else the style name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaceTraits {
    pub weight: u16,
    pub italic: bool,
}

impl Default for FaceTraits {
    fn default() -> Self {
        Self {
            weight: 400,
            italic: false,
        }
    }
}

/// The style traits of the face (see [`FaceTraits`]).
pub fn face_traits(font: &Font<'_>) -> FaceTraits {
    let os2 = font.os2().ok().flatten();
    let head = font.head().ok().flatten();
    let post = font.post().ok().flatten();
    let style = font.face_names().map(|n| n.style).unwrap_or_default();
    let weight = match &os2 {
        Some(t) if t.us_weight_class > 0 => t.us_weight_class,
        _ => {
            if head.as_ref().is_some_and(|h| h.mac_style & 0x0001 != 0) {
                700
            } else {
                style_weight(&style).round() as u16
            }
        }
    };
    let italic = match &os2 {
        Some(t) if (t.fs_selection & 0x0001 != 0) || (t.fs_selection & 0x0200 != 0) => true,
        _ => {
            if head.as_ref().is_some_and(|h| h.mac_style & 0x0002 != 0)
                || post.as_ref().is_some_and(|p| p.italic_angle_raw != 0)
            {
                true
            } else {
                style_italic(&style)
            }
        }
    };
    FaceTraits { weight, italic }
}

/// Normalise a style name for comparison: alphanumeric characters only,
/// lowercased (`"Semi Bold"` and `"semibold"` both become `"semibold"`).
pub fn norm(s: &str) -> String {
    norm_chars(s).collect()
}

/// [`norm`] as an iterator, without allocating a `String`.
pub fn norm_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
}

/// The named style part of a style with axis settings
/// (`Bold {wght:650}` -> `Bold`).
pub fn base_style(style: &str) -> &str {
    style.split('{').next().unwrap_or(style).trim()
}

/// Do two style names name the same face? Spacing, punctuation and case do
/// not count.
pub fn same_style(a: &str, b: &str) -> bool {
    norm(a) == norm(b)
}

/// Weight implied by a style name (400 when the name says nothing).
pub fn style_weight(style: &str) -> f32 {
    let s = norm(style);
    const TABLE: &[(&str, f32)] = &[
        ("extralight", 200.0),
        ("ultralight", 200.0),
        ("semibold", 600.0),
        ("demibold", 600.0),
        ("extrabold", 800.0),
        ("ultrabold", 800.0),
        ("hairline", 100.0),
        ("thin", 100.0),
        ("light", 300.0),
        ("medium", 500.0),
        ("bold", 700.0),
        ("black", 900.0),
        ("heavy", 900.0),
    ];
    TABLE
        .iter()
        .find(|(k, _)| s.contains(k))
        .map(|(_, w)| *w)
        .unwrap_or(400.0)
}

/// Does the style name say italic or oblique?
pub fn style_italic(style: &str) -> bool {
    let s = norm(style);
    s.contains("italic") || s.contains("oblique") || s == "it"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{font_with, with_names};

    fn names_of(font: &[u8]) -> FaceNames {
        Font::from_bytes(font).unwrap().face_names().unwrap()
    }

    #[test]
    fn decoded_names_are_capped() {
        assert_eq!(capped("Arial"), "Arial");
        let long = "é".repeat(10_000);
        assert_eq!(capped(&long).chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn style_helpers_normalise_and_infer() {
        assert_eq!(norm("Semi Bold"), "semibold");
        assert_eq!(norm("Bold Italic"), "bolditalic");
        assert_eq!(base_style("Bold {wght:650}"), "Bold");
        assert_eq!(base_style("Regular"), "Regular");
        assert!(same_style("Regular ", "regular"));
        assert!(!same_style("Regular", "Italic"));
        for (style, weight) in [
            ("ExtraLight", 200.0),
            ("UltraLight", 200.0),
            ("SemiBold", 600.0),
            ("DemiBold", 600.0),
            ("ExtraBold", 800.0),
            ("UltraBold", 800.0),
            ("Hairline", 100.0),
            ("Thin", 100.0),
            ("Light", 300.0),
            ("Medium", 500.0),
            ("Bold", 700.0),
            ("Black", 900.0),
            ("Heavy", 900.0),
            ("Regular", 400.0),
        ] {
            assert_eq!(style_weight(style), weight, "{style}");
        }
        for style in ["Italic", "Bold Italic", "Oblique", "SemiOblique"] {
            assert!(style_italic(style), "{style}");
        }
        for style in ["Regular", "Bold", "It"] {
            assert_eq!(style_italic(style), style == "It", "{style}");
        }
    }

    #[test]
    fn typographic_names_win_and_legacy_names_stay_available() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Legacy Sans"),
                (3, 1, 0x409, 2, "Regular"),
                (3, 1, 0x409, 4, "Legacy Sans Bold"),
                (3, 1, 0x409, 6, "LegacySans-Bold"),
                (3, 1, 0x409, 16, "Legacy Sans Display"),
                (3, 1, 0x409, 17, "Bold"),
            ],
        )
        .unwrap();
        let n = names_of(&font);
        assert_eq!(n.family, "Legacy Sans Display");
        assert_eq!(n.style, "Bold");
        assert_eq!(n.legacy_family.as_deref(), Some("Legacy Sans"));
        assert_eq!(n.legacy_style.as_deref(), Some("Regular"));
        assert!(n.legacy_family_split);
        assert_eq!(n.full_name.as_deref(), Some("Legacy Sans Bold"));
        assert_eq!(n.postscript_name.as_deref(), Some("LegacySans-Bold"));
        // The legacy subfamily is no alias of a split family.
        assert_eq!(n.style_aliases, vec!["Bold".to_string()]);
        assert!(n.family_aliases.contains(&"Legacy Sans".to_string()));
        assert!(
            n.family_aliases
                .contains(&"Legacy Sans Display".to_string())
        );
        assert_eq!(n.wws, None);
    }

    #[test]
    fn legacy_family_split_needs_comparable_languages() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Legacy Sans Black"),
                (3, 1, 0x804, 1, "Localized Sans"),
                (3, 1, 0x409, 2, "Regular"),
                (3, 1, 0x409, 16, "Legacy Sans"),
                (3, 1, 0x804, 16, "Localized Sans"),
                (3, 1, 0x409, 17, "Black"),
            ],
        )
        .unwrap();
        let n = names_of(&font);
        assert!(n.legacy_family_split);
        assert_eq!(n.style, "Black");
        assert_eq!(n.style_aliases, vec!["Black".to_string()]);
        // Matching translations keep the legacy style aliases as aliases.
        let same = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Legacy Sans"),
                (3, 1, 0x804, 1, "Localized Sans"),
                (3, 1, 0x804, 2, "Localized Medium"),
                (3, 1, 0x804, 16, "Localized Sans"),
                (3, 1, 0x409, 17, "Medium"),
            ],
        )
        .unwrap();
        let n = names_of(&same);
        assert!(!n.legacy_family_split);
        assert_eq!(n.family_aliases, vec!["Legacy Sans", "Localized Sans"]);
        assert_eq!(n.style_aliases, vec!["Localized Medium", "Medium"]);
    }

    #[test]
    fn localized_aliases_are_sorted_unique_and_skip_blank() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Alias Face"),
                (3, 1, 0x804, 1, "别名字体"),
                (3, 1, 0x411, 1, "エイリアス"),
                (3, 1, 0x409, 2, "Regular"),
                (3, 1, 0x804, 2, "常规"),
                (3, 1, 0x409, 17, "Regular"),
                (3, 1, 0x409, 1, "   "),
            ],
        )
        .unwrap();
        let n = names_of(&font);
        assert_eq!(n.family, "Alias Face");
        assert_eq!(n.style, "Regular");
        assert_eq!(
            n.family_aliases,
            vec![
                "Alias Face".to_string(),
                "エイリアス".to_string(),
                "别名字体".to_string()
            ]
        );
        assert_eq!(
            n.style_aliases,
            vec!["Regular".to_string(), "常规".to_string()]
        );
    }

    #[test]
    fn wws_names_only_report_a_difference() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Kepler Std"),
                (3, 1, 0x409, 2, "Light Display"),
                (3, 1, 0x409, 16, "Kepler Std"),
                (3, 1, 0x409, 17, "Light Display"),
                (3, 1, 0x409, 21, "Kepler Std Display"),
                (3, 1, 0x409, 22, "Light"),
            ],
        )
        .unwrap();
        let n = names_of(&font);
        assert_eq!(n.family, "Kepler Std");
        assert_eq!(n.style, "Light Display");
        assert_eq!(
            n.wws,
            Some(("Kepler Std Display".to_string(), "Light".to_string()))
        );
        // A WWS family equal to the typographic one is not reported.
        let equal = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x409, 1, "Same"),
                (3, 1, 0x409, 2, "Bold"),
                (3, 1, 0x409, 21, "Same"),
                (3, 1, 0x409, 22, "Bold"),
            ],
        )
        .unwrap();
        assert_eq!(names_of(&equal).wws, None);
    }

    #[test]
    fn english_or_first_prefers_united_states_english() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[
                (3, 1, 0x411, 1, "テスト"),
                (3, 1, 0x409, 1, "Fixture"),
                (1, 0, 0, 1, "Mac Fixture"),
                (1, 0, 0, 2, "Mac Regular"),
            ],
        )
        .unwrap();
        let f = Font::from_bytes(&font).unwrap();
        let name = f.name().unwrap().unwrap();
        assert_eq!(name.name(&[1]).as_deref(), Some("Fixture"));
        assert_eq!(name.name(&[2]).as_deref(), Some("Mac Regular"));
        // The first record is the fallback when no English record exists.
        let only_ja = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[(3, 1, 0x411, 1, "テスト"), (3, 1, 0x411, 2, "標準")],
        )
        .unwrap();
        let f = Font::from_bytes(&only_ja).unwrap();
        assert_eq!(f.face_names().unwrap().family, "テスト");
        assert_eq!(f.face_names().unwrap().style, "標準");
    }

    #[test]
    fn a_font_without_a_family_has_no_face_names() {
        let font = with_names(
            &font_with("Loose", &['A']).unwrap(),
            &[(3, 1, 0x409, 2, "Regular")],
        )
        .unwrap();
        let f = Font::from_bytes(&font).unwrap();
        assert!(f.face_names().is_none());
    }
}
