//! Font menu groups: the script or CJK language a font is for and its family
//! name in that language, read from the font's own data.
//!
//! Adapted from DesignCraft `crates/fonts/src/group.rs` (commit f141dd47).
//! Copyright (c) 2026 ArtCraft Team and the DesignCraft contributors, licensed
//! under MIT; see `NOTICE`. The menu label/sort policy (`FamilyInfo`,
//! `sort_for_menu`) stays in fontist; this module owns only the per-face facts.

use super::font::Font;
use super::tables::NameRecord;

/// The font menus' groups, in menu order: Western (and other scripts), then
/// Japanese, Simplified Chinese, Traditional Chinese and Korean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FontGroup {
    #[default]
    Western,
    Japanese,
    ChineseSimplified,
    ChineseTraditional,
    Korean,
}

impl FontGroup {
    /// The lowercase name used in JSON documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Western => "western",
            Self::Japanese => "japanese",
            Self::ChineseSimplified => "chinese_simplified",
            Self::ChineseTraditional => "chinese_traditional",
            Self::Korean => "korean",
        }
    }
}

/// A face's font menu group and, for a CJK group, its family name in that
/// language when it differs from the English one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupInfo {
    pub group: FontGroup,
    pub native: Option<String>,
}

/// Caps on what a (possibly damaged) font can make classification read.
const MAX_TAGS: usize = 64;
const MAX_RECORDS: usize = 512;

/// Name IDs of the family name: typographic family, then family.
const FAMILY_IDS: [u16; 2] = [16, 1];

/// Language IDs naming a group: Windows (platform 3) and Macintosh (platform 1).
pub fn group_of_language(platform: u16, language: u16) -> Option<FontGroup> {
    match (platform, language) {
        (3, 0x0411) | (1, 11) => Some(FontGroup::Japanese),
        (3, 0x0804 | 0x1004) | (1, 33) => Some(FontGroup::ChineseSimplified),
        (3, 0x0404 | 0x0C04 | 0x1404) | (1, 19) => Some(FontGroup::ChineseTraditional),
        (3, 0x0412) | (1, 23) => Some(FontGroup::Korean),
        _ => None,
    }
}

/// The group of a `meta` script and language tag (`Jpan`, `ja`, `zh-Hant`,
/// `ko-Kore`, …).
pub fn group_of_tag(tag: &str) -> Option<FontGroup> {
    let tag = tag.trim().to_ascii_lowercase();
    let parts: Vec<&str> = tag.split(['-', '_']).collect();
    let has = |p: &str| parts.contains(&p);
    let first = parts.first().copied().unwrap_or("");
    if has("jpan") || has("hira") || has("kana") || first == "ja" {
        Some(FontGroup::Japanese)
    } else if has("kore") || has("hang") || first == "ko" {
        Some(FontGroup::Korean)
    } else if has("hant") || (first == "zh" && (has("tw") || has("hk") || has("mo"))) {
        Some(FontGroup::ChineseTraditional)
    } else if has("hans") || first == "zh" {
        Some(FontGroup::ChineseSimplified)
    } else {
        None
    }
}

/// The first group in menu order among `found` (the tie order Japanese,
/// Simplified Chinese, Traditional Chinese, Korean).
fn first(found: impl Iterator<Item = FontGroup>) -> Option<FontGroup> {
    found.min()
}

/// Read a `u32` big-endian at `at` from a table slice.
fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The CJK group the font's `meta` table names: `dlng` (the languages it is
/// designed for), else `slng` (the ones it supports).
fn meta_group(font: &Font<'_>) -> Option<FontGroup> {
    let meta = font.table_data("meta")?;
    let count = u32_at(meta, 12)? as usize;
    let tags = |want: &[u8; 4]| -> Option<FontGroup> {
        for i in 0..count.min(MAX_TAGS) {
            let at = 16 + i * 12;
            if meta.get(at..at + 4)? != &want[..] {
                continue;
            }
            let offset = u32_at(meta, at + 4)? as usize;
            let len = u32_at(meta, at + 8)? as usize;
            let data = meta.get(offset..offset.checked_add(len)?)?;
            let text = std::str::from_utf8(data).ok()?;
            return first(text.split(',').take(MAX_TAGS).filter_map(group_of_tag));
        }
        None
    };
    tags(b"dlng").or_else(|| tags(b"slng"))
}

/// The CJK group of the languages the font's `name` table names its family in
/// (style names don't count: fonts translate those into many languages).
fn name_group(font: &Font<'_>) -> Option<FontGroup> {
    let name = font.name().ok().flatten()?;
    first(
        name.records
            .iter()
            .take(MAX_RECORDS)
            .filter(|r| FAMILY_IDS.contains(&r.name_id))
            .filter_map(|r| group_of_language(r.platform_id, r.language_id)),
    )
}

/// The CJK groups of the OS/2 code page ranges the font lists (JIS, Chinese
/// Simplified, Korean Wansung, Chinese Traditional, Korean Johab), in menu
/// order: empty when it lists code pages but no CJK one, `None` when it lists
/// none at all.
fn code_page_groups(font: &Font<'_>) -> Option<Vec<FontGroup>> {
    let os2 = font.os2().ok().flatten()?;
    let [r1, r2] = os2.code_page_range?;
    if r1 == 0 && r2 == 0 {
        return None;
    }
    let bits = [
        (17, FontGroup::Japanese),
        (18, FontGroup::ChineseSimplified),
        (19, FontGroup::Korean),
        (20, FontGroup::ChineseTraditional),
        (21, FontGroup::Korean),
    ];
    let mut groups: Vec<FontGroup> = bits
        .into_iter()
        .filter(|(b, _)| r1 & (1 << b) != 0)
        .map(|(_, g)| g)
        .collect();
    groups.sort();
    groups.dedup();
    Some(groups)
}

/// The CJK group a family name's region tag names, as the pan-CJK families
/// carry one per language ("Noto Sans CJK SC", "Source Han Serif TC",
/// "PingFang HK", "Hiragino Sans GB"): a whole word of the name, in capitals.
fn family_tag_group(family: &str) -> Option<FontGroup> {
    family
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .find_map(|word| match word {
            "JP" => Some(FontGroup::Japanese),
            "SC" | "CN" | "GB" => Some(FontGroup::ChineseSimplified),
            "TC" | "HK" | "TW" | "MO" | "HC" => Some(FontGroup::ChineseTraditional),
            "KR" => Some(FontGroup::Korean),
            _ => None,
        })
}

/// The group the font declares: its `meta` languages, then its `name` table's
/// languages, then its code pages (the strongest signal first). A font that
/// lists the code pages of several CJK languages (one of a pan-CJK family,
/// covering them all) is the one `family`'s region tag names, else the first in
/// menu order. `None` when it declares nothing at all: no CJK language and no
/// code pages.
pub fn declared_group(font: &Font<'_>, family: &str) -> Option<FontGroup> {
    if let Some(g) = meta_group(font).or_else(|| name_group(font)) {
        return Some(g);
    }
    let pages = code_page_groups(font)?;
    let tagged = if pages.len() > 1 {
        family_tag_group(family).filter(|g| pages.contains(g))
    } else {
        None
    };
    Some(
        tagged
            .or_else(|| pages.first().copied())
            .unwrap_or(FontGroup::Western),
    )
}

/// The group by what the font covers: kana is Japanese, Hangul Korean,
/// ideographs alone Simplified Chinese.
pub fn covered_group(font: &Font<'_>) -> FontGroup {
    let any = |cs: &[char]| cs.iter().any(|c| font.glyph_for(*c) != 0);
    if any(&['あ', 'ア', 'の']) {
        FontGroup::Japanese
    } else if any(&['가', '한', '이']) {
        FontGroup::Korean
    } else if any(&['一', '中', '人']) {
        FontGroup::ChineseSimplified
    } else {
        FontGroup::Western
    }
}

/// Is a name record in a Unicode encoding (UTF-16BE)? Platform 0, or Windows
/// (platform 3) encodings 0, 1 and 10.
fn is_unicode_encoding(r: &NameRecord) -> bool {
    r.platform_id == 0 || (r.platform_id == 3 && [0, 1, 10].contains(&r.encoding_id))
}

/// The family name (ID 16, else 1) in `group`'s language, from records whose
/// text decodes.
fn native_family(font: &Font<'_>, group: FontGroup) -> Option<String> {
    if group == FontGroup::Western {
        return None;
    }
    let name = font.name().ok().flatten()?;
    FAMILY_IDS.into_iter().find_map(|id| {
        name.records.iter().take(MAX_RECORDS).find_map(|r| {
            if r.name_id != id
                || !is_unicode_encoding(r)
                || group_of_language(r.platform_id, r.language_id) != Some(group)
            {
                return None;
            }
            let s = name.decode(r)?;
            let s: String = s.chars().take(256).collect();
            let s = s.trim().to_string();
            (!s.is_empty()).then_some(s)
        })
    })
}

/// The font's group and, for a CJK group, its family name in that language
/// (typographic family, else family) when it differs from `family`.
pub fn classify(font: &Font<'_>, family: &str) -> GroupInfo {
    let group = declared_group(font, family).unwrap_or_else(|| covered_group(font));
    let native = native_family(font, group).filter(|n| n != family);
    GroupInfo { group, native }
}

impl Font<'_> {
    /// The font's menu group and native CJK family name, classified with
    /// `family` (the face's typographic family).
    pub fn group(&self, family: &str) -> GroupInfo {
        classify(self, family)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{font_with, with_code_pages, with_meta, with_names, with_table_len};

    const FAMILY: &str = "DC Test Group";

    fn group_of(font: &[u8]) -> GroupInfo {
        let f = Font::from_bytes(font).unwrap();
        f.group(FAMILY)
    }

    /// A font with only Latin letters, its code pages `range1` (and none in range 2).
    fn latin(range1: u32) -> Vec<u8> {
        with_code_pages(font_with(FAMILY, &['a', 'b']).unwrap(), range1, 0).unwrap()
    }

    /// Windows English family records plus `extra` records.
    fn named(font: &[u8], extra: &[(u16, u16, u16, u16, &str)]) -> Vec<u8> {
        let mut records = vec![(3, 1, 0x409, 1, FAMILY), (3, 1, 0x409, 2, "Regular")];
        records.extend_from_slice(extra);
        with_names(font, &records).unwrap()
    }

    #[test]
    fn code_pages_give_the_group() {
        assert_eq!(
            group_of(&latin(1)).group,
            FontGroup::Western,
            "Latin 1 only"
        );
        for (bit, group) in [
            (17, FontGroup::Japanese),
            (18, FontGroup::ChineseSimplified),
            (19, FontGroup::Korean),
            (20, FontGroup::ChineseTraditional),
            (21, FontGroup::Korean),
        ] {
            assert_eq!(group_of(&latin(1 | (1 << bit))).group, group, "bit {bit}");
        }
        // Several: Japanese, Simplified Chinese, Traditional Chinese, Korean.
        assert_eq!(
            group_of(&latin((1 << 17) | (1 << 19))).group,
            FontGroup::Japanese
        );
        assert_eq!(
            group_of(&latin((1 << 20) | (1 << 21))).group,
            FontGroup::ChineseTraditional
        );
    }

    /// A pan-CJK family's fonts list the code pages of every language they cover
    /// and name their language only in the family name ("… CJK SC"): that tag
    /// decides, not the menu order.
    #[test]
    fn a_region_tag_in_the_family_name_decides_between_several_code_pages() {
        let pan = (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20) | (1 << 21);
        let group = |family: &str, range1: u32| {
            let font = with_code_pages(font_with(family, &['a', 'b']).unwrap(), range1, 0).unwrap();
            Font::from_bytes(&font).unwrap().group(family).group
        };
        for (family, expected) in [
            ("DC Sans CJK SC R", FontGroup::ChineseSimplified),
            ("DC Sans CJK SC", FontGroup::ChineseSimplified),
            ("DC Sans GB", FontGroup::ChineseSimplified),
            ("DC Serif CJK TC", FontGroup::ChineseTraditional),
            ("DC Sans HK", FontGroup::ChineseTraditional),
            ("DC Sans CJK KR", FontGroup::Korean),
            ("DC Sans CJK JP", FontGroup::Japanese),
            ("DC-Sans-SC", FontGroup::ChineseSimplified),
            // No tag, or not a whole word in capitals: the first in menu order.
            ("DC Sans", FontGroup::Japanese),
            ("DC Script", FontGroup::Japanese),
            ("DC Sans Sc", FontGroup::Japanese),
        ] {
            assert_eq!(group(family, pan), expected, "{family}");
        }
        // The tag names a language the font doesn't list: its code pages decide.
        assert_eq!(
            group("DC Sans SC", (1 << 17) | (1 << 19)),
            FontGroup::Japanese
        );
        // One CJK code page is unambiguous, whatever the name says.
        assert_eq!(group("DC Sans SC", 1 << 17), FontGroup::Japanese);
        // No CJK code page: the tag alone doesn't make a font CJK.
        assert_eq!(group("DC Sans SC", 1), FontGroup::Western);
    }

    #[test]
    fn name_languages_give_the_group_and_the_native_name() {
        let jp = named(
            &latin(1),
            &[
                (3, 1, 0x0411, 1, "テスト明朝"),
                (3, 1, 0x0411, 16, "テスト明朝 Pro"),
            ],
        );
        assert_eq!(
            group_of(&jp),
            GroupInfo {
                group: FontGroup::Japanese,
                native: Some("テスト明朝 Pro".into())
            },
            "the typographic family first"
        );
        for (lang, group) in [
            (0x0804, FontGroup::ChineseSimplified),
            (0x1004, FontGroup::ChineseSimplified),
            (0x0404, FontGroup::ChineseTraditional),
            (0x0C04, FontGroup::ChineseTraditional),
            (0x1404, FontGroup::ChineseTraditional),
            (0x0412, FontGroup::Korean),
        ] {
            assert_eq!(
                group_of(&named(&latin(1), &[(3, 1, lang, 1, "本地名")])),
                GroupInfo {
                    group,
                    native: Some("本地名".into())
                },
                "{lang:#x}"
            );
        }
        // Macintosh records in a CJK encoding: the language counts, the text doesn't decode.
        assert_eq!(
            group_of(&named(&latin(1), &[(1, 1, 11, 1, "x")])),
            GroupInfo {
                group: FontGroup::Japanese,
                native: None
            }
        );
        assert_eq!(
            group_of(&named(&latin(1), &[(1, 3, 23, 1, "x")])).group,
            FontGroup::Korean
        );
        // Records in two CJK languages: the menu order decides.
        assert_eq!(
            group_of(&named(
                &latin(1),
                &[(3, 1, 0x0412, 1, "한"), (3, 1, 0x0404, 1, "繁")]
            ))
            .group,
            FontGroup::ChineseTraditional
        );
        // Translated style names don't make a Western font CJK.
        assert_eq!(
            group_of(&named(
                &latin(1),
                &[(3, 1, 0x0411, 2, "標準"), (1, 1, 11, 2, "x")]
            ))
            .group,
            FontGroup::Western
        );
        // A native name equal to the English one isn't shown twice.
        assert_eq!(
            group_of(&named(&latin(1), &[(3, 1, 0x0411, 1, FAMILY)])),
            GroupInfo {
                group: FontGroup::Japanese,
                native: None
            }
        );
    }

    #[test]
    fn meta_beats_names_which_beat_code_pages() {
        let all = named(&latin(1 << 17), &[(3, 1, 0x0412, 1, "한글")]);
        assert_eq!(
            group_of(&all).group,
            FontGroup::Korean,
            "the name table over the code pages"
        );
        assert_eq!(
            group_of(&with_meta(&all, Some("zh-Hant"), None).unwrap()).group,
            FontGroup::ChineseTraditional,
            "dlng first"
        );
        assert_eq!(
            group_of(&with_meta(&all, None, Some("Hans")).unwrap()).group,
            FontGroup::ChineseSimplified,
            "slng without dlng"
        );
        assert_eq!(
            group_of(&with_meta(&all, Some("Kore, Jpan"), Some("Hans")).unwrap()).group,
            FontGroup::Japanese,
            "ties in menu order"
        );
        // A meta table naming no CJK language leaves it to the rest.
        assert_eq!(
            group_of(&with_meta(&all, Some("Latn"), None).unwrap()).group,
            FontGroup::Korean
        );
        for (tag, group) in [
            ("ja", FontGroup::Japanese),
            ("ja-Jpan", FontGroup::Japanese),
            ("zh", FontGroup::ChineseSimplified),
            ("zh-Hans", FontGroup::ChineseSimplified),
            ("zh-TW", FontGroup::ChineseTraditional),
            ("zh-HK", FontGroup::ChineseTraditional),
            ("ko", FontGroup::Korean),
            ("Hang", FontGroup::Korean),
        ] {
            assert_eq!(group_of_tag(tag), Some(group), "{tag}");
        }
        assert_eq!(group_of_tag("en-Latn"), None);
    }

    #[test]
    fn coverage_decides_when_the_font_declares_nothing() {
        for (chars, group) in [
            (&['a', 'あ', '一'][..], FontGroup::Japanese),
            (&['a', '한', '一'][..], FontGroup::Korean),
            (&['a', '一'][..], FontGroup::ChineseSimplified),
            (&['a'][..], FontGroup::Western),
        ] {
            let font = with_code_pages(font_with(FAMILY, chars).unwrap(), 0, 0).unwrap();
            assert_eq!(group_of(&font).group, group, "{chars:?}");
        }
        // Code pages without a CJK one: Western, whatever the font covers.
        assert_eq!(
            group_of(&with_code_pages(font_with(FAMILY, &['一']).unwrap(), 1, 0).unwrap()).group,
            FontGroup::Western
        );
    }

    #[test]
    fn damaged_tables_classify_without_panicking() {
        let base = with_meta(
            &named(&latin(1 << 18), &[(3, 1, 0x0411, 1, "名前")]),
            Some("Jpan"),
            None,
        )
        .unwrap();
        for tag in [b"name", b"OS/2", b"meta", b"cmap"] {
            for len in [0, 3, 7, 13, 21, 80] {
                let font = with_table_len(base.clone(), tag, len).unwrap();
                if let Ok(f) = Font::from_bytes(&font) {
                    let _ = classify(&f, FAMILY);
                }
            }
        }
    }
}
