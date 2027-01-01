//! Canonical combining-class reordering, cluster formation and the mark
//! reordering hooks of the complex shapers.
//!
//! The rules follow the Unicode normalization algorithm's combining-mark
//! reordering as the OpenType shaping model applies it:
//!
//! * clusters are formed first: a mark (General_Category Mn, Mc, Me) or ZWJ
//!   joins the cluster of the character before it (unless the caller asked
//!   for `split_marks`, giving every character a cluster of its own);
//! * runs of marks (modified combining class != 0) are stably sorted by the
//!   standard modified combining class (the Unicode canonical class with the
//!   Hebrew, Arabic Shadda, Telugu, Thai, Lao and Tibetan permutations);
//! * the Arabic shaper then moves its modifier combining marks (TR53) ahead of
//!   the 220/230 marks so they attach correctly, and the Hebrew shaper swaps
//!   the meteg / below mark after patach / qamats and sheva / hiriq.
//!
//! Nothing here decomposes or recomposes characters: fonts are expected to
//! cover their own precomposed characters (see the module limits in
//! [`super::text`]).

use unicode_script::Script;

use super::unicode_data;

/// A character of a run before glyph mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CharItem {
    /// Unicode scalar (after the caller's `map`).
    pub cp: u32,
    /// Byte offset in the shaped string (or any caller cluster value).
    pub cluster: usize,
    /// Modified combining class: 0 for starters and zeroed marks.
    pub ccc: u8,
}

impl CharItem {
    pub fn new(cp: u32, cluster: usize) -> Self {
        let base = unicode_data::combining_class(cp);
        Self {
            cp,
            cluster,
            ccc: unicode_data::modified_combining_class(base),
        }
    }

    pub fn is_mark(&self) -> bool {
        unicode_data::is_mark(self.cp)
    }

    pub fn general_category(&self) -> u8 {
        unicode_data::general_category(self.cp)
    }
}

/// Characters that continue the preceding grapheme for cluster formation:
/// Unicode marks and the zero-width joiner.
pub(crate) fn is_continuation(cp: u32) -> bool {
    unicode_data::is_mark(cp) || cp == 0x200D
}

/// Build the character items of `text`, applying `map` to every character.
pub(crate) fn text_items(text: &str, map: &dyn Fn(char) -> char) -> Vec<CharItem> {
    text.char_indices()
        .map(|(i, c)| CharItem::new(map(c) as u32, i))
        .collect()
}

/// Form grapheme clusters: every mark (and ZWJ) takes the cluster of the
/// character it continues. `split_marks` leaves each character's own cluster
/// (HarfBuzz's `MonotoneCharacters` cluster level).
pub(crate) fn form_clusters(items: &mut [CharItem], split_marks: bool) {
    if split_marks {
        return;
    }
    let mut i = 0;
    while i < items.len() {
        let mut end = i + 1;
        while end < items.len() && is_continuation(items[end].cp) {
            end += 1;
        }
        if end > i + 1 {
            let cluster = items[i..end].iter().map(|it| it.cluster).min().unwrap_or(0);
            for it in &mut items[i..end] {
                it.cluster = cluster;
            }
        }
        i = end;
    }
}

/// Merge the clusters over `items[start..end]` to the minimum cluster value
/// (extending over equal-cluster runs at the boundaries, as HarfBuzz's
/// `merge_clusters` does).
pub(crate) fn merge_clusters(items: &mut [CharItem], start: usize, end: usize) {
    if end <= start + 1 || end > items.len() {
        return;
    }
    let cluster = items[start..end]
        .iter()
        .map(|it| it.cluster)
        .min()
        .unwrap_or(0);
    let mut start = start;
    let mut end = end;
    while end < items.len() && items[end - 1].cluster == items[end].cluster {
        end += 1;
    }
    while start > 0 && items[start - 1].cluster == items[start].cluster {
        start -= 1;
    }
    for it in &mut items[start..end] {
        it.cluster = cluster;
    }
}

/// The TR53 modifier combining marks the Arabic shaper reorders.
const ARABIC_MODIFIER_MARKS: &[u32] = &[
    0x0654, 0x0655, 0x0658, 0x06DC, 0x06E3, 0x06E7, 0x06E8, 0x08CA, 0x08CB, 0x08CD, 0x08CE, 0x08CF,
    0x08D3, 0x08F3,
];

/// Arabic mark reordering (HarfBuzz's `reorder_marks_arabic`): modifier
/// combining marks at class 220 or 230 move to the front of their class run
/// (and merge clusters), so they stay attached to the right glyph.
fn reorder_marks_arabic(items: &mut [CharItem], start: usize, end: usize) {
    let mut start = start;
    let mut i = start;
    for cc in [220u8, 230] {
        while i < end && items[i].ccc < cc {
            i += 1;
        }
        if i == end {
            break;
        }
        if items[i].ccc > cc {
            continue;
        }
        let mut j = i;
        while j < end
            && items[j].ccc == cc
            && ARABIC_MODIFIER_MARKS.contains(&items[j].cp)
        {
            j += 1;
        }
        if i == j {
            continue;
        }
        // Shift the modifier marks ahead of the run, merging clusters.
        let count = j - i;
        merge_clusters(items, start, j);
        let temp: [CharItem; 8] = {
            let mut t = [CharItem {
                cp: 0,
                cluster: 0,
                ccc: 0,
            }; 8];
            let n = count.min(t.len());
            t[..n].copy_from_slice(&items[i..i + n]);
            t
        };
        if count <= temp.len() {
            items.copy_within(start..i, start + count);
            items[start..start + count].copy_from_slice(&temp[..count]);
            let new_cc = if cc == 220 { 22 } else { 26 };
            for it in &mut items[start..start + count] {
                it.ccc = new_cc;
            }
        }
        i = j;
    }
}

/// Hebrew mark reordering (HarfBuzz's `reorder_marks_hebrew`): after a patach
/// or qamats followed by sheva or hiriq, a meteg or below-mark swaps with the
/// middle mark.
fn reorder_marks_hebrew(items: &mut [CharItem], start: usize, end: usize) {
    for i in start + 2..end {
        let c0 = items[i - 2].ccc;
        let c1 = items[i - 1].ccc;
        let c2 = items[i].ccc;
        let patach_or_qamats = c0 == 20 || c0 == 21;
        let sheva_or_hiriq = c1 == 22 || c1 == 23;
        let meteg_or_below = c2 == 25 || c2 == 220;
        if patach_or_qamats && sheva_or_hiriq && meteg_or_below {
            merge_clusters(items, i - 1, i + 1);
            items.swap(i - 1, i);
            break;
        }
    }
}

/// Reorder combining marks: stable-sort each run of nonzero modified
/// combining class, then run the script's mark reordering hook.
pub(crate) fn reorder_combining_marks(items: &mut [CharItem], script: Script) {
    let count = items.len();
    let mut i = 0;
    while i < count {
        if items[i].ccc == 0 {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < count && items[end].ccc != 0 {
            end += 1;
        }
        if end - i <= 32 {
            // Stable insertion sort by modified combining class.
            for k in i + 1..end {
                let mut j = k;
                while j > i && items[j - 1].ccc > items[j].ccc {
                    items.swap(j - 1, j);
                    j -= 1;
                }
            }
            match script {
                Script::Arabic => reorder_marks_arabic(items, i, end),
                Script::Hebrew => reorder_marks_hebrew(items, i, end),
                _ => {}
            }
        }
        i = end + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(s: &str) -> Vec<CharItem> {
        text_items(s, &|c| c)
    }

    fn cps(v: &[CharItem]) -> Vec<u32> {
        v.iter().map(|i| i.cp).collect()
    }

    #[test]
    fn canonical_reordering_sorts_marks_and_is_stable() {
        // base + kasra (ccc 32 -> modified 33) + fatha (30 -> 31) + shadda
        // (33 -> 27): sorted by modified class: shadda 27, fatha 31, kasra 33.
        let mut v = items("b\u{0650}\u{064E}\u{0651}");
        reorder_combining_marks(&mut v, Script::Latin);
        assert_eq!(cps(&v), vec![0x62, 0x651, 0x64E, 0x650]);
        // Equal classes keep their order (acute and diaeresis both 230).
        let mut v = items("q\u{0301}\u{0308}");
        reorder_combining_marks(&mut v, Script::Latin);
        assert_eq!(cps(&v), vec![0x71, 0x301, 0x308]);
    }

    #[test]
    fn modified_classes_follow_the_standard_permutation() {
        assert_eq!(unicode_data::combining_class(0x0651), 33);
        assert_eq!(unicode_data::modified_combining_class(33), 27);
        assert_eq!(unicode_data::modified_combining_class(10), 22);
        assert_eq!(unicode_data::modified_combining_class(84), 0);
    }

    #[test]
    fn clusters_merge_marks_into_the_base_unless_split() {
        let mut v = items("q\u{0301}\u{0308}");
        form_clusters(&mut v, false);
        assert_eq!(v.iter().map(|i| i.cluster).collect::<Vec<_>>(), vec![0, 0, 0]);
        let mut v = items("q\u{0301}\u{0308}");
        form_clusters(&mut v, true);
        assert_eq!(v.iter().map(|i| i.cluster).collect::<Vec<_>>(), vec![0, 1, 3]);
    }

    #[test]
    fn arabic_modifier_marks_move_to_the_front_of_their_class() {
        // alef + hamza above (ccc 230, modifier mark) + fatha (ccc 230).
        let mut v = items("\u{0627}\u{064E}\u{0654}");
        form_clusters(&mut v, false);
        reorder_combining_marks(&mut v, Script::Arabic);
        assert_eq!(cps(&v), vec![0x627, 0x654, 0x64E]);
        // Clusters merge over the reordered run.
        assert!(v.iter().all(|i| i.cluster == 0));
    }
}
