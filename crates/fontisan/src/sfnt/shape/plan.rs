//! Feature planning for complex-script shaping: HarfBuzz-style feature
//! resolution with per-glyph masks and ordered lookup stages.
//!
//! The simple path ([`super::binary::resolve_layout`]) resolves the default
//! Latin feature set over a whole run. Complex shapers need more:
//!
//! * feature bits: global features (`ccmp`, `rlig`, `calt`, `kern`, ...) use
//!   one global bit every glyph carries; shaper features (`init`, `medi`,
//!   `fina`, `isol`, `half`, `blwf`, ...) get a bit each and only the glyphs
//!   the shaper puts in that feature's mask take part in its lookups;
//! * stages: the Arabic and Indic feature sequences are applied in order with
//!   pauses between them (the text layer runs the reordering callbacks at
//!   those pauses), and lookups are ordered by lookup index within a stage;
//! * user feature settings override the shaper defaults, and a user-enabled
//!   non-global feature becomes global (HarfBuzz's feature merging).

use super::binary::{self, LayoutTableInfo};
use super::super::layout::Tag;
use super::FeatureSetting;

/// The bit every glyph carries for global features.
pub(crate) const GLOBAL_BIT: u32 = 0x8000_0000;
/// First bit allocated to a non-global feature (bits 0-7 are unused here).
const FIRST_BIT: u32 = 8;

/// One feature requested by a shaper.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FeatureRequest {
    pub tag: Tag,
    /// Applies to every glyph rather than to a per-glyph mask bit.
    pub global: bool,
    /// GSUB lookup matching is limited to the starting glyph's syllable.
    pub per_syllable: bool,
    /// Allocate a mask bit even when the font has no such feature.
    pub has_fallback: bool,
    /// Look the feature up in the global FeatureList when the LangSys omits it.
    pub global_search: bool,
    /// Which GSUB stage applies the feature (GPOS features all apply together).
    pub stage: u16,
    /// Enabled by default.
    pub enabled: bool,
}

impl FeatureRequest {
    pub fn new(tag: &[u8; 4], stage: u16) -> Self {
        Self {
            tag: *tag,
            global: true,
            per_syllable: false,
            has_fallback: false,
            global_search: false,
            stage,
            enabled: true,
        }
    }

    /// A non-global feature: its lookups only apply to glyphs whose mask the
    /// shaper sets for this feature.
    pub fn masked(mut self) -> Self {
        self.global = false;
        self
    }

    pub fn per_syllable(mut self) -> Self {
        self.per_syllable = true;
        self
    }

    pub fn fallback(mut self) -> Self {
        self.has_fallback = true;
        self
    }

    pub fn global_search(mut self) -> Self {
        self.global_search = true;
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }
}

/// A planned feature: its mask bit and the lookup indices in each table.
#[derive(Clone, Debug)]
pub(crate) struct PlannedFeature {
    pub tag: Tag,
    pub enabled: bool,
    pub global: bool,
    pub per_syllable: bool,
    /// Mask bit (or [`GLOBAL_BIT`]); 0 when disabled or unavailable.
    pub mask: u32,
    pub gsub: Vec<u16>,
    pub gpos: Vec<u16>,
}

/// One lookup to apply in a stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StageLookup {
    pub index: u16,
    pub mask: u32,
    pub per_syllable: bool,
}

/// The resolved layout plan for one run.
#[derive(Clone, Debug, Default)]
pub(crate) struct LayoutPlan {
    pub global_mask: u32,
    pub features: Vec<PlannedFeature>,
    pub gsub_script: Option<Tag>,
    pub gsub_language: Option<Tag>,
    pub gsub_features: Vec<Tag>,
    pub gsub_stages: Vec<Vec<StageLookup>>,
    pub gpos_script: Option<Tag>,
    pub gpos_language: Option<Tag>,
    pub gpos_features: Vec<Tag>,
    pub gpos_lookups: Vec<StageLookup>,
}

impl LayoutPlan {
    /// The mask bit of a feature tag, if the plan enabled it.
    pub fn feature_mask(&self, tag: &Tag) -> u32 {
        self.features
            .iter()
            .find(|f| f.tag == *tag && f.enabled)
            .map(|f| f.mask)
            .unwrap_or(0)
    }

    /// Lookups to apply in GSUB stage `stage` (empty past the end).
    pub fn gsub_stage(&self, stage: usize) -> &[StageLookup] {
        self.gsub_stages
            .get(stage)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Number of GSUB stages with lookups at or after `stage`.
    pub fn gsub_stage_count(&self) -> usize {
        self.gsub_stages.len()
    }
}

/// The resolved script/LangSys and feature tables of one layout table.
struct TableView<'a> {
    layout: Option<LayoutTableInfo<'a>>,
    script: Option<Tag>,
    language: Option<Tag>,
    required: Option<u16>,
    /// (feature index, tag) pairs in LangSys order.
    lang_features: Vec<(u16, Tag)>,
    feature_records: Vec<(Tag, u16)>,
    lookup_count: u16,
    coords: &'a [i32],
}

impl<'a> TableView<'a> {
    fn new(
        data: Option<&'a [u8]>,
        script_candidates: &[Tag],
        language: Option<Tag>,
        coords: &'a [i32],
    ) -> Self {
        let mut view = TableView {
            layout: None,
            script: None,
            language: None,
            required: None,
            lang_features: Vec::new(),
            feature_records: Vec::new(),
            lookup_count: 0,
            coords,
        };
        let Some(data) = data else { return view };
        let Some(layout) = LayoutTableInfo::parse(data) else {
            return view;
        };
        view.layout = Some(layout);
        let Some(script_list) = layout.script_list() else {
            return view;
        };
        let Some((chosen, script_off)) = select_script(script_list, script_candidates) else {
            return view;
        };
        view.script = Some(chosen);
        let Some(script) = script_list.get(usize::from(script_off)..) else {
            return view;
        };
        let default_lang_off = binary::u16_at(script, 0).unwrap_or(0);
        let lang_count = usize::from(binary::u16_at(script, 2).unwrap_or(0));
        let mut lang_off = if default_lang_off != 0 {
            Some(default_lang_off)
        } else {
            None
        };
        let mut chosen_language = None;
        if let Some(want) = language {
            if let Some(run) = script.get(4..4 + lang_count.checked_mul(6).unwrap_or(0)) {
                for rec in run.chunks_exact(6) {
                    let tag = [rec[0], rec[1], rec[2], rec[3]];
                    if tag == want {
                        lang_off = Some(u16::from_be_bytes([rec[4], rec[5]]));
                        chosen_language = Some(want);
                        break;
                    }
                }
            }
        }
        view.language = chosen_language;
        let Some(lang_off) = lang_off else {
            return view;
        };
        let Some(lang_sys) = script.get(usize::from(lang_off)..) else {
            return view;
        };
        view.required = binary::u16_at(lang_sys, 2).filter(|&r| r != 0xFFFF);
        let feature_count = usize::from(binary::u16_at(lang_sys, 4).unwrap_or(0));
        let Some(feature_indices) = lang_sys.get(6..6 + feature_count.saturating_mul(2)) else {
            return view;
        };
        let Some(feature_list) = layout.feature_list() else {
            return view;
        };
        view.feature_records = read_feature_records(feature_list).unwrap_or_default();
        for chunk in feature_indices.chunks_exact(2) {
            let index = u16::from_be_bytes([chunk[0], chunk[1]]);
            if let Some((tag, _)) = view.feature_records.get(usize::from(index)) {
                view.lang_features.push((index, *tag));
            }
        }
        view.lookup_count = layout.lookup_list().map(|(_, c)| c).unwrap_or(0);
        view
    }

    /// The feature index for `tag` in the chosen LangSys, if listed.
    fn find_language_feature(&self, tag: &Tag) -> Option<u16> {
        self.lang_features
            .iter()
            .find(|(_, t)| t == tag)
            .map(|(i, _)| *i)
    }

    /// The first FeatureList record with `tag` (HarfBuzz's `F_GLOBAL_SEARCH`).
    fn find_feature(&self, tag: &Tag) -> Option<u16> {
        self.feature_records
            .iter()
            .position(|(t, _)| t == tag)
            .map(|i| i as u16)
    }

    /// Lookup indices of feature record `index`, applying FeatureVariations.
    fn feature_lookups(&self, index: u16) -> Vec<u16> {
        let Some(layout) = self.layout else {
            return vec![];
        };
        let Some((_, offset)) = self.feature_records.get(usize::from(index)) else {
            return vec![];
        };
        let Some(feature_list) = layout.feature_list() else {
            return vec![];
        };
        let Some(table) = feature_list.get(usize::from(*offset)..) else {
            return vec![];
        };
        let base = read_feature_lookups(table).unwrap_or_default();
        binary::varied_feature_lookups(&layout, index, self.coords)
            .unwrap_or(base)
            .into_iter()
            .filter(|&l| l < self.lookup_count)
            .collect()
    }
}

fn select_script(script_list: &[u8], candidates: &[Tag]) -> Option<(Tag, u16)> {
    let count = usize::from(binary::u16_at(script_list, 0)?);
    let run = script_list.get(2..2 + count.checked_mul(6)?)?;
    let mut all: Vec<Tag> = candidates.to_vec();
    all.extend_from_slice(&[*b"DFLT", *b"dflt", *b"latn"]);
    for want in all {
        for rec in run.chunks_exact(6) {
            let tag = [rec[0], rec[1], rec[2], rec[3]];
            if tag == want {
                return Some((tag, u16::from_be_bytes([rec[4], rec[5]])));
            }
        }
    }
    None
}

fn read_feature_records(list: &[u8]) -> Option<Vec<(Tag, u16)>> {
    let count = usize::from(binary::u16_at(list, 0)?);
    let run = list.get(2..2 + count.checked_mul(6)?)?;
    Some(
        run.chunks_exact(6)
            .map(|r| ([r[0], r[1], r[2], r[3]], u16::from_be_bytes([r[4], r[5]])))
            .collect(),
    )
}

fn read_feature_lookups(feature: &[u8]) -> Option<Vec<u16>> {
    let count = usize::from(binary::u16_at(feature, 2)?);
    let run = feature.get(4..4 + count.checked_mul(2)?)?;
    Some(
        run.chunks_exact(2)
            .map(|r| u16::from_be_bytes([r[0], r[1]]))
            .collect(),
    )
}

/// Merge a request into a request list (HarfBuzz's feature dedup): a global
/// later request makes the merged feature global and sets its state; stages
/// take the earliest; fallback/search flags are kept.
fn merge_request(list: &mut Vec<FeatureRequest>, req: FeatureRequest) {
    if let Some(existing) = list.iter_mut().find(|r| r.tag == req.tag) {
        if req.global {
            existing.global = true;
            existing.enabled = req.enabled;
        } else if !existing.global {
            // Neither is global: the later request wins the state.
            existing.enabled = req.enabled;
        }
        existing.per_syllable |= req.per_syllable;
        existing.has_fallback |= req.has_fallback;
        existing.global_search |= req.global_search;
        existing.stage = existing.stage.min(req.stage);
    } else {
        list.push(req);
    }
}

/// Resolve a feature plan from shaper feature requests and user settings.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_layout(
    gsub: Option<&[u8]>,
    gpos: Option<&[u8]>,
    script_candidates: &[Tag],
    language: Option<Tag>,
    requests: &[FeatureRequest],
    user: &[FeatureSetting],
    coords: &[i32],
    user_stage: u16,
) -> LayoutPlan {
    let gsub_view = TableView::new(gsub, script_candidates, language, coords);
    let gpos_view = TableView::new(gpos, script_candidates, language, coords);

    let mut merged: Vec<FeatureRequest> = Vec::new();
    for &req in requests {
        merge_request(&mut merged, req);
    }
    // User feature settings: last setting for a tag wins. Enabling a
    // non-global shaper feature makes it global; disabling turns it off.
    for setting in user {
        let req = FeatureRequest {
            tag: setting.tag,
            global: true,
            per_syllable: false,
            has_fallback: false,
            global_search: false,
            stage: user_stage,
            enabled: setting.enabled,
        };
        merge_request(&mut merged, req);
    }

    // HarfBuzz allocates bits in tag order; sorting keeps assignments
    // deterministic and independent of the request order.
    merged.sort_by(|a, b| a.tag.cmp(&b.tag));

    let mut plan = LayoutPlan {
        global_mask: GLOBAL_BIT,
        ..LayoutPlan::default()
    };
    let mut next_bit = FIRST_BIT;

    for req in &merged {
        let mut gsub_index = gsub_view.find_language_feature(&req.tag);
        let mut gpos_index = gpos_view.find_language_feature(&req.tag);
        let mut found = gsub_index.is_some() || gpos_index.is_some();
        if !found && req.global_search {
            gsub_index = gsub_view.find_feature(&req.tag);
            gpos_index = gpos_view.find_feature(&req.tag);
            found = gsub_index.is_some() || gpos_index.is_some();
        }
        if !found && !req.has_fallback {
            continue;
        }
        if !req.enabled {
            // Keep a record of the disabled feature (mask 0), no lookups.
            plan.features.push(PlannedFeature {
                tag: req.tag,
                enabled: false,
                global: req.global,
                per_syllable: req.per_syllable,
                mask: 0,
                gsub: Vec::new(),
                gpos: Vec::new(),
            });
            continue;
        }
        let mask = if req.global {
            GLOBAL_BIT
        } else {
            if next_bit >= 31 {
                continue;
            }
            let bit = 1u32 << next_bit;
            next_bit += 1;
            bit
        };
        let gsub_lookups = gsub_index
            .map(|i| gsub_view.feature_lookups(i))
            .unwrap_or_default();
        let gpos_lookups = gpos_index
            .map(|i| gpos_view.feature_lookups(i))
            .unwrap_or_default();
        if req.global {
            plan.gsub_features.push(req.tag);
            plan.gpos_features.push(req.tag);
        }
        plan.features.push(PlannedFeature {
            tag: req.tag,
            enabled: true,
            global: req.global,
            per_syllable: req.per_syllable,
            mask,
            gsub: gsub_lookups,
            gpos: gpos_lookups,
        });
    }

    plan.gsub_features = resolved_tags(&plan.features, &gsub_view, true);
    plan.gpos_features = resolved_tags(&plan.features, &gpos_view, false);
    plan.gsub_script = gsub_view.script;
    plan.gsub_language = gsub_view.language;
    plan.gpos_script = gpos_view.script;
    plan.gpos_language = gpos_view.language;

    plan.gsub_stages = collect_stages(
        &plan.features,
        &gsub_view,
        &merged,
        true,
    );
    plan.gpos_lookups = collect_gpos_lookups(&plan.features, &gpos_view, &merged);
    plan
}

fn resolved_tags(
    features: &[PlannedFeature],
    view: &TableView<'_>,
    gsub: bool,
) -> Vec<Tag> {
    features
        .iter()
        .filter(|f| {
            let lookups = if gsub { &f.gsub } else { &f.gpos };
            !lookups.is_empty() && view.script.is_some()
        })
        .map(|f| f.tag)
        .collect()
}

fn collect_stages(
    features: &[PlannedFeature],
    view: &TableView<'_>,
    merged: &[FeatureRequest],
    gsub: bool,
) -> Vec<Vec<StageLookup>> {
    let mut max_stage = 0u16;
    let mut entries: Vec<(u16, StageLookup)> = Vec::new();
    for req in merged {
        if !req.enabled {
            continue;
        }
        let Some(feature) = features.iter().find(|f| f.tag == req.tag) else {
            continue;
        };
        let lookups = if gsub { &feature.gsub } else { &feature.gpos };
        for &index in lookups {
            entries.push((
                req.stage,
                StageLookup {
                    index,
                    mask: feature.mask,
                    per_syllable: req.per_syllable,
                },
            ));
        }
        max_stage = max_stage.max(req.stage);
    }
    // The required feature applies with the global bit in its tag's stage (or
    // stage 0 when the shaper does not know the tag).
    if let Some(required) = view.required {
        if let Some((tag, _)) = view.feature_records.get(usize::from(required)) {
            let stage = merged
                .iter()
                .find(|r| r.tag == *tag)
                .map(|r| r.stage)
                .unwrap_or(0);
            for index in view.feature_lookups(required) {
                entries.push((
                    stage,
                    StageLookup {
                        index,
                        mask: GLOBAL_BIT,
                        per_syllable: false,
                    },
                ));
            }
            max_stage = max_stage.max(stage);
        }
    }
    let mut stages = vec![Vec::new(); usize::from(max_stage) + 1];
    for (stage, lookup) in entries {
        stages[usize::from(stage)].push(lookup);
    }
    for stage in &mut stages {
        stage.sort();
        // Merge duplicate lookup indices (features sharing a lookup): their
        // masks combine.
        let mut merged_lookups: Vec<StageLookup> = Vec::with_capacity(stage.len());
        for lookup in stage.drain(..) {
            if let Some(last) = merged_lookups.last_mut() {
                if last.index == lookup.index {
                    last.mask |= lookup.mask;
                    last.per_syllable |= lookup.per_syllable;
                    continue;
                }
            }
            merged_lookups.push(lookup);
        }
        *stage = merged_lookups;
    }
    // Trim empty trailing stages (the caller indexes stages up to pauses).
    while stages.last().is_some_and(|s| s.is_empty()) {
        stages.pop();
    }
    stages
}

fn collect_gpos_lookups(
    features: &[PlannedFeature],
    view: &TableView<'_>,
    merged: &[FeatureRequest],
) -> Vec<StageLookup> {
    let mut lookups: Vec<StageLookup> = Vec::new();
    for req in merged {
        if !req.enabled {
            continue;
        }
        let Some(feature) = features.iter().find(|f| f.tag == req.tag) else {
            continue;
        };
        for &index in &feature.gpos {
            lookups.push(StageLookup {
                index,
                mask: feature.mask,
                per_syllable: req.per_syllable,
            });
        }
    }
    if let Some(required) = view.required {
        for index in view.feature_lookups(required) {
            lookups.push(StageLookup {
                index,
                mask: GLOBAL_BIT,
                per_syllable: false,
            });
        }
    }
    lookups.sort();
    let mut merged_lookups: Vec<StageLookup> = Vec::with_capacity(lookups.len());
    for lookup in lookups {
        if let Some(last) = merged_lookups.last_mut() {
            if last.index == lookup.index {
                last.mask |= lookup.mask;
                last.per_syllable |= lookup.per_syllable;
                continue;
            }
        }
        merged_lookups.push(lookup);
    }
    merged_lookups
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal GSUB builder: one ScriptList with `script` + default LangSys
    // referencing the given features, a FeatureList, and an empty LookupList.
    struct Builder(Vec<u8>);
    impl Builder {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn u16(&mut self, v: u16) {
            self.0.extend_from_slice(&v.to_be_bytes());
        }
        fn reserve16(&mut self) -> usize {
            let at = self.0.len();
            self.u16(0);
            at
        }
        fn patch16(&mut self, at: usize, v: u16) {
            self.0[at..at + 2].copy_from_slice(&v.to_be_bytes());
        }
        fn len(&self) -> usize {
            self.0.len()
        }
    }

    /// Build a GSUB with `features: &[(tag, lookups)]` under one script tag
    /// (default LangSys lists every feature). The LookupList has `n_lookups`
    /// empty lookups so indices resolve (feature lookups are only recorded,
    /// not applied, in these tests).
    fn gsub_with(script: &[u8; 4], features: &[([u8; 4], &[u16])], n_lookups: u16) -> Vec<u8> {
        let mut table = Builder::new();
        table.u16(1);
        table.u16(0);
        let script_list = table.reserve16();
        let feature_list = table.reserve16();
        let lookup_list = table.reserve16();
        // ScriptList
        let script_list_at = table.len();
        table.patch16(script_list, script_list_at as u16);
        table.u16(1);
        table.0.extend_from_slice(script);
        let script_off = table.reserve16();
        let script_at = table.len();
        table.patch16(script_off, (script_at - script_list_at) as u16);
        let default_lang = table.reserve16();
        table.u16(0); // langSysCount
        let lang_at = table.len();
        table.patch16(default_lang, (lang_at - script_at) as u16);
        table.u16(0); // lookupOrder
        table.u16(0xFFFF); // requiredFeatureIndex
        table.u16(features.len() as u16);
        for i in 0..features.len() as u16 {
            table.u16(i);
        }
        // FeatureList
        let feature_list_at = table.len();
        table.patch16(feature_list, feature_list_at as u16);
        table.u16(features.len() as u16);
        let mut feature_offsets = Vec::new();
        for f in features {
            table.0.extend_from_slice(&f.0);
            feature_offsets.push(table.reserve16());
        }
        for (i, f) in features.iter().enumerate() {
            let at = table.len();
            table.patch16(feature_offsets[i], (at - feature_list_at) as u16);
            table.u16(0);
            table.u16(f.1.len() as u16);
            for &l in f.1 {
                table.u16(l);
            }
        }
        // LookupList
        let lookup_list_at = table.len();
        table.patch16(lookup_list, lookup_list_at as u16);
        table.u16(n_lookups);
        for _ in 0..n_lookups {
            table.u16(0);
        }
        table.0
    }

    #[test]
    fn global_and_masked_features_get_distinct_bits() {
        let gsub = gsub_with(b"arab", &[(*b"ccmp", &[0]), (*b"init", &[1])], 2);
        let reqs = [
            FeatureRequest::new(b"ccmp", 1),
            FeatureRequest::new(b"init", 2).masked(),
        ];
        let plan = plan_layout(Some(&gsub), None, &[*b"arab"], None, &reqs, &[], &[], 2);
        assert_eq!(plan.global_mask, GLOBAL_BIT);
        assert_eq!(plan.feature_mask(b"ccmp"), GLOBAL_BIT);
        let init = plan.feature_mask(b"init");
        assert_ne!(init, 0);
        assert_ne!(init, GLOBAL_BIT);
        assert_eq!(plan.gsub_stage(1)[0].index, 0);
        assert_eq!(plan.gsub_stage(1)[0].mask, GLOBAL_BIT);
        assert_eq!(plan.gsub_stage(2)[0].index, 1);
        assert_eq!(plan.gsub_stage(2)[0].mask, init);
    }

    #[test]
    fn user_setting_disables_or_globalizes_a_feature() {
        let gsub = gsub_with(b"arab", &[(*b"init", &[1])], 2);
        let reqs = [FeatureRequest::new(b"init", 2).masked()];
        let off = [FeatureSetting::off(*b"init")];
        let plan = plan_layout(Some(&gsub), None, &[*b"arab"], None, &reqs, &off, &[], 2);
        assert_eq!(plan.feature_mask(b"init"), 0);
        assert!(plan.gsub_stage(2).is_empty());

        let on = [FeatureSetting::on(*b"init")];
        let plan = plan_layout(Some(&gsub), None, &[*b"arab"], None, &reqs, &on, &[], 2);
        assert_eq!(plan.feature_mask(b"init"), GLOBAL_BIT);
        assert_eq!(plan.gsub_stage(2)[0].mask, GLOBAL_BIT);
    }

    #[test]
    fn duplicate_tags_merge_to_the_earliest_stage_and_union_lookups() {
        let gsub = gsub_with(
            b"dev2",
            &[(*b"blwf", &[5, 8]), (*b"vatu", &[8])],
            10,
        );
        let reqs = [
            FeatureRequest::new(b"blwf", 8).masked().per_syllable(),
            FeatureRequest::new(b"vatu", 12),
            FeatureRequest::new(b"blwf", 15).masked().per_syllable(),
        ];
        let plan = plan_layout(Some(&gsub), None, &[*b"dev2"], None, &reqs, &[], &[], 15);
        // blwf merged to stage 8 (earliest), lookup 8 shared with vatu (stage
        // 12) so stage 8 has lookup 8 plus vatu's mask in stage 12.
        assert_eq!(plan.gsub_stage(8).iter().map(|l| l.index).collect::<Vec<_>>(), vec![5, 8]);
        assert_eq!(plan.gsub_stage(12).iter().map(|l| l.index).collect::<Vec<_>>(), vec![8]);
        assert_ne!(plan.gsub_stage(8)[1].mask, plan.gsub_stage(12)[0].mask);
    }

    #[test]
    fn script_candidates_pick_new_spec_then_old_then_default() {
        let gsub = gsub_with(b"dev2", &[(*b"nukt", &[0])], 1);
        let reqs = [FeatureRequest::new(b"nukt", 3)];
        let plan = plan_layout(
            Some(&gsub),
            None,
            &[*b"dev3", *b"dev2", *b"deva"],
            None,
            &reqs,
            &[],
            &[],
            15,
        );
        assert_eq!(plan.gsub_script, Some(*b"dev2"));
        let plan = plan_layout(
            Some(&gsub),
            None,
            &[*b"deva"],
            None,
            &reqs,
            &[],
            &[],
            15,
        );
        // 'deva' is not present, so DFLT/dflt/latn are tried and none exists.
        assert_eq!(plan.gsub_script, None);
    }
}
