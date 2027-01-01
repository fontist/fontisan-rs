//! Fontspector universal-profile checks: the Ruby `:fontspector` audit
//! profile (`CheckRegistry::PROFILES[:fontspector]`) ported to Rust, with the
//! same check ids, severities, messages and locations.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use crate::audit::ruby::{check_error, float_to_s, need, nil_method};
use crate::audit::types::{CheckError, CheckFn, Issue, Severity};
use crate::audit::unicode_categories::Category;
use crate::sfnt::{Cmap, FeatureTable, Font, Format, LayoutTable, Name, OutlineKind, Tag};

pub const REGISTRY: &[(&str, CheckFn)] = &[
    ("sfnt_version", sfnt_version),
    ("unwanted_tables", unwanted_tables),
    ("unwanted_aat_tables", unwanted_aat_tables),
    ("linegaps", linegaps),
    ("os2_metrics_match_hhea", os2_metrics_match_hhea),
    ("integer_ppem_if_hinted", integer_ppem_if_hinted),
    ("whitespace_glyphs", whitespace_glyphs),
    ("whitespace_widths", whitespace_widths),
    ("dsig", dsig),
    ("no_mac_entries", no_mac_entries),
    ("control_chars", control_chars),
    ("name/trailing_spaces", name_trailing_spaces),
    (
        "name/no_copyright_on_description",
        name_no_copyright_on_description,
    ),
    ("smart_dropout", smart_dropout),
    ("name/char_restrictions", name_char_restrictions),
    (
        "name/family_and_style_max_length",
        name_family_and_style_max_length,
    ),
    ("mandatory_avar_table", mandatory_avar_table),
    ("varfont/unsupported_axes", varfont_unsupported_axes),
    ("fvar_instance_ps_names", fvar_instance_ps_names),
    ("fvar_name_entries", fvar_name_entries),
    ("soft_hyphen", soft_hyphen),
    ("rupee", rupee),
    ("math_signs_width", math_signs_width),
    ("cmap/format_12", cmap_format_12),
    ("no_vert_and_vrt2", no_vert_and_vrt2),
    (
        "colr_glyph_entry_with_no_layers",
        colr_glyph_entry_with_no_layers,
    ),
    ("varfont/instances_in_order", varfont_instances_in_order),
    ("required_tables", required_tables),
    ("name/italic_names", name_italic_names),
    ("mandatory_glyphs", mandatory_glyphs),
    (
        "empty_glyph_on_gid1_for_colrv0",
        empty_glyph_on_gid1_for_colrv0,
    ),
    ("typoascender_exceeds_Agrave", typoascender_exceeds_agrave),
    ("gpos7", gpos7),
    ("stylisticset_description", stylisticset_description),
    ("smallcaps_before_ligatures", smallcaps_before_ligatures),
    ("cjk_chws_feature", cjk_chws_feature),
    ("vtt_volt_data", vtt_volt_data),
    ("gpos_kerning_info", gpos_kerning_info),
    ("cjk_not_enough_glyphs", cjk_not_enough_glyphs),
    ("unique_glyphnames", unique_glyphnames),
    ("name/repeating_characters", name_repeating_characters),
    ("opentype/unitsperem", opentype_unitsperem),
    ("opentype/post_table_version", opentype_post_table_version),
    (
        "opentype/layout_valid_feature_tags",
        opentype_layout_valid_feature_tags,
    ),
    (
        "opentype/layout_valid_script_tags",
        opentype_layout_valid_script_tags,
    ),
    (
        "opentype/layout_valid_language_tags",
        opentype_layout_valid_language_tags,
    ),
    ("opentype/postscript_name", opentype_postscript_name),
    (
        "opentype/loca/maxp_num_glyphs",
        opentype_loca_maxp_num_glyphs,
    ),
    ("opentype/maxadvancewidth", opentype_maxadvancewidth),
    ("opentype/maxp_version", opentype_maxp_version),
    ("opentype/name/empty_records", opentype_name_empty_records),
    (
        "opentype/name/postscript_name_consistency",
        opentype_name_postscript_name_consistency,
    ),
    (
        "opentype/name/match_familyname_fullfont",
        opentype_name_match_familyname_fullfont,
    ),
    ("opentype/fsselection_wws", opentype_fsselection_wws),
    ("opentype/weight_class_fvar", opentype_weight_class_fvar),
    ("opentype/code_pages", opentype_code_pages),
    (
        "opentype/varfont/same_size_instance_records",
        opentype_varfont_same_size_instance_records,
    ),
    ("opentype/fvar/valid_range", opentype_fvar_valid_range),
    (
        "opentype/fvar/registered_axis_tags",
        opentype_fvar_registered_axis_tags,
    ),
    ("opentype/caret_slope", opentype_caret_slope),
    ("opentype/xavgcharwidth", opentype_xavgcharwidth),
    (
        "opentype/fvar/axis_ranges_correct",
        opentype_fvar_axis_ranges_correct,
    ),
    (
        "opentype/fvar/regular_coords_correct",
        opentype_fvar_regular_coords_correct,
    ),
    ("opentype/font_version", opentype_font_version),
    (
        "opentype/varfont/foundry_defined_tag_name",
        opentype_varfont_foundry_defined_tag_name,
    ),
    (
        "opentype/varfont/distinct_instance_records",
        opentype_varfont_distinct_instance_records,
    ),
    (
        "opentype/varfont/valid_nameids",
        opentype_varfont_valid_nameids,
    ),
    (
        "opentype/varfont/valid_default_instance_nameids",
        opentype_varfont_valid_default_instance_nameids,
    ),
    (
        "opentype/varfont/STAT_axis_record_for_each_axis",
        opentype_varfont_stat_axis_record_for_each_axis,
    ),
    (
        "opentype/family_naming_recommendations",
        opentype_family_naming_recommendations,
    ),
    ("opentype/glyf_unused_data", opentype_glyf_unused_data),
    ("opentype/vendor_id", opentype_vendor_id),
    ("opentype/GDEF_spacing_marks", opentype_gdef_spacing_marks),
    ("arabic_spacing_symbols", universal_arabic_spacing_symbols),
    ("legacy_accents", universal_legacy_accents),
    ("ligature_carets", universal_ligature_carets),
    ("color_cpal_brightness", universal_color_cpal_brightness),
    ("universal/required_name_ids", universal_required_name_ids),
    ("has_glyphs", universal_has_glyphs),
    ("has_unicodes", universal_has_unicodes),
    ("has_features", universal_has_features),
    ("file_size", universal_file_size),
    ("field_values", universal_field_values),
    ("fontdata_namecheck", universal_fontdata_namecheck),
    (
        "googlefonts/name/familyname_first_char",
        googlefonts_name_familyname_first_char,
    ),
    (
        "googlefonts/name/description_max_length",
        googlefonts_name_description_max_length,
    ),
    (
        "googlefonts/name/version_format",
        googlefonts_name_version_format,
    ),
    ("googlefonts/name/line_breaks", googlefonts_name_line_breaks),
    ("googlefonts/name/rfn", googlefonts_name_rfn),
    (
        "googlefonts/name/illegal_particles",
        googlefonts_name_illegal_particles,
    ),
    ("googlefonts/separator_glyphs", googlefonts_separator_glyphs),
    ("googlefonts/varfont/has_HVAR", googlefonts_varfont_has_hvar),
    (
        "googlefonts/varfont/slnt_needs_italic",
        googlefonts_varfont_slnt_needs_italic,
    ),
    ("googlefonts/fstype", googlefonts_fstype),
    ("googlefonts/unitsperem", googlefonts_unitsperem),
    ("googlefonts/use_typo_metrics", googlefonts_use_typo_metrics),
    ("googlefonts/no_oblique_bit", googlefonts_no_oblique_bit),
    ("googlefonts/color_fonts", googlefonts_color_fonts),
    (
        "googlefonts/has_ttfautohint_params",
        googlefonts_has_ttfautohint_params,
    ),
    (
        "googlefonts/parametric_axes_hidden",
        googlefonts_parametric_axes_hidden,
    ),
    ("STAT_in_statics", stat_in_statics),
    ("whitespace_ink", whitespace_ink),
    ("nested_components", nested_components),
    ("transformed_components", transformed_components),
    ("opentype/GDEF_mark_chars", opentype_gdef_mark_chars),
    ("opentype/GDEF_non_mark_chars", opentype_gdef_non_mark_chars),
    (
        "opentype/glyf_non_transformed_duplicate_components",
        opentype_glyf_non_transformed_duplicate_components,
    ),
    (
        "opentype/points_out_of_bounds",
        opentype_points_out_of_bounds,
    ),
    ("opentype/hmtx_cff_num_glyphs", opentype_hmtx_cff_num_glyphs),
    (
        "opentype/name/postscript_vs_cff",
        opentype_name_postscript_vs_cff,
    ),
    ("googlefonts/gasp", googlefonts_gasp),
    ("googlefonts/old_ttfautohint", googlefonts_old_ttfautohint),
    ("googlefonts/name/license_url", googlefonts_name_license_url),
    ("googlefonts/vendor_id", googlefonts_vendor_id),
    (
        "googlefonts/family_name_compliance",
        googlefonts_family_name_compliance,
    ),
    (
        "googlefonts/name/mandatory_entries",
        googlefonts_name_mandatory_entries,
    ),
    ("valid_glyphnames", valid_glyphnames),
    ("empty_letters", empty_letters),
    ("base_has_width", base_has_width),
    ("alt_caron", alt_caron),
    ("contour_count", universal_contour_count),
    ("opentype/monospace", opentype_monospace),
    ("STAT_strings", stat_strings),
    ("googlefonts/STAT/axis_order", googlefonts_stat_axis_order),
    (
        "googlefonts/STAT/opsz_not_elided",
        googlefonts_stat_opsz_not_elided,
    ),
    ("googlefonts/vertical_metrics", googlefonts_vertical_metrics),
    ("googlefonts/name/license", googlefonts_name_license),
    (
        "googlefonts/meta/script_lang_tags",
        googlefonts_meta_script_lang_tags,
    ),
    (
        "family/uniqueness_first_31_characters",
        crate::audit::fontspector_wave18::family_uniqueness_first_31_characters,
    ),
    (
        "family/vertical_metrics",
        crate::audit::fontspector_wave18::family_vertical_metrics,
    ),
    (
        "family/win_ascent_and_descent",
        crate::audit::fontspector_wave18::family_win_ascent_and_descent,
    ),
    (
        "typographic_family_name",
        crate::audit::fontspector_wave18::typographic_family_name,
    ),
    (
        "varfont/consistent_axes",
        crate::audit::fontspector_wave18::varfont_consistent_axes,
    ),
    (
        "opentype/STAT/ital_axis",
        crate::audit::fontspector_wave18::opentype_stat_ital_axis,
    ),
    (
        "opentype/family/bold_italic_unique_for_nameid1",
        crate::audit::fontspector_wave18::opentype_family_bold_italic_unique_for_nameid1,
    ),
    (
        "opentype/family/consistent_family_name",
        crate::audit::fontspector_wave18::opentype_family_consistent_family_name,
    ),
    (
        "opentype/family/equal_font_versions",
        crate::audit::fontspector_wave18::opentype_family_equal_font_versions,
    ),
    (
        "opentype/family/max_4_fonts_per_family_name",
        crate::audit::fontspector_wave18::opentype_family_max_4_fonts_per_family_name,
    ),
    (
        "opentype/family/panose_familytype",
        crate::audit::fontspector_wave18::opentype_family_panose_familytype,
    ),
    (
        "opentype/family/underline_thickness",
        crate::audit::fontspector_wave18::opentype_family_underline_thickness,
    ),
    (
        "opentype/family/unique_names",
        crate::audit::fontspector_wave18::opentype_family_unique_names,
    ),
    (
        "opentype/varfont/family_axis_ranges",
        crate::audit::fontspector_wave18::opentype_varfont_family_axis_ranges,
    ),
    (
        "googlefonts/article/images",
        crate::audit::fontspector_wave18::googlefonts_article_images,
    ),
    (
        "googlefonts/axes_match",
        crate::audit::fontspector_wave18::googlefonts_axes_match,
    ),
    (
        "googlefonts/description/broken_links",
        crate::audit::fontspector_wave18::googlefonts_description_broken_links,
    ),
    (
        "googlefonts/description/eof_linebreak",
        crate::audit::fontspector_wave18::googlefonts_description_eof_linebreak,
    ),
    (
        "googlefonts/description/git_url",
        crate::audit::fontspector_wave18::googlefonts_description_git_url,
    ),
    (
        "googlefonts/description/has_article",
        crate::audit::fontspector_wave18::googlefonts_description_has_article,
    ),
    (
        "googlefonts/description/has_unsupported_elements",
        crate::audit::fontspector_wave18::googlefonts_description_has_unsupported_elements,
    ),
    (
        "googlefonts/description/min_length",
        crate::audit::fontspector_wave18::googlefonts_description_min_length,
    ),
    (
        "googlefonts/description/no_free_word",
        crate::audit::fontspector_wave18::googlefonts_description_no_free_word,
    ),
    (
        "googlefonts/description/urls",
        crate::audit::fontspector_wave18::googlefonts_description_urls,
    ),
    (
        "googlefonts/description/valid_html",
        crate::audit::fontspector_wave18::googlefonts_description_valid_html,
    ),
    (
        "googlefonts/family/equal_codepoint_coverage",
        crate::audit::fontspector_wave18::googlefonts_family_equal_codepoint_coverage,
    ),
    (
        "googlefonts/family/file_size",
        crate::audit::fontspector_wave18::googlefonts_family_file_size,
    ),
    (
        "googlefonts/family/has_license",
        crate::audit::fontspector_wave18::googlefonts_family_has_license,
    ),
    (
        "googlefonts/family/italics_have_roman_counterparts",
        crate::audit::fontspector_wave18::googlefonts_family_italics_have_roman_counterparts,
    ),
    (
        "googlefonts/family/tnum_horizontal_metrics",
        crate::audit::fontspector_wave18::googlefonts_family_tnum_horizontal_metrics,
    ),
    (
        "googlefonts/font_copyright",
        crate::audit::fontspector_wave18::googlefonts_font_copyright,
    ),
    (
        "googlefonts/glyph_coverage",
        crate::audit::fontspector_wave18::googlefonts_glyph_coverage,
    ),
    (
        "googlefonts/license/OFL_body_text",
        crate::audit::fontspector_wave18::googlefonts_license_ofl_body_text,
    ),
    (
        "googlefonts/license/OFL_copyright",
        crate::audit::fontspector_wave18::googlefonts_license_ofl_copyright,
    ),
    (
        "googlefonts/metadata/axes",
        crate::audit::fontspector_wave18::googlefonts_metadata_axes,
    ),
    (
        "googlefonts/metadata/broken_links",
        crate::audit::fontspector_wave18::googlefonts_metadata_broken_links,
    ),
    (
        "googlefonts/metadata/can_render_samples",
        crate::audit::fontspector_wave18::googlefonts_metadata_can_render_samples,
    ),
    (
        "googlefonts/metadata/category",
        crate::audit::fontspector_wave18::googlefonts_metadata_category,
    ),
    (
        "googlefonts/metadata/consistent_repo_urls",
        crate::audit::fontspector_wave18::googlefonts_metadata_consistent_repo_urls,
    ),
    (
        "googlefonts/metadata/consistent_with_fonts",
        crate::audit::fontspector_wave18::googlefonts_metadata_consistent_with_fonts,
    ),
    (
        "googlefonts/metadata/copyright",
        crate::audit::fontspector_wave18::googlefonts_metadata_copyright,
    ),
    (
        "googlefonts/metadata/designer_profiles",
        crate::audit::fontspector_wave18::googlefonts_metadata_designer_profiles,
    ),
    (
        "googlefonts/metadata/escaped_strings",
        crate::audit::fontspector_wave18::googlefonts_metadata_escaped_strings,
    ),
    (
        "googlefonts/metadata/family_directory_name",
        crate::audit::fontspector_wave18::googlefonts_metadata_family_directory_name,
    ),
    (
        "googlefonts/metadata/familyname",
        crate::audit::fontspector_wave18::googlefonts_metadata_familyname,
    ),
    (
        "googlefonts/metadata/has_regular",
        crate::audit::fontspector_wave18::googlefonts_metadata_has_regular,
    ),
    (
        "googlefonts/metadata/license",
        crate::audit::fontspector_wave18::googlefonts_metadata_license,
    ),
    (
        "googlefonts/metadata/primary_script",
        crate::audit::fontspector_wave18::googlefonts_metadata_primary_script,
    ),
    (
        "googlefonts/metadata/regular_is_400",
        crate::audit::fontspector_wave18::googlefonts_metadata_regular_is_400,
    ),
    (
        "googlefonts/metadata/reserved_font_name",
        crate::audit::fontspector_wave18::googlefonts_metadata_reserved_font_name,
    ),
    (
        "googlefonts/metadata/subsets_correct",
        crate::audit::fontspector_wave18::googlefonts_metadata_subsets_correct,
    ),
    (
        "googlefonts/metadata/unreachable_subsetting",
        crate::audit::fontspector_wave18::googlefonts_metadata_unreachable_subsetting,
    ),
    (
        "googlefonts/metadata/valid_primary_script_language",
        crate::audit::fontspector_wave18::googlefonts_metadata_valid_primary_script_language,
    ),
    (
        "googlefonts/metadata/validate",
        crate::audit::fontspector_wave18::googlefonts_metadata_validate,
    ),
    (
        "googlefonts/metadata/weightclass",
        crate::audit::fontspector_wave18::googlefonts_metadata_weightclass,
    ),
    (
        "googlefonts/repo/ascii_filenames",
        crate::audit::fontspector_wave18::googlefonts_repo_ascii_filenames,
    ),
    (
        "googlefonts/repo/vf_has_static_fonts",
        crate::audit::fontspector_wave18::googlefonts_repo_vf_has_static_fonts,
    ),
    (
        "googlefonts/tofu",
        crate::audit::fontspector_wave18::googlefonts_tofu,
    ),
    (
        "outline_alignment_miss",
        crate::audit::fontspector_wave19::outline_alignment_miss,
    ),
    (
        "outline_colinear_vectors",
        crate::audit::fontspector_wave19::outline_colinear_vectors,
    ),
    (
        "outline_direction",
        crate::audit::fontspector_wave19::outline_direction,
    ),
    (
        "outline_jaggy_segments",
        crate::audit::fontspector_wave19::outline_jaggy_segments,
    ),
    (
        "outline_semi_vertical",
        crate::audit::fontspector_wave19::outline_semi_vertical,
    ),
    (
        "outline_short_segments",
        crate::audit::fontspector_wave19::outline_short_segments,
    ),
    (
        "overlapping_path_segments",
        crate::audit::fontspector_wave19::overlapping_path_segments,
    ),
    (
        "missing_small_caps_glyphs",
        crate::audit::fontspector_wave19::missing_small_caps_glyphs,
    ),
    (
        "overlaps_bit",
        crate::audit::fontspector_wave19::overlaps_bit,
    ),
    (
        "unreachable_glyphs",
        crate::audit::fontspector_wave19::unreachable_glyphs,
    ),
    (
        "arabic_high_hamza",
        crate::audit::fontspector_wave19::arabic_high_hamza,
    ),
    (
        "case_mapping",
        crate::audit::fontspector_wave19::case_mapping,
    ),
    (
        "dotted_circle",
        crate::audit::fontspector_wave19::dotted_circle,
    ),
    (
        "opentype/fsselection",
        crate::audit::fontspector_wave20::opentype_fsselection,
    ),
    (
        "opentype/italic_angle",
        crate::audit::fontspector_wave20::opentype_italic_angle,
    ),
    (
        "opentype/mac_style",
        crate::audit::fontspector_wave20::opentype_mac_style,
    ),
    (
        "opentype/slant_direction",
        crate::audit::fontspector_wave20::opentype_slant_direction,
    ),
    (
        "adobefonts/STAT_strings",
        crate::audit::fontspector_wave20::adobefonts_stat_strings,
    ),
    (
        "googlefonts/STAT/axisregistry",
        crate::audit::fontspector_wave20::googlefonts_stat_axisregistry,
    ),
    (
        "googlefonts/STAT/compulsory_axis_values",
        crate::audit::fontspector_wave20::googlefonts_stat_compulsory_axis_values,
    ),
    (
        "googlefonts/metadata/valid_nameid25",
        crate::audit::fontspector_wave20::googlefonts_metadata_valid_nameid25,
    ),
    (
        "googlefonts/fvar_instances",
        crate::audit::fontspector_wave20::googlefonts_fvar_instances,
    ),
    (
        "googlefonts/weightclass",
        crate::audit::fontspector_wave20::googlefonts_weightclass,
    ),
    (
        "suspicious_sidebearings",
        crate::audit::fontspector_wave21::suspicious_sidebearings,
    ),
    (
        "tabular_kerning",
        crate::audit::fontspector_wave21::tabular_kerning,
    ),
    (
        "hinting_impact",
        crate::audit::fontspector_wave21::hinting_impact,
    ),
    (
        "freetype_rasterizer",
        crate::audit::fontspector_wave21::freetype_rasterizer,
    ),
    (
        "interpolation_issues",
        crate::audit::fontspector_wave21::interpolation_issues,
    ),
    (
        "varfont/duplexed_axis_reflow",
        crate::audit::fontspector_wave21::varfont_duplexed_axis_reflow,
    ),
    (
        "googlefonts/cjk_vertical_metrics",
        crate::audit::fontspector_wave22::googlefonts_cjk_vertical_metrics,
    ),
    (
        "googlefonts/cjk_vertical_metrics_regressions",
        crate::audit::fontspector_wave22::googlefonts_cjk_vertical_metrics_regressions,
    ),
    (
        "googlefonts/vertical_metrics_regressions",
        crate::audit::fontspector_wave22::googlefonts_vertical_metrics_regressions,
    ),
    ("soft_dotted", crate::audit::fontspector_wave22::soft_dotted),
    (
        "googlefonts/render_own_name",
        crate::audit::fontspector_wave22::googlefonts_render_own_name,
    ),
    (
        "googlefonts/font_names",
        crate::audit::fontspector_wave23::googlefonts_font_names,
    ),
    (
        "googlefonts/axisregistry/fvar_axis_defaults",
        crate::audit::fontspector_wave23::googlefonts_axisregistry_fvar_axis_defaults,
    ),
    (
        "googlefonts/axisregistry/fvar_axis_ranges",
        crate::audit::fontspector_wave23::googlefonts_axisregistry_fvar_axis_ranges,
    ),
    (
        "shaping/forbidden",
        crate::audit::fontspector_wave23::shaping_forbidden,
    ),
    (
        "shaping/regression",
        crate::audit::fontspector_wave23::shaping_regression,
    ),
    (
        "googlefonts/glyphsets/shape_languages",
        crate::audit::fontspector_wave23::googlefonts_glyphsets_shape_languages,
    ),
    (
        "googlefonts/version_bump",
        crate::audit::fontspector_wave23::googlefonts_version_bump,
    ),
    (
        "googlefonts/repo/dirname_matches_nameid_1",
        crate::audit::fontspector_wave23::googlefonts_repo_dirname_matches_nameid_1,
    ),
    (
        "googlefonts/canonical_filename",
        crate::audit::fontspector_wave23::googlefonts_canonical_filename,
    ),
];

/// The 76 Fontspector checks whose inputs the per-font audit does not carry:
/// a collection of sibling fonts, side-car files (`DESCRIPTION`,
/// `METADATA.pb`, `LICENSE`/`OFL.txt`), file paths, network access, project
/// configuration, or an external shaping/interpolation engine. They stay
/// registered under their verbatim ids and deliberately return no issues
/// (Fontspector skips them without that context), mirroring Ruby's
/// `ContextSkippedCheck` base class; the other 153 checks of the 229-check
/// profile are implemented.
pub const CONTEXT_SKIPPED: &[&str] = &[
    "family/uniqueness_first_31_characters",
    "family/vertical_metrics",
    "family/win_ascent_and_descent",
    "field_values",
    "file_size",
    "fontdata_namecheck",
    "googlefonts/article/images",
    "googlefonts/axes_match",
    "googlefonts/canonical_filename",
    "googlefonts/cjk_vertical_metrics_regressions",
    "googlefonts/description/broken_links",
    "googlefonts/description/eof_linebreak",
    "googlefonts/description/git_url",
    "googlefonts/description/has_article",
    "googlefonts/description/has_unsupported_elements",
    "googlefonts/description/min_length",
    "googlefonts/description/no_free_word",
    "googlefonts/description/urls",
    "googlefonts/description/valid_html",
    "googlefonts/family/equal_codepoint_coverage",
    "googlefonts/family/file_size",
    "googlefonts/family/has_license",
    "googlefonts/family/italics_have_roman_counterparts",
    "googlefonts/family/tnum_horizontal_metrics",
    "googlefonts/font_copyright",
    "googlefonts/glyph_coverage",
    "googlefonts/glyphsets/shape_languages",
    "googlefonts/license/OFL_body_text",
    "googlefonts/license/OFL_copyright",
    "googlefonts/metadata/axes",
    "googlefonts/metadata/broken_links",
    "googlefonts/metadata/can_render_samples",
    "googlefonts/metadata/category",
    "googlefonts/metadata/consistent_repo_urls",
    "googlefonts/metadata/consistent_with_fonts",
    "googlefonts/metadata/copyright",
    "googlefonts/metadata/designer_profiles",
    "googlefonts/metadata/escaped_strings",
    "googlefonts/metadata/family_directory_name",
    "googlefonts/metadata/familyname",
    "googlefonts/metadata/has_regular",
    "googlefonts/metadata/license",
    "googlefonts/metadata/primary_script",
    "googlefonts/metadata/regular_is_400",
    "googlefonts/metadata/reserved_font_name",
    "googlefonts/metadata/subsets_correct",
    "googlefonts/metadata/unreachable_subsetting",
    "googlefonts/metadata/valid_primary_script_language",
    "googlefonts/metadata/validate",
    "googlefonts/metadata/weightclass",
    "googlefonts/name/license",
    "googlefonts/repo/ascii_filenames",
    "googlefonts/repo/dirname_matches_nameid_1",
    "googlefonts/repo/vf_has_static_fonts",
    "googlefonts/tofu",
    "googlefonts/version_bump",
    "googlefonts/vertical_metrics_regressions",
    "has_features",
    "has_glyphs",
    "has_unicodes",
    "interpolation_issues",
    "opentype/STAT/ital_axis",
    "opentype/family/bold_italic_unique_for_nameid1",
    "opentype/family/consistent_family_name",
    "opentype/family/equal_font_versions",
    "opentype/family/max_4_fonts_per_family_name",
    "opentype/family/panose_familytype",
    "opentype/family/underline_thickness",
    "opentype/family/unique_names",
    "opentype/varfont/family_axis_ranges",
    "opentype/vendor_id",
    "shaping/forbidden",
    "shaping/regression",
    "typographic_family_name",
    "universal/required_name_ids",
    "varfont/consistent_axes",
];

/// Whether `code` is a deliberate per-font no-op (see [`CONTEXT_SKIPPED`]).
pub fn context_skipped(code: &str) -> bool {
    CONTEXT_SKIPPED.binary_search(&code).is_ok()
}

/// Run every fontspector check; a check that errs becomes a fatal
/// `"Check <code> failed to execute: <Class>: <message>"` issue.
pub fn run_checks(font: &Font<'_>) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (code, check) in REGISTRY {
        match check(font) {
            Ok(v) => issues.extend(v),
            Err(e) => issues.push(e.into_issue(code)),
        }
    }
    issues
}

fn err(code: &'static str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Error, message).at(loc)
}

fn warn(code: &'static str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Warning, message).at(loc)
}

fn info(code: &'static str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Info, message).at(loc)
}

fn cmap_map(cmap: &Cmap) -> HashMap<u32, u32> {
    cmap.mappings().into_iter().collect()
}

/// Ruby `format_number`: integral floats print as integers.
fn format_number(v: f64) -> String {
    if v == (v as i64) as f64 {
        (v as i64).to_string()
    } else {
        float_to_s(v)
    }
}

/// Ruby `String#strip` whitespace set.
fn rb_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\0')
}

fn rb_rstrip(s: &str) -> &str {
    s.trim_end_matches(rb_space)
}

fn rb_lstrip(s: &str) -> &str {
    s.trim_start_matches(rb_space)
}

// ── sfnt_version ────────────────────────────────────────────────────────────

/// Ruby's `font.header.sfnt_version`: the WOFF/WOFF2 header objects have no
/// such method, so the check raises `NoMethodError` (a fatal issue).
fn sfnt_version_value(font: &Font<'_>) -> Result<u32, CheckError> {
    match font.format() {
        Format::Woff => Err(CheckError::new(
            "NoMethodError",
            "undefined method 'sfnt_version' for an instance of Fontisan::WoffHeader",
        )),
        Format::Woff2 => Err(CheckError::new(
            "NoMethodError",
            "undefined method 'sfnt_version' for an instance of Fontisan::Woff2::Woff2Header",
        )),
        _ => Ok(font.sfnt_version),
    }
}

fn sfnt_version(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let v = sfnt_version_value(font)?;
    if font.has_table("glyf") && v != 0x0001_0000 {
        return Ok(vec![err(
            "sfnt_version",
            format!(
                "Font with TrueType outlines has incorrect sfntVersion value 0x{v:08X} (expected 0x00010000)"
            ),
            "header.sfntVersion",
        )]);
    }
    if (font.has_table("CFF ") || font.has_table("CFF2")) && v != 0x4F54_544F {
        return Ok(vec![err(
            "sfnt_version",
            format!(
                "Font with CFF data has incorrect sfntVersion value 0x{v:08X} (expected 'OTTO' 0x4F54544F)"
            ),
            "header.sfntVersion",
        )]);
    }
    Ok(vec![])
}

// ── unwanted_tables / unwanted_aat_tables ──────────────────────────────────

const UNWANTED_TABLES: &[(&str, &str)] = &[
    ("FFTM", "redundant FontForge timestamp info"),
    ("TTFA", "redundant TTFAutohint table"),
    ("TSI0", "data only used in VTT"),
    ("TSI1", "data only used in VTT"),
    ("TSI2", "data only used in VTT"),
    ("TSI3", "data only used in VTT"),
    ("TSI5", "data only used in VTT"),
    ("TSIC", "data only used in VTT"),
    ("TSIV", "data only used in VOLT"),
    ("TSIP", "data only used in VOLT"),
    ("TSIS", "data only used in VOLT"),
    ("TSID", "data only used in VOLT"),
    ("TSIJ", "data only used in VOLT"),
    ("TSIB", "data only used in VOLT"),
    ("prop", "AAT table; new fonts should not use it"),
    ("Debg", "FontTools debugging table"),
];

fn unwanted_tables(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut v = Vec::new();
    for (tag, reason) in UNWANTED_TABLES {
        if font.has_table(tag) {
            v.push(err(
                "unwanted_tables",
                format!("Unwanted table '{tag}': {reason}"),
                &format!("tables.{tag}"),
            ));
        }
    }
    Ok(v)
}

const UNWANTED_AAT_TABLES: &[&str] = &[
    "acnt", "ankr", "bdat", "bhed", "bloc", "bmap", "bsln", "EBSC", "fdsc", "feat", "fond", "gcid",
    "just", "kerx", "lcar", "ltag", "mort", "morx", "opbd", "prop", "trak", "xref", "Zaph",
];

fn unwanted_aat_tables(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut v = Vec::new();
    for tag in UNWANTED_AAT_TABLES {
        if font.has_table(tag) {
            v.push(err(
                "unwanted_aat_tables",
                format!("Unwanted AAT table '{tag}' was found in the font and should be removed"),
                &format!("tables.{tag}"),
            ));
        }
    }
    Ok(v)
}

// ── linegaps ────────────────────────────────────────────────────────────────

fn linegaps(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !(font.has_table("OS/2") && font.has_table("hhea")) {
        return Ok(vec![]);
    }
    let os2 = need(font.os2(), "s_typo_line_gap")?;
    let hhea = need(font.hhea(), "line_gap")?;
    let mut v = Vec::new();
    if hhea.line_gap != 0 {
        v.push(warn(
            "linegaps",
            format!("hhea lineGap is not equal to 0 (is {})", hhea.line_gap),
            "hhea.lineGap",
        ));
    }
    if os2.s_typo_line_gap != 0 {
        v.push(warn(
            "linegaps",
            format!(
                "OS/2 sTypoLineGap is not equal to 0 (is {})",
                os2.s_typo_line_gap
            ),
            "OS/2.sTypoLineGap",
        ));
    }
    Ok(v)
}

// ── os2_metrics_match_hhea ─────────────────────────────────────────────────

const CJK_RANGES: &[(u32, u32)] = &[
    (0x1100, 0x11FF),
    (0x3040, 0x309F),
    (0x30A0, 0x30FF),
    (0x31F0, 0x31FF),
    (0x3100, 0x312F),
    (0x31A0, 0x31BF),
    (0x3130, 0x318F),
    (0x3200, 0x32FF),
    (0x3300, 0x33FF),
    (0xAC00, 0xD7AF),
    (0x4E00, 0x9FFF),
    (0x2E80, 0x2EFF),
    (0x2F00, 0x2FDF),
    (0x2FF0, 0x2FFF),
    (0x3400, 0x4DBF),
    (0x20000, 0x2A6DF),
    (0x3190, 0x319F),
    (0x31C0, 0x31EF),
    (0xF900, 0xFAFF),
    (0x2F800, 0x2FA1F),
];

fn is_cjk(cp: u32) -> bool {
    CJK_RANGES.iter().any(|(lo, hi)| (*lo..=*hi).contains(&cp))
}

fn cjk_font(font: &Font<'_>) -> bool {
    let Ok(Some(cmap)) = font.cmap() else {
        return false;
    };
    cmap.codepoints()
        .into_iter()
        .filter(|cp| is_cjk(*cp))
        .count()
        > 150
}

fn os2_metrics_match_hhea(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !(font.has_table("OS/2") && font.has_table("hhea")) || cjk_font(font) {
        return Ok(vec![]);
    }
    let os2 = need(font.os2(), "s_typo_ascender")?;
    let hhea = need(font.hhea(), "ascent")?;
    let mut v = Vec::new();
    if os2.s_typo_ascender != hhea.ascent {
        v.push(err(
            "os2_metrics_match_hhea",
            format!(
                "OS/2 sTypoAscender ({}) and hhea ascent ({}) must be equal.",
                os2.s_typo_ascender, hhea.ascent
            ),
            "OS/2.sTypoAscender",
        ));
    }
    if os2.s_typo_descender != hhea.descent {
        v.push(err(
            "os2_metrics_match_hhea",
            format!(
                "OS/2 sTypoDescender ({}) and hhea descent ({}) must be equal.",
                os2.s_typo_descender, hhea.descent
            ),
            "OS/2.sTypoDescender",
        ));
    }
    if os2.s_typo_line_gap != hhea.line_gap {
        v.push(err(
            "os2_metrics_match_hhea",
            format!(
                "OS/2 sTypoLineGap ({}) and hhea lineGap ({}) must be equal.",
                os2.s_typo_line_gap, hhea.line_gap
            ),
            "OS/2.sTypoLineGap",
        ));
    }
    Ok(v)
}

// ── integer_ppem_if_hinted ─────────────────────────────────────────────────

fn integer_ppem_if_hinted(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fpgm") {
        return Ok(vec![]);
    }
    let head = need(font.head(), "flags")?;
    if head.flags & 0x0008 != 0 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "integer_ppem_if_hinted",
        "This is a hinted font, so it must have bit 3 set on the flags of the head table, so that PPEM values will be rounded into an integer value.",
        "head.flags",
    )])
}

// ── whitespace_glyphs / whitespace_widths ──────────────────────────────────

fn whitespace_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let set: HashSet<u32> = cmap.codepoints().into_iter().collect();
    let mut v = Vec::new();
    for cp in [0x0020u32, 0x00A0] {
        if !set.contains(&cp) {
            v.push(err(
                "whitespace_glyphs",
                format!("Whitespace glyph missing for codepoint 0x{cp:04X}"),
                "cmap",
            ));
        }
    }
    Ok(v)
}

fn whitespace_widths(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    // Ruby: cmap = font.table("cmap"); hmtx = font.table("hmtx");
    //       hhea = font.table("hhea"); maxp = font.table("maxp")
    //       return [] unless cmap && hmtx && hhea && maxp
    let cmap = font.cmap().map_err(check_error)?;
    let has_hmtx = font.has_table("hmtx");
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let (Some(cmap), true, Some(hhea), Some(maxp)) = (cmap, has_hmtx, hhea, maxp) else {
        return Ok(vec![]);
    };
    let map = cmap_map(&cmap);
    let (Some(&space), Some(&nbsp)) = (map.get(&0x0020), map.get(&0x00A0)) else {
        return Ok(vec![]);
    };
    let metrics = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let space_width = metrics.advance_width(space).map(u32::from).unwrap_or(0);
    let nbsp_width = metrics.advance_width(nbsp).map(u32::from).unwrap_or(0);
    if space_width == nbsp_width {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "whitespace_widths",
        format!(
            "The space glyph is {space_width} font units wide, non-breaking space is {nbsp_width} font units wide; both should be positive and the same."
        ),
        "hmtx.advanceWidth",
    )])
}

// ── dsig ───────────────────────────────────────────────────────────────────

fn dsig(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("DSIG") {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "dsig",
        "This font has a digital signature (DSIG table) which is only required on old programs like MS Office 2013 in order to work properly. The current recommendation is to completely remove the DSIG table.",
        "tables.DSIG",
    )])
}

// ── no_mac_entries ─────────────────────────────────────────────────────────

fn no_mac_entries(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for r in &name.records {
        if r.platform_id == 1 {
            v.push(err(
                "no_mac_entries",
                format!(
                    "Please remove name ID {} (Macintosh platform=1 name record)",
                    r.name_id
                ),
                &format!("name.nameID.{}.platform", r.name_id),
            ));
        }
    }
    Ok(v)
}

// ── control_chars ──────────────────────────────────────────────────────────

fn control_chars(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let set: HashSet<u32> = cmap.codepoints().into_iter().collect();
    let mut v = Vec::new();
    for cp in 0x01u32..=0x1F {
        if cp == 0x0D || !set.contains(&cp) {
            continue;
        }
        v.push(err(
            "control_chars",
            format!("Unacceptable control character U+{cp:04X} found in font"),
            &format!("cmap.U+{cp:04X}"),
        ));
    }
    Ok(v)
}

// ── name/trailing_spaces ───────────────────────────────────────────────────

fn name_trailing_spaces(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for rec in &name.records {
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let info = format!(
            "{}/{}/{}/{}",
            rec.platform_id, rec.encoding_id, rec.language_id, rec.name_id
        );
        let loc = format!("name.{info}");
        if value != rb_rstrip(&value) {
            v.push(err(
                "name/trailing_spaces",
                format!(
                    "Name table record {info} has trailing spaces that must be removed: `{value}`"
                ),
                &loc,
            ));
        }
        if value != rb_lstrip(&value) {
            v.push(err(
                "name/trailing_spaces",
                format!(
                    "Name table record {info} has leading spaces that must be removed: `{value}`"
                ),
                &loc,
            ));
        }
    }
    Ok(v)
}

// ── name/no_copyright_on_description ───────────────────────────────────────

fn name_no_copyright_on_description(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let offending = name
        .records
        .iter()
        .any(|r| r.name_id == 10 && name.decode(r).is_some_and(|s| s.contains("opyright")));
    if !offending {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "name/no_copyright_on_description",
        "Some name records with ID=10 (NameID.DESCRIPTION) containing copyright info should be removed (perhaps these were added by a longstanding FontLab Studio 5.x bug that copied copyright notices to them.)",
        "name.nameID.10",
    )])
}

// ── smart_dropout ──────────────────────────────────────────────────────────

const SMART_DROPOUT_SEQ: &[u8] = &[0xB8, 0x01, 0xFF, 0x85, 0xB0, 0x04, 0x8D];

fn smart_dropout(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") || !font.has_table("prep") || font.has_table("TSI5") {
        return Ok(vec![]);
    }
    let found = font
        .prep()
        .map_err(check_error)?
        .is_some_and(|prep| prep.contains_sequence(SMART_DROPOUT_SEQ));
    if found {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "smart_dropout",
        "The 'prep' table does not contain TrueType instructions enabling smart dropout control. To fix, export the font with autohinting enabled, or run ttfautohint on the font, or run the `gftools fix-nonhinting` script.",
        "prep",
    )])
}

// ── name/char_restrictions ─────────────────────────────────────────────────

fn bad_postscript_char(c: char) -> bool {
    !c.is_ascii() || (c as u32) < 0x20 || c as u32 == 0x7F || "[]{}()<>/%".contains(c)
}

fn name_char_restrictions(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for id in [6u16, 20] {
        for rec in &name.records {
            if rec.name_id != id {
                continue;
            }
            let Some(value) = name.decode(rec) else {
                continue;
            };
            if value.chars().any(bad_postscript_char) {
                v.push(err(
                    "name/char_restrictions",
                    format!(
                        "Some namerecords with ID={id} (PostScript name) '{value}' contain disallowed characters."
                    ),
                    &format!("name.nameID.{id}"),
                ));
            }
        }
    }
    for rec in &name.records {
        if rec.name_id != 25 {
            continue;
        }
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if !value.chars().all(|c| c.is_ascii_alphanumeric()) {
            v.push(err(
                "name/char_restrictions",
                format!(
                    "Some namerecords with ID=25 (Variations PostScript Name Prefix) '{value}' contain disallowed characters."
                ),
                "name.nameID.25",
            ));
        }
    }
    Ok(v)
}

// ── name/family_and_style_max_length ──────────────────────────────────────

const RIBBI_SUFFIXES: &[&str] = &[" Regular", " Bold Italic", " Bold", " Italic"];

fn strip_ribbi(text: &str) -> String {
    RIBBI_SUFFIXES
        .iter()
        .fold(text.to_string(), |acc, s| acc.replacen(s, "", 1))
}

fn by_platform(name: &Name, name_id: u16) -> HashMap<(u16, u16, u16), String> {
    let mut map = HashMap::new();
    for rec in &name.records {
        if rec.name_id == name_id {
            map.insert(
                (rec.platform_id, rec.encoding_id, rec.language_id),
                name.decode(rec).unwrap_or_default(),
            );
        }
    }
    map
}

fn name_family_and_style_max_length(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for rec in &name.records {
        if rec.name_id != 4 {
            continue;
        }
        let text = strip_ribbi(&name.decode(rec).unwrap_or_default());
        let len = text.chars().count();
        if len > 32 {
            let too_long = len - 32;
            v.push(err(
                "name/family_and_style_max_length",
                format!(
                    "Name ID 4 'Full Font Name' exceeds 32 characters ({too_long} characters too long). This has been found to cause problems with the dropdown menu in old versions of Microsoft Word as well as shaping issues for some accented letters in Microsoft Word on Windows 10 and 11."
                ),
                "name.nameID.4",
            ));
        }
    }
    for rec in &name.records {
        if rec.name_id != 6 {
            continue;
        }
        let text = name.decode(rec).unwrap_or_default();
        let len = text.chars().count();
        if len > 27 {
            let too_long = len - 27;
            v.push(warn(
                "name/family_and_style_max_length",
                format!(
                    "Name ID 6 'PostScript Name' exceeds 27 characters ({too_long} characters too long). This has been found to cause problems with PostScript printers, especially on Mac platforms."
                ),
                "name.nameID.6",
            ));
        }
    }
    if font.has_table("fvar") {
        if let Some(fvar) = font.fvar().map_err(check_error)? {
            let families = by_platform(&name, 1);
            let typo_families = by_platform(&name, 16);
            for instance in &fvar.instances {
                let subfamily_id = instance.name_id;
                for rec in &name.records {
                    if rec.name_id != subfamily_id {
                        continue;
                    }
                    let key = (rec.platform_id, rec.encoding_id, rec.language_id);
                    let family = typo_families.get(&key).or_else(|| families.get(&key));
                    let Some(family) = family else {
                        continue;
                    };
                    let full = format!("{family} {}", name.decode(rec).unwrap_or_default());
                    let len = full.chars().count();
                    if len > 32 {
                        let too_long = len - 32;
                        v.push(err(
                            "name/family_and_style_max_length",
                            format!(
                                "Variable font instance name '{full}' formed by space-separated concatenation of font family name (nameID 1) and instance subfamily nameID {subfamily_id} exceeds 32 characters ({too_long} characters too long). This has been found to cause shaping issues for some accented letters in Microsoft Word on Windows 10 and 11."
                            ),
                            "fvar.instance",
                        ));
                    }
                }
            }
        }
    }
    Ok(v)
}

// ── mandatory_avar_table ───────────────────────────────────────────────────

fn mandatory_avar_table(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") || font.has_table("avar") {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "mandatory_avar_table",
        "The font does not include an avar table. If the progression rates of axes is linear and no user-mapping is expected, this is fine, and this check can be ignored or excluded.",
        "avar",
    )])
}

// ── varfont/unsupported_axes ───────────────────────────────────────────────

fn varfont_unsupported_axes(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let fvar = need(font.fvar(), "axes")?;
    if !fvar.axes.iter().any(|a| a.tag == "ital") {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "varfont/unsupported_axes",
        "The 'ital' axis is not supported yet in Google Chrome.",
        "fvar.axes.ital",
    )])
}

// ── fvar_instance_ps_names ─────────────────────────────────────────────────

fn fvar_instance_ps_names(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let fvar = need(font.fvar(), "instances")?;
    if fvar.instances.is_empty() {
        return Ok(vec![]);
    }
    let name = font.name().map_err(check_error)?;
    let mut v = Vec::new();
    for (index, instance) in fvar.instances.iter().enumerate() {
        let missing = match instance.postscript_name_id {
            None => true,
            Some(n) => n == 0xFFFF,
        };
        if !missing {
            continue;
        }
        let subfamily = name
            .as_ref()
            .and_then(|n| {
                n.records
                    .iter()
                    .filter(|r| r.name_id == instance.name_id)
                    .find_map(|r| n.decode(r))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("instance {index}"));
        v.push(err(
            "fvar_instance_ps_names",
            format!("Named instance '{subfamily}' (index {index}) lacks a PostScript name entry."),
            &format!("fvar.instances.{index}.postScriptNameID"),
        ));
    }
    Ok(v)
}

// ── fvar_name_entries ──────────────────────────────────────────────────────

fn fvar_name_entries(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let (Some(fvar), Some(name)) = (
        font.fvar().map_err(check_error)?,
        font.name().map_err(check_error)?,
    ) else {
        return Ok(vec![]);
    };
    let ids: HashSet<u16> = name.records.iter().map(|r| r.name_id).collect();
    let mut v = Vec::new();
    for instance in &fvar.instances {
        let name_id = instance.name_id;
        if ids.contains(&name_id) {
            continue;
        }
        let loc = fvar
            .axes
            .iter()
            .enumerate()
            .map(|(i, axis)| {
                let axis_name = name
                    .english_name(axis.name_id)
                    .unwrap_or_else(|| "????".to_string());
                let coord = instance
                    .coordinates_raw
                    .get(i)
                    .map(|raw| float_to_s(*raw as f64 / 65536.0))
                    .unwrap_or_default();
                format!("{axis_name}={coord}")
            })
            .collect::<Vec<_>>()
            .join(" ");
        v.push(err(
            "fvar_name_entries",
            format!(
                "Named instance with coordinates '{loc}' lacks an entry on the name table (nameID={name_id})."
            ),
            &format!("fvar.instances.nameID.{name_id}"),
        ));
    }
    Ok(v)
}

// ── soft_hyphen ────────────────────────────────────────────────────────────

fn soft_hyphen(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    if !cmap_map(&cmap).contains_key(&0x00AD) {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "soft_hyphen",
        "This font has a 'Soft Hyphen' character. The 'Soft Hyphen' character is used to mark a hyphenation possibility within a word, but it is recommended to not include it in the font at all, because discretionary hyphenation should be handled at the level of the shaping engine, not the font.",
        "cmap.U+00AD",
    )])
}

// ── rupee ──────────────────────────────────────────────────────────────────

const INDIC_DETECTION: &[u32] = &[
    0x0988, 0x0908, 0x0A88, 0x0A08, 0x0D08, 0x0B08, 0xABC8, 0x1C58, 0x0B88, 0x0C08,
];

fn rupee(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let map = match font.cmap().map_err(check_error)? {
        Some(cmap) => cmap_map(&cmap),
        None => HashMap::new(),
    };
    if map.contains_key(&0x20B9) {
        return Ok(vec![]);
    }
    let indic = INDIC_DETECTION.iter().any(|cp| map.contains_key(cp));
    if indic {
        Ok(vec![err(
            "rupee",
            "Font appears to be an Indic font but is missing the Indian Rupee Sign glyph. Please add a glyph for Indian Rupee Sign (₹) at codepoint U+20B9.",
            "cmap.U+20B9",
        )])
    } else {
        Ok(vec![warn(
            "rupee",
            "Font is missing the Indian Rupee Sign glyph. Please add a glyph for Indian Rupee Sign (₹) at codepoint U+20B9.",
            "cmap.U+20B9",
        )])
    }
}

// ── math_signs_width ───────────────────────────────────────────────────────

/// Fontspector's COMMON_WIDTH_MATH_CHARS (same 314 codepoints as
/// `fontisan/config/math_signs_width.yml`).
const MATH_SIGNS: &[u32] = &[
    43, 60, 61, 62, 172, 177, 215, 247, 8712, 8713, 8715, 8716, 8722, 8723, 8724, 8733, 8735, 8736,
    8737, 8738, 8759, 8760, 8761, 8762, 8763, 8764, 8765, 8766, 8767, 8769, 8770, 8771, 8772, 8773,
    8774, 8775, 8776, 8777, 8778, 8779, 8780, 8781, 8782, 8783, 8784, 8785, 8786, 8787, 8790, 8791,
    8792, 8793, 8794, 8795, 8796, 8797, 8798, 8799, 8800, 8801, 8802, 8803, 8804, 8805, 8806, 8807,
    8808, 8809, 8813, 8814, 8815, 8816, 8817, 8818, 8819, 8820, 8821, 8822, 8823, 8824, 8825, 8826,
    8827, 8828, 8829, 8830, 8831, 8832, 8833, 8834, 8835, 8836, 8837, 8838, 8839, 8840, 8841, 8842,
    8843, 8847, 8848, 8849, 8850, 8866, 8867, 8868, 8869, 8872, 8880, 8881, 8882, 8883, 8884, 8885,
    8889, 8894, 8903, 8909, 8912, 8913, 8917, 8918, 8919, 8922, 8923, 8924, 8925, 8926, 8927, 8928,
    8929, 8930, 8931, 8932, 8933, 8934, 8935, 8936, 8937, 8947, 8949, 8950, 8952, 8953, 8955, 8957,
    10176, 10179, 10180, 10195, 10196, 10614, 10616, 10617, 10619, 10622, 10623, 10643, 10644,
    10645, 10646, 10651, 10652, 10653, 10654, 10655, 10656, 10657, 10658, 10659, 10660, 10661,
    10664, 10665, 10666, 10667, 10723, 10724, 10725, 10746, 10747, 10786, 10787, 10788, 10789,
    10790, 10791, 10792, 10793, 10794, 10795, 10796, 10803, 10854, 10855, 10856, 10857, 10858,
    10859, 10860, 10861, 10862, 10863, 10864, 10865, 10866, 10867, 10871, 10872, 10873, 10874,
    10875, 10876, 10877, 10878, 10879, 10880, 10881, 10882, 10883, 10884, 10885, 10886, 10887,
    10888, 10889, 10890, 10891, 10892, 10893, 10894, 10895, 10896, 10897, 10898, 10899, 10900,
    10901, 10902, 10903, 10904, 10905, 10906, 10907, 10908, 10909, 10910, 10911, 10912, 10913,
    10914, 10918, 10919, 10920, 10921, 10922, 10923, 10924, 10925, 10926, 10927, 10928, 10929,
    10930, 10931, 10932, 10933, 10934, 10935, 10936, 10937, 10938, 10941, 10942, 10943, 10944,
    10945, 10946, 10947, 10948, 10949, 10950, 10951, 10952, 10953, 10954, 10955, 10956, 10959,
    10960, 10961, 10962, 10963, 10964, 10965, 10966, 10975, 10976, 10977, 10978, 10980, 10982,
    10983, 10984, 10985, 10986, 10987, 10995, 10996, 10997, 10998, 11001, 11002, 12306,
];

// ── glyph names (skrifa GlyphNames parity) ─────────────────────────────────

const POST_V1: u32 = 0x0001_0000;
const POST_V2: u32 = 0x0002_0000;

fn truncate63(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let cut = &bytes[..bytes.len().min(63)];
    match std::str::from_utf8(cut) {
        Ok(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    }
}

fn normalize_post_name(name: Option<String>) -> Option<String> {
    let name = name?;
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    truncate63(&name)
}

/// Look up one post-table name the way read-fonts does: None when the index
/// is missing or the custom Pascal string is unreadable, Some("") for an empty
/// custom string, Some(name) when readable (not yet truncated).
fn post_lookup_name(post: &crate::sfnt::Post, gid: usize) -> Option<String> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(gid)
            .map(|s| (*s).to_string());
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if gid >= num_names {
        return None;
    }
    let data = &post.remaining_data;
    let index_bytes = data.get(gid * 2..gid * 2 + 2)?;
    let index = usize::from(u16::from_be_bytes([index_bytes[0], index_bytes[1]]));
    if index < 258 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(index)
            .map(|s| (*s).to_string());
    }
    let target = index - 258;
    let mut pos = num_names * 2;
    for _ in 0..target {
        let len = usize::from(*data.get(pos)?);
        pos = pos.checked_add(1 + len)?;
        if pos > data.len() {
            return None;
        }
    }
    let len = usize::from(*data.get(pos)?);
    let bytes = data.get(pos + 1..pos + 1 + len)?;
    if !bytes.is_ascii() {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// The post table name for every gid, plus the gids read-fonts'
/// `post.glyph_names()` yields (readable names, including empty strings).
fn post_glyph_names(post: &crate::sfnt::Post) -> Option<(Vec<Option<String>>, Vec<u32>)> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        let names: Vec<Option<String>> = crate::sfnt::standard_names::STANDARD_NAMES
            .iter()
            .map(|s| Some((*s).to_string()))
            .collect();
        let named: Vec<u32> = (0..names.len() as u32).collect();
        return Some((names, named));
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if num_names == 0 {
        return None;
    }
    let mut names = Vec::with_capacity(num_names);
    let mut named = Vec::new();
    for gid in 0..num_names {
        let raw_name = post_lookup_name(post, gid);
        if raw_name.is_some() {
            named.push(gid as u32);
        }
        names.push(normalize_post_name(raw_name));
    }
    Some((names, named))
}

enum GlyphNameSource {
    Post {
        names: Vec<Option<String>>,
        named: Vec<u32>,
    },
    Cff {
        names: Vec<Option<String>>,
        named: Vec<u32>,
    },
    Synthesized,
}

struct GlyphNameTable {
    source: GlyphNameSource,
    num_glyphs: u32,
}

impl GlyphNameTable {
    fn new(font: &Font<'_>) -> Self {
        let num_glyphs = font
            .maxp()
            .ok()
            .flatten()
            .map(|m| u32::from(m.num_glyphs))
            .unwrap_or(0);
        if let Ok(Some(post)) = font.post() {
            if let Some((names, named)) = post_glyph_names(&post) {
                return Self {
                    source: GlyphNameSource::Post { names, named },
                    num_glyphs,
                };
            }
        }
        if font.has_table("CFF ") {
            if let Ok(Some(cff)) = font.cff() {
                if let Some(raw_names) = cff.charset_glyph_names(0) {
                    let names: Vec<Option<String>> = raw_names
                        .into_iter()
                        .map(|name| {
                            let name = name?;
                            if name.is_empty() {
                                None
                            } else {
                                truncate63(&name)
                            }
                        })
                        .collect();
                    let named = names
                        .iter()
                        .enumerate()
                        .filter_map(|(gid, name)| name.as_ref().map(|_| gid as u32))
                        .collect();
                    return Self {
                        source: GlyphNameSource::Cff { names, named },
                        num_glyphs,
                    };
                }
            }
        }
        Self {
            source: GlyphNameSource::Synthesized,
            num_glyphs,
        }
    }

    fn name(&self, gid: u32, synthesize: bool) -> Option<String> {
        if gid >= self.num_glyphs {
            return synthesize.then(|| format!("glyph{gid}"));
        }
        let found = match &self.source {
            GlyphNameSource::Post { names, .. } | GlyphNameSource::Cff { names, .. } => {
                names.get(gid as usize).cloned().flatten()
            }
            GlyphNameSource::Synthesized => None,
        };
        found.or_else(|| synthesize.then(|| format!("glyph{gid}")))
    }

    fn name_or_glyph(&self, gid: u32) -> String {
        self.name(gid, true).expect("synthesize is always Some")
    }

    fn named_gids(&self) -> &[u32] {
        match &self.source {
            GlyphNameSource::Post { named, .. } | GlyphNameSource::Cff { named, .. } => named,
            GlyphNameSource::Synthesized => &[],
        }
    }
}

fn glyph_name(font: &Font<'_>, gid: u32) -> String {
    let num_glyphs = font
        .maxp()
        .ok()
        .flatten()
        .map(|m| u32::from(m.num_glyphs))
        .unwrap_or(0);
    if gid >= num_glyphs {
        return format!("glyph{gid}");
    }
    if let Ok(Some(post)) = font.post() {
        let raw = post.version_raw as u32;
        let has_names = if raw == POST_V1 {
            true
        } else if raw == POST_V2 {
            post.num_glyphs_v2.unwrap_or(0) > 0
        } else {
            false
        };
        if has_names {
            return normalize_post_name(post_lookup_name(&post, gid as usize))
                .unwrap_or_else(|| format!("glyph{gid}"));
        }
    }
    GlyphNameTable::new(font).name_or_glyph(gid)
}

fn math_signs_width(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    // Ruby: cmap = font.table("cmap"); hmtx = font.table("hmtx");
    //       hhea = font.table("hhea"); maxp = font.table("maxp")
    //       return [] unless cmap && hmtx && hhea && maxp
    let cmap = font.cmap().map_err(check_error)?;
    let has_hmtx = font.has_table("hmtx");
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let (Some(cmap), true, Some(hhea), Some(maxp)) = (cmap, has_hmtx, hhea, maxp) else {
        return Ok(vec![]);
    };
    let map = cmap_map(&cmap);
    let metrics = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let mut widths: Vec<(u32, Vec<u32>)> = Vec::new();
    for cp in MATH_SIGNS {
        let Some(&gid) = map.get(cp) else {
            continue;
        };
        let width = metrics.advance_width(gid).map(u32::from).unwrap_or(0);
        match widths.iter_mut().find(|(w, _)| *w == width) {
            Some((_, gids)) => gids.push(gid),
            None => widths.push((width, vec![gid])),
        }
    }
    for (_, gids) in widths.iter_mut() {
        let mut seen = HashSet::new();
        gids.retain(|g| seen.insert(*g));
    }
    if widths.len() <= 1 {
        return Ok(vec![]);
    }
    let mut best = 0usize;
    for (i, (_, g)) in widths.iter().enumerate() {
        if g.len() > widths[best].1.len() {
            best = i;
        }
    }
    let most_common = widths[best].0;
    let num_glyphs: usize = widths.iter().map(|(_, g)| g.len()).sum();
    let summary = widths
        .iter()
        .filter(|(w, _)| *w != most_common)
        .map(|(w, gids)| {
            let names = gids
                .iter()
                .map(|g| glyph_name(font, *g))
                .collect::<Vec<_>>()
                .join(", ");
            format!("width={w}: {names}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![warn(
        "math_signs_width",
        format!(
            "The most common width is {most_common} among a set of {num_glyphs} math glyphs. The following math glyphs have a different width, though:\n{summary}"
        ),
        "hmtx.advanceWidth",
    )])
}

// ── cmap/format_12 ─────────────────────────────────────────────────────────

fn cmap_format_12(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut fmt4: Vec<(u32, u32)> = Vec::new();
    let mut fmt12s: Vec<Vec<(u32, u32)>> = Vec::new();
    for (format, m) in cmap.subtable_maps() {
        match format {
            4 => {
                if fmt4.is_empty() {
                    fmt4 = m;
                }
            }
            12 => fmt12s.push(m),
            _ => {}
        }
    }
    if fmt12s.is_empty() {
        return Ok(vec![]);
    }
    let mut v = Vec::new();
    for map in &fmt12s {
        let set: HashSet<u32> = map.iter().map(|(cp, _)| *cp).collect();
        if !set.iter().any(|cp| *cp > 0x0FFF) {
            v.push(err(
                "cmap/format_12",
                "A format 12 subtable did not contain any codepoints beyond the Basic Multilingual Plane (BMP)",
                "cmap.format12",
            ));
        }
        if !fmt4.is_empty() {
            let mut unmapped: Vec<u32> = fmt4
                .iter()
                .map(|(cp, _)| *cp)
                .filter(|cp| !set.contains(cp))
                .collect();
            unmapped.sort_unstable();
            if !unmapped.is_empty() {
                let mut listed = unmapped
                    .iter()
                    .take(20)
                    .map(|cp| format!("U+{cp:04X}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                if unmapped.len() > 20 {
                    listed.push_str(&format!(", … (+{} more)", unmapped.len() - 20));
                }
                v.push(warn(
                    "cmap/format_12",
                    format!(
                        "The format 12 subtable did not contain all codepoints from the format 4 subtable: {listed}"
                    ),
                    "cmap.format12",
                ));
            }
        }
    }
    Ok(v)
}

// ── no_vert_and_vrt2 ───────────────────────────────────────────────────────

fn no_vert_and_vrt2(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GSUB") {
        return Ok(vec![]);
    }
    let gsub = need(font.gsub(), "script_features")?;
    let mut has_vert = false;
    let mut has_vrt2 = false;
    for (_, features) in gsub.script_features() {
        for tag in features {
            if tag == *b"vert" {
                has_vert = true;
            }
            if tag == *b"vrt2" {
                has_vrt2 = true;
            }
        }
    }
    if !(has_vert && has_vrt2) {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "no_vert_and_vrt2",
        "This font has both 'vert' and 'vrt2' GSUB features. The OpenType spec says 'vert' should never be used with 'vrt2', as 'vrt2' is a superset of 'vert'. Please remove the 'vert' feature.",
        "GSUB.features.vert",
    )])
}

// ── colr_glyph_entry_with_no_layers ────────────────────────────────────────

fn colr_glyph_entry_with_no_layers(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("COLR") {
        return Ok(vec![]);
    }
    let Some(colr) = font.colr().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut bad = Vec::new();
    for rec in &colr.base_glyph_records {
        if rec.num_layers == 0 {
            bad.push(rec.glyph_id.to_string());
        }
    }
    if bad.is_empty() {
        return Ok(vec![]);
    }
    let names = bad
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(vec![err(
        "colr_glyph_entry_with_no_layers",
        format!("This font has colr glyphs with no layers: [{names}]"),
        "COLR.baseGlyphRecords",
    )])
}

// ── varfont/instances_in_order ─────────────────────────────────────────────

fn varfont_instances_in_order(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let fvar = need(font.fvar(), "axes")?;
    let tags: Vec<String> = fvar.axes.iter().map(|a| a.tag.clone()).collect();
    if !tags.iter().any(|t| t == "wght") {
        return Ok(vec![]);
    }
    let coords: Vec<Vec<(String, f64)>> = fvar
        .instances
        .iter()
        .map(|instance| {
            tags.iter()
                .enumerate()
                .filter_map(|(i, tag)| {
                    instance
                        .coordinates_raw
                        .get(i)
                        .map(|raw| (tag.clone(), *raw as f64 / 65536.0))
                })
                .collect()
        })
        .collect();
    let mut sublists: Vec<Vec<&Vec<(String, f64)>>> = Vec::new();
    let mut last: Option<Vec<(String, f64)>> = None;
    for c in &coords {
        let nw: Vec<(String, f64)> = c.iter().filter(|(k, _)| k != "wght").cloned().collect();
        if sublists.is_empty() || last.as_ref() != Some(&nw) {
            sublists.push(Vec::new());
            last = Some(nw);
        }
        sublists.last_mut().unwrap().push(c);
    }
    let mut v = Vec::new();
    for sublist in sublists {
        let wghts: Vec<f64> = sublist
            .iter()
            .filter_map(|c| c.iter().find(|(k, _)| k == "wght").map(|(_, v)| *v))
            .collect();
        let sorted = wghts.windows(2).all(|w| w[0] <= w[1]);
        if sorted {
            continue;
        }
        let list = sublist
            .iter()
            .map(|c| {
                c.iter()
                    .map(|(k, v)| format!("{k}={}", format_number(*v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect::<Vec<_>>()
            .join("\n- ");
        v.push(err(
            "varfont/instances_in_order",
            format!("The fvar table instances are not in ascending order of weight:\n- {list}"),
            "fvar.instances",
        ));
    }
    Ok(v)
}

// ── required_tables ────────────────────────────────────────────────────────

const OPTIONAL_TABLE_TAGS: &[&str] = &[
    "cvt ", "fpgm", "prep", "VORG", "EBDT", "EBLC", "EBSC", "BASE", "GPOS", "GSUB", "JSTF", "gasp",
    "hdmx", "LTSH", "PCLT", "VDMX", "vhea", "vmtx", "kern",
];
const REQUIRED_TABLES: &[&str] = &[
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post",
];

fn required_tables(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut v = Vec::new();
    let optional: Vec<&str> = OPTIONAL_TABLE_TAGS
        .iter()
        .copied()
        .filter(|t| font.has_table(t))
        .collect();
    if !optional.is_empty() {
        v.push(info(
            "required_tables",
            format!(
                "This font contains the following optional tables:\n\n    {}",
                optional.join("\n    ")
            ),
            "tables",
        ));
    }
    let mut required: Vec<&str> = REQUIRED_TABLES.to_vec();
    if font.has_table("fvar") {
        required.push("STAT");
    }
    let mut missing: Vec<String> = required
        .iter()
        .filter(|t| !font.has_table(t))
        .map(|t| (*t).to_string())
        .collect();
    let version = sfnt_version_value(font)?;
    if version == 0x4F54_544F && !font.has_table("CFF ") && !font.has_table("CFF2") {
        missing.push(
            (if font.has_table("fvar") {
                "CFF2"
            } else {
                "CFF "
            })
            .to_string(),
        );
    } else if version == 0x0001_0000 {
        if !font.has_table("glyf") {
            missing.push("glyf".to_string());
        }
        if !font.has_table("loca") {
            missing.push("loca".to_string());
        }
    }
    if !missing.is_empty() {
        v.push(err(
            "required_tables",
            format!(
                "This font is missing the following required tables:\n\n    {}",
                missing.join("\n    ")
            ),
            "tables",
        ));
    }
    if font.has_table("fvar") && font.has_table("vmtx") && !font.has_table("VVAR") {
        v.push(warn(
            "required_tables",
            "Font has a vmtx table but no VVAR table. Adding a VVAR table speeds up processing of vertical typesetting significantly with only a minor file size increase.",
            "tables.VVAR",
        ));
    }
    Ok(v)
}

// ── name/italic_names ──────────────────────────────────────────────────────

fn italic_font(font: &Font<'_>) -> Result<bool, CheckError> {
    if let Some(os2) = font.os2().map_err(check_error)? {
        if os2.fs_selection & 0x0001 != 0 {
            return Ok(true);
        }
    }
    if let Some(head) = font.head().map_err(check_error)? {
        if head.mac_style & 0x0002 != 0 {
            return Ok(true);
        }
    }
    let sub = font
        .name()
        .map_err(check_error)?
        .and_then(|n| n.english_name(2))
        .unwrap_or_default();
    Ok(sub.contains("Italic") || sub.contains("Oblique"))
}

fn best_name(name: &Name, name_id: u16) -> Option<String> {
    if let Some(v) = name.english_name(name_id) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    name.records
        .iter()
        .filter(|r| r.name_id == name_id)
        .find_map(|r| name.decode(r))
}

fn name_italic_names(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !italic_font(font).unwrap_or(false) {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    if best_name(&name, 1).is_some_and(|s| s.contains("Italic")) {
        v.push(err(
            "name/italic_names",
            "Name ID 1 (Family Name) must not contain 'Italic'.",
            "name.nameID.1",
        ));
    }
    if let Some(subfamily) = best_name(&name, 2) {
        if subfamily != "Italic" && subfamily != "Bold Italic" {
            v.push(err(
                "name/italic_names",
                format!(
                    "Name ID 2 (Subfamily Name) does not conform to specs. Only R/I/B/BI are allowed, found {subfamily}"
                ),
                "name.nameID.2",
            ));
        }
    }
    if best_name(&name, 16).is_some_and(|s| s.contains("Italic")) {
        v.push(err(
            "name/italic_names",
            "Name ID 16 (Typographic Family Name) must not contain 'Italic'.",
            "name.nameID.16",
        ));
    }
    if let Some(typo_subfamily) = best_name(&name, 17) {
        if !typo_subfamily.ends_with("Italic") {
            v.push(err(
                "name/italic_names",
                "Name ID 17 (Typographic Subfamily Name) must contain 'Italic'.",
                "name.nameID.17",
            ));
        }
    }
    Ok(v)
}

// ── mandatory_glyphs ───────────────────────────────────────────────────────

fn contour_count(font: &Font<'_>) -> usize {
    let Ok(Some(outlines)) = font.outlines() else {
        return 0;
    };
    match outlines.decode_points(0) {
        Ok(Some(o)) => o.contours.len(),
        _ => 0,
    }
}

fn mandatory_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut v = Vec::new();
    let names: Vec<String> = if font.has_table("post") {
        font.post()
            .map_err(check_error)?
            .map(|p| p.glyph_names())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if !names.is_empty() && names[0] != ".notdef" {
        if names.iter().any(|n| n == ".notdef") {
            v.push(warn(
                "mandatory_glyphs",
                "The '.notdef' glyph should be the font's first glyph.",
                "glyph.0.name",
            ));
        } else {
            v.push(warn(
                "mandatory_glyphs",
                "Font should contain the '.notdef' glyph.",
                "glyph.0.name",
            ));
        }
    }
    let count = contour_count(font);
    match count {
        0 => v.push(err(
            "mandatory_glyphs",
            "The '.notdef' glyph should contain a drawing, but it is blank.",
            "glyph.0.outline",
        )),
        1 | 2 => {}
        3 => v.push(info(
            "mandatory_glyphs",
            ".notdef has 3 contours. It might be a black box with a white question mark.",
            "glyph.0.outline",
        )),
        4 => v.push(info(
            "mandatory_glyphs",
            ".notdef has 4 contours. It might be a TOFU with a question mark.",
            "glyph.0.outline",
        )),
        5 => v.push(info(
            "mandatory_glyphs",
            ".notdef has 5 contours. It looks like it is a TOFU with a cross.",
            "glyph.0.outline",
        )),
        _ => v.push(warn(
            "mandatory_glyphs",
            format!(
                ".notdef is expected to have a few contours only, but this has {count}. Best practice is a simple TOFU or question mark in a box."
            ),
            "glyph.0.outline",
        )),
    }
    // check_advance_width: hmtx = font.table("hmtx"); hhea = font.table("hhea");
    // maxp = font.table("maxp"); return [] unless hmtx && hhea && maxp
    let has_hmtx = font.has_table("hmtx");
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    if let (true, Some(hhea), Some(maxp)) = (has_hmtx, hhea, maxp) {
        let metrics = font
            .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
            .map_err(check_error)?;
        if let Some(width) = metrics.advance_width(0) {
            if width == 0 {
                v.push(err(
                    "mandatory_glyphs",
                    ".notdef is expected to have a width.",
                    "hmtx.advanceWidth.0",
                ));
            }
        }
    }
    Ok(v)
}

// ── empty_glyph_on_gid1_for_colrv0 ─────────────────────────────────────────

fn empty_glyph_on_gid1_for_colrv0(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("COLR") {
        return Ok(vec![]);
    }
    let Some(colr) = font.colr().map_err(check_error)? else {
        return Ok(vec![]);
    };
    if colr.version != 0 {
        return Ok(vec![]);
    }
    let has_contours = match font.outlines() {
        Ok(Some(outlines)) => match outlines.decode_points(1) {
            Ok(Some(o)) => !o.contours.is_empty(),
            _ => false,
        },
        _ => false,
    };
    if !has_contours {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "empty_glyph_on_gid1_for_colrv0",
        "This is a COLR font. As a workaround for a rendering bug in Windows 10, it needs an empty glyph to be in GID 1. To fix this, please reorder the glyphs so that a glyph with no contours is on GID 1 right after the `.notdef` glyph. This could be the space glyph.",
        "glyph.1",
    )])
}

// ── typoascender_exceeds_Agrave ────────────────────────────────────────────

fn typoascender_exceeds_agrave(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !(font.has_table("OS/2") && font.has_table("cmap")) {
        return Ok(vec![]);
    }
    let os2 = need(font.os2(), "s_typo_ascender")?;
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let Some(gid) = cmap_map(&cmap).get(&0x00C0).copied() else {
        return Ok(vec![]);
    };
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    let Ok(Some(outline)) = outlines.decode_points(gid as usize) else {
        return Ok(vec![]);
    };
    let Some(y_max) = outline
        .contours
        .iter()
        .flat_map(|c| c.points.iter())
        .map(|p| p.y)
        .max()
    else {
        return Ok(vec![]);
    };
    if (os2.s_typo_ascender as f64) >= (y_max as f64) {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "typoascender_exceeds_Agrave",
        format!(
            "OS/2.sTypoAscender value should be greater than {}, but got {} instead",
            format_number(y_max as f64),
            os2.s_typo_ascender
        ),
        "OS/2.sTypoAscender",
    )])
}

// ── gpos7 ──────────────────────────────────────────────────────────────────

fn gpos7(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GPOS") {
        return Ok(vec![]);
    }
    let gpos = need(font.gpos(), "lookup_types")?;
    if !gpos.lookup_types().contains(&7) {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "gpos7",
        "Font contains a GPOS7 lookup which is not processed by macOS",
        "GPOS.lookups",
    )])
}

// ── stylisticset_description ───────────────────────────────────────────────

fn stylisticset_description(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GSUB") {
        return Ok(vec![]);
    }
    let gsub = need(font.gsub(), "feature_table_entries")?;
    let mut warned: HashSet<Tag> = HashSet::new();
    let mut issues = Vec::new();
    for (tag, feature) in gsub.feature_entries() {
        if !tag.starts_with(b"ss") {
            continue;
        }
        let Some(feature) = feature else {
            continue;
        };
        if feature.feature_params_offset != 0 || !warned.insert(tag) {
            continue;
        }
        let name = String::from_utf8_lossy(&tag).into_owned();
        issues.push(warn(
            "stylisticset_description",
            format!("The stylistic set {name} lacks a description string in the name table"),
            &format!("GSUB.{name}"),
        ));
    }
    Ok(issues)
}

// ── smallcaps_before_ligatures ─────────────────────────────────────────────

fn feature_lookup_indices(entries: &[(Tag, Option<FeatureTable>)], tag: &[u8; 4]) -> Vec<u16> {
    entries
        .iter()
        .filter(|(t, _)| t == tag)
        .filter_map(|(_, f)| f.as_ref())
        .flat_map(|f| f.lookup_indices.iter().copied())
        .collect()
}

fn smallcaps_before_ligatures(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GSUB") {
        return Ok(vec![]);
    }
    let gsub = need(font.gsub(), "feature_table_entries")?;
    let entries = gsub.feature_entries();
    let smcp = feature_lookup_indices(&entries, b"smcp");
    let liga = feature_lookup_indices(&entries, b"liga");
    if smcp.is_empty() || liga.is_empty() || smcp.iter().min() < liga.iter().min() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "smallcaps_before_ligatures",
        "'smcp' lookups are not defined before 'liga' lookups.",
        "GSUB.features",
    )])
}

// ── cjk_chws_feature ───────────────────────────────────────────────────────

fn layout_feature_tags(font: &Font<'_>) -> Result<Vec<Tag>, CheckError> {
    let mut tags = Vec::new();
    if font.has_table("GSUB") {
        if let Some(gsub) = font.gsub().map_err(check_error)? {
            tags.extend(gsub.feature_tags());
        }
    }
    if font.has_table("GPOS") {
        if let Some(gpos) = font.gpos().map_err(check_error)? {
            tags.extend(gpos.feature_tags());
        }
    }
    Ok(tags)
}

fn cjk_chws_feature(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !cjk_font(font) {
        return Ok(vec![]);
    }
    let tags = layout_feature_tags(font)?;
    let mut issues = Vec::new();
    for (feature, tag) in [("chws", b"chws"), ("vchw", b"vchw")] {
        if tags.iter().any(|t| t == tag) {
            continue;
        }
        issues.push(warn(
            "cjk_chws_feature",
            format!(
                "{feature} feature not found in font. Use chws_tool (https://github.com/googlefonts/chws_tool) to add it."
            ),
            &format!("GSUB.features.{feature}"),
        ));
    }
    Ok(issues)
}

// ── vtt_volt_data ──────────────────────────────────────────────────────────

fn bullet_list(items: &[String]) -> String {
    items
        .iter()
        .map(|i| format!("* {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn vtt_volt_data(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut tables: Vec<LayoutTable> = Vec::new();
    if font.has_table("GSUB") {
        tables.extend(font.gsub().map_err(check_error)?);
    }
    if font.has_table("GPOS") {
        tables.extend(font.gpos().map_err(check_error)?);
    }
    let mut bad_features: Vec<String> = Vec::new();
    for table in &tables {
        for tag in table.feature_tags() {
            if tag.starts_with(b"zz") {
                let text = String::from_utf8_lossy(&tag).into_owned();
                if !bad_features.contains(&text) {
                    bad_features.push(text);
                }
            }
        }
    }
    let mut issues = Vec::new();
    if !bad_features.is_empty() {
        issues.push(err(
            "vtt_volt_data",
            format!(
                "Found unwanted VOLT feature tags:\n\n{},",
                bullet_list(&bad_features)
            ),
            "GSUB.features",
        ));
    }
    let mut bad_langsys: Vec<String> = Vec::new();
    for table in &tables {
        for tag in table.lang_sys_tags() {
            if tag.starts_with(b"zz") {
                let text = String::from_utf8_lossy(&tag).into_owned();
                if !bad_langsys.contains(&text) {
                    bad_langsys.push(text);
                }
            }
        }
    }
    if !bad_langsys.is_empty() {
        issues.push(err(
            "vtt_volt_data",
            format!(
                "Found unwanted VOLT language system tags:\n\n{}",
                bullet_list(&bad_langsys)
            ),
            "GSUB.scripts",
        ));
    }
    Ok(issues)
}

// ── gpos_kerning_info ──────────────────────────────────────────────────────

fn gpos_kerning_info(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("post") {
        if let Some(post) = font.post().map_err(check_error)? {
            if post.is_fixed_pitch != 0 {
                return Ok(vec![]);
            }
        }
    }
    if font.has_table("GPOS") {
        if let Some(gpos) = font.gpos().map_err(check_error)? {
            if gpos.lookup_types().contains(&2) {
                return Ok(vec![]);
            }
        }
    }
    Ok(vec![warn(
        "gpos_kerning_info",
        "GPOS table lacks kerning information.",
        "GPOS.lookups",
    )])
}

// ── cjk_not_enough_glyphs ──────────────────────────────────────────────────

const CJK_CODEPAGE_BITS: [u32; 5] = [17, 18, 19, 20, 21];
const CJK_UNICODE_RANGE1_BITS: [u32; 1] = [28];
const CJK_UNICODE_RANGE2_BITS: [u32; 9] = [17, 18, 19, 20, 22, 23, 24, 27, 29];

fn claiming_cjk(font: &Font<'_>) -> bool {
    let Ok(Some(os2)) = font.os2() else {
        return false;
    };
    let codepages = os2.code_page_range.map(|r| r[0]).unwrap_or(0);
    if CJK_CODEPAGE_BITS
        .iter()
        .any(|bit| (codepages & (1 << bit)) != 0)
    {
        return true;
    }
    let range1 = os2.ul_unicode_range[0];
    if CJK_UNICODE_RANGE1_BITS
        .iter()
        .any(|bit| (range1 & (1 << bit)) != 0)
    {
        return true;
    }
    let range2 = os2.ul_unicode_range[1];
    CJK_UNICODE_RANGE2_BITS
        .iter()
        .any(|bit| (range2 & (1 << bit)) != 0)
}

fn cjk_not_enough_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !claiming_cjk(font) {
        return Ok(vec![]);
    }
    let Ok(Some(cmap)) = font.cmap() else {
        return Ok(vec![]);
    };
    let mut glyphs: Vec<u32> = cmap
        .codepoints()
        .into_iter()
        .filter(|cp| is_cjk(*cp))
        .collect();
    glyphs.sort_unstable();
    glyphs.dedup();
    let count = glyphs.len();
    if count == 0 || count >= 150 {
        return Ok(vec![]);
    }
    let noun = if count == 1 {
        "There is only one CJK glyph".to_string()
    } else {
        format!("There are only {count} CJK glyphs")
    };
    let list = glyphs
        .iter()
        .map(|cp| format!("U+{cp:04X}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![warn(
        "cjk_not_enough_glyphs",
        format!(
            "{noun} when there needs to be at least 150 in order to support the smallest CJK writing system, Kana.\nThe following CJK glyphs were found:\n\n{list}\nPlease check that these glyphs have the correct unicodes."
        ),
        "cmap",
    )])
}

// ── unique_glyphnames ──────────────────────────────────────────────────────

fn unique_glyphnames(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("post") {
        return Ok(vec![]);
    }
    let Some(post) = font.post().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let names = post.glyph_names();
    if names.is_empty() {
        return Ok(vec![]);
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut duplicates: Vec<String> = Vec::new();
    for name in names {
        if !seen.insert(name.clone()) {
            duplicates.push(name);
        }
    }
    if duplicates.is_empty() {
        return Ok(vec![]);
    }
    let list = duplicates
        .iter()
        .map(|n| format!("* {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![err(
        "unique_glyphnames",
        format!("These glyph names occur more than once:\n\n{list}"),
        "post.glyphNames",
    )])
}

// ── name/repeating_characters ──────────────────────────────────────────────

fn repeated_chars_in_row(s: &str) -> Vec<char> {
    let chars: Vec<char> = s.chars().collect();
    let mut repeated = Vec::new();
    for pair in chars.windows(2) {
        if pair[0] == pair[1] {
            repeated.push(pair[1]);
        }
    }
    repeated
}

fn name_repeating_characters(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for rec in &name.records {
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let rec_info = format!(
            "{}/{}/{}/{}",
            rec.platform_id, rec.encoding_id, rec.language_id, rec.name_id
        );
        let loc = format!("name.{rec_info}");
        for ch in repeated_chars_in_row(&value) {
            let message =
                format!("Name table record {rec_info} has repeated characters `{ch}`:\n`{value}`");
            if ch == ' ' {
                v.push(err("name/repeating_characters", message, &loc));
            } else if ch == '-' {
                v.push(warn("name/repeating_characters", message, &loc));
            } else if ch.is_ascii_alphanumeric() {
                continue;
            } else {
                v.push(info("name/repeating_characters", message, &loc));
            }
        }
    }
    Ok(v)
}

// ── opentype/unitsperem ────────────────────────────────────────────────────

const UPEM_COMMON: [u16; 13] = [
    16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16_384, 1000, 2000,
];

fn opentype_unitsperem(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let head = need(font.head(), "units_per_em")?;
    let upem = head.units_per_em;
    if !(16..=16_384).contains(&upem) {
        return Ok(vec![err(
            "opentype/unitsperem",
            format!(
                "unitsPerEm value must be a value between 16 and 16384. {upem} is out of range"
            ),
            "head.unitsPerEm",
        )]);
    }
    if UPEM_COMMON.contains(&upem) {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "opentype/unitsperem",
        format!(
            "In order to optimize performance on some legacy renderers, the value of unitsPerEm at the head table should ideally be a power of 2 between 16 to 16384. And values of 1000 and 2000 are also common and may be just fine as well. But we got {upem} instead."
        ),
        "head.unitsPerEm",
    )])
}

// ── opentype/post_table_version ────────────────────────────────────────────

fn post_major_minor(raw: i32) -> (u16, u16) {
    let v = raw as u32;
    (((v >> 16) & 0xFFFF) as u16, ((v & 0xFFFF) >> 12) as u16)
}

fn opentype_post_table_version(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let version = match font.post() {
        Ok(Some(post)) => post_major_minor(post.version_raw),
        _ => (0, 0),
    };
    let is_cff = font.has_table("CFF ");
    if is_cff {
        if version.0 == 3 {
            return Ok(vec![]);
        }
        return Ok(vec![err(
            "opentype/post_table_version",
            "CFF fonts must contain post format 3 table.",
            "post.version",
        )]);
    }
    if version.0 == 3 {
        return Ok(vec![warn(
            "opentype/post_table_version",
            "Post table format 3 use has niche use case problems. Please review the check rationale for additional details.",
            "post.version",
        )]);
    }
    if version == (2, 5) {
        return Ok(vec![err(
            "opentype/post_table_version",
            "Post format 2.5 was deprecated in OpenType 1.3 and should not be used.",
            "post.version",
        )]);
    }
    if version.0 == 4 {
        return Ok(vec![err(
            "opentype/post_table_version",
            "According to Apple documentation, post format 4 tables are no longer necessary and should not be used.",
            "post.version",
        )]);
    }
    Ok(vec![])
}

// ── opentype/layout_valid_*_tags ───────────────────────────────────────────

const VALID_FEATURE_TAGS: &[&str] = &[
    "aalt", "abvf", "abvm", "abvs", "afrc", "akhn", "blwf", "blwm", "blws", "c2pc", "c2sc", "calt",
    "case", "ccmp", "cfar", "chws", "cjct", "clig", "cpct", "cpsp", "cswh", "curs", "dist", "dlig",
    "dnom", "dtls", "expt", "falt", "fin2", "fin3", "fina", "flac", "frac", "fwid", "half", "haln",
    "halt", "hist", "hkna", "hlig", "hngl", "hojo", "hwid", "init", "isol", "ital", "jalt", "jp04",
    "jp78", "jp83", "jp90", "kern", "lfbd", "liga", "ljmo", "lnum", "locl", "ltra", "ltrm", "mark",
    "med2", "medi", "mgrk", "mkmk", "mset", "nalt", "nlck", "nukt", "numr", "onum", "opbd", "ordn",
    "ornm", "palt", "pcap", "pkna", "pnum", "pref", "pres", "pstf", "psts", "pwid", "qwid", "rand",
    "rclt", "rkrf", "rlig", "rphf", "rtbd", "rtla", "rtlm", "ruby", "rvrn", "salt", "sinf", "size",
    "smcp", "smpl", "ssty", "stch", "subs", "sups", "swsh", "titl", "tjmo", "tnam", "tnum", "trad",
    "twid", "unic", "valt", "vatu", "vchw", "vert", "vhal", "vjmo", "vkna", "vkrn", "vpal", "vrt2",
    "vrtr", "zero",
];
const VALID_SCRIPT_TAGS: &[&str] = &[
    "adlm", "ahom", "hluw", "arab", "armn", "avst", "bali", "bamu", "bass", "batk", "beng", "bng2",
    "berf", "bhks", "bopo", "brah", "brai", "bugi", "buhd", "byzm", "cans", "cari", "aghb", "cakm",
    "cham", "cher", "chrs", "hani", "copt", "cprt", "cpmn", "cyrl", "DFLT", "dsrt", "deva", "dev2",
    "diak", "dogr", "dupl", "egyp", "elba", "elym", "ethi", "gara", "geor", "glag", "goth", "gran",
    "grek", "gujr", "gjr2", "gong", "guru", "gur2", "gukh", "hang", "jamo", "rohg", "hano", "hatr",
    "hebr", "kana", "armi", "phli", "prti", "java", "jurc", "kthi", "knda", "knd2", "kana", "kawi",
    "kali", "khar", "kits", "khmr", "khoj", "sind", "krai", "lao ", "latn", "lepc", "limb", "lina",
    "linb", "lisu", "lyci", "lydi", "mahj", "maka", "mlym", "mlm2", "mand", "mani", "marc", "gonm",
    "math", "medf", "mtei", "mend", "merc", "mero", "plrd", "modi", "mong", "mroo", "mult", "musc",
    "mymr", "mym2", "nbat", "nagm", "nand", "newa", "talu", "nko ", "nshu", "hmnp", "orya", "ory2",
    "ogam", "olck", "onao", "ital", "hung", "narb", "perm", "xpeo", "sogo", "sarb", "orkh", "ougr",
    "osge", "osma", "hmng", "palm", "pauc", "phag", "phnx", "pcun", "phlp", "rjng", "runr", "samr",
    "saur", "seal", "shrd", "shaw", "sidd", "sidt", "sgnw", "sinh", "sogd", "sora", "soyo", "xsux",
    "sund", "sunu", "sylo", "syrc", "tglg", "tagb", "tale", "lana", "tavt", "tayo", "takr", "taml",
    "tml2", "tnsa", "tang", "telu", "tel2", "thaa", "thai", "tibt", "tfng", "tirh", "todr", "tols",
    "toto", "tutg", "ugar", "vai ", "vith", "wcho", "wara", "yezi", "yi  ", "zanb",
];
const VALID_LANG_TAGS: &[&str] = &[
    "AAQ ", "ABA ", "ABK ", "ACH ", "ACR ", "ACY ", "ADY ", "AFK ", "AFR ", "AGW ", "AIO ", "AKA ",
    "AKB ", "ALS ", "ALT ", "AMH ", "ANG ", "APPH", "ARA ", "ARG ", "ARI ", "ARK ", "ASM ", "AST ",
    "ATH ", "ATS ", "AVN ", "AVR ", "AWA ", "AYM ", "AZB ", "AZE ", "BAD ", "BAD0", "BAG ", "BAL ",
    "BAN ", "BAR ", "BAU ", "BBC ", "BBR ", "BCH ", "BCR ", "BDC ", "BDY ", "BEL ", "BEM ", "BEN ",
    "BGC ", "BGQ ", "BGR ", "BHI ", "BHO ", "BIK ", "BIL ", "BIS ", "BJJ ", "BKF ", "BLI ", "BLK ",
    "BLN ", "BLT ", "BMB ", "BML ", "BOS ", "BPY ", "BRE ", "BRH ", "BRI ", "BRM ", "BRX ", "BSH ",
    "BSK ", "BTD ", "BTI ", "BTK ", "BTM ", "BTS ", "BTX ", "BTZ ", "BUG ", "BYV ", "CAK ", "CAT ",
    "CAY ", "CBG ", "CBK ", "CCHN", "CEB ", "CGG ", "CHA ", "CHE ", "CHG ", "CHH ", "CHI ", "CHK ",
    "CHK0", "CHO ", "CHP ", "CHR ", "CHU ", "CHY ", "CJA ", "CJM ", "CMI ", "CMR ", "COO ", "COP ",
    "COR ", "COS ", "CPP ", "CRE ", "CRR ", "CRT ", "CSB ", "CSL ", "CSY ", "CTG ", "CTO ", "CTT ",
    "CUK ", "DAG ", "DAN ", "DAR ", "DAX ", "DCR ", "DEU ", "DGO ", "DGR ", "DHG ", "DHV ", "DIQ ",
    "DIV ", "DJR ", "DJR0", "DNG ", "DNJ ", "DNK ", "DRI ", "DUJ ", "DUN ", "DZN ", "EBI ", "ECR ",
    "EDO ", "EFI ", "ELL ", "EMK ", "EMP ", "ENG ", "ERZ ", "ESP ", "ESU ", "ETI ", "EUQ ", "EVK ",
    "EVN ", "EWE ", "FAN ", "FAN0", "FAR ", "FAT ", "FIN ", "FJI ", "FLE ", "FMP ", "FNE ", "FON ",
    "FOS ", "FRA ", "FRC ", "FRI ", "FRL ", "FRP ", "FTA ", "FUL ", "FUV ", "GAD ", "GAE ", "GAG ",
    "GAL ", "GAR ", "GAW ", "GEZ ", "GIH ", "GIL ", "GIL0", "GKP ", "GLK ", "GMZ ", "GNN ", "GOG ",
    "GON ", "GRN ", "GRO ", "GUA ", "GUC ", "GUF ", "GUJ ", "GUZ ", "HAI ", "HAI0", "HAL ", "HAR ",
    "HAU ", "HAW ", "HAY ", "HAZ ", "HBN ", "HEI ", "HER ", "HIL ", "HIN ", "HMA ", "HMD ", "HMN ",
    "HMO ", "HMZ ", "HND ", "HO  ", "HRI ", "HRV ", "HUN ", "HUR ", "HYE ", "HYE0", "IBA ", "IBB ",
    "IBO ", "IDO ", "IJO ", "ILE ", "ILO ", "INA ", "IND ", "ING ", "INU ", "INUK", "IPK ", "IPPH",
    "IRI ", "IRT ", "IRU ", "ISL ", "ISM ", "ITA ", "IWR ", "JAM ", "JAN ", "JAV ", "JBO ", "JCT ",
    "JDT ", "JII ", "JUD ", "JUL ", "KAB ", "KAB0", "KAC ", "KAL ", "KAN ", "KAR ", "KAT ", "KAW ",
    "KAZ ", "KBC ", "KDE ", "KEA ", "KEB ", "KEK ", "KGE ", "KGF ", "KHA ", "KHK ", "KHM ", "KHS ",
    "KHT ", "KHV ", "KHW ", "KIK ", "KIR ", "KIS ", "KIU ", "KJD ", "KJJ ", "KJP ", "KJZ ", "KKN ",
    "KLM ", "KMB ", "KMG ", "KMN ", "KMO ", "KMS ", "KMZ ", "KNR ", "KOD ", "KOH ", "KOK ", "KOM ",
    "KON ", "KON0", "KOP ", "KOR ", "KOS ", "KOZ ", "KPL ", "KRI ", "KRK ", "KRL ", "KRM ", "KRN ",
    "KRT ", "KSH ", "KSH0", "KSI ", "KSM ", "KSU ", "KSW ", "KUA ", "KUI ", "KUL ", "KUM ", "KUR ",
    "KUU ", "KUY ", "KVQ ", "KWK ", "KYK ", "KYU ", "LAD ", "LAH ", "LAK ", "LAM ", "LAO ", "LAT ",
    "LAZ ", "LCR ", "LDK ", "LEF ", "LEZ ", "LIJ ", "LIM ", "LIN ", "LIS ", "LIV ", "LJP ", "LKI ",
    "LMA ", "LMB ", "LMO ", "LMW ", "LOM ", "LPO ", "LRC ", "LSB ", "LSM ", "LTH ", "LTZ ", "LUA ",
    "LUB ", "LUG ", "LUH ", "LUO ", "LUT ", "LVI ", "MAD ", "MAG ", "MAH ", "MAJ ", "MAK ", "MAL ",
    "MAM ", "MAN ", "MAP ", "MAR ", "MAW ", "MBN ", "MBO ", "MCH ", "MCR ", "MDE ", "MDR ", "MEN ",
    "MER ", "MEV ", "MFA ", "MFE ", "MIN ", "MIZ ", "MKD ", "MKR ", "MKW ", "MLE ", "MLG ", "MLN ",
    "MLR ", "MLY ", "MND ", "MNG ", "MNI ", "MNK ", "MNX ", "MOH ", "MOK ", "MOL ", "MON ", "MONT",
    "MOR ", "MOS ", "MRI ", "MTH ", "MTS ", "MUN ", "MUS ", "MWL ", "MWW ", "MYN ", "MZN ", "NAG ",
    "NAH ", "NAN ", "NAP ", "NAS ", "NAU ", "NAV ", "NCR ", "NDB ", "NDC ", "NDG ", "NDS ", "NEP ",
    "NEW ", "NGA ", "NGR ", "NHC ", "NIS ", "NIU ", "NKL ", "NKO ", "NLD ", "NOE ", "NOG ", "NOP ",
    "NOR ", "NOV ", "NSM ", "NSO ", "NTA ", "NTO ", "NUK ", "NYM ", "NYN ", "NZA ", "OCI ", "OCR ",
    "OJB ", "ONE ", "ONO ", "ORI ", "ORO ", "OSS ", "PAA ", "PAG ", "PAL ", "PAM ", "PAN ", "PAP ",
    "PAP0", "PAS ", "PAU ", "PCC ", "PCD ", "PDC ", "PGR ", "PHK ", "PIH ", "PIL ", "PLG ", "PLG0",
    "PLK ", "PMS ", "PNB ", "POH ", "PON ", "PRO ", "PTG ", "PWO ", "QIN ", "QUC ", "QUH ", "QUZ ",
    "QVI ", "QWH ", "RAJ ", "RAR ", "RBU ", "RCR ", "REJ ", "RIA ", "RHG ", "RIF ", "RIT ", "RKW ",
    "RMS ", "RMY ", "ROM ", "ROY ", "RSY ", "RTM ", "RUA ", "RUN ", "RUP ", "RUS ", "SAD ", "SAN ",
    "SAS ", "SAT ", "SAY ", "SCN ", "SCO ", "SCS ", "SEE ", "SEK ", "SEL ", "SFM ", "SGA ", "SGO ",
    "SGS ", "SHI ", "SHN ", "SIB ", "SID ", "SIG ", "SJA ", "SJE ", "SJU ", "SKS ", "SKY ", "SLA ",
    "SLV ", "SML ", "SMO ", "SNA ", "SNA0", "SND ", "SNH ", "SNK ", "SOG ", "SOP ", "SOT ", "SQI ",
    "SRB ", "SRD ", "SRK ", "SRR ", "SSL ", "SSM ", "STR ", "STQ ", "SUK ", "SUN ", "SUR ", "SVA ",
    "SVE ", "SWA ", "SWK ", "SWZ ", "SXT ", "SXU ", "SYL ", "SYR ", "SYRE", "SYRJ", "SYRN", "SZL ",
    "TAB ", "TAJ ", "TAM ", "TAQ ", "TAT ", "TBV ", "TCR ", "TDC ", "TDD ", "TEL ", "TET ", "TGL ",
    "TGN ", "TGR ", "TGY ", "THA ", "THT ", "THP ", "THV ", "THZ ", "TIB ", "TIV ", "TJL ", "TKM ",
    "TLI ", "TMH ", "TLY ", "TMN ", "TNA ", "TNE ", "TNG ", "TOD ", "TOD0", "TPI ", "TRK ", "TSG ",
    "TSJ ", "TTQ ", "TUA ", "TUL ", "TUM ", "TUS ", "TUV ", "TVL ", "TWI ", "TYZ ", "TZM ", "TZO ",
    "UDI ", "UDM ", "UKR ", "UMB ", "UPPH", "URD ", "USB ", "UYG ", "UZB ", "VEC ", "VEN ", "VIT ",
    "VOL ", "VRO ", "WA  ", "WAG ", "WAR ", "WBL ", "WCI ", "WCR ", "WDT ", "WEL ", "WLF ", "WLN ",
    "WTM ", "WYN ", "XBD ", "XHS ", "XJB ", "XKF ", "XOG ", "XPE ", "XUB ", "XUJ ", "YAK ", "YAO ",
    "YAP ", "YBA ", "YCR ", "YGP ", "YIC ", "YIM ", "YNA ", "YUF ", "YWQ ", "ZEA ", "ZGH ", "ZHA ",
    "ZHH ", "ZHP ", "ZHS ", "ZHT ", "ZHTM", "ZND ", "ZUL ", "ZZA ",
];

fn tag_str(tag: &Tag) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

fn layout_script_tags(font: &Font<'_>) -> Result<Vec<Tag>, CheckError> {
    let mut tags = Vec::new();
    if font.has_table("GSUB") {
        if let Some(gsub) = font.gsub().map_err(check_error)? {
            tags.extend(gsub.scripts());
        }
    }
    if font.has_table("GPOS") {
        if let Some(gpos) = font.gpos().map_err(check_error)? {
            tags.extend(gpos.scripts());
        }
    }
    Ok(tags)
}

fn stylistic_set(tag: &Tag) -> bool {
    let starts = &tag[..2] == b"ss" || &tag[..2] == b"cv";
    starts && tag[2..].iter().all(|b| b.is_ascii_digit())
}

fn private_tag(tag: &Tag) -> bool {
    tag.iter().all(|b| b.is_ascii_uppercase())
}

fn opentype_layout_valid_feature_tags(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut bad: Vec<String> = Vec::new();
    for tag in layout_feature_tags(font)? {
        if stylistic_set(&tag) || private_tag(&tag) {
            continue;
        }
        let name = tag_str(&tag);
        if VALID_FEATURE_TAGS.contains(&name.as_str()) {
            continue;
        }
        if !bad.contains(&name) {
            bad.push(name);
        }
    }
    if bad.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/layout_valid_feature_tags",
        format!(
            "The following invalid feature tags were found in the font: {}",
            bad.join(", ")
        ),
        "GSUB/GPOS.features",
    )])
}

fn opentype_layout_valid_script_tags(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut bad: Vec<String> = Vec::new();
    for tag in layout_script_tags(font)? {
        let name = tag_str(&tag);
        if VALID_SCRIPT_TAGS.contains(&name.as_str()) {
            continue;
        }
        if !bad.contains(&name) {
            bad.push(name);
        }
    }
    if bad.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/layout_valid_script_tags",
        format!(
            "The following invalid script tags were found in the font: {}",
            bad.join(", ")
        ),
        "GSUB/GPOS.scripts",
    )])
}

fn opentype_layout_valid_language_tags(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    // Fontspector reads the GSUB ScriptList twice (its GPOS variable reads
    // the GSUB table), so GPOS language tags are not examined here either.
    let mut tags: Vec<Tag> = Vec::new();
    if font.has_table("GSUB") {
        if let Some(gsub) = font.gsub().map_err(check_error)? {
            tags.extend(gsub.lang_sys_tags());
        }
    }
    let mut bad: Vec<String> = Vec::new();
    for tag in tags {
        let name = tag_str(&tag);
        if VALID_LANG_TAGS.contains(&name.as_str()) {
            continue;
        }
        if !bad.contains(&name) {
            bad.push(name);
        }
    }
    if bad.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/layout_valid_language_tags",
        format!(
            "The following invalid language tags were found in the font: {}",
            bad.join(", ")
        ),
        "GSUB.languages",
    )])
}

// ── opentype/postscript_name ───────────────────────────────────────────────

fn opentype_postscript_name(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for rec in &name.records {
        if rec.name_id != 6 {
            continue;
        }
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        v.push(err(
            "opentype/postscript_name",
            format!("PostScript name '{value}' contains invalid characters"),
            "name.nameID.6",
        ));
    }
    Ok(v)
}

// ── opentype/loca/maxp_num_glyphs ──────────────────────────────────────────

fn opentype_loca_maxp_num_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("loca") {
        return Ok(vec![]);
    }
    let head = font.head().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let (Some(head), Some(maxp)) = (head, maxp) else {
        return Ok(vec![]);
    };
    let data = font.table_data("loca").unwrap_or(&[]);
    let entry_size = if head.index_to_loc_format == 0 { 2 } else { 4 };
    let entries = data.len() / entry_size;
    let loca_len = entries.saturating_sub(1);
    if loca_len == usize::from(maxp.num_glyphs) {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/loca/maxp_num_glyphs",
        "Corrupt \"loca\" table or wrong numGlyphs in \"maxp\" table.",
        "loca",
    )])
}

// ── opentype/maxadvancewidth ───────────────────────────────────────────────

fn opentype_maxadvancewidth(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let hhea = font.hhea().map_err(check_error)?;
    let hmtx_present = font.has_table("hmtx");
    let maxp = font.maxp().map_err(check_error)?;
    let hhea = hhea.ok_or_else(|| nil_method("advance_width_max"))?;
    if !hmtx_present {
        return Err(nil_method("parsed?"));
    }
    let maxp = maxp.ok_or_else(|| nil_method("num_glyphs"))?;
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let hmtx_max = hmtx
        .h_metrics
        .iter()
        .map(|m| m.advance_width)
        .max()
        .unwrap_or(0);
    if hmtx_max == hhea.advance_width_max {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/maxadvancewidth",
        format!(
            "AdvanceWidthMax mismatch: expected {hmtx_max} from hmtx; got {} for hhea",
            hhea.advance_width_max
        ),
        "hhea.advanceWidthMax",
    )])
}

// ── opentype/maxp_version ──────────────────────────────────────────────────

fn opentype_maxp_version(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let maxp = need(font.maxp(), "version_raw")?;
    if font.has_table("glyf") {
        if maxp.version_raw == 0x0001_0000 {
            return Ok(vec![]);
        }
        return Ok(vec![err(
            "opentype/maxp_version",
            "maxp table version is 1.0, but should be 0.5 for CFF outlines",
            "maxp.version",
        )]);
    }
    if maxp.version_raw == 0x0000_5000 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/maxp_version",
        "maxp table version is 0.5, but should be 1.0 for TrueType outlines",
        "maxp.version",
    )])
}

// ── opentype/name/empty_records ────────────────────────────────────────────

fn supported_name_encoding(platform_id: u16, encoding_id: u16) -> bool {
    platform_id == 0
        || matches!(
            (platform_id, encoding_id),
            (1, 0) | (3, 0) | (3, 1) | (3, 10)
        )
}

fn opentype_name_empty_records(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for rec in &name.records {
        if !supported_name_encoding(rec.platform_id, rec.encoding_id) {
            continue;
        }
        let empty = match name.decode(rec) {
            None => true,
            Some(s) => s.trim().is_empty(),
        };
        if !empty {
            continue;
        }
        let loc = format!(
            "name.{}/{}/{}/{}",
            rec.platform_id, rec.encoding_id, rec.language_id, rec.name_id
        );
        v.push(err(
            "opentype/name/empty_records",
            format!(
                "Empty name record found for name ID={} platform ID={} encoding ID={} language ID={}",
                rec.name_id, rec.platform_id, rec.encoding_id, rec.language_id
            ),
            &loc,
        ));
    }
    Ok(v)
}

// ── opentype/name/postscript_name_consistency ──────────────────────────────

fn opentype_name_postscript_name_consistency(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut values: Vec<String> = Vec::new();
    for rec in &name.records {
        if rec.name_id != 6 {
            continue;
        }
        if let Some(value) = name.decode(rec) {
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }
    if values.len() <= 1 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/name/postscript_name_consistency",
        format!(
            "More than one entry found for PostScript name; we got: {}",
            values.join(", ")
        ),
        "name.nameID.6",
    )])
}

// ── opentype/name/match_familyname_fullfont ────────────────────────────────

fn name_strings(name: Option<&Name>, name_id: u16) -> Vec<String> {
    let Some(name) = name else {
        return vec![];
    };
    name.records
        .iter()
        .filter(|r| r.name_id == name_id)
        .filter_map(|r| name.decode(r))
        .collect()
}

fn opentype_name_match_familyname_fullfont(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let full_names = name_strings(name.as_ref(), 4);
    if full_names.is_empty() {
        return Ok(vec![err(
            "opentype/name/match_familyname_fullfont",
            "Font is missing a Full Name entry",
            "name.nameID.4",
        )]);
    }
    let family_names: Vec<String> = [1u16, 16, 21]
        .iter()
        .flat_map(|id| name_strings(name.as_ref(), *id))
        .collect();
    for value in &full_names {
        if family_names
            .iter()
            .any(|family| value.starts_with(family.as_str()))
        {
            continue;
        }
        return Ok(vec![err(
            "opentype/name/match_familyname_fullfont",
            format!(
                "Full font name '{value}' does not start with the family name '{}'",
                family_names.join(", ")
            ),
            "name.nameID.4",
        )]);
    }
    Ok(vec![])
}

// ── opentype/fsselection_wws ───────────────────────────────────────────────

fn has_name_id(font: &Font<'_>, name_id: u16) -> Result<bool, CheckError> {
    if !font.has_table("name") {
        return Ok(false);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(false);
    };
    Ok(name
        .records
        .iter()
        .any(|r| r.name_id == name_id && name.decode(r).is_some()))
}

fn opentype_fsselection_wws(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("OS/2") {
        return Ok(vec![]);
    }
    let os2 = need(font.os2(), "fs_selection")?;
    let wws_set = os2.fs_selection & 0x0100 != 0;
    let has_family = has_name_id(font, 21)?;
    let has_subfamily = has_name_id(font, 22)?;
    let has_names = has_family || has_subfamily;
    let mut v = Vec::new();
    if wws_set && has_names {
        v.push(warn(
            "opentype/fsselection_wws",
            "OS/2 fsSelection WWS bit is set, but the font has name IDs 21/22 (WWS Family/Subfamily). The WWS bit should only be set when the font's naming is already WWS-conformant without needing IDs 21/22.",
            "OS/2.fsSelection",
        ));
    }
    if !wws_set && !has_names {
        v.push(warn(
            "opentype/fsselection_wws",
            "OS/2 fsSelection WWS bit is not set, and the font does not have name IDs 21/22 (WWS Family/Subfamily). If the font's naming is WWS-conformant, the WWS bit should be set.",
            "OS/2.fsSelection",
        ));
    }
    Ok(v)
}

// ── opentype/weight_class_fvar ─────────────────────────────────────────────

fn opentype_weight_class_fvar(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let Some(axis) = fvar.axes.iter().find(|a| a.tag == "wght") else {
        return Ok(vec![]);
    };
    if !font.has_table("OS/2") {
        return Ok(vec![]);
    }
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let fvar_value = f64::from(axis.default_value_raw) / 65536.0;
    let os2_value = os2.us_weight_class;
    if i64::from(os2_value) == fvar_value as i64 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/weight_class_fvar",
        format!(
            "OS/2 usWeightClass is {os2_value}, but fvar default is {}",
            format_number(fvar_value)
        ),
        "OS/2.usWeightClass",
    )])
}

// ── opentype/code_pages ────────────────────────────────────────────────────

fn opentype_code_pages(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("OS/2") {
        return Ok(vec![]);
    }
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let no_code_pages = match os2.code_page_range {
        None => true,
        Some([a, b]) => a == 0 && b == 0,
    };
    if !no_code_pages {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/code_pages",
        "No code pages defined in the OS/2 table ulCodePageRange1 and CodePageRange2 fields.",
        "OS/2.ulCodePageRange1",
    )])
}

// ── opentype/varfont/same_size_instance_records ────────────────────────────

fn opentype_varfont_same_size_instance_records(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    if fvar.instances.is_empty() {
        return Ok(vec![]);
    }
    let sizes: HashSet<bool> = fvar
        .instances
        .iter()
        .map(|i| i.postscript_name_id.is_none())
        .collect();
    if sizes.len() <= 1 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "opentype/varfont/same_size_instance_records",
        "Instance records don't all have the same size.",
        "fvar.instances",
    )])
}

// ── opentype/fvar/valid_range ──────────────────────────────────────────────

fn opentype_fvar_valid_range(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut v = Vec::new();
    for axis in &fvar.axes {
        let tag = &axis.tag;
        let min = f64::from(axis.min_value_raw) / 65536.0;
        let default = f64::from(axis.default_value_raw) / 65536.0;
        let max = f64::from(axis.max_value_raw) / 65536.0;
        let loc = format!("fvar.axes.{tag}");
        if max <= min {
            v.push(err(
                "opentype/fvar/valid_range",
                format!(
                    "The '{tag}' axis has maxValue ({}) <= minValue ({}). This defines no usable variation range.",
                    format_number(max),
                    format_number(min)
                ),
                &loc,
            ));
        }
        if default < min || default > max {
            v.push(err(
                "opentype/fvar/valid_range",
                format!(
                    "The default value ({}) for the '{tag}' axis is outside the range [{}, {}].",
                    format_number(default),
                    format_number(min),
                    format_number(max)
                ),
                &loc,
            ));
        }
    }
    Ok(v)
}

// ── opentype/fvar/registered_axis_tags ─────────────────────────────────────

const REGISTERED_AXIS_TAGS: [(&str, &str); 5] = [
    ("ital", "Italic"),
    ("opsz", "Optical Size"),
    ("slnt", "Slant"),
    ("wdth", "Width"),
    ("wght", "Weight"),
];

fn opentype_fvar_registered_axis_tags(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let mut v = Vec::new();
    for axis in &fvar.axes {
        let tag = axis.tag.clone();
        let lower = tag.to_lowercase();
        let loc = format!("fvar.axes.{tag}");
        if let Some((_, registered_name)) = REGISTERED_AXIS_TAGS.iter().find(|(t, _)| *t == lower) {
            if tag != lower {
                v.push(err(
                    "opentype/fvar/registered_axis_tags",
                    format!(
                        "The registered axis tag \"{tag}\" is invalid because it is not in lowercase."
                    ),
                    &loc,
                ));
            }
            match name.as_ref().and_then(|n| best_name(n, axis.name_id)) {
                None => v.push(err(
                    "opentype/fvar/registered_axis_tags",
                    format!(
                        "The axis tag \"{tag}\" name ID \"{}\" is missing in the name table.",
                        axis.name_id
                    ),
                    &loc,
                )),
                Some(axis_name) if axis_name != *registered_name => v.push(warn(
                    "opentype/fvar/registered_axis_tags",
                    format!(
                        "The registered axis tag \"{tag}\" has an invalid name \"{axis_name}\". Expected name is \"{registered_name}\"."
                    ),
                    &loc,
                )),
                _ => {}
            }
        } else if tag != tag.to_uppercase() {
            v.push(err(
                "opentype/fvar/registered_axis_tags",
                format!(
                    "The unregistered axis tag \"{tag}\" is invalid because it is not in uppercase."
                ),
                &loc,
            ));
        } else {
            v.push(info(
                "opentype/fvar/registered_axis_tags",
                format!("This variable font uses an unregistered axis tag \"{tag}\"."),
                &loc,
            ));
        }
    }
    Ok(v)
}

// ── opentype/caret_slope ───────────────────────────────────────────────────

fn opentype_caret_slope(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let post = need(font.post(), "italic_angle")?;
    let head = need(font.head(), "units_per_em")?;
    let hhea = need(font.hhea(), "caret_slope_run")?;
    let post_italic_angle = f64::from(post.italic_angle_raw) / 65536.0;
    let upem = head.units_per_em;
    let run = hhea.caret_slope_run;
    let rise = hhea.caret_slope_rise;
    if rise == 0 {
        return Ok(vec![err(
            "opentype/caret_slope",
            "caretSlopeRise must not be zero. Set it to 1 for upright fonts.",
            "hhea.caretSlopeRise",
        )]);
    }
    let hhea_angle = (-f64::from(run) / f64::from(rise)).atan() * 180.0 / std::f64::consts::PI;
    let expected_run = (-(post_italic_angle * std::f64::consts::PI / 180.0).tan() * f64::from(upem))
        .round() as i64;
    let expected_rise: i64 = if expected_run == 0 {
        1
    } else {
        i64::from(upem)
    };
    if (post_italic_angle - hhea_angle).abs() <= 0.1 {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "opentype/caret_slope",
        format!(
            "hhea.caretSlopeRise and hhea.caretSlopeRun do not match with post.italicAngle.\nGot caretSlopeRise: {rise}, caretSlopeRun: {run}, expected caretSlopeRise: {expected_rise}, caretSlopeRun: {expected_run}"
        ),
        "hhea.caretSlopeRise",
    )])
}

// ── opentype/xavgcharwidth ─────────────────────────────────────────────────

const AVG_CHAR_WEIGHTS: [(char, u32); 27] = [
    ('a', 64),
    ('b', 14),
    ('c', 27),
    ('d', 35),
    ('e', 100),
    ('f', 20),
    ('g', 14),
    ('h', 42),
    ('i', 63),
    ('j', 3),
    ('k', 6),
    ('l', 35),
    ('m', 20),
    ('n', 56),
    ('o', 56),
    ('p', 17),
    ('q', 4),
    ('r', 49),
    ('s', 56),
    ('t', 71),
    ('u', 31),
    ('v', 10),
    ('w', 18),
    ('x', 3),
    ('y', 18),
    ('z', 2),
    (' ', 166),
];

fn opentype_xavgcharwidth(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let os2 = font.os2().map_err(check_error)?;
    let hmtx_present = font.has_table("hmtx");
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    // Ruby calls `hmtx.parsed?` before touching hhea/maxp/OS/2, so a missing
    // hmtx reports `parsed?` even when the other tables are absent too.
    if !hmtx_present {
        return Err(nil_method("parsed?"));
    }
    let hhea = hhea.ok_or_else(|| nil_method("number_of_h_metrics"))?;
    let maxp = maxp.ok_or_else(|| nil_method("num_glyphs"))?;
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let os2 = os2.ok_or_else(|| nil_method("version"))?;
    let (rule, expected): (&str, i64) = if os2.version >= 3 {
        let mut sum: i64 = 0;
        let mut count: i64 = 0;
        for metric in &hmtx.h_metrics {
            let width = i64::from(metric.advance_width);
            if width > 0 {
                sum += width;
                count += 1;
            }
        }
        if count == 0 {
            return Err(CheckError::new(
                "RuntimeError",
                "No non-zero width glyphs in font for average character width calculation",
            ));
        }
        (
            "the average of the widths of all glyphs in the font",
            sum / count,
        )
    } else {
        let cmap = need(font.cmap(), "unicode_mappings")?;
        let map: HashMap<u32, u32> = cmap.mappings().into_iter().collect();
        let mut ids = Vec::new();
        for (c, _) in AVG_CHAR_WEIGHTS {
            match map.get(&(c as u32)) {
                Some(&gid) => ids.push(gid),
                None => {
                    return Err(CheckError::new(
                        "RuntimeError",
                        "Missing glyph in font for average character width calculation",
                    ));
                }
            }
        }
        let mut sum: i64 = 0;
        for (i, (_, weight)) in AVG_CHAR_WEIGHTS.iter().enumerate() {
            let advance = hmtx.advance_width(ids[i]).map(i64::from).unwrap_or(0);
            sum += advance * i64::from(*weight);
        }
        (
            "the weighted average of the widths of the latin lowercase glyphs in the font",
            sum / 1000,
        )
    };
    let actual = i64::from(os2.x_avg_char_width);
    let difference = (expected - actual).abs();
    if difference == 0 {
        return Ok(vec![]);
    }
    let common = format!(
        "OS/2 xAvgCharWidth is {actual} but it should be {expected} which corresponds to {rule}."
    );
    if difference <= 10 {
        Ok(vec![info(
            "opentype/xavgcharwidth",
            format!(
                "{common} These are similar values, which may be a symptom of the slightly different calculation of the xAvgCharWidth value in font editors. There's further discussion on this at https://github.com/fonttools/fontbakery/issues/1622"
            ),
            "OS/2.xAvgCharWidth",
        )])
    } else {
        Ok(vec![warn(
            "opentype/xavgcharwidth",
            format!(
                "{common} This may indicate a problem with the font editor or the font compiler."
            ),
            "OS/2.xAvgCharWidth",
        )])
    }
}

// ── opentype/fvar/* and varfont/* helpers ──────────────────────────────────

fn fvar_fixed(raw: i32) -> f64 {
    f64::from(raw) / 65536.0
}

/// `best_name` over the font's name table; `Ok(None)` when absent.
fn font_name_lookup(font: &Font<'_>, name_id: u16) -> Result<Option<String>, CheckError> {
    if !font.has_table("name") {
        return Ok(None);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(None);
    };
    Ok(best_name(&name, name_id))
}

fn named_instance_name(font: &Font<'_>, name_id: u16) -> Result<String, CheckError> {
    Ok(font_name_lookup(font, name_id)?.unwrap_or_else(|| "Unnamed".to_string()))
}

// ── opentype/fvar/axis_ranges_correct ──────────────────────────────────────

fn opentype_fvar_axis_ranges_correct(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let axis_tags: Vec<String> = fvar.axes.iter().map(|a| a.tag.clone()).collect();
    let mut issues = Vec::new();
    for instance in &fvar.instances {
        let name = named_instance_name(font, instance.name_id)?;
        for (i, tag) in axis_tags.iter().enumerate() {
            let Some(&raw) = instance.coordinates_raw.get(i) else {
                continue;
            };
            let coord = fvar_fixed(raw);
            match tag.as_str() {
                "wght" if !(1.0..=1000.0).contains(&coord) => issues.push(err(
                    "opentype/fvar/axis_ranges_correct",
                    format!(
                        "Instance {name} has wght coordinate of {}, expected between 1 and 1000",
                        format_number(coord)
                    ),
                    "fvar.instances",
                )),
                "wdth" => {
                    if coord < 1.0 {
                        issues.push(err(
                            "opentype/fvar/axis_ranges_correct",
                            format!(
                                "Instance {name} has wdth coordinate of {}, expected at least 1",
                                format_number(coord)
                            ),
                            "fvar.instances",
                        ));
                    }
                    if coord > 1000.0 {
                        issues.push(warn(
                            "opentype/fvar/axis_ranges_correct",
                            format!(
                                "Instance {name} has wdth coordinate of {}, which is valid but unusual",
                                format_number(coord)
                            ),
                            "fvar.instances",
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(ital) = fvar.axes.iter().find(|a| a.tag == "ital") {
        let min = fvar_fixed(ital.min_value_raw);
        let max = fvar_fixed(ital.max_value_raw);
        if !(min == 0.0 && max == 1.0) {
            issues.push(err(
                "opentype/fvar/axis_ranges_correct",
                format!(
                    "The range of values for the \"ital\" axis in this font is {} to {}.\n                    The italic axis range must be 0 to 1, where Roman is 0 and Italic 1.\n                    If you prefer a bigger variation range consider using the \"Slant\" axis instead of \"Italic\".",
                    format_number(min),
                    format_number(max)
                ),
                "fvar.axes.ital",
            ));
        }
    }
    if let Some(slnt) = fvar.axes.iter().find(|a| a.tag == "slnt") {
        let min = fvar_fixed(slnt.min_value_raw);
        let max = fvar_fixed(slnt.max_value_raw);
        if !(min < 0.0 && max >= 0.0) {
            issues.push(warn(
                "opentype/fvar/axis_ranges_correct",
                format!(
                    "The range of values for the \"slnt\" axis in this font only allows positive coordinates (from {} to {}),\n                    indicating that this may be a back slanted design, which is rare. If that's not the case, then\n                    the \"slnt\" axis should be a range of negative values instead.",
                    format_number(min),
                    format_number(max)
                ),
                "fvar.axes.slnt",
            ));
        }
    }
    Ok(issues)
}

// ── opentype/fvar/regular_coords_correct ───────────────────────────────────

const REGULAR_COORDINATE_EXPECTATIONS: [(&str, f64); 4] = [
    ("wght", 400.0),
    ("wdth", 100.0),
    ("slnt", 0.0),
    ("ital", 0.0),
];

fn opentype_fvar_regular_coords_correct(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let axis_tags: Vec<String> = fvar.axes.iter().map(|a| a.tag.clone()).collect();
    let mut instances: Vec<(String, Vec<(String, f64)>)> = Vec::new();
    for instance in &fvar.instances {
        let name = named_instance_name(font, instance.name_id)?;
        let mut loc = Vec::new();
        for (i, tag) in axis_tags.iter().enumerate() {
            if let Some(&raw) = instance.coordinates_raw.get(i) {
                loc.push((tag.clone(), fvar_fixed(raw)));
            }
        }
        instances.push((name, loc));
    }
    let mut regular: Option<Vec<(String, f64)>> = None;
    for wanted in ["Regular", "Italic", "Regular Italic"] {
        if let Some((_, loc)) = instances.iter().find(|(name, _)| name == wanted) {
            regular = Some(loc.clone());
            break;
        }
    }
    let Some(regular) = regular else {
        return Ok(vec![err(
            "opentype/fvar/regular_coords_correct",
            "\"Regular\" instance not present.",
            "fvar.instances",
        )]);
    };
    let get = |axis: &str| regular.iter().find(|(t, _)| t == axis).map(|(_, v)| *v);
    let mut issues = Vec::new();
    for (axis, expected) in REGULAR_COORDINATE_EXPECTATIONS {
        if let Some(actual) = get(axis) {
            if actual != expected {
                issues.push(err(
                    "opentype/fvar/regular_coords_correct",
                    format!(
                        "Regular instance has {axis} coordinate of {}, expected {}",
                        format_number(actual),
                        format_number(expected)
                    ),
                    "fvar.instances",
                ));
            }
        }
    }
    if let Some(actual) = get("opsz") {
        if !(10.0..=16.0).contains(&actual) {
            issues.push(warn(
                "opentype/fvar/regular_coords_correct",
                format!(
                    "Regular instance has opsz coordinate of {}, expected between 10 and 16",
                    format_number(actual)
                ),
                "fvar.instances",
            ));
        }
    }
    Ok(issues)
}

// ── opentype/font_version ──────────────────────────────────────────────────

fn parse_font_version(v: &str) -> String {
    let mut result = String::new();
    let mut periods = 0;
    for c in v.chars().skip_while(|c| !c.is_ascii_digit()) {
        if c.is_ascii_digit() {
            result.push(c);
        } else if c == '.' {
            periods += 1;
            if periods > 1 {
                break;
            }
            result.push(c);
        } else {
            break;
        }
    }
    result
}

fn opentype_font_version(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let head = need(font.head(), "font_revision")?;
    let head_version = fvar_fixed(head.font_revision_raw);
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let version_string = name.as_ref().and_then(|n| best_name(n, 5));
    let Some(version_string) = version_string else {
        return Err(CheckError::new("RuntimeError", "No name ID 5"));
    };
    let parsed = parse_font_version(&version_string);
    if parsed.is_empty() {
        return Err(CheckError::new(
            "RuntimeError",
            "No version string in name table",
        ));
    }
    let name_version: f64 = parsed.parse().map_err(|_| {
        CheckError::new(
            "RuntimeError",
            "Could not parse name ID 5 version as float: invalid float literal",
        )
    })?;
    let warn_tolerance = 1.0 / 65536.0;
    let fail_tolerance = 1.0 / 2000.0;
    let diff = (head_version - name_version).abs();
    let message = format!(
        "Font version mismatch: head table: {}, name table: {}",
        format_number(head_version),
        format_number(name_version)
    );
    if diff > fail_tolerance {
        Ok(vec![err(
            "opentype/font_version",
            message,
            "head.fontRevision/name.nameID.5",
        )])
    } else if diff >= warn_tolerance {
        Ok(vec![warn(
            "opentype/font_version",
            message,
            "head.fontRevision/name.nameID.5",
        )])
    } else {
        Ok(vec![])
    }
}

// ── opentype/varfont/foundry_defined_tag_name ──────────────────────────────

const FOUNDRY_REGISTERED_AXIS_TAGS: [&str; 5] = ["ital", "opsz", "slnt", "wdth", "wght"];

fn opentype_varfont_foundry_defined_tag_name(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for axis in &fvar.axes {
        let tag = axis.tag.clone();
        if FOUNDRY_REGISTERED_AXIS_TAGS.contains(&tag.as_str()) {
            continue;
        }
        let lower = tag.to_lowercase();
        let loc = format!("fvar.axes.{tag}");
        if FOUNDRY_REGISTERED_AXIS_TAGS.contains(&lower.as_str()) {
            issues.push(warn(
                "opentype/varfont/foundry_defined_tag_name",
                format!(
                    "Foundry-defined axis tag {tag} is similar to a registered tag name {lower}, consider renaming. If this tag was meant to be a registered tag, please use all lowercase letters in the tag name."
                ),
                &loc,
            ));
        }
        let first_ok = tag.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        if !first_ok {
            issues.push(err(
                "opentype/varfont/foundry_defined_tag_name",
                format!("Foundry-defined axis tag {tag} must begin with an uppercase letter"),
                &loc,
            ));
        } else if !tag
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            issues.push(err(
                "opentype/varfont/foundry_defined_tag_name",
                format!(
                    "Foundry-defined axis tag {tag} must begin with an uppercase letter and contain only uppercase letters or digits."
                ),
                &loc,
            ));
        }
    }
    Ok(issues)
}

// ── opentype/varfont/distinct_instance_records ─────────────────────────────

fn format_coords_debug(raw: &[i32]) -> String {
    let vals: Vec<String> = raw
        .iter()
        .map(|&v| format!("{:?}", f64::from(v) / 65536.0))
        .collect();
    format!("[{}]", vals.join(", "))
}

fn opentype_varfont_distinct_instance_records(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut seen: HashSet<(Vec<i32>, u16, Option<u16>)> = HashSet::new();
    let mut issues = Vec::new();
    for instance in &fvar.instances {
        let key = (
            instance.coordinates_raw.clone(),
            instance.name_id,
            instance.postscript_name_id,
        );
        if !seen.insert(key) {
            let subfamily = font_name_lookup(font, instance.name_id)?
                .unwrap_or_else(|| format!("ID {}", instance.name_id));
            let coords = format_coords_debug(&instance.coordinates_raw);
            issues.push(warn(
                "opentype/varfont/distinct_instance_records",
                format!("Instance {subfamily} with coordinates {coords} is duplicated"),
                "fvar.instances",
            ));
        }
    }
    Ok(issues)
}

// ── opentype/varfont/valid_nameids ─────────────────────────────────────────

fn opentype_varfont_valid_nameids(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let name_ids: Vec<u16> = name
        .as_ref()
        .map(|n| n.records.iter().map(|r| r.name_id).collect())
        .unwrap_or_default();
    let first_name = |id: u16| -> String {
        name.as_ref()
            .and_then(|n| best_name(n, id))
            .unwrap_or_default()
    };
    let valid_nameid = |value: u16| (256..32768).contains(&value);
    let mut issues = Vec::new();
    for axis in &fvar.axes {
        let id = axis.name_id;
        if !name_ids.contains(&id) {
            issues.push(err(
                "opentype/varfont/valid_nameids",
                format!("Axis name ID {id} is missing in the name table."),
                "fvar.axes",
            ));
        }
        if !valid_nameid(id) {
            issues.push(err(
                "opentype/varfont/valid_nameids",
                format!(
                    "Axis name ID {id} ({}) is out of range. It must be greater than 255 and less than 32768.",
                    first_name(id)
                ),
                "fvar.axes",
            ));
        }
    }
    for instance in &fvar.instances {
        let subfamily = instance.name_id;
        if !name_ids.contains(&subfamily) {
            issues.push(err(
                "opentype/varfont/valid_nameids",
                format!("Instance subfamily name ID {subfamily} is missing in the name table."),
                "fvar.instances",
            ));
        }
        if let Some(ps) = instance.postscript_name_id {
            if !name_ids.contains(&ps) {
                issues.push(err(
                    "opentype/varfont/valid_nameids",
                    format!("Instance PostScript name ID {ps} is missing in the name table."),
                    "fvar.instances",
                ));
            }
            if ps != 6 && !valid_nameid(ps) {
                issues.push(err(
                    "opentype/varfont/valid_nameids",
                    format!(
                        "PostScript name ID {ps} ({}) is out of range. It must be greater than 255 and less than 32768, or 6 or 0xFFFF.",
                        first_name(ps)
                    ),
                    "fvar.instances",
                ));
            }
        }
        if !(subfamily == 2 || subfamily == 17 || valid_nameid(subfamily)) {
            issues.push(err(
                "opentype/varfont/valid_nameids",
                format!(
                    "Instance subfamily name ID {subfamily} ({}) is out of range. It must be greater than 255 and less than 32768.",
                    first_name(subfamily)
                ),
                "fvar.instances",
            ));
        }
    }
    Ok(issues)
}

// ── opentype/varfont/valid_default_instance_nameids ────────────────────────

fn opentype_varfont_valid_default_instance_nameids(
    font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let first_name = |id: u16| -> String {
        name.as_ref()
            .and_then(|n| best_name(n, id))
            .unwrap_or_default()
    };
    let name2 = first_name(2);
    let name6 = first_name(6);
    let name17 = first_name(17);
    let subfamily_name = if !name17.is_empty() {
        name17.clone()
    } else {
        name2.clone()
    };
    let has_ps = fvar
        .instances
        .iter()
        .any(|ni| ni.postscript_name_id.is_some());
    let mut issues = Vec::new();
    let mut default_found = false;
    for (index, instance) in fvar.instances.iter().enumerate() {
        let is_default = fvar.axes.iter().enumerate().all(|(i, axis)| {
            instance.coordinates_raw.get(i).copied() == Some(axis.default_value_raw)
        });
        if !is_default {
            continue;
        }
        default_found = true;
        let sub = name
            .as_ref()
            .and_then(|n| best_name(n, instance.name_id))
            .unwrap_or_else(|| format!("instance {}", index + 1));
        let ps_name = instance
            .postscript_name_id
            .and_then(|id| name.as_ref().and_then(|n| best_name(n, id)))
            .unwrap_or_else(|| "None".to_string());
        if !name17.is_empty() && sub != subfamily_name {
            issues.push(err(
                "opentype/varfont/valid_default_instance_nameids",
                format!(
                    "{sub} instance has the same coordinates as the default instance; its subfamily name should be {subfamily_name}.\n\nNote: It is alternatively possible that Name ID 17 is incorrect, and should be set to the default instance subfamily name, {subfamily_name}, rather than '{name17}'. If the default instance is {sub}, NameID 17 is probably the problem."
                ),
                "fvar.instances",
            ));
        } else if name17.is_empty() && sub != subfamily_name {
            issues.push(err(
                "opentype/varfont/valid_default_instance_nameids",
                format!(
                    "{sub} instance has the same coordinates as the default instance; its subfamily name should be {subfamily_name}.\n\nNote: If the default instance really is meant to be called {sub}, the problem may be that the font lacks NameID 17, which should probably be present and set to {sub}."
                ),
                "fvar.instances",
            ));
        }
        if has_ps && ps_name != name6 {
            issues.push(err(
                "opentype/varfont/valid_default_instance_nameids",
                format!(
                    "{sub} instance has the same coordinates as the default instance; its postscript name should be {name6} instead of {ps_name}."
                ),
                "fvar.instances",
            ));
        }
    }
    if !default_found {
        issues.push(err(
            "opentype/varfont/valid_default_instance_nameids",
            "The font does not have a default instance.",
            "fvar.instances",
        ));
    }
    Ok(issues)
}

// ── opentype/varfont/STAT_axis_record_for_each_axis ────────────────────────

fn opentype_varfont_stat_axis_record_for_each_axis(
    font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let stat = match font.stat() {
        Ok(Some(stat)) => stat,
        _ => return Ok(vec![]),
    };
    let stat_tags: Vec<String> = stat.design_axes.iter().map(|a| a.tag.clone()).collect();
    let missing: Vec<String> = fvar
        .axes
        .iter()
        .filter(|a| !stat_tags.contains(&a.tag))
        .map(|a| a.tag.clone())
        .collect();
    if missing.is_empty() {
        return Ok(vec![]);
    }
    let bullets: Vec<String> = missing.iter().map(|t| format!("* {t}")).collect();
    Ok(vec![err(
        "opentype/varfont/STAT_axis_record_for_each_axis",
        format!(
            "STAT table is missing Axis Records for the following axes:\n\n{}",
            bullets.join("\n")
        ),
        "STAT.designAxes",
    )])
}

// ── opentype/family_naming_recommendations ─────────────────────────────────

fn opentype_family_naming_recommendations(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let Some(name) = name else {
        return Ok(vec![]);
    };
    const LIMITS: [(u16, usize, &str); 6] = [
        (4, 63, "FULL_NAME"),
        (6, 63, "POSTSCRIPT_NAME"),
        (1, 31, "FAMILY_NAME"),
        (2, 31, "SUBFAMILY_NAME"),
        (16, 31, "TYPOGRAPHIC_FAMILY_NAME"),
        (17, 31, "TYPOGRAPHIC_SUBFAMILY_NAME"),
    ];
    let mut issues = Vec::new();
    for (id, max, label) in LIMITS {
        for rec in &name.records {
            if rec.name_id != id {
                continue;
            }
            let Some(value) = name.decode(rec) else {
                continue;
            };
            if value.len() > max {
                issues.push(info(
                    "opentype/family_naming_recommendations",
                    format!(
                        "{label} (\"{value}\") is too long ({} > {max})",
                        value.len()
                    ),
                    &format!("name.nameID.{id}"),
                ));
            }
        }
    }
    Ok(issues)
}

// ── opentype/glyf_unused_data ──────────────────────────────────────────────

fn raw_loca_offset(data: &[u8], index: usize, long_format: bool) -> Option<u64> {
    if long_format {
        let at = index.checked_mul(4)?;
        let b = data.get(at..at + 4)?;
        Some(u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])))
    } else {
        let at = index.checked_mul(2)?;
        let b = data.get(at..at + 2)?;
        Some(u64::from(u16::from_be_bytes([b[0], b[1]])) * 2)
    }
}

fn opentype_glyf_unused_data(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(glyf) = font.table_data("glyf") else {
        return Ok(vec![]);
    };
    if !font.has_table("loca") {
        return Err(CheckError::new("RuntimeError", "No loca table"));
    }
    let head = need(font.head(), "index_to_loc_format")?;
    let data = font.table_data("loca").unwrap_or_default();
    let long_format = head.index_to_loc_format != 0;
    let entry_size = if long_format { 4 } else { 2 };
    let entries = data.len() / entry_size;
    let last_index = if entries == 0 {
        None
    } else {
        raw_loca_offset(data, entries - 1, long_format)
    };
    let Some(last_index) = last_index else {
        return Err(CheckError::new("RuntimeError", "Invalid loca table"));
    };
    let glyf_len = glyf.len() as u64;
    match glyf_len.cmp(&last_index) {
        std::cmp::Ordering::Greater => Ok(vec![err(
            "opentype/glyf_unused_data",
            "Unused data at the end of the glyf table",
            "glyf",
        )]),
        std::cmp::Ordering::Less => Ok(vec![err(
            "opentype/glyf_unused_data",
            "Missing data at the end of the glyf table",
            "glyf",
        )]),
        std::cmp::Ordering::Equal => Ok(vec![]),
    }
}

// ── opentype/vendor_id ─────────────────────────────────────────────────────

/// Config-gated in Fontspector (`vendor_id` in fontspector.toml); the audit
/// has no per-project configuration, so it skips.
fn opentype_vendor_id(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// ── GDEF class helpers ─────────────────────────────────────────────────────

fn gdef_class_u32(font: &Font<'_>, gid: u32) -> u16 {
    let Ok(gid) = u16::try_from(gid) else {
        return 0;
    };
    match font.gdef() {
        Ok(Some(gdef)) => gdef
            .glyph_class_def
            .as_ref()
            .map(|cd| cd.class_of(gid))
            .unwrap_or(0),
        _ => 0,
    }
}

// ── opentype/GDEF_spacing_marks ────────────────────────────────────────────

fn opentype_gdef_spacing_marks(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let hmtx_present = font.has_table("hmtx");
    let (Some(hhea), Some(maxp), true) = (hhea, maxp, hmtx_present) else {
        return Ok(vec![]);
    };
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let Ok(Some(gdef)) = font.gdef() else {
        return Ok(vec![]);
    };
    let Some(cd) = gdef.glyph_class_def.as_ref() else {
        return Ok(vec![]);
    };
    let spacing: Vec<u16> = cd
        .entries()
        .into_iter()
        .filter(|&(gid, class)| class == 3 && hmtx.advance_width(u32::from(gid)).unwrap_or(0) > 0)
        .map(|(gid, _)| gid)
        .collect();
    if spacing.is_empty() {
        return Ok(vec![]);
    }
    let bullets: Vec<String> = spacing
        .iter()
        .map(|gid| format!("* {}", glyph_name(font, u32::from(*gid))))
        .collect();
    Ok(vec![warn(
        "opentype/GDEF_spacing_marks",
        format!(
            "The following glyphs seem to be spacing (because they have width > 0 on the hmtx table) so they may be in the GDEF mark glyph class by mistake, or they should have zero width instead:\n\n{}",
            bullets.join("\n")
        ),
        "GDEF.glyphClassDef",
    )])
}

// ── arabic_spacing_symbols ─────────────────────────────────────────────────

const ARABIC_SPACING_SYMBOLS: [u32; 17] = [
    0xFBB2, 0xFBB3, 0xFBB4, 0xFBB5, 0xFBB6, 0xFBB7, 0xFBB8, 0xFBB9, 0xFBBA, 0xFBBB, 0xFBBC, 0xFBBD,
    0xFBBE, 0xFBBF, 0xFBC0, 0xFBC1, 0xFBC2,
];

fn universal_arabic_spacing_symbols(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let map = cmap_map(&cmap);
    let mut issues = Vec::new();
    for codepoint in ARABIC_SPACING_SYMBOLS {
        let Some(&gid) = map.get(&codepoint) else {
            continue;
        };
        if gdef_class_u32(font, gid) != 3 {
            continue;
        }
        issues.push(err(
            "arabic_spacing_symbols",
            format!("U+{codepoint:04X} is defined in GDEF as a mark (class 3)."),
            "GDEF.glyphClassDef",
        ));
    }
    Ok(issues)
}

// ── legacy_accents ─────────────────────────────────────────────────────────

const LEGACY_ACCENTS: [u32; 13] = [
    0x00A8, 0x02D9, 0x0060, 0x00B4, 0x02DD, 0x02C6, 0x02C7, 0x02D8, 0x02DA, 0x02DC, 0x00AF, 0x00B8,
    0x02DB,
];

fn universal_legacy_accents(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let hmtx_present = font.has_table("hmtx");
    let (Some(hhea), Some(maxp), true) = (hhea, maxp, hmtx_present) else {
        return Ok(vec![]);
    };
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let map = cmap_map(&cmap);
    let mut issues = Vec::new();
    for codepoint in LEGACY_ACCENTS {
        let Some(&gid) = map.get(&codepoint) else {
            continue;
        };
        let name = glyph_name(font, gid);
        if hmtx.advance_width(gid).unwrap_or(0) == 0 {
            issues.push(err(
                "legacy_accents",
                format!("Width of legacy accent \"{name}\" is zero; should be positive"),
                "hmtx.advanceWidth",
            ));
        }
        if gdef_class_u32(font, gid) == 3 {
            issues.push(err(
                "legacy_accents",
                format!("Legacy accent \"{name}\" is defined in GDEF as a mark (class 3)."),
                "GDEF.glyphClassDef",
            ));
        }
    }
    Ok(issues)
}

// ── ligature_carets ────────────────────────────────────────────────────────

fn universal_ligature_carets(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let classes: Vec<u16> = match font.gdef() {
        Ok(Some(gdef)) => match gdef.glyph_class_def.as_ref() {
            Some(cd) => cd
                .entries()
                .into_iter()
                .filter(|&(_, class)| class == 4)
                .map(|(gid, _)| gid)
                .collect(),
            None => vec![],
        },
        _ => vec![],
    };
    if classes.is_empty() {
        return Ok(vec![]);
    }
    let gdef = font.gdef().map_err(check_error)?;
    let carets = gdef.and_then(|g| g.lig_caret_list);
    let Some(carets) = carets else {
        return Ok(vec![warn(
            "ligature_carets",
            "This font lacks caret position values for ligature glyphs on its GDEF table.",
            "GDEF.ligCaretList",
        )]);
    };
    if carets.lig_glyphs.is_empty() {
        return Ok(vec![warn(
            "ligature_carets",
            "This font lacks caret position values for ligature glyphs on its GDEF table.",
            "GDEF.ligCaretList",
        )]);
    }
    let missing: Vec<u16> = classes
        .into_iter()
        .filter(|gid| !carets.coverage.contains(*gid))
        .collect();
    if missing.is_empty() {
        return Ok(vec![]);
    }
    let bullets: Vec<String> = missing
        .iter()
        .map(|gid| format!("* {}", glyph_name(font, u32::from(*gid))))
        .collect();
    Ok(vec![warn(
        "ligature_carets",
        format!(
            "This font lacks caret positioning values for these ligature glyphs:\n\n{}",
            bullets.join("\n")
        ),
        "GDEF.ligCaretList",
    )])
}

// ── color_cpal_brightness ──────────────────────────────────────────────────

const MINIMUM_BRIGHTNESS: f64 = 0.1 * 256.0;

fn universal_color_cpal_brightness(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("CPAL") {
        return Ok(vec![]);
    }
    let Some(cpal) = font.cpal().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let colr = if font.has_table("COLR") {
        font.colr().map_err(check_error)?
    } else {
        None
    };
    if let Some(colr) = &colr {
        if colr.version != 0 {
            return Ok(vec![]);
        }
    }
    if cpal.color_records.is_empty() {
        return Ok(vec![]);
    }
    let Some(colr) = colr else {
        return Ok(vec![]);
    };
    if colr.layer_records.is_empty() {
        return Ok(vec![]);
    }
    let mut dark: BTreeSet<u16> = BTreeSet::new();
    for layer in &colr.layer_records {
        if layer.palette_index == 0xFFFF {
            continue;
        }
        let Some(color) = cpal.color_records.get(usize::from(layer.palette_index)) else {
            return Err(CheckError::new("RuntimeError", "invalid-palette-index"));
        };
        let brightness = (f64::from(color.red) * 299.0
            + f64::from(color.green) * 587.0
            + f64::from(color.blue) * 114.0)
            / 1000.0;
        if !(MINIMUM_BRIGHTNESS..=(256.0 - MINIMUM_BRIGHTNESS)).contains(&brightness) {
            dark.insert(layer.glyph_id);
        }
    }
    if dark.is_empty() {
        return Ok(vec![]);
    }
    let bullets: Vec<String> = dark
        .iter()
        .map(|gid| format!("* {}", glyph_name(font, u32::from(*gid))))
        .collect();
    Ok(vec![warn(
        "color_cpal_brightness",
        format!(
            "These glyphs have layers with colors that are too dark or too bright:\n\n{}",
            bullets.join("\n")
        ),
        "COLR.layerRecords",
    )])
}

// ── config / network-gated universal checks ────────────────────────────────

fn universal_required_name_ids(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_has_glyphs(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_has_unicodes(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_has_features(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_file_size(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_field_values(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

fn universal_fontdata_namecheck(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// ── googlefonts/name/familyname_first_char ─────────────────────────────────

fn googlefonts_name_familyname_first_char(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for value in name_strings(Some(&name), 1) {
        if value.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            issues.push(err(
                "googlefonts/name/familyname_first_char",
                format!("Font family name '{value}' begins with a digit!"),
                "name.nameID.1",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/name/description_max_length ────────────────────────────────

fn googlefonts_name_description_max_length(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    if !name_strings(Some(&name), 10).iter().any(|s| s.len() > 200) {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "googlefonts/name/description_max_length",
        "A few name table entries with ID=10 (NameID.DESCRIPTION) are longer than 200 characters. Please check whether those entries are copyright notices mistakenly stored in the description string entries by a bug in an old FontLab version. If that's the case, then such copyright notices must be removed from these entries.",
        "name.nameID.10",
    )])
}

// ── googlefonts/name/version_format ────────────────────────────────────────

static VALID_VERSION_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"Version\s0*[1-9][0-9]*\.\d+").unwrap());

fn googlefonts_name_version_format(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for value in name_strings(Some(&name), 5) {
        if VALID_VERSION_RE.is_match(&value) {
            continue;
        }
        issues.push(err(
            "googlefonts/name/version_format",
            format!(
                "The NameID.VERSION_STRING (nameID=5) value must follow the pattern \"Version X.Y\" with X.Y greater than or equal to 1.000.\n\nThe \"Version\" prefix is a recommendation given by the OpenType spec.\n\nCurrent version string is: \"{value}\""
            ),
            "name.nameID.5",
        ));
    }
    Ok(issues)
}

// ── googlefonts/name/line_breaks ───────────────────────────────────────────

fn googlefonts_name_line_breaks(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for rec in &name.records {
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if value.contains('\n') {
            issues.push(err(
                "googlefonts/name/line_breaks",
                format!(
                    "Name entry {} on platform {} contains a line-break.",
                    rec.name_id, rec.platform_id
                ),
                &format!(
                    "name.{}/{}/{}/{}",
                    rec.platform_id, rec.encoding_id, rec.language_id, rec.name_id
                ),
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/name/rfn ───────────────────────────────────────────────────

static RFN_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"with [Rr]eserved [Ff]ont [Nn]ame (.*?)\.").unwrap());

const OFL_FAQ_TEXT: &str = "This license is copied below, and is also available with a FAQ";

fn googlefonts_name_rfn(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let Some(family) = best_name(&name, 1) else {
        return Err(CheckError::new("RuntimeError", "No name ID 1"));
    };
    let mut issues = Vec::new();
    for rec in &name.records {
        let Some(value) = name.decode(rec) else {
            continue;
        };
        if value.contains(OFL_FAQ_TEXT) {
            continue;
        }
        let Some(caps) = RFN_RE.captures(&value) else {
            continue;
        };
        let rfn_string = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if family.contains(rfn_string) {
            issues.push(err(
                "googlefonts/name/rfn",
                format!(
                    "Name table entry contains \"Reserved Font Name\":\n\t\"{value}\"\n\nThis is bad except in a few specific rare cases."
                ),
                "name",
            ));
        } else {
            issues.push(warn(
                "googlefonts/name/rfn",
                format!(
                    "Name table entry contains \"Reserved Font Name\" for a family name ({rfn_string}) that differs from the currently used family name ({family}), which is fine."
                ),
                "name",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/name/illegal_particles ─────────────────────────────────────

fn illegal_particle_version_number(word: &str) -> bool {
    let mut chars = word.chars();
    match chars.next() {
        Some('v') | Some('V') => {}
        _ => return false,
    }
    let rest: Vec<char> = chars.collect();
    if rest.is_empty() {
        return false;
    }
    rest[0].is_ascii_digit() && rest.iter().all(|c| c.is_ascii_digit() || *c == '.')
}

fn googlefonts_name_illegal_particles(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for (name_id, label) in [(1u16, "FAMILY_NAME"), (16, "TYPOGRAPHIC_FAMILY_NAME")] {
        for value in name_strings(Some(&name), name_id) {
            let words: Vec<&str> = value.split_whitespace().collect();
            let is_illegal = |w: &&str| *w == "VF" || illegal_particle_version_number(w);
            let particles: Vec<&str> = words.iter().copied().filter(is_illegal).collect();
            if particles.is_empty() {
                continue;
            }
            let cleaned: Vec<&str> = words.iter().copied().filter(|w| !is_illegal(w)).collect();
            issues.push(err(
                "googlefonts/name/illegal_particles",
                format!(
                    "Family name '{value}' (nameID {label}) contains illegal particle(s): {}. Should be '{}'.",
                    particles.join(", "),
                    cleaned.join(" ")
                ),
                "name",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/separator_glyphs ───────────────────────────────────────────

fn googlefonts_separator_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let map = cmap_map(&cmap);
    let mut issues = Vec::new();
    for codepoint in [0x2028u32, 0x2029] {
        if !map.contains_key(&codepoint) {
            issues.push(warn(
                "googlefonts/separator_glyphs",
                format!("Missing separator glyph U+{codepoint:X}"),
                "cmap",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/varfont/has_HVAR ───────────────────────────────────────────

fn googlefonts_varfont_has_hvar(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") || font.has_table("HVAR") {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "googlefonts/varfont/has_HVAR",
        "All variable fonts on the Google Fonts collection must have a properly set HVAR table in order to avoid costly text-layout operations on certain platforms.",
        "HVAR",
    )])
}

// ── googlefonts/varfont/slnt_needs_italic ──────────────────────────────────

fn googlefonts_varfont_slnt_needs_italic(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let tags: Vec<&str> = fvar.axes.iter().map(|a| a.tag.as_str()).collect();
    if !tags.contains(&"slnt") || tags.contains(&"ital") {
        return Ok(vec![]);
    }
    Ok(vec![warn(
        "googlefonts/varfont/slnt_needs_italic",
        "This variable font has a 'slnt' (Slant) axis but no 'ital' axis. Google Workspace apps (Docs, Sheets, Slides) do not support the Slant axis for selecting italic styles. Please ensure this font family also includes a separate Italic file so that italic styles are accessible in Workspace applications.",
        "fvar.axes",
    )])
}

// ── googlefonts/fstype ─────────────────────────────────────────────────────

const FSTYPE_RESTRICTIONS: [(u32, &str); 5] = [
    (
        0x0002,
        "* The font must not be modified, embedded or exchanged in any manner without first obtaining permission of the legal owner.",
    ),
    (
        0x0004,
        "* The font may be embedded, and temporarily loaded on the remote system, but documents that use it must not be editable.",
    ),
    (
        0x0008,
        "* The font may be embedded but must only be installed temporarily on other systems.",
    ),
    (
        0x0100,
        "* The font may not be subsetted prior to embedding.",
    ),
    (
        0x0200,
        "* Only bitmaps contained in the font may be embedded. No outline data may be embedded.",
    ),
];

fn googlefonts_fstype(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let value = u32::from(os2.fs_type);
    if value == 0 {
        return Ok(vec![]);
    }
    let mut restrictions: Vec<&str> = FSTYPE_RESTRICTIONS
        .iter()
        .filter(|(bit, _)| value & bit != 0)
        .map(|(_, text)| *text)
        .collect();
    if value & 0b1111_1100_1111_0001 != 0 {
        restrictions.push("* There are reserved bits set, which indicates an invalid setting.");
    }
    Ok(vec![err(
        "googlefonts/fstype",
        format!(
            "In this font fsType is set to {value} meaning that:\n{}\n\nNo such DRM restrictions can be enabled on the Google Fonts collection, so the fsType field must be set to zero (Installable Embedding) instead.",
            restrictions.join("\n")
        ),
        "OS/2.fsType",
    )])
}

// ── googlefonts/unitsperem ─────────────────────────────────────────────────

fn googlefonts_unitsperem(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let head = need(font.head(), "units_per_em")?;
    let upm = head.units_per_em;
    if upm > 4000 {
        return Ok(vec![err(
            "googlefonts/unitsperem",
            format!(
                "Font em size (unitsPerEm) is {upm} which may be too large (causing filesize bloat), unless you are sure that the detail level in this font requires that much precision."
            ),
            "head.unitsPerEm",
        )]);
    }
    if upm < 16 {
        return Ok(vec![err(
            "googlefonts/unitsperem",
            format!(
                "Font em size (unitsPerEm) is {upm}. If possible, please consider using 1000. Good values for unitsPerEm, though, are typically these: [16, 32, 64, 128, 256, 500, 512, 1000, 1024, 2000, 2048]."
            ),
            "head.unitsPerEm",
        )]);
    }
    Ok(vec![])
}

// ── googlefonts/use_typo_metrics ───────────────────────────────────────────

fn googlefonts_use_typo_metrics(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if cjk_font(font) {
        return Ok(vec![]);
    }
    let os2 = font.os2().map_err(check_error)?;
    let set = os2.map(|o| o.fs_selection & 0x0080 != 0).unwrap_or(false);
    if set {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "googlefonts/use_typo_metrics",
        "OS/2.fsSelection bit 7 (USE_TYPO_METRICS) was NOT set.",
        "OS/2.fsSelection",
    )])
}

// ── googlefonts/no_oblique_bit ─────────────────────────────────────────────

fn googlefonts_no_oblique_bit(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(os2) = font.os2().map_err(check_error)? else {
        return Ok(vec![]);
    };
    if os2.fs_selection & 0x0200 == 0 {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "googlefonts/no_oblique_bit",
        "The OS/2 fsSelection OBLIQUE bit (bit 9) is set. Google Fonts does not want this bit enabled. Oblique styles should use the Italic bit instead.",
        "OS/2.fsSelection",
    )])
}

// ── googlefonts/color_fonts ────────────────────────────────────────────────

const NANOEMOJI_ADVICE: &str = "You can do it by using the maximum_color tool provided by the nanoemoji project:\nhttps://github.com/googlefonts/nanoemoji";

fn googlefonts_color_fonts(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let colr_version = font.table_data("COLR").and_then(|d| {
        if d.len() < 2 {
            None
        } else {
            Some(u16::from_be_bytes([d[0], d[1]]))
        }
    });
    let has_colr = colr_version.is_some();
    let has_svg = font.has_table("SVG ");
    let variable = font.has_table("fvar");
    let mut issues = Vec::new();
    if let Some(version) = colr_version {
        if version == 0 && has_svg {
            issues.push(err(
                "googlefonts/color_fonts",
                "Font has a COLR v0 table, which is already widely supported, so the SVG table isn't needed.",
                "COLR",
            ));
        } else if version == 1 && !has_svg && !variable {
            issues.push(err(
                "googlefonts/color_fonts",
                format!(
                    "Font has COLRv1 but no SVG table; for CORLv1, we require that an SVG table is present to support environments where the former is not supported yet.\n{NANOEMOJI_ADVICE}"
                ),
                "COLR",
            ));
        }
    }
    if has_svg {
        if variable {
            issues.push(err(
                "googlefonts/color_fonts",
                "This is a variable font and SVG does not support OpenType Variations.\nPlease remove the SVG table from this font.",
                "SVG ",
            ));
        }
        if !has_colr {
            issues.push(err(
                "googlefonts/color_fonts",
                format!(
                    "Font only has an SVG table. Please add a COLR table as well.\n{NANOEMOJI_ADVICE}"
                ),
                "SVG ",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/has_ttfautohint_params ─────────────────────────────────────

static TTFAUTOHINT_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"ttfautohint \(v(.*)\) ([^;]*)").unwrap());

fn googlefonts_has_ttfautohint_params(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("name") {
        return Ok(vec![]);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    let mut passed = false;
    for value in name_strings(Some(&name), 5) {
        if let Some(caps) = TTFAUTOHINT_RE.captures(&value) {
            let params = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            if !params.is_empty() {
                issues.push(info(
                    "googlefonts/has_ttfautohint_params",
                    format!("Font has ttfautohint params ({params})"),
                    "name.nameID.5",
                ));
                passed = true;
            }
        } else {
            passed = true;
        }
    }
    if !passed {
        issues.push(err(
            "googlefonts/has_ttfautohint_params",
            "Font is lacking ttfautohint params on its version strings on the name table.",
            "name.nameID.5",
        ));
    }
    Ok(issues)
}

// ── googlefonts/parametric_axes_hidden ─────────────────────────────────────

const PARAMETRIC_AXES: [(&str, &str); 9] = [
    ("XOPQ", "Thick Stroke"),
    ("XTRA", "Counter Width"),
    ("XTFI", "X transparent figures"),
    ("YOPQ", "Thin Stroke"),
    ("YTAS", "Ascender Height"),
    ("YTDE", "Descender Depth"),
    ("YTFI", "Figure Height"),
    ("YTLC", "Lowercase Height"),
    ("YTUC", "Uppercase Height"),
];

fn googlefonts_parametric_axes_hidden(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(fvar) = font.fvar().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut issues = Vec::new();
    for axis in &fvar.axes {
        let Some((_, display_name)) = PARAMETRIC_AXES.iter().find(|(tag, _)| *tag == axis.tag)
        else {
            continue;
        };
        if axis.flags & 0x0001 == 0 {
            issues.push(err(
                "googlefonts/parametric_axes_hidden",
                format!(
                    "Parametric axis '{}' ({display_name}) does not have the HIDDEN_AXIS flag set. Parametric axes should be hidden from end users.",
                    axis.tag
                ),
                &format!("fvar.axes.{}", axis.tag),
            ));
        }
    }
    Ok(issues)
}

// ── Wave 16: universal/STAT_in_statics ─────────────────────────────────────

fn stat_in_statics(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("STAT") || font.has_table("fvar") {
        return Ok(vec![]);
    }
    let Some(stat) = font.stat().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut indices: Vec<u16> = Vec::new();
    for value in &stat.axis_values {
        match value {
            crate::sfnt::AxisValue::Fixed { axis_index, .. } => indices.push(*axis_index),
            crate::sfnt::AxisValue::Multi { axis_values, .. } => {
                for (index, _) in axis_values {
                    indices.push(*index);
                }
            }
            crate::sfnt::AxisValue::Unsupported { .. } => {}
        }
    }
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for index in indices {
        let tag = stat
            .design_axes
            .get(index as usize)
            .map(|a| a.tag.clone())
            .ok_or_else(|| {
                CheckError::new("RuntimeError", "Bad axis index in avis value record")
            })?;
        *counts.entry(tag).or_insert(0) += 1;
    }
    let mut issues = Vec::new();
    for (axis, count) in counts {
        if count > 1 {
            issues.push(err(
                "STAT_in_statics",
                format!(
                    "The STAT table has more than a single entry for the '{axis}' axis ({count}) on this static font which will causes problems on Windows."
                ),
                "STAT.axisValues",
            ));
        }
    }
    Ok(issues)
}

// ── whitespace_ink ─────────────────────────────────────────────────────────

const WHITESPACE_EXTRA_NON_DRAWING: [u32; 6] = [0x180E, 0x200B, 0x2028, 0x2029, 0x2060, 0xFEFF];
const WHITESPACE_BUT_NOT: [u32; 2] = [0xAD, 0x1680];

fn whitespace_outline_ink(outlines: Option<&crate::sfnt::Outlines<'_>>, gid: u32) -> bool {
    let Some(outlines) = outlines else {
        return false;
    };
    matches!(
        outlines.decode_points(gid as usize),
        Ok(Some(outline)) if outline.contours.iter().any(|c| c.points.len() >= 2)
    )
}

fn whitespace_ink(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let outlines = font.outlines().ok().flatten();
    let mut inky: Vec<(u32, u32)> = Vec::new();
    for (cp, gid) in cmap.mappings() {
        let whitespace = WHITESPACE_EXTRA_NON_DRAWING.contains(&cp)
            || crate::audit::unicode_categories::Category::Zs.contains(cp);
        if !whitespace || WHITESPACE_BUT_NOT.contains(&cp) {
            continue;
        }
        if whitespace_outline_ink(outlines.as_ref(), gid) {
            inky.push((cp, gid));
        }
    }
    if inky.is_empty() {
        return Ok(vec![]);
    }
    let bullets = inky
        .iter()
        .map(|(_, gid)| format!("* {}", glyph_name(font, *gid)))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![err(
        "whitespace_ink",
        format!(
            "The following glyphs have ink; they should be replaced by an empty glyph:\n\n{bullets}"
        ),
        "cmap",
    )])
}

// ── nested_components ──────────────────────────────────────────────────────

fn nested_components(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") {
        return Ok(vec![]);
    }
    let maxp = font.maxp().map_err(check_error)?;
    let count = maxp.map(|m| usize::from(m.num_glyphs)).unwrap_or(0);
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    if outlines.kind != OutlineKind::Glyf {
        return Ok(vec![]);
    }
    let mut composites: HashSet<u32> = HashSet::new();
    for gid in 0..count {
        if matches!(outlines.glyf_composite(gid), Ok(Some(_))) {
            composites.insert(gid as u32);
        }
    }
    let mut failures: Vec<String> = Vec::new();
    for gid in 0..count {
        let Ok(Some(composite)) = outlines.glyf_composite(gid) else {
            continue;
        };
        if composite
            .components
            .iter()
            .any(|c| composites.contains(&u32::from(c.glyph_index)))
        {
            failures.push(glyph_name(font, gid as u32));
        }
    }
    if failures.is_empty() {
        return Ok(vec![]);
    }
    let bullets = failures
        .iter()
        .map(|name| format!("* {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![err(
        "nested_components",
        format!(
            "The following glyphs have components which are themselves component glyphs:\n\n{bullets}"
        ),
        "glyf",
    )])
}

// ── transformed_components ────────────────────────────────────────────────

fn transformed_components(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") {
        return Ok(vec![]);
    }
    let maxp = font.maxp().map_err(check_error)?;
    let count = maxp.map(|m| usize::from(m.num_glyphs)).unwrap_or(0);
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    if outlines.kind != OutlineKind::Glyf {
        return Ok(vec![]);
    }
    let is_hinted = font.has_table("fpgm");
    let mut failures: Vec<String> = Vec::new();
    for gid in 0..count {
        let Ok(Some(composite)) = outlines.glyf_composite(gid) else {
            continue;
        };
        for component in &composite.components {
            let m = component.transformation_matrix();
            let bad = if is_hinted {
                !(m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0)
            } else {
                m[0] * m[3] < 0.0
            };
            if bad {
                let name = glyph_name(font, gid as u32);
                let component_name = glyph_name(font, u32::from(component.glyph_index));
                failures.push(format!("{name} (component {component_name})"));
            }
        }
    }
    if failures.is_empty() {
        return Ok(vec![]);
    }
    let bullets = failures
        .iter()
        .map(|name| format!("* {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![err(
        "transformed_components",
        format!(
            "The following glyphs had components with scaling or rotation or inverted outline direction:\n\n{bullets}"
        ),
        "glyf",
    )])
}

// ── opentype/GDEF_mark_chars ───────────────────────────────────────────────

fn opentype_gdef_mark_chars(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GDEF") {
        return Ok(vec![]);
    }
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut marks: Vec<(u32, u32)> = Vec::new();
    for (cp, gid) in cmap.mappings() {
        if crate::audit::unicode_categories::is_mark(cp) && gdef_class_u32(font, gid) != 3 {
            marks.push((cp, gid));
        }
    }
    if marks.is_empty() {
        return Ok(vec![]);
    }
    let bullets = marks
        .iter()
        .map(|(cp, gid)| format!("* U+{cp:04X} ({})", glyph_name(font, *gid)))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![warn(
        "opentype/GDEF_mark_chars",
        format!(
            "The following mark characters should be in the GDEF mark glyph class:\n\n{bullets}"
        ),
        "GDEF.glyphClassDef",
    )])
}

// ── opentype/GDEF_non_mark_chars ───────────────────────────────────────────

fn opentype_gdef_non_mark_chars(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("GDEF") {
        return Ok(vec![]);
    }
    let classes: HashMap<u16, u16> = match font.gdef() {
        Ok(Some(gdef)) => match gdef.glyph_class_def.as_ref() {
            Some(cd) => cd.entries().into_iter().collect(),
            None => return Ok(vec![]),
        },
        _ => return Ok(vec![]),
    };
    if classes.is_empty() {
        return Ok(vec![]);
    }
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut in_mark: Vec<(u16, u32)> = Vec::new();
    for (cp, gid) in cmap.mappings() {
        if crate::audit::unicode_categories::is_mark(cp) {
            continue;
        }
        if gid > 0xFFFF {
            continue;
        }
        if classes.get(&(gid as u16)).copied().unwrap_or(0) == 3 {
            in_mark.push((gid as u16, cp));
        }
    }
    in_mark.sort();
    if in_mark.is_empty() {
        return Ok(vec![]);
    }
    let bullets = in_mark
        .iter()
        .map(|(gid, cp)| format!("* U+{cp:04X} ({})", glyph_name(font, u32::from(*gid))))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(vec![warn(
        "opentype/GDEF_non_mark_chars",
        format!(
            "The following non-mark characters should not be in the GDEF mark glyph class:\n\n{bullets}"
        ),
        "GDEF.glyphClassDef",
    )])
}

// ── opentype/glyf_non_transformed_duplicate_components ─────────────────────

fn opentype_glyf_non_transformed_duplicate_components(
    font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") {
        return Ok(vec![]);
    }
    let maxp = font.maxp().map_err(check_error)?;
    let count = maxp.map(|m| usize::from(m.num_glyphs)).unwrap_or(0);
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    if outlines.kind != OutlineKind::Glyf {
        return Ok(vec![]);
    }
    let mut issues = Vec::new();
    for gid in 0..count {
        let Ok(Some(composite)) = outlines.glyf_composite(gid) else {
            continue;
        };
        let mut seen: HashSet<(u16, i16, i16)> = HashSet::new();
        for component in &composite.components {
            if !component.args_are_xy() {
                continue;
            }
            if !seen.insert((component.glyph_index, component.arg1, component.arg2)) {
                issues.push(err(
                    "opentype/glyf_non_transformed_duplicate_components",
                    format!(
                        "{}: duplicate component {} at {},{}. Duplicate components may cause rendering issues.",
                        glyph_name(font, gid as u32),
                        glyph_name(font, u32::from(component.glyph_index)),
                        component.arg1,
                        component.arg2
                    ),
                    "glyf",
                ));
            }
        }
    }
    Ok(issues)
}

// ── opentype/points_out_of_bounds ─────────────────────────────────────────

fn opentype_points_out_of_bounds(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") {
        return Ok(vec![]);
    }
    let maxp = font.maxp().map_err(check_error)?;
    let count = maxp.map(|m| usize::from(m.num_glyphs)).unwrap_or(0);
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    if outlines.kind != OutlineKind::Glyf {
        return Ok(vec![]);
    }
    let mut issues = Vec::new();
    for gid in 0..count {
        let Ok(Some(header)) = outlines.glyf_header(gid) else {
            continue;
        };
        if header.num_contours < 0 {
            continue;
        }
        let Ok(Some(outline)) = outlines.decode_points(gid) else {
            continue;
        };
        let name = glyph_name(font, gid as u32);
        for contour in &outline.contours {
            for point in &contour.points {
                if point.x < i32::from(header.x_min) || point.x > i32::from(header.x_max) {
                    issues.push(warn(
                        "opentype/points_out_of_bounds",
                        format!(
                            "{name} (x={}, bounds are {}<->{})",
                            point.x, header.x_min, header.x_max
                        ),
                        "glyf",
                    ));
                }
                if point.y < i32::from(header.y_min) || point.y > i32::from(header.y_max) {
                    issues.push(warn(
                        "opentype/points_out_of_bounds",
                        format!(
                            "{name} (y={}, bounds are {}<->{})",
                            point.y, header.y_min, header.y_max
                        ),
                        "glyf",
                    ));
                }
            }
        }
    }
    Ok(issues)
}

// ── opentype/hmtx_cff_num_glyphs ───────────────────────────────────────────

fn opentype_hmtx_cff_num_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("CFF ") || !font.has_table("hmtx") {
        return Ok(vec![]);
    }
    let hhea = font.hhea().map_err(check_error)?;
    let maxp = font.maxp().map_err(check_error)?;
    let (Some(hhea), Some(maxp)) = (hhea, maxp) else {
        return Ok(vec![]);
    };
    if !font.has_table("CFF ") {
        return Ok(vec![]);
    }
    let Some(cff) = font.cff().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let number_of_h_metrics = hmtx.h_metrics.len();
    let Some(cff_num_glyphs) = cff.num_glyphs(0) else {
        return Ok(vec![err(
            "opentype/hmtx_cff_num_glyphs",
            "Failed to read the charset of the CFF table. Please inspect the CFF table for correctness.",
            "CFF.charset",
        )]);
    };
    if number_of_h_metrics != cff_num_glyphs {
        Ok(vec![err(
            "opentype/hmtx_cff_num_glyphs",
            "Mismatch in number of glyphs between the \"hmtx\" table and the \"cff\" table.",
            "hmtx.numberOfHMetrics",
        )])
    } else if number_of_h_metrics != usize::from(maxp.num_glyphs) {
        Ok(vec![err(
            "opentype/hmtx_cff_num_glyphs",
            "Mismatch in number of glyphs between the \"hmtx\" table and the \"maxp\" table.",
            "hmtx.numberOfHMetrics",
        )])
    } else {
        Ok(vec![])
    }
}

// ── opentype/name/postscript_vs_cff ────────────────────────────────────────

fn opentype_name_postscript_vs_cff(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("CFF ") {
        return Ok(vec![]);
    }
    let Some(cff) = font.cff().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let names = cff.names();
    if names.len() > 1 {
        return Ok(vec![err(
            "opentype/name/postscript_vs_cff",
            "Unexpected number of font names in CFF table.",
            "CFF.nameIndex",
        )]);
    }
    let Some(first) = names.first() else {
        return Err(CheckError::new(
            "RuntimeError",
            "Error reading CFF table: no font name found",
        ));
    };
    let cff_name = String::from_utf8_lossy(first).into_owned();
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let string = name.as_ref().and_then(|n| {
        n.records
            .iter()
            .find(|r| r.name_id == 6)
            .and_then(|r| n.decode(r))
    });
    if let Some(string) = string {
        if cff_name != string {
            return Ok(vec![err(
                "opentype/name/postscript_vs_cff",
                format!(
                    "Name table PostScript name '{string}' does not match CFF table FontName '{cff_name}'."
                ),
                "name.nameID.6",
            )]);
        }
    }
    Ok(vec![])
}

// ── googlefonts/gasp ───────────────────────────────────────────────────────

const GASP_NON_HINTING_MESSAGE: &str = "If you are dealing with an unhinted font, it can be fixed by running the fonts through the command 'gftools fix-nonhinting'\nGFTools is available at https://pypi.org/project/gftools/";

fn gasp_meaning(bits: u16) -> String {
    let mut meaning = Vec::new();
    if bits & 0x0001 != 0 {
        meaning.push("- Use grid-fitting");
    }
    if bits & 0x0002 != 0 {
        meaning.push("- Use grayscale rendering");
    }
    if bits & 0x0004 != 0 {
        meaning.push("- Use gridfitting with ClearType symmetric smoothing");
    }
    if bits & 0x0008 != 0 {
        meaning.push("- Use smoothing along multiple axes with ClearType®");
    }
    meaning.join("\n\t")
}

fn gasp_ranges(font: &Font<'_>) -> Vec<(u16, u16)> {
    let Some(data) = font.table_data("gasp") else {
        return vec![];
    };
    if data.len() < 4 {
        return vec![];
    }
    let count = usize::from(u16::from_be_bytes([data[2], data[3]]));
    let mut out = Vec::new();
    for i in 0..count {
        let off = 4 + i * 4;
        if off + 4 > data.len() {
            break;
        }
        out.push((
            u16::from_be_bytes([data[off], data[off + 1]]),
            u16::from_be_bytes([data[off + 2], data[off + 3]]),
        ));
    }
    out
}

fn gasp_ranges_table(ranges: &[(u16, u16)]) -> String {
    let rows: Vec<[String; 2]> = ranges
        .iter()
        .map(|(max, bits)| [format!("PPM <= {max}"), gasp_meaning(*bits)])
        .collect();
    let mut widths = [0usize; 2];
    for row in &rows {
        for (col, cell) in row.iter().enumerate() {
            let w = cell
                .split('\n')
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(0);
            if w > widths[col] {
                widths[col] = w;
            }
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        let cells: Vec<Vec<&str>> = row.iter().map(|cell| cell.split('\n').collect()).collect();
        let height = cells.iter().map(|c| c.len()).max().unwrap_or(0);
        for line_index in 0..height {
            let mut line = String::from("|");
            for (col, cell_lines) in cells.iter().enumerate() {
                let text = cell_lines.get(line_index).copied().unwrap_or("");
                let pad = widths[col].saturating_sub(text.chars().count());
                line.push(' ');
                line.push_str(text);
                for _ in 0..pad {
                    line.push(' ');
                }
                line.push_str(" |");
            }
            lines.push(line);
        }
        if row_index == 0 {
            let sep = widths
                .iter()
                .map(|w| format!("|{}", "-".repeat(w + 2)))
                .collect::<Vec<_>>()
                .join("");
            lines.push(format!("{sep}|"));
        }
    }
    lines.join("\n")
}

fn googlefonts_gasp(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("CFF ") || font.has_table("CFF2") {
        return Ok(vec![]);
    }
    if !font.has_table("gasp") {
        return Ok(vec![err(
            "googlefonts/gasp",
            format!(
                "Font is missing the 'gasp' table. Try exporting the font with autohinting enabled.\n{GASP_NON_HINTING_MESSAGE}"
            ),
            "gasp",
        )]);
    }
    let ranges = gasp_ranges(font);
    if ranges.is_empty() {
        return Ok(vec![err(
            "googlefonts/gasp",
            format!("The 'gasp' table has no values.\n{GASP_NON_HINTING_MESSAGE}"),
            "gasp",
        )]);
    }
    if !ranges.iter().any(|(max, _)| *max == 0xFFFF) {
        return Ok(vec![warn(
            "googlefonts/gasp",
            "The 'gasp' table does not have an entry that applies for all font sizes. The gaspRange value for such entry should be set to 0xFFFF.",
            "gasp",
        )]);
    }
    let mut issues = vec![info(
        "googlefonts/gasp",
        format!(
            "These are the ppm ranges declared on the gasp table:\n\n{}\n",
            gasp_ranges_table(&ranges)
        ),
        "gasp",
    )];
    for (max, behavior) in &ranges {
        if *max != 0xFFFF {
            issues.push(warn(
                "googlefonts/gasp",
                format!("The gasp table has a range of {max} that may be unnecessary"),
                "gasp",
            ));
        } else if *behavior != 0x0F {
            issues.push(warn(
                "googlefonts/gasp",
                format!("The gasp range 0xFFFF value 0x{behavior:02X} should be set to 0x0F"),
                "gasp",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/old_ttfautohint ────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
enum SemverPre {
    Num(u64),
    Alpha(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Semver {
    nums: [u64; 3],
    pre: Option<Vec<SemverPre>>,
}

fn semver_num(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if text.len() > 1 && text.starts_with('0') {
        return None;
    }
    text.parse::<u64>().ok()
}

fn parse_semver(version: &str) -> Option<Semver> {
    let mut core = version;
    if let Some(plus) = core.find('+') {
        let build = &core[plus + 1..];
        core = &core[..plus];
        if build
            .split('.')
            .any(|id| id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return None;
        }
    }
    let mut pre_text: Option<&str> = None;
    if let Some(dash) = core.find('-') {
        pre_text = Some(&core[dash + 1..]);
        core = &core[..dash];
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut nums = [0u64; 3];
    for (i, part) in parts.iter().enumerate() {
        nums[i] = semver_num(part)?;
    }
    let pre = match pre_text {
        None => None,
        Some(text) => {
            let mut ids = Vec::new();
            for id in text.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if id.bytes().all(|b| b.is_ascii_digit()) {
                    let value = semver_num(id)?;
                    ids.push(SemverPre::Num(value));
                } else {
                    ids.push(SemverPre::Alpha(id.to_string()));
                }
            }
            Some(ids)
        }
    };
    Some(Semver { nums, pre })
}

fn semver_less(left: &Semver, right: &Semver) -> bool {
    for i in 0..3 {
        if left.nums[i] != right.nums[i] {
            return left.nums[i] < right.nums[i];
        }
    }
    match (&left.pre, &right.pre) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(a), Some(b)) => {
            for (p, q) in a.iter().zip(b.iter()) {
                if p != q {
                    return match (p, q) {
                        (SemverPre::Num(i), SemverPre::Num(j)) => i < j,
                        (SemverPre::Num(_), SemverPre::Alpha(_)) => true,
                        (SemverPre::Alpha(_), SemverPre::Num(_)) => false,
                        (SemverPre::Alpha(i), SemverPre::Alpha(j)) => i < j,
                    };
                }
            }
            a.len() < b.len()
        }
    }
}

fn googlefonts_old_ttfautohint(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let version_strings = name_strings(name.as_ref(), 5);
    let ttfa_version = version_strings
        .iter()
        .find_map(|vstring| TTFAUTOHINT_RE.captures(vstring))
        .and_then(|caps| caps.get(1).map(|m| m.as_str().to_string()));
    let Some(ttfa_version) = ttfa_version else {
        return Ok(vec![info(
            "googlefonts/old_ttfautohint",
            format!(
                "Could not detect which version of ttfautohint was used in this font. It is typically specified as a comment in the font version entries of the 'name' table. Such font version strings are currently: {}",
                version_strings.join(", ")
            ),
            "name.nameID.5",
        )]);
    };
    match parse_semver(&ttfa_version) {
        None => Ok(vec![err(
            "googlefonts/old_ttfautohint",
            format!(
                "Failed to parse ttfautohint version values: latest = '1.8.4'; used_in_font = '{ttfa_version}'"
            ),
            "name.nameID.5",
        )]),
        Some(parsed) => {
            let latest = parse_semver("1.8.4").expect("latest version parses");
            if semver_less(&parsed, &latest) {
                Ok(vec![warn(
                    "googlefonts/old_ttfautohint",
                    format!(
                        "ttfautohint used in font = {ttfa_version}; latest = 1.8.4; Need to re-run with the newer version!"
                    ),
                    "name.nameID.5",
                )])
            } else {
                Ok(vec![])
            }
        }
    }
}

// ── Google Fonts name helpers: English-or-first name lookup ───────────────

fn name_language_class(rec: &crate::sfnt::NameRecord) -> u8 {
    let lang = rec.language_id;
    if lang >= 0x8000 {
        return 3;
    }
    match rec.platform_id {
        3 => {
            if lang == 0x0409 {
                0
            } else if lang < 0x0401 {
                2
            } else {
                3
            }
        }
        1 => {
            if lang > 151 {
                2
            } else if lang == 0 {
                1
            } else {
                3
            }
        }
        _ => 2,
    }
}

fn name_english_or_first(name: &Name, name_id: u16) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_rank: i32 = -1;
    let matched: Vec<&crate::sfnt::NameRecord> = name
        .records
        .iter()
        .filter(|r| r.name_id == name_id)
        .collect();
    for (i, rec) in matched.iter().enumerate() {
        let lang = name_language_class(rec);
        let string = name.decode(rec).unwrap_or_default();
        if lang == 0 {
            return Some(string);
        }
        let rank = match lang {
            1 => 2,
            2 => 1,
            _ if i == 0 => 0,
            _ => continue,
        };
        if rank > best_rank {
            best_rank = rank;
            best = Some(string);
        }
    }
    best
}

fn googlefonts_best_familyname(font: &Font<'_>) -> Result<Option<String>, CheckError> {
    if !font.has_table("name") {
        return Ok(None);
    }
    let Some(name) = font.name().map_err(check_error)? else {
        return Ok(None);
    };
    for id in [21u16, 16, 1] {
        if let Some(value) = name_english_or_first(&name, id) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

// ── googlefonts/name/license_url ───────────────────────────────────────────

struct GfLicense {
    filename: &'static str,
    url: &'static str,
    placeholder: &'static str,
}

const LEGACY_UFL_FAMILIES: [&str; 4] = ["Ubuntu", "Ubuntu Sans", "Ubuntu Mono", "Ubuntu Sans Mono"];

const GF_LICENSES: [GfLicense; 3] = [
    GfLicense {
        filename: "OFL.txt",
        url: "https://openfontlicense.org",
        placeholder: "This Font Software is licensed under the SIL Open Font License, Version 1.1. This license is available with a FAQ at: https://openfontlicense.org",
    },
    GfLicense {
        filename: "LICENSE.txt",
        url: "https://www.apache.org/licenses/LICENSE-2.0",
        placeholder: "Licensed under the Apache License, Version 2.0",
    },
    GfLicense {
        filename: "UFL.txt",
        url: "https://www.ubuntu.com/legal/terms-and-policies/font-licence",
        placeholder: "Licensed under the Ubuntu Font Licence 1.0.",
    },
];

fn license_identify(desc: &str) -> Option<&'static GfLicense> {
    let normalized = desc.replace("http://", "https://");
    GF_LICENSES
        .iter()
        .find(|license| normalized == license.placeholder)
}

fn googlefonts_name_license_url(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let Some(name) = name else {
        return Ok(vec![]);
    };
    let mut problems: Vec<Issue> = Vec::new();
    let mut detected: Option<&'static GfLicense> = None;
    for desc in name_strings(Some(&name), 13) {
        if desc.contains("http://") {
            problems.push(warn(
                "googlefonts/name/license_url",
                "Please consider using HTTPS URLs in the license description",
                "name.nameID.13",
            ));
        }
        detected = license_identify(&desc);
        if detected.is_some() {
            break;
        }
    }
    if let Some(license) = detected {
        if license.filename == "UFL.txt" {
            let best = googlefonts_best_familyname(font)?;
            let is_legacy = LEGACY_UFL_FAMILIES
                .iter()
                .any(|lf| best.as_deref() == Some(*lf));
            if !is_legacy {
                problems.push(err(
                    "googlefonts/name/license_url",
                    "The Ubuntu Font License is only acceptable on the Google Fonts collection for legacy font families that already adopted such license. New Families should use either Apache or Open Font License.",
                    "name.nameID.14",
                ));
                return Ok(problems);
            }
        }
        let expected_url = license.url;
        for found_url in name_strings(Some(&name), 14) {
            if found_url.contains("http://") {
                problems.push(warn(
                    "googlefonts/name/license_url",
                    "Please consider using HTTPS URLs in the license info URL",
                    "name.nameID.14",
                ));
            }
            if found_url.replace("http://", "https://") == expected_url {
                return Ok(problems);
            } else if found_url.contains("scripts.sil.org/OFL") {
                problems.push(warn(
                    "googlefonts/name/license_url",
                    "OFL url is no longer \"https://scripts.sil.org/OFL\". Use 'https://openfontlicense.org' instead.",
                    "name.nameID.14",
                ));
            } else {
                problems.push(err(
                    "googlefonts/name/license_url",
                    format!(
                        "Licensing inconsistency in name table entries! NameID=LICENSE_DESCRIPTION (LICENSE DESCRIPTION) indicates {} licensing, but NameID=LICENSE_URL (LICENSE URL) has '{found_url}'. Expected: '{expected_url}'",
                        license.filename.replace(".txt", "")
                    ),
                    "name.nameID.14",
                ));
            }
        }
    }
    Ok(problems)
}

// ── googlefonts/vendor_id ──────────────────────────────────────────────────

const GF_SUGGEST_MICROSOFT_VENDORLIST_WEBSITE: &str = "If you registered it recently, then it's safe to ignore this warning message. Otherwise, you should set it to your own unique 4 character code, and register it with Microsoft at https://www.microsoft.com/typography/links/vendorlist.aspx\n";

fn vendor_tag_string(raw: &[u8; 4]) -> String {
    let mut out = String::new();
    for &byte in raw {
        if (0x20..=0x7E).contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("{{0x{byte:02X}}}"));
        }
    }
    out
}

fn googlefonts_vendor_id(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let os2 = need(font.os2(), "ach_vend_id")?;
    let vendor_id = vendor_tag_string(&os2.ach_vend_id);
    let bad = ["UKWN", "ukwn", "PfEd", "PYRS"];
    if vendor_id.is_empty() {
        Ok(vec![warn(
            "googlefonts/vendor_id",
            format!("OS/2 VendorID is not set.\n{GF_SUGGEST_MICROSOFT_VENDORLIST_WEBSITE}"),
            "OS/2.achVendID",
        )])
    } else if bad.contains(&vendor_id.as_str()) {
        Ok(vec![warn(
            "googlefonts/vendor_id",
            format!(
                "OS/2 VendorID is '{vendor_id}', a font editor default.\n{GF_SUGGEST_MICROSOFT_VENDORLIST_WEBSITE}"
            ),
            "OS/2.achVendID",
        )])
    } else if !crate::audit::googlefonts_data::VENDOR_IDS.contains(vendor_id.as_str()) {
        Ok(vec![warn(
            "googlefonts/vendor_id",
            format!(
                "OS/2 VendorID value '{vendor_id}' is not yet recognized.\n{GF_SUGGEST_MICROSOFT_VENDORLIST_WEBSITE}"
            ),
            "OS/2.achVendID",
        )])
    } else {
        Ok(vec![])
    }
}

// ── googlefonts/family_name_compliance ─────────────────────────────────────

fn googlefonts_family_name_compliance(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let family_name = googlefonts_best_familyname(font)?
        .ok_or_else(|| CheckError::new("RuntimeError", "Couldn't determine family name"))?;
    let family_name = family_name
        .strip_suffix(" SC")
        .unwrap_or(&family_name)
        .to_string();
    let mut problems = Vec::new();
    let camel_name = family_name
        .strip_suffix(" SC")
        .unwrap_or(family_name.as_str());
    let camel = camel_name
        .chars()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    if camel && !crate::audit::googlefonts_data::CAMELCASE_EXCEPTIONS.contains(family_name.as_str())
    {
        problems.push(err(
            "googlefonts/family_name_compliance",
            format!(
                "\"{family_name}\" is a CamelCased name. To solve this, simply use spaces instead in the font name."
            ),
            "name.nameID.1",
        ));
    }
    let abbreviated = family_name
        .chars()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase())
        && !crate::audit::googlefonts_data::ABBREVIATION_EXCEPTIONS
            .iter()
            .any(|e| family_name.contains(e.as_str()));
    if abbreviated {
        problems.push(err(
            "googlefonts/family_name_compliance",
            format!("\"{family_name}\" contains an abbreviation."),
            "name.nameID.1",
        ));
    }
    let mut forbidden_chars: Vec<char> = family_name
        .chars()
        .filter(|&c| !c.is_ascii_alphanumeric() && c != ' ')
        .collect();
    forbidden_chars.sort_unstable();
    forbidden_chars.dedup();
    let forbidden: String = forbidden_chars.into_iter().collect();
    if !forbidden.is_empty() {
        problems.push(err(
            "googlefonts/family_name_compliance",
            format!(
                "\"{family_name}\" contains the following characters which are not allowed: \"{forbidden}\"."
            ),
            "name.nameID.1",
        ));
    }
    if !family_name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase())
    {
        problems.push(err(
            "googlefonts/family_name_compliance",
            format!("\"{family_name}\" doesn't start with an uppercase letter."),
            "name.nameID.1",
        ));
    }
    Ok(problems)
}

// ── googlefonts/name/mandatory_entries ─────────────────────────────────────

fn googlefonts_name_mandatory_entries(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let required: [(u16, &str); 6] = [
        (1, "FAMILY_NAME"),
        (2, "SUBFAMILY_NAME"),
        (4, "FULL_NAME"),
        (6, "POSTSCRIPT_NAME"),
        (9, "DESIGNER"),
        (5, "VERSION_STRING"),
    ];
    let mut issues = Vec::new();
    for (name_id, debug) in required {
        let strings = name_strings(name.as_ref(), name_id);
        if strings.is_empty() || strings.iter().any(|s| s.is_empty()) {
            issues.push(err(
                "googlefonts/name/mandatory_entries",
                format!("Font lacks entry with nameId={name_id} ({debug})"),
                &format!("name.nameID.{name_id}"),
            ));
        }
    }
    Ok(issues)
}

// ── valid_glyphnames ───────────────────────────────────────────────────────

const VALID_GLYPHNAMES_TAIL: &str = "\n\n\n                A glyph name must be entirely comprised of characters\n                from the following set: A-Z a-z 0-9 .(period) _(underscore).\n                A glyph name must not start with a digit or period.\n                There are a few exceptions such as the special glyph '.notdef'.\n                The glyph names \"twocents\", \"a1\", and \"_\" are all valid,\n                while \"2cents\" and \".twocents\" are not.'";

fn cid_keyed_cff(font: &Font<'_>) -> bool {
    if !font.has_table("CFF ") {
        return false;
    }
    matches!(font.cff(), Ok(Some(cff)) if cff.is_cid(0))
}

/// 0 = OK, 1 = Naughty, 2 = Long.
fn glyph_name_validity(name: &str) -> u8 {
    if name.starts_with(".null") || name.starts_with(".notdef") || name.starts_with(".ttfautohint")
    {
        return 0;
    }
    let first = name.chars().next();
    let first_ok = first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let all_ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
    if !(first_ok && all_ok && name.len() < 63) {
        return 1;
    }
    if name.len() > 31 && name.len() <= 63 {
        return 2;
    }
    0
}

fn valid_glyphnames(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let post = need(font.post(), "version")?;
    if font.has_table("CFF2") || cid_keyed_cff(font) {
        return Ok(vec![]);
    }
    if post.version_raw as u32 == 0x0003_0000 && sfnt_version_value(font)? == 0x0001_0000 {
        return Ok(vec![]);
    }
    let table = GlyphNameTable::new(font);
    let mut bad_names: BTreeSet<String> = BTreeSet::new();
    let mut warn_names: BTreeSet<String> = BTreeSet::new();
    let mut duplicates: BTreeSet<String> = BTreeSet::new();
    let mut all_names: HashSet<String> = HashSet::new();
    for &gid in table.named_gids() {
        let name = table.name(gid, false).unwrap_or_default();
        if all_names.contains(&name) {
            duplicates.insert(name.clone());
        }
        match glyph_name_validity(&name) {
            1 => {
                bad_names.insert(name.clone());
            }
            2 => {
                warn_names.insert(name.clone());
            }
            _ => {}
        }
        all_names.insert(name);
    }
    let mut issues = Vec::new();
    if !bad_names.is_empty() {
        let joined = bad_names
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        issues.push(err(
            "valid_glyphnames",
            format!(
                "The following glyph names do not comply with naming conventions: {joined}{VALID_GLYPHNAMES_TAIL}"
            ),
            "post",
        ));
    }
    if !warn_names.is_empty() {
        let joined = warn_names.iter().cloned().collect::<Vec<_>>().join(", ");
        issues.push(warn(
            "valid_glyphnames",
            format!("The following glyph names are too long: {joined:?}"),
            "post",
        ));
    }
    if !duplicates.is_empty() {
        let joined = duplicates.iter().cloned().collect::<Vec<_>>().join(", ");
        issues.push(err(
            "valid_glyphnames",
            format!("These glyph names occur more than once: {joined:?}"),
            "post",
        ));
    }
    let cmap = font.cmap().map_err(check_error)?;
    let map: HashMap<u32, u32> = cmap.as_ref().map(cmap_map).unwrap_or_default();
    let spacename = map.get(&0x20).and_then(|gid| table.name(*gid, false));
    let nbspname = map.get(&0xA0).and_then(|gid| table.name(*gid, false));
    if let Some(name) = &nbspname {
        if name != "space" && name != "uni00A0" && Some(name) != spacename.as_ref() {
            let message = format!("Glyph 0x00A0 is called {name}; must be named 'uni00A0'.");
            if ["nonbreakingspace", "nbspace", "u00A0", "u000A0", "u0000A0"]
                .contains(&name.as_str())
            {
                issues.push(warn("valid_glyphnames", message, "post"));
            } else {
                issues.push(err("valid_glyphnames", message, "post"));
            }
        }
    }
    if let Some(name) = &spacename {
        if name != "space" {
            let message = format!("Glyph 0x0020 is called {name}; must be named 'space'.");
            if ["uni0020", "u0020", "u00020", "u000020"].contains(&name.as_str()) {
                issues.push(warn("valid_glyphnames", message, "post"));
            } else {
                issues.push(err("valid_glyphnames", message, "post"));
            }
        }
    }
    Ok(issues)
}

// ── empty_letters ──────────────────────────────────────────────────────────

const INVISIBLE_LETTERS: [u32; 4] = [0x115F, 0x1160, 0x3164, 0xFFA0];

fn empty_letters(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let outlines = font.outlines().ok().flatten();
    let outlines_ref = outlines.as_ref();
    let table = GlyphNameTable::new(font);
    let mut empties: Vec<(u32, String)> = Vec::new();
    let mut blank_hangul = 0usize;
    for (cp, gid) in cmap.mappings() {
        let blank = !whitespace_outline_ink(outlines_ref, gid);
        if crate::audit::unicode_categories::is_blank_hangul(cp) && blank {
            blank_hangul += 1;
            continue;
        }
        if !INVISIBLE_LETTERS.contains(&cp)
            && crate::audit::unicode_categories::is_letter(cp)
            && blank
        {
            let name = table
                .name(gid, true)
                .unwrap_or_else(|| format!("glyph{gid}"));
            empties.push((cp, name));
        }
    }
    let mut issues = Vec::new();
    if !empties.is_empty() {
        let messages: Vec<String> = empties
            .iter()
            .map(|(cp, name)| {
                format!("U+{cp:04X} should be visible, but its glyph ('{name}') is empty.")
            })
            .collect();
        issues.push(err("empty_letters", bullet_list(&messages), "cmap"));
    }
    if blank_hangul > 0 {
        issues.push(warn(
            "empty_letters",
            format!("Found {blank_hangul} empty hangul glyph(s)."),
            "cmap",
        ));
    }
    Ok(issues)
}

// ── base_has_width ─────────────────────────────────────────────────────────

const BASE_ZERO_WIDTH_CHARS: [(u32, &str); 6] = [
    (0xFEFF, "ZERO WIDTH NO-BREAK SPACE"),
    (0x200B, "ZERO WIDTH SPACE"),
    (0x200C, "ZERO WIDTH NON-JOINER"),
    (0x200D, "ZERO WIDTH JOINER"),
    (0x2060, "WORD JOINER"),
    (0xFFFE, "<noncharacter-FFFE>"),
];

fn base_has_width(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("hmtx") {
        return Err(nil_method("parsed?"));
    }
    let hhea = need(font.hhea(), "number_of_h_metrics")?;
    let maxp = need(font.maxp(), "num_glyphs")?;
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let cmap = font.cmap().map_err(check_error)?;
    let mappings: Vec<(u32, u32)> = cmap.as_ref().map(Cmap::mappings).unwrap_or_default();
    let mut reverse: HashMap<u32, u32> = HashMap::new();
    for (cp, gid) in &mappings {
        reverse.insert(*gid, *cp);
    }
    let table = GlyphNameTable::new(font);
    let mut issues = Vec::new();
    let mut zero_width: Vec<String> = Vec::new();
    for (gid, metric) in hmtx.h_metrics.iter().enumerate() {
        let gid32 = gid as u32;
        if metric.advance_width != 0 || gdef_class_u32(font, gid32) == 3 {
            continue;
        }
        let Some(&cp) = reverse.get(&gid32) else {
            continue;
        };
        if cp == 0
            || BASE_ZERO_WIDTH_CHARS
                .iter()
                .any(|(zero_cp, _)| *zero_cp == cp)
            || [
                Category::Zs,
                Category::Zl,
                Category::Zp,
                Category::Cf,
                Category::Mn,
                Category::Cc,
            ]
            .iter()
            .any(|cat| cat.contains(cp))
        {
            continue;
        }
        let name = table.name_or_glyph(gid32);
        if name == "NULL" {
            continue;
        }
        zero_width.push(format!("{name} (Some({cp}))"));
    }
    if !zero_width.is_empty() {
        issues.push(err(
            "base_has_width",
            format!(
                "The following glyphs had zero advance width:\n\n{}",
                bullet_list(&zero_width)
            ),
            "hmtx.advanceWidth",
        ));
    }
    let map: HashMap<u32, u32> = mappings.into_iter().collect();
    for (cp, label) in BASE_ZERO_WIDTH_CHARS {
        let Some(&gid) = map.get(&cp) else {
            continue;
        };
        let advance = hmtx.advance_width(gid).map(u32::from).unwrap_or(0);
        if advance != 0 {
            issues.push(warn(
                "base_has_width",
                format!("U+{cp:04X} {label} has non-zero advance width: {advance}"),
                "cmap",
            ));
        }
    }
    Ok(issues)
}

// ── alt_caron ──────────────────────────────────────────────────────────────

fn mangle_glyph_name(name: &str) -> String {
    name.replace(".case", "")
        .replace(".uc", "")
        .replace(".sc", "")
}

fn alt_caron(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("glyf") {
        return Ok(vec![]);
    }
    let Some(cmap) = font.cmap().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let mut mappings = cmap.mappings();
    mappings.sort_unstable();
    let map: HashMap<u32, u32> = mappings.iter().copied().collect();
    let table = GlyphNameTable::new(font);
    let mut name_to_codepoint: HashMap<String, u32> = HashMap::new();
    for (cp, gid) in &mappings {
        name_to_codepoint.insert(table.name_or_glyph(*gid), *cp);
    }
    let Ok(Some(outlines)) = font.outlines() else {
        return Ok(vec![]);
    };
    if outlines.kind != OutlineKind::Glyf {
        return Ok(vec![]);
    }
    let mut issues = Vec::new();
    for caron in [0x013D_u32, 0x010F, 0x013E, 0x0165] {
        let Some(&gid) = map.get(&caron) else {
            continue;
        };
        let Ok(Some(header)) = outlines.glyf_header(gid as usize) else {
            continue;
        };
        let name = table.name_or_glyph(gid);
        if header.num_contours >= 0 {
            issues.push(warn(
                "alt_caron",
                format!(
                    "{name} is decomposed and therefore could not be checked. Please check manually."
                ),
                "glyf",
            ));
            continue;
        }
        let Ok(Some(composite)) = outlines.glyf_composite(gid as usize) else {
            continue;
        };
        if composite.components.len() == 1 {
            issues.push(warn(
                "alt_caron",
                format!(
                    "{name} is composed of a single component and therefore could not be checked. Please check manually."
                ),
                "glyf",
            ));
            continue;
        }
        for component in &composite.components {
            let comp_name =
                mangle_glyph_name(&table.name_or_glyph(u32::from(component.glyph_index)));
            let Some(&cp) = name_to_codepoint.get(&comp_name) else {
                continue;
            };
            if [0x002C_u32, 0x2019, 0x201A, 0x0027].contains(&cp) {
                issues.push(warn(
                    "alt_caron",
                    format!("{name} uses component: {comp_name}"),
                    "glyf",
                ));
            } else if [0x02C7_u32, 0x030C].contains(&cp) {
                issues.push(err(
                    "alt_caron",
                    format!("{name} uses component: {comp_name}"),
                    "glyf",
                ));
            }
        }
    }
    Ok(issues)
}

// ── contour_count ──────────────────────────────────────────────────────────

const CONTOUR_COUNT_MESSAGE: &str = "This check inspects the glyph outlines and detects the total number of contours in each of them. The expected values are\n     inferred from the typical amounts of contours observed in a\n     large collection of reference font families. The divergences\n     listed below may simply indicate a significantly different\n     design on some of your glyphs. On the other hand, some of these\n     may flag actual bugs in the font such as glyphs mapped to an\n     incorrect codepoint. Please consider reviewing the design and\n     codepoint assignment of these to make sure they are correct.\n\n\n    The following glyphs do not have the recommended number of contours:\n";

fn glyph_contour_count(outlines: Option<&crate::sfnt::Outlines<'_>>, gid: u32) -> usize {
    let Some(outlines) = outlines else {
        return 0;
    };
    match outlines.decode_points(gid as usize) {
        Ok(Some(outline)) => outline.contours.len(),
        _ => 0,
    }
}

fn contour_issue_text(name: &str, cp: Option<u32>, count: usize, expected: &[usize]) -> String {
    let where_ = match cp {
        Some(cp) => format!("U+{cp:04X}"),
        None => "unencoded".to_string(),
    };
    format!("{name} ({where_}): found {count}, expected one of: {expected:?}")
}

fn universal_contour_count(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let maxp = need(font.maxp(), "num_glyphs")?;
    let cmap = font.cmap().map_err(check_error)?;
    let mappings: Vec<(u32, u32)> = cmap.as_ref().map(Cmap::mappings).unwrap_or_default();
    let mut reverse: HashMap<u32, u32> = HashMap::new();
    for (cp, gid) in &mappings {
        reverse.insert(*gid, *cp);
    }
    let table = GlyphNameTable::new(font);
    let outlines = font.outlines().ok().flatten();
    let outlines_ref = outlines.as_ref();
    let mut bad: Vec<String> = Vec::new();
    let mut zero: Vec<String> = Vec::new();
    for gid in 0..u32::from(maxp.num_glyphs) {
        let cp = reverse.get(&gid).copied();
        let glyph_name = table.name_or_glyph(gid);
        let expected = match cp {
            Some(cp) => crate::audit::desired_glyph_data::DESIRED.by_unicode(cp),
            None => crate::audit::desired_glyph_data::DESIRED.by_name(&glyph_name),
        };
        let Some(expected) = expected else {
            continue;
        };
        let count = glyph_contour_count(outlines_ref, gid);
        if expected.contains(&count) {
            continue;
        }
        let message = contour_issue_text(&glyph_name, cp, count, expected);
        if count == 0 {
            zero.push(message);
        } else {
            bad.push(message);
        }
    }
    let mut issues = Vec::new();
    if !bad.is_empty() {
        issues.push(warn(
            "contour_count",
            format!("{CONTOUR_COUNT_MESSAGE}{}", bullet_list(&bad)),
            "outlines",
        ));
    }
    if !zero.is_empty() {
        issues.push(err(
            "contour_count",
            format!(
                "The following glyphs have no contours even though they were expected to have some:\n{}",
                bullet_list(&zero)
            ),
            "outlines",
        ));
    }
    Ok(issues)
}

// ── opentype/monospace ─────────────────────────────────────────────────────

fn panose_is_monospaced(panose: &[u8; 10]) -> bool {
    (panose[0] == 2 && panose[3] == 9)
        || (panose[0] == 3 && panose[3] == 3)
        || (panose[0] == 5 && panose[3] == 3)
}

fn panose_expected(family_type: u8) -> &'static str {
    match family_type {
        2 => "Please set PANOSE Proportion to 9 (monospaced)",
        3 | 5 => "Please set PANOSE Spacing to 3 (monospaced)",
        _ => "",
    }
}

fn most_common_width_of(widths: &[u16]) -> (u16, usize) {
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for width in widths {
        *counts.entry(*width).or_insert(0) += 1;
    }
    let mut best_width = 0u16;
    let mut best_count = 0usize;
    for (width, count) in counts {
        if count > best_count {
            best_width = width;
            best_count = count;
        }
    }
    (best_width, best_count)
}

fn opentype_monospace(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    for tag in ["hhea", "hmtx", "OS/2", "post"] {
        if !font.has_table(tag) {
            return Ok(vec![err(
                "opentype/monospace",
                format!("Font is missing a required table: {tag}"),
                "tables",
            )]);
        }
    }
    let hhea = need(font.hhea(), "number_of_h_metrics")?;
    let os2 = need(font.os2(), "panose")?;
    let post = need(font.post(), "is_fixed_pitch")?;
    let maxp = need(font.maxp(), "num_glyphs")?;
    let hmtx = font
        .hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
        .map_err(check_error)?;
    let glyph_count = u32::from(maxp.num_glyphs);
    let cmap = font.cmap().map_err(check_error)?;
    let mappings: Vec<(u32, u32)> = cmap.as_ref().map(Cmap::mappings).unwrap_or_default();
    let map: HashMap<u32, u32> = mappings.iter().copied().collect();
    let table = GlyphNameTable::new(font);

    let mut all_widths: Vec<u16> = Vec::new();
    for gid in 0..glyph_count {
        if let Some(width) = hmtx.advance_width(gid) {
            if width != 0 {
                all_widths.push(width);
            }
        }
    }
    let width_max = all_widths.iter().copied().max().unwrap_or(0);
    let (most_common_width, _) = most_common_width_of(&all_widths);
    let ascii_ids: Vec<u32> = (32u32..127)
        .filter_map(|ch| map.get(&ch).copied())
        .collect();
    let seems_monospaced = if ascii_ids.len() > 76 {
        let ascii_widths: Vec<u16> = ascii_ids
            .iter()
            .filter_map(|gid| hmtx.advance_width(*gid))
            .filter(|width| *width != 0)
            .collect();
        let (_, common_count) = most_common_width_of(&ascii_widths);
        common_count as f64 > ascii_widths.len() as f64 * 0.8
    } else {
        let mut widths: BTreeSet<u16> = BTreeSet::new();
        for (cp, gid) in &mappings {
            if [Category::Zl, Category::Zp, Category::Cc]
                .iter()
                .any(|cat| cat.contains(*cp))
                || gdef_class_u32(font, *gid) == 3
            {
                continue;
            }
            if let Some(width) = hmtx.advance_width(*gid) {
                if width != 0 {
                    widths.insert(width);
                }
            }
        }
        widths.len() <= 2
    };

    let mut issues = Vec::new();
    let advance_width_max = hhea.advance_width_max;
    if advance_width_max != width_max {
        issues.push(err(
            "opentype/monospace",
            format!(
                "Value of hhea.advanceWidthMax should be set to {width_max} but got {advance_width_max} instead."
            ),
            "hhea.advanceWidthMax",
        ));
    }
    let post_isfixedpitch = post.is_fixed_pitch;
    let panose = &os2.panose;
    if seems_monospaced {
        let number_of_h_metrics = hhea.number_of_h_metrics;
        if number_of_h_metrics != 3 {
            issues.push(warn(
                "opentype/monospace",
                format!(
                    "The OpenType spec recommends at https://learn.microsoft.com/en-us/typography/opentype/spec/recom#hhea-table that hhea.numberOfHMetrics be set to 3 but this font has {number_of_h_metrics} instead.\nPlease read https://github.com/fonttools/fonttools/issues/3014 to decide whether this makes sense for your font."
                ),
                "hhea.numberOfHMetrics",
            ));
        }
        if !panose_is_monospaced(panose) {
            let advise = panose_expected(panose[0]);
            issues.push(err(
                "opentype/monospace",
                format!("The PANOSE numbers are incorrect for a monospaced font. {advise}"),
                "OS/2.panose",
            ));
        }
        let mut outliers: Vec<(usize, &str, u16)> = Vec::new();
        let mut outlier_names: Vec<String> = Vec::new();
        for (gid, metric) in hmtx.h_metrics.iter().enumerate() {
            if gid == 0 {
                continue;
            }
            let name = table.name_or_glyph(gid as u32);
            if name == ".null" || name == "NULL" {
                continue;
            }
            if metric.advance_width != 0 && metric.advance_width != most_common_width {
                outliers.push((gid, "", metric.advance_width));
                outlier_names.push(name);
            }
        }
        let unusual_count = outliers.len();
        let outliers_ratio = unusual_count as f64 / glyph_count as f64 * 100.0;
        if outliers_ratio > 0.0 {
            let bullets: Vec<String> = outliers
                .iter()
                .zip(outlier_names.iter())
                .map(|((gid, _, advance), name)| format!("{name} ({gid}), width: {advance}"))
                .collect();
            issues.push(warn(
                "opentype/monospace",
                format!(
                    "Font is monospaced (common width = {most_common_width}) but {unusual_count} glyphs ({outliers_ratio:.2}%) have a different width. You should check the widths of:\n\n{}",
                    bullet_list(&bullets)
                ),
                "hmtx.advanceWidth",
            ));
        } else if post_isfixedpitch == 0 {
            issues.push(err(
                "opentype/monospace",
                format!(
                    "On monospaced fonts, the value of post.isFixedPitch must be set to a non-zero value (meaning 'fixed width monospaced'), but got {post_isfixedpitch} instead."
                ),
                "post.isFixedPitch",
            ));
        }
    } else {
        if post_isfixedpitch != 0 {
            issues.push(err(
                "opentype/monospace",
                format!(
                    "On non-monospaced fonts, the value of post.isFixedPitch must be set to a zero value (meaning 'not monospaced'), but got {post_isfixedpitch} instead."
                ),
                "post.isFixedPitch",
            ));
        }
        if panose[3] == 9 {
            issues.push(err(
                "opentype/monospace",
                "On non-monospaced fonts, the OS/2.panose.bProportion value can be set to any value except 9 (proportion: monospaced) which is the bad value we got in this font.",
                "OS/2.panose",
            ));
        }
    }
    Ok(issues)
}

// ── STAT_strings (Google Fonts) ────────────────────────────────────────────

fn stat_strings(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("STAT") {
        return Ok(vec![]);
    }
    let Some(stat) = font.stat().map_err(check_error)? else {
        return Ok(vec![]);
    };
    let ital_pos = stat
        .design_axes
        .iter()
        .position(|axis| axis.tag == "ital")
        .map(|i| i as u16);
    let mut name_ids: BTreeSet<u16> = BTreeSet::new();
    for value in &stat.axis_values {
        match value {
            crate::sfnt::AxisValue::Fixed {
                axis_index,
                value_name_id,
                ..
            } => {
                if Some(*axis_index) != ital_pos {
                    name_ids.insert(*value_name_id);
                }
            }
            crate::sfnt::AxisValue::Multi {
                value_name_id,
                axis_values,
                ..
            } => {
                for (index, _) in axis_values {
                    if Some(*index) != ital_pos {
                        name_ids.insert(*value_name_id);
                    }
                }
            }
            crate::sfnt::AxisValue::Unsupported { .. } => {}
        }
    }
    let name = if font.has_table("name") {
        font.name().map_err(check_error)?
    } else {
        None
    };
    let mut problems: Vec<String> = name_ids
        .into_iter()
        .filter(|id| {
            name_strings(name.as_ref(), *id)
                .iter()
                .any(|s| s.to_lowercase().contains("italic"))
        })
        .map(|id| id.to_string())
        .collect();
    problems.sort();
    if problems.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![err(
        "STAT_strings",
        format!(
            "The following AxisValue entries on the STAT table should not contain \"Italic\": {}",
            problems.join(", ")
        ),
        "STAT.axisValues",
    )])
}

// ── googlefonts/STAT/axis_order ────────────────────────────────────────────

fn display_axis_tag(tag: &str) -> String {
    tag.chars()
        .map(|c| {
            let b = c as u32;
            if (0x20..=0x7E).contains(&b) {
                ((b as u8) as char).to_string()
            } else {
                format!("{{0x{b:02X}}}")
            }
        })
        .collect()
}

fn googlefonts_stat_axis_order(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let axes = match font.stat() {
        Ok(Some(stat)) if !stat.design_axes.is_empty() => Some(stat.design_axes),
        _ => None,
    };
    let Some(axes) = axes else {
        return Ok(vec![info(
            "googlefonts/STAT/axis_order",
            "All of the fonts lack a STAT table.",
            "STAT",
        )]);
    };
    let mut ordered: Vec<(u16, usize, String)> = axes
        .iter()
        .enumerate()
        .map(|(index, axis)| (axis.ordering, index, axis.tag.clone()))
        .collect();
    ordered.sort_by_key(|(ordering, index, _)| (*ordering, *index));
    let key = ordered
        .iter()
        .map(|(_, _, tag)| display_axis_tag(tag))
        .collect::<Vec<_>>()
        .join("-");
    Ok(vec![info(
        "googlefonts/STAT/axis_order",
        format!(
            "None of the fonts lack a STAT table.\n\n\tAnd these are the most common STAT axis orderings:\n\t{key}: 1"
        ),
        "STAT",
    )])
}

// ── googlefonts/STAT/opsz_not_elided ───────────────────────────────────────

fn fixed_display(raw: i32) -> String {
    let sign = if raw < 0 { "-" } else { "" };
    let magnitude = i128::from(raw as i64).unsigned_abs();
    let one: u128 = 1 << 16;
    for places in 0..=5u32 {
        let power = 10u128.pow(places);
        let digits = (2 * magnitude * power + one) / (2 * one);
        if (digits * one).abs_diff(magnitude * power) * 2 < power {
            return format!("{sign}{}", fixed_decimal(digits, places));
        }
    }
    format!("{sign}{}", magnitude / one)
}

fn fixed_decimal(digits: u128, places: u32) -> String {
    if places == 0 {
        return digits.to_string();
    }
    let power = 10u128.pow(places);
    format!(
        "{}.{:0width$}",
        digits / power,
        digits % power,
        width = places as usize
    )
}

fn googlefonts_stat_opsz_not_elided(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Ok(Some(stat)) = font.stat() else {
        return Ok(vec![]);
    };
    let Some(opsz_index) = stat.design_axes.iter().position(|axis| axis.tag == "opsz") else {
        return Ok(vec![]);
    };
    let opsz_index = opsz_index as u16;
    let mut issues = Vec::new();
    for value in &stat.axis_values {
        let (is_opsz, is_format4, value_raw, flags) = match value {
            crate::sfnt::AxisValue::Fixed {
                axis_index,
                flags,
                values,
                ..
            } => (
                *axis_index == opsz_index,
                false,
                values.first().map(|(_, raw)| *raw).unwrap_or(0),
                *flags,
            ),
            crate::sfnt::AxisValue::Multi {
                flags, axis_values, ..
            } => (
                axis_values.iter().any(|(index, _)| *index == opsz_index),
                true,
                0,
                *flags,
            ),
            crate::sfnt::AxisValue::Unsupported { .. } => (false, false, 0, 0),
        };
        if is_opsz && flags & 0x0002 != 0 {
            let value_str = if is_format4 {
                "Format4".to_string()
            } else {
                fixed_display(value_raw)
            };
            issues.push(warn(
                "googlefonts/STAT/opsz_not_elided",
                format!(
                    "STAT table 'opsz' axis value '{value_str}' is marked as elidable. Optical size values should not be elidable."
                ),
                "STAT.axisValues",
            ));
        }
    }
    Ok(issues)
}

// ── googlefonts/vertical_metrics ───────────────────────────────────────────

fn googlefonts_vertical_metrics(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if googlefonts_best_familyname(font)?.is_none() {
        return Err(CheckError::new("RuntimeError", "Font lacks a family name"));
    }
    if cjk_font(font) {
        return Ok(vec![]);
    }
    let head = need(font.head(), "units_per_em")?;
    let os2 = need(font.os2(), "s_typo_ascender")?;
    let hhea = need(font.hhea(), "ascent")?;
    let upm = f64::from(head.units_per_em);
    let os2_typo_ascender = i32::from(os2.s_typo_ascender);
    let os2_typo_descender = i32::from(os2.s_typo_descender);
    let os2_typo_linegap = i32::from(os2.s_typo_line_gap);
    let hhea_ascent = i32::from(hhea.ascent);
    let hhea_descent = i32::from(hhea.descent);
    let hhea_linegap = i32::from(hhea.line_gap);
    let mut issues = Vec::new();
    if os2_typo_linegap != 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("OS/2.sTypoLineGap is {os2_typo_linegap}; it should be 0"),
            "OS/2.sTypoLineGap",
        ));
    }
    if hhea_linegap != 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("hhea.lineGap is {hhea_linegap}; it should be 0"),
            "hhea.lineGap",
        ));
    }
    let hhea_sum =
        (f64::from(hhea_ascent) + f64::from(hhea_descent).abs() + f64::from(hhea_linegap)) / upm;
    let hhea_sum_value = (hhea_sum * upm) as i32;
    if hhea_sum < 1.2 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!(
                "The sum of hhea.ascender + abs(hhea.descender) + hhea.lineGap is {hhea_sum_value} when it should be at least {}",
                (upm * 1.2) as i32
            ),
            "hhea.ascender",
        ));
    } else if hhea_sum > 2.0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!(
                "The sum of hhea.ascender + abs(hhea.descender) + hhea.lineGap is {hhea_sum_value} when it should be at most {}",
                (upm * 2.0) as i32
            ),
            "hhea.ascender",
        ));
    } else if hhea_sum > 1.5 {
        issues.push(warn(
            "googlefonts/vertical_metrics",
            format!(
                "We recommend the absolute sum of the hhea metrics should be between 1.2-1.5x of the font's upm. This font has {}x ({hhea_sum_value})",
                float_to_s(hhea_sum)
            ),
            "hhea.ascender",
        ));
    }
    if os2_typo_ascender < 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("OS/2.sTypoAscender is {os2_typo_ascender}; it must be strictly positive"),
            "OS/2.sTypoAscender",
        ));
    }
    if hhea_ascent <= 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("hhea.ascent is {hhea_ascent}; it must be strictly positive"),
            "hhea.ascent",
        ));
    }
    if os2_typo_descender > 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("OS/2.sTypoDescender is {os2_typo_descender}; it must be negative or zero"),
            "OS/2.sTypoDescender",
        ));
    }
    if hhea_descent > 0 {
        issues.push(err(
            "googlefonts/vertical_metrics",
            format!("hhea.descender is {hhea_descent}; it must be negative or zero"),
            "hhea.descender",
        ));
    }
    Ok(issues)
}

// ── googlefonts/name/license ───────────────────────────────────────────────

/// Fontspector's collection check needs the sibling license file; the
/// per-font audit has no file context and skips like a font without one.
fn googlefonts_name_license(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(vec![])
}

// ── googlefonts/meta/script_lang_tags ──────────────────────────────────────

fn parse_script_lang_tags(payload: &[u8]) -> String {
    let mut tags: Vec<String> = Vec::new();
    let mut rest = payload;
    while !rest.is_empty() {
        let finish = rest
            .iter()
            .position(|&b| b == b',')
            .map(|pos| pos + 1)
            .unwrap_or(rest.len());
        let item = &rest[..finish];
        rest = &rest[finish..];
        if let Ok(text) = std::str::from_utf8(item) {
            tags.push(text.trim_matches(|c| c == ' ' || c == ',').to_string());
        }
    }
    tags.join(", ")
}

fn googlefonts_meta_script_lang_tags(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let data = if font.has_table("meta") {
        font.table_data("meta")
    } else {
        None
    };
    let Some(data) = data.filter(|d| d.len() >= 16) else {
        return Ok(vec![warn(
            "googlefonts/meta/script_lang_tags",
            "This font file does not have a 'meta' table.",
            "meta",
        )]);
    };
    let count = u32::from_be_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let mut records: Vec<([u8; 4], usize, usize)> = Vec::new();
    if let Some(finish) = count.saturating_mul(12).checked_add(16) {
        if finish <= data.len() {
            for index in 0..count {
                let off = 16 + index * 12;
                let tag = [data[off], data[off + 1], data[off + 2], data[off + 3]];
                let data_offset = u32::from_be_bytes([
                    data[off + 4],
                    data[off + 5],
                    data[off + 6],
                    data[off + 7],
                ]) as usize;
                let data_length = u32::from_be_bytes([
                    data[off + 8],
                    data[off + 9],
                    data[off + 10],
                    data[off + 11],
                ]) as usize;
                records.push((tag, data_offset, data_length));
            }
        }
    }
    let mut issues = Vec::new();
    let dump = |tag: [u8; 4], offset: usize, length: usize| -> Result<Vec<Issue>, CheckError> {
        let payload = offset
            .checked_add(length)
            .and_then(|end| data.get(offset..end).filter(|_| end <= data.len()))
            .ok_or_else(|| CheckError::new("RuntimeError", "meta table data map out of bounds"))?;
        let typ = match &tag {
            b"dlng" => "dlng",
            _ => "slng",
        };
        let tags = parse_script_lang_tags(payload);
        Ok(vec![info(
            "googlefonts/meta/script_lang_tags",
            format!("{tags:?}"),
            &format!("meta.{typ}"),
        )])
    };
    match records.iter().find(|(tag, _, _)| tag == b"dlng") {
        Some((tag, offset, length)) => issues.extend(dump(*tag, *offset, *length)?),
        None => issues.push(err(
            "googlefonts/meta/script_lang_tags",
            "Please specify which languages and scripts this font is designed for.",
            "meta.dlng",
        )),
    }
    match records.iter().find(|(tag, _, _)| tag == b"slng") {
        Some((tag, offset, length)) => issues.extend(dump(*tag, *offset, *length)?),
        None => issues.push(err(
            "googlefonts/meta/script_lang_tags",
            "Please specify which languages and scripts this font supports.",
            "meta.slng",
        )),
    }
    Ok(issues)
}
