//! CPAL strategy: CPAL is not glyph-indexed (COLR layer records keep their
//! palette indices unchanged), so the table is preserved verbatim after being
//! re-parsed and structurally validated, mirroring
//! `Subset::TableStrategy::Cpal`.

use super::SubsetError;
use super::raw_bytes::{fail, fetch, u16, u32};

const TAG: &str = "CPAL";

pub(super) fn subset(data: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    check(raw, TAG)?;
    Ok(raw.to_vec())
}

pub(crate) fn validate(data: &[u8], _num_glyphs: u32) -> Result<(), SubsetError> {
    check(data, TAG)
}

fn check(data: &[u8], tag: &str) -> Result<(), SubsetError> {
    if data.len() < 12 {
        return Err(fail(
            tag,
            "failed to parse: Failed to parse CPAL table: undefined method 'unpack1' for nil",
        ));
    }
    let version = u16(data, 0, tag)?;
    let entries = u32::from(u16(data, 2, tag)?);
    let palettes = u32::from(u16(data, 4, tag)?);
    let records = u32::from(u16(data, 6, tag)?);
    let records_off = u32(data, 8, tag)?;
    if version != 0 && version != 1 {
        return Err(fail(
            tag,
            format!(
                "failed to parse: Failed to parse CPAL table: Unsupported CPAL version: {version} (only versions 0 and 1 supported)"
            ),
        ));
    }
    let expected = palettes * entries;
    if records < expected {
        return Err(fail(
            tag,
            format!(
                "failed to parse: Failed to parse CPAL table: Insufficient color records: expected at least {expected}, got {records}"
            ),
        ));
    }
    let indices_end = 12 + palettes as usize * 2;
    if indices_end > data.len() {
        return Err(fail(
            tag,
            "failed to parse: Failed to parse CPAL table: undefined method 'unpack1' for nil",
        ));
    }
    let mut palette_indices = Vec::with_capacity(palettes as usize);
    for i in 0..palettes as usize {
        palette_indices.push(u16(data, 12 + i * 2, tag)?);
    }
    if version == 1 {
        let offset = 12 + palettes as usize * 2;
        if offset + 12 > data.len() {
            return Err(fail(
                tag,
                format!(
                    "failed to parse: Failed to parse CPAL table: truncated CPAL v1 header offsets at offset {offset}"
                ),
            ));
        }
    }
    let rec_start = records_off as usize;
    if rec_start.saturating_add(records as usize * 4) > data.len() {
        return Err(fail(
            tag,
            "failed to parse: Failed to parse CPAL table: undefined method 'unpack1' for nil",
        ));
    }

    if rec_start + records as usize * 4 > data.len() {
        return Err(fail(tag, "color records run past table"));
    }
    if palette_indices.len() != palettes as usize {
        return Err(fail(tag, "palette indices count mismatch"));
    }
    for (index, start) in palette_indices.iter().enumerate() {
        if u32::from(*start) + entries > records {
            return Err(fail(
                tag,
                format!("palette {index} runs past color records"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpal(version: u16) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&version.to_be_bytes());
        d.extend_from_slice(&1u16.to_be_bytes()); // numPaletteEntries
        d.extend_from_slice(&1u16.to_be_bytes()); // numPalettes
        d.extend_from_slice(&1u16.to_be_bytes()); // numColorRecords
        d.extend_from_slice(&14u32.to_be_bytes()); // colorRecordsArrayOffset
        d.extend_from_slice(&0u16.to_be_bytes()); // paletteIndices[0] = 0
        d.extend_from_slice(&[1, 2, 3, 4]); // BGRA
        d
    }

    #[test]
    fn preserves_valid_cpal_and_rejects_bad_headers() {
        let good = cpal(0);
        assert_eq!(subset(&good).expect("valid"), good);
        validate(&good, 2).expect("valid");
        let err = subset(&cpal(2)).expect_err("version 2");
        assert!(
            err.message
                .contains("Unsupported CPAL version: 2 (only versions 0 and 1 supported)")
        );
        let err = subset(&[0u8; 4]).expect_err("truncated");
        assert!(err.message.starts_with("CPAL: failed to parse:"));
    }

    #[test]
    fn rejects_palette_running_past_color_records() {
        let mut bad = cpal(0);
        // paletteIndices[0] = 1: palette entry 0 would be record 1, out of 1.
        bad[12..14].copy_from_slice(&1u16.to_be_bytes());
        let err = validate(&bad, 2).expect_err("palette range");
        assert_eq!(err.message, "CPAL: palette 0 runs past color records");
    }
}
