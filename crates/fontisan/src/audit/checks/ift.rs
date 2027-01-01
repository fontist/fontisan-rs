//! `ift`: opt-in structural validation of the `IFT ` and `IFTX` patch map
//! tables (W3C Incremental Font Transfer). Fonts without IFT tables produce no
//! issues. Registered in [`crate::audit::IFT_REGISTRY`] (not the default audit
//! registry, so default parity goldens are unchanged) and also wired into the
//! `strict` profile through `strict_spec`.
use crate::audit::types::{CheckError, Issue, Severity};
use crate::ift::validate_font;
use crate::sfnt::Font;

pub const CODE: &str = "ift";

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(validate_font(font)
        .into_iter()
        .map(|i| {
            let location = i.strict_location();
            Issue::new(CODE, Severity::Error, i.message).at(location)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Tables;
    use crate::convert::write_font;
    use crate::ift::patch_map::{CompatibilityId, IFT_TAG, IFTX_TAG, PatchFormat, PatchMap};

    fn font_with_ift(ift: Option<Vec<u8>>, iftx: Option<Vec<u8>>) -> Vec<u8> {
        let mut tables: Tables = vec![(*b"cmap", vec![])];
        if let Some(d) = ift {
            tables.push((IFT_TAG, d));
        }
        if let Some(d) = iftx {
            tables.push((IFTX_TAG, d));
        }
        write_font(&tables, 0x0001_0000)
    }

    fn empty_map(tag: [u8; 4], cid: [u32; 4]) -> Vec<u8> {
        PatchMap {
            tag,
            format: 2,
            flags: 0,
            compatibility_id: CompatibilityId::from_u32s(cid),
            default_patch_format: PatchFormat::TableKeyedPartial,
            url_template: crate::ift::UrlTemplateBuilder::new()
                .literal("patch/")
                .unwrap()
                .id32()
                .build(),
            cff_charstrings_offset: None,
            cff2_charstrings_offset: None,
            entries: vec![],
        }
        .encode()
        .unwrap()
    }

    #[test]
    fn non_ift_fonts_have_no_issues() {
        let bytes = font_with_ift(None, None);
        let font = Font::from_bytes(&bytes).unwrap();
        assert!(validate_font(&font).is_empty());
        assert!(run(&font).unwrap().is_empty());
    }

    #[test]
    fn valid_ift_and_iftx_pass() {
        let bytes = font_with_ift(
            Some(empty_map(IFT_TAG, [0, 0, 0, 1])),
            Some(empty_map(IFTX_TAG, [0, 0, 0, 2])),
        );
        let font = Font::from_bytes(&bytes).unwrap();
        assert!(validate_font(&font).is_empty());
    }

    #[test]
    fn equal_compatibility_ids_and_iftx_without_ift_are_reported() {
        let bytes = font_with_ift(
            Some(empty_map(IFT_TAG, [0, 0, 0, 1])),
            Some(empty_map(IFTX_TAG, [0, 0, 0, 1])),
        );
        let font = Font::from_bytes(&bytes).unwrap();
        let issues = validate_font(&font);
        assert!(
            issues
                .iter()
                .any(|i| i.kind == "compatibility_id" && i.table == "IFT"),
            "{issues:#?}"
        );
        let bytes = font_with_ift(None, Some(empty_map(IFTX_TAG, [0, 0, 0, 2])));
        let font = Font::from_bytes(&bytes).unwrap();
        let issues = validate_font(&font);
        assert!(issues.iter().any(|i| i.kind == "iftx_without_ift"));
    }

    #[test]
    fn malformed_table_is_reported_as_parse() {
        let bytes = font_with_ift(Some(vec![2, 0, 0, 1]), None);
        let font = Font::from_bytes(&bytes).unwrap();
        let issues = run(&font).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].category, CODE);
        assert_eq!(issues[0].severity, Severity::Error);
        assert_eq!(issues[0].location.as_deref(), Some("ift.parse"));
    }
}
