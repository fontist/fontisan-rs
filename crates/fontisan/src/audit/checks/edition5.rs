//! `edition5` (ISO/IEC 14496-22:2026): structural validation of the 5th
//! edition's tables (`VARC`, `avar` version 2, the uppercase extended tables,
//! cubic/conic `glyf` flags).
//!
//! Opt-in: kept out of the Ruby-parity `REGISTRY` (its issues are not in the
//! audit goldens) and reached through `check_by_code("edition5")` and
//! [`crate::sfnt::edition5::validate`]. A legacy, conformant font produces no
//! issues.

use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::Font;

pub const CODE: &str = "edition5";

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    Ok(crate::sfnt::edition5::validate(font)
        .into_iter()
        .map(|e| {
            let severity = if e.error {
                Severity::Error
            } else {
                Severity::Warning
            };
            Issue::new(CODE, severity, e.message).at(e.location)
        })
        .collect())
}
