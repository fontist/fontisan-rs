//! Arabic joining: Unicode Joining_Type state machine and the OpenType
//! joining features (`isol`, `init`, `medi`, `fina`, and the Syriac
//! `fin2`/`fin3`/`med2`).
//!
//! The joining state machine is the one the OpenType Arabic spec describes:
//! six states (what the previous letter was and whether it was willing to
//! join) over the six joining types U, L, R, D (Join_Causing C folded into D),
//! Syriac Alaph and Syriac Dalath Rish. Transparent characters (Unicode
//! Joining_Type T: marks and most format characters) do not change the state,
//! so joining passes over them. The text before and after a run takes part
//! through its last/first non-transparent character, so a run cut out of a
//! word keeps the joining forms the whole word asks for.
//!
//! The joining features are masked features: a glyph only takes part in
//! `init` when it is in the initial form, and so on; the feature lookup is
//! applied with that per-glyph mask (see [`super::plan`]). Ligatures such as
//! lam-alef then come from the font's own `rlig` lookups once the joining
//! forms are in place.

use unicode_script::Script;

use super::normalize::CharItem;
use super::plan::FeatureRequest;
use super::unicode_data::{self, JOIN_ALAPH, JOIN_D, JOIN_DALATH_RISH, JOIN_L, JOIN_R, JOIN_T};

/// Arabic shaping actions (the values are the joining feature indices:
/// 0 isol, 1 fina, 2 fin2, 3 fin3, 4 medi, 5 med2, 6 init, 7 none).
pub(crate) const ACTION_ISOL: u8 = 0;
pub(crate) const ACTION_FINA: u8 = 1;
pub(crate) const ACTION_FIN2: u8 = 2;
pub(crate) const ACTION_FIN3: u8 = 3;
pub(crate) const ACTION_MEDI: u8 = 4;
pub(crate) const ACTION_MED2: u8 = 5;
pub(crate) const ACTION_INIT: u8 = 6;
pub(crate) const ACTION_NONE: u8 = 7;

/// The feature tags of the joining features, indexed by action.
pub(crate) const JOINING_FEATURE_TAGS: [&[u8; 4]; 7] = [
    b"isol", b"fina", b"fin2", b"fin3", b"medi", b"med2", b"init",
];

/// (prev_action, this_action, next_state) for each state and joining type:
/// columns U, L, R, D, Alaph, Dalath Rish (HarfBuzz's `STATE_TABLE`).
type Rule = (u8, u8, u8);
const NONE: u8 = ACTION_NONE;
const ISOL: u8 = ACTION_ISOL;
const FINA: u8 = ACTION_FINA;
const FIN2: u8 = ACTION_FIN2;
const FIN3: u8 = ACTION_FIN3;
const MEDI: u8 = ACTION_MEDI;
const MED2: u8 = ACTION_MED2;
const INIT: u8 = ACTION_INIT;

static STATE_TABLE: [[Rule; 6]; 7] = [
    // State 0: prev was U, not willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 6),
    ],
    // State 1: prev was R or ISOL/ALAPH, not willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, FIN2, 5),
        (NONE, ISOL, 6),
    ],
    // State 2: prev was D/L in ISOL form, willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (INIT, FINA, 1),
        (INIT, FINA, 3),
        (INIT, FINA, 4),
        (INIT, FINA, 6),
    ],
    // State 3: prev was D in FINA form, willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (MEDI, FINA, 1),
        (MEDI, FINA, 3),
        (MEDI, FINA, 4),
        (MEDI, FINA, 6),
    ],
    // State 4: prev was FINA ALAPH, not willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (MED2, ISOL, 1),
        (MED2, ISOL, 2),
        (MED2, FIN2, 5),
        (MED2, ISOL, 6),
    ],
    // State 5: prev was FIN2/FIN3 ALAPH, not willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (ISOL, ISOL, 1),
        (ISOL, ISOL, 2),
        (ISOL, FIN2, 5),
        (ISOL, ISOL, 6),
    ],
    // State 6: prev was DALATH/RISH, not willing to join.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, FIN3, 5),
        (NONE, ISOL, 6),
    ],
];

/// The joining type of a codepoint as a state-table column (T returns None).
fn joining_column(cp: u32) -> Option<usize> {
    match unicode_data::joining_type(cp) {
        JOIN_T => None,
        JOIN_L => Some(1),
        JOIN_R => Some(2),
        JOIN_D => Some(3),
        JOIN_ALAPH => Some(4),
        JOIN_DALATH_RISH => Some(5),
        _ => Some(0), // U
    }
}

/// The joining action of each item and where a tatweel may safely go before
/// it. `before` and `after` are the surrounding text (only the nearest
/// non-transparent characters count).
pub(crate) fn joining_actions(
    items: &[CharItem],
    before: &str,
    after: &str,
) -> (Vec<u8>, Vec<bool>) {
    let count = items.len();
    let mut actions = vec![ACTION_NONE; count];
    let mut safe = vec![false; count];

    // The pre-context is read nearest-first (HarfBuzz stores it reversed and
    // caps it at five characters).
    let mut state: usize = 0;
    for c in before.chars().rev().take(5) {
        let Some(col) = joining_column(c as u32) else {
            continue;
        };
        state = usize::from(STATE_TABLE[state][col].2);
        break;
    }

    let mut prev: Option<usize> = None;
    for (i, item) in items.iter().enumerate() {
        let Some(col) = joining_column(item.cp) else {
            actions[i] = ACTION_NONE;
            continue;
        };
        let entry = STATE_TABLE[state][col];
        if entry.0 != NONE && prev.is_some() {
            let p = prev.unwrap_or(0);
            actions[p] = entry.0;
            mark_safe_tatweel(items, &mut safe, p, i + 1);
        }
        actions[i] = entry.1;
        prev = Some(i);
        state = usize::from(entry.2);
    }

    for c in after.chars().take(5) {
        let Some(col) = joining_column(c as u32) else {
            continue;
        };
        let entry = STATE_TABLE[state][col];
        if entry.0 != NONE && prev.is_some() {
            let p = prev.unwrap_or(0);
            actions[p] = entry.0;
            mark_safe_tatweel(items, &mut safe, p, count);
        }
        break;
    }

    (actions, safe)
}

/// HarfBuzz's `safe_to_insert_tatweel(start, end)`: flags the glyphs in
/// `items[start..end]` that come after the starting cluster (the start
/// cluster's glyphs are the ones already joined to the previous letter).
fn mark_safe_tatweel(items: &[CharItem], safe: &mut [bool], start: usize, end: usize) {
    if start >= end || end > items.len() {
        return;
    }
    let cluster_first = items[start].cluster;
    let cluster_last = items[end - 1].cluster;
    let cluster = cluster_first.min(cluster_last);
    if cluster != cluster_first && cluster != cluster_last {
        for i in start..end {
            if items[i].cluster != cluster {
                safe[i] = true;
            }
        }
    } else if cluster == cluster_first {
        let mut i = end;
        while start < i && items[i - 1].cluster != cluster_first {
            if cluster != items[i - 1].cluster {
                safe[i - 1] = true;
            }
            i -= 1;
        }
    } else {
        let mut i = start;
        while i < end && items[i].cluster != cluster_last {
            if cluster != items[i].cluster {
                safe[i] = true;
            }
            i += 1;
        }
    }
}

/// The feature requests of the Arabic shaper (HarfBuzz's feature order and
/// stages for horizontal shaping). `rtl` picks `rtla` over `ltra`/`ltrm`.
pub(crate) fn feature_requests(rtl: bool) -> Vec<FeatureRequest> {
    let mut reqs = vec![
        FeatureRequest::new(b"rvrn", 0),
        FeatureRequest::new(b"stch", 1),
    ];
    if rtl {
        reqs.push(FeatureRequest::new(b"rtla", 1));
    } else {
        reqs.push(FeatureRequest::new(b"ltra", 1));
        reqs.push(FeatureRequest::new(b"ltrm", 1));
    }
    reqs.extend([
        FeatureRequest::new(b"ccmp", 2),
        FeatureRequest::new(b"locl", 2),
        // The seven joining features are masked: one per glyph form. Each is
        // its own stage so the joining forms apply in the order of the spec.
        FeatureRequest::new(b"isol", 3).masked().fallback(),
        FeatureRequest::new(b"fina", 4).masked().fallback(),
        FeatureRequest::new(b"fin2", 5).masked(),
        FeatureRequest::new(b"fin3", 6).masked(),
        FeatureRequest::new(b"medi", 7).masked().fallback(),
        FeatureRequest::new(b"med2", 8).masked(),
        FeatureRequest::new(b"init", 9).masked().fallback(),
        FeatureRequest::new(b"rlig", 11).fallback(),
        FeatureRequest::new(b"calt", 12),
        FeatureRequest::new(b"liga", 12),
        FeatureRequest::new(b"clig", 12),
        FeatureRequest::new(b"mset", 12),
    ]);
    // Common and horizontal feature defaults (HarfBuzz's COMMON_FEATURES and
    // HORIZONTAL_FEATURES).
    reqs.extend(
        [
            b"abvm", b"blwm", b"mark", b"mkmk", b"curs", b"dist", b"kern", b"rclt",
        ]
        .into_iter()
        .map(|tag| FeatureRequest::new(tag, 12)),
    );
    reqs
}

/// Whether a script joins cursively (the scripts the Arabic shaper covers).
pub(crate) fn is_joining_script(script: Script) -> bool {
    matches!(
        script,
        Script::Arabic
            | Script::Syriac
            | Script::Nko
            | Script::Mandaic
            | Script::Mongolian
            | Script::Adlam
            | Script::Phags_Pa
            | Script::Hanifi_Rohingya
            | Script::Sogdian
            | Script::Old_Sogdian
            | Script::Chorasmian
            | Script::Psalter_Pahlavi
            | Script::Manichaean
    )
}

/// Copy a joining action from a letter to any following Mongolian variation
/// selector (they shape with the letter's form).
pub(crate) fn apply_mongolian_fvs(items: &[CharItem], actions: &mut [u8]) {
    for i in 1..items.len() {
        let cp = items[i].cp;
        if matches!(cp, 0x180B..=0x180D | 0x180F) {
            actions[i] = actions[i - 1];
        }
    }
}

/// The joining feature tag for an action, if any.
pub(crate) fn action_tag(action: u8) -> Option<&'static [u8; 4]> {
    JOINING_FEATURE_TAGS.get(usize::from(action)).copied()
}

#[cfg(test)]
mod tests {
    use super::super::normalize::{form_clusters, reorder_combining_marks, text_items};
    use super::*;

    fn actions(text: &str, before: &str, after: &str) -> (Vec<u8>, Vec<bool>) {
        let mut items = text_items(text, &|c| c);
        form_clusters(&mut items, false);
        reorder_combining_marks(&mut items, Script::Arabic);
        joining_actions(&items, before, after)
    }

    #[test]
    fn joins_init_medi_fina_and_isolated_letters() {
        // "بسم": beh init, seen medial, meem final.
        let (a, _) = actions("بسم", "", "");
        assert_eq!(a, vec![ACTION_INIT, ACTION_MEDI, ACTION_FINA]);
        // "لا": lam initial, alef final (rlig then ligates them).
        let (a, _) = actions("لا", "", "");
        assert_eq!(a, vec![ACTION_INIT, ACTION_FINA]);
        // "اب": alef is right-joining: isolated, then beh final? No: alef
        // joins only the letter before it, so beh (after alef) starts fresh
        // and takes the isolated form.
        let (a, _) = actions("اب", "", "");
        assert_eq!(a, vec![ACTION_ISOL, ACTION_ISOL]);
        // Space separates words.
        let (a, _) = actions("ب س", "", "");
        assert_eq!(a, vec![ACTION_ISOL, ACTION_NONE, ACTION_ISOL]);
    }

    #[test]
    fn joining_passes_over_marks_and_tatweel() {
        // beh + fatha + seen: the mark is transparent, so beh joins seen.
        let (a, _) = actions("ب\u{064E}س", "", "");
        assert_eq!(a, vec![ACTION_INIT, ACTION_NONE, ACTION_FINA]);
        // Tatweel is join-causing: beh connects through it to seen.
        let (a, _) = actions("بـس", "", "");
        assert_eq!(a[0], ACTION_INIT);
        assert_eq!(a[1], ACTION_MEDI);
        assert_eq!(a[2], ACTION_FINA);
    }

    #[test]
    fn context_joins_across_run_boundaries() {
        // "بسم" alone: beh is initial. With alef-lam before it (lam joins
        // forward), beh becomes medial.
        let (a, _) = actions("بسم", "ال", "");
        assert_eq!(a[0], ACTION_MEDI);
        // With "الله" after it (alef joins back), meem becomes medial.
        let (a, _) = actions("بسم", "", "الله");
        assert_eq!(a[2], ACTION_MEDI);
    }

    #[test]
    fn safe_tatweel_marks_the_letter_after_a_join() {
        let (_, safe) = actions("بسم", "", "");
        // A tatweel can go before seen and before meem, not before beh.
        assert_eq!(safe, vec![false, true, true]);
    }

    #[test]
    fn syriac_alaph_and_dalath_rish_use_their_own_states() {
        // 0717 (right-joining) + 0710 ALAPH: the Alaph takes the fin2 form.
        let (a, _) = actions("\u{0717}\u{0710}", "", "");
        assert_eq!(a, vec![ACTION_ISOL, ACTION_FIN2]);
        // 0715 DALATH RISH + 0710 ALAPH: the Alaph takes the fin3 form.
        let (a, _) = actions("\u{0715}\u{0710}", "", "");
        assert_eq!(a, vec![ACTION_ISOL, ACTION_FIN3]);
    }

    #[test]
    fn action_tags_map_to_the_joining_features() {
        assert_eq!(action_tag(ACTION_ISOL), Some(b"isol"));
        assert_eq!(action_tag(ACTION_INIT), Some(b"init"));
        assert_eq!(action_tag(ACTION_MEDI), Some(b"medi"));
        assert_eq!(action_tag(ACTION_FINA), Some(b"fina"));
        assert_eq!(action_tag(ACTION_NONE), None);
    }
}
