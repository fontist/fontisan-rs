//! Fontspector parity wave 18: collection- and side-car-file checks whose
//! inputs are not available to the per-font audit. Each check skips here
//! (returns no issues), matching Fontspector without that context.

use crate::audit::types::{CheckError, Issue};
use crate::sfnt::Font;

/// `family/uniqueness_first_31_characters`
pub fn family_uniqueness_first_31_characters(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `family/vertical_metrics`
pub fn family_vertical_metrics(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `family/win_ascent_and_descent`
pub fn family_win_ascent_and_descent(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `typographic_family_name`
pub fn typographic_family_name(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `varfont/consistent_axes`
pub fn varfont_consistent_axes(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/STAT/ital_axis`
pub fn opentype_stat_ital_axis(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/bold_italic_unique_for_nameid1`
pub fn opentype_family_bold_italic_unique_for_nameid1(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/consistent_family_name`
pub fn opentype_family_consistent_family_name(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/equal_font_versions`
pub fn opentype_family_equal_font_versions(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/max_4_fonts_per_family_name`
pub fn opentype_family_max_4_fonts_per_family_name(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/panose_familytype`
pub fn opentype_family_panose_familytype(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/underline_thickness`
pub fn opentype_family_underline_thickness(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/family/unique_names`
pub fn opentype_family_unique_names(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `opentype/varfont/family_axis_ranges`
pub fn opentype_varfont_family_axis_ranges(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/article/images`
pub fn googlefonts_article_images(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/axes_match`
pub fn googlefonts_axes_match(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/broken_links`
pub fn googlefonts_description_broken_links(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/eof_linebreak`
pub fn googlefonts_description_eof_linebreak(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/git_url`
pub fn googlefonts_description_git_url(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/has_article`
pub fn googlefonts_description_has_article(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/has_unsupported_elements`
pub fn googlefonts_description_has_unsupported_elements(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/min_length`
pub fn googlefonts_description_min_length(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/no_free_word`
pub fn googlefonts_description_no_free_word(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/urls`
pub fn googlefonts_description_urls(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/description/valid_html`
pub fn googlefonts_description_valid_html(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/family/equal_codepoint_coverage`
pub fn googlefonts_family_equal_codepoint_coverage(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/family/file_size`
pub fn googlefonts_family_file_size(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/family/has_license`
pub fn googlefonts_family_has_license(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/family/italics_have_roman_counterparts`
pub fn googlefonts_family_italics_have_roman_counterparts(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/family/tnum_horizontal_metrics`
pub fn googlefonts_family_tnum_horizontal_metrics(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/font_copyright`
pub fn googlefonts_font_copyright(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/glyph_coverage`
pub fn googlefonts_glyph_coverage(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/license/OFL_body_text`
pub fn googlefonts_license_ofl_body_text(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/license/OFL_copyright`
pub fn googlefonts_license_ofl_copyright(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/axes`
pub fn googlefonts_metadata_axes(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/broken_links`
pub fn googlefonts_metadata_broken_links(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/can_render_samples`
pub fn googlefonts_metadata_can_render_samples(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/category`
pub fn googlefonts_metadata_category(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/consistent_repo_urls`
pub fn googlefonts_metadata_consistent_repo_urls(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/consistent_with_fonts`
pub fn googlefonts_metadata_consistent_with_fonts(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/copyright`
pub fn googlefonts_metadata_copyright(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/designer_profiles`
pub fn googlefonts_metadata_designer_profiles(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/escaped_strings`
pub fn googlefonts_metadata_escaped_strings(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/family_directory_name`
pub fn googlefonts_metadata_family_directory_name(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/familyname`
pub fn googlefonts_metadata_familyname(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/has_regular`
pub fn googlefonts_metadata_has_regular(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/license`
pub fn googlefonts_metadata_license(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/primary_script`
pub fn googlefonts_metadata_primary_script(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/regular_is_400`
pub fn googlefonts_metadata_regular_is_400(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/reserved_font_name`
pub fn googlefonts_metadata_reserved_font_name(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/subsets_correct`
pub fn googlefonts_metadata_subsets_correct(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/unreachable_subsetting`
pub fn googlefonts_metadata_unreachable_subsetting(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/valid_primary_script_language`
pub fn googlefonts_metadata_valid_primary_script_language(
    _font: &Font<'_>,
) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/validate`
pub fn googlefonts_metadata_validate(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/metadata/weightclass`
pub fn googlefonts_metadata_weightclass(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/repo/ascii_filenames`
pub fn googlefonts_repo_ascii_filenames(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/repo/vf_has_static_fonts`
pub fn googlefonts_repo_vf_has_static_fonts(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}

/// `googlefonts/tofu`
pub fn googlefonts_tofu(_font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(Vec::new())
}
