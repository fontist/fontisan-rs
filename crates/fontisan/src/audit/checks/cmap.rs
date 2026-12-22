//! `cmap` (Ruby `CmapCheck`): header, Unicode presence and per-subtable
//! invariants over the typed `CmapAudit` view of `sfnt::Cmap`, including
//! the reference's own quirks (the format 12 header's `numGroups` is read
//! from bytes 10..14; an encoding-record array that does not fit makes
//! `Array.new { break }` return nil and the check raise `NoMethodError`).

use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::{CmapEncodingRecord, CmapSubtable, Font};

pub const CODE: &str = "cmap";

fn issue(sev: Severity, msg: String, loc: String) -> Issue {
    Issue::new(CODE, sev, msg).at(loc)
}

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("cmap") {
        return Ok(Vec::new());
    }
    let Some(audit) = font.cmap_audit() else {
        return Ok(Vec::new());
    };
    let Some(header) = audit.header else {
        return Ok(vec![issue(
            Severity::Error,
            format!(
                "cmap table is {} bytes, shorter than its 4-byte header",
                audit.byte_len
            ),
            "cmap.header".into(),
        )]);
    };
    let mut issues = Vec::new();
    if header.version != 0 {
        issues.push(issue(
            Severity::Error,
            format!("cmap version is {} but must be 0", header.version),
            "cmap.version".into(),
        ));
    }
    if header.num_tables == 0 {
        issues.push(issue(
            Severity::Error,
            "cmap has no encoding records".into(),
            "cmap.numTables".into(),
        ));
    }
    if !issues.is_empty() {
        return Ok(issues);
    }
    let Some(records) = audit.records else {
        return Err(CheckError::new(
            "NoMethodError",
            "undefined method 'any?' for nil",
        ));
    };
    let has_unicode = records.iter().any(|r| {
        r.platform_id == 0 || (r.platform_id == 3 && (r.encoding_id == 1 || r.encoding_id == 10))
    });
    if !has_unicode {
        issues.push(issue(
            Severity::Warning,
            "cmap has no Unicode-encoded subtable (expected platform 0 or 3 with encoding 1 or 10)"
                .into(),
            "cmap.encoding_records".into(),
        ));
    }
    for (index, record) in records.iter().enumerate() {
        issues.extend(subtable_issues(index, record));
    }
    Ok(issues)
}

fn subtable_issues(index: usize, record: &CmapEncodingRecord) -> Vec<Issue> {
    let loc = format!("cmap.encoding_records.{index}");
    match &record.subtable {
        CmapSubtable::OffsetBeyondEnd => vec![issue(
            Severity::Error,
            format!(
                "cmap subtable at record {index} has offset {} beyond the table end",
                record.subtable_offset
            ),
            loc,
        )],
        CmapSubtable::HeaderTruncated | CmapSubtable::Format14 => Vec::new(),
        CmapSubtable::Format0 { truncated } => {
            if *truncated {
                vec![issue(
                    Severity::Error,
                    format!(
                        "cmap format 0 (record {index}): subtable is truncated (need 262 bytes)"
                    ),
                    loc,
                )]
            } else {
                Vec::new()
            }
        }
        CmapSubtable::Format4 {
            seg_count_x2,
            seg_count,
            last_end,
            reserved_pad,
        } => {
            let mut issues = Vec::new();
            if seg_count_x2 % 2 == 1 {
                issues.push(issue(
                    Severity::Error,
                    format!(
                        "cmap format 4 (record {index}): segCountX2={seg_count_x2} is inconsistent with segCount={seg_count}"
                    ),
                    loc.clone(),
                ));
            }
            if let Some(last_end) = last_end.filter(|&v| v != 0xFFFF) {
                issues.push(issue(
                    Severity::Warning,
                    format!(
                        "cmap format 4 (record {index}): last segment endCode is 0x{last_end:x} but should be 0xFFFF (sentinel)"
                    ),
                    loc.clone(),
                ));
            }
            if let Some(pad) = reserved_pad.filter(|&v| v != 0) {
                issues.push(issue(
                    Severity::Error,
                    format!("cmap format 4 (record {index}): reservedPad is {pad} but must be 0"),
                    loc.clone(),
                ));
            }
            issues
        }
        CmapSubtable::Format6 {
            first,
            count,
            truncated,
        } => {
            if *truncated {
                vec![issue(
                    Severity::Error,
                    format!(
                        "cmap format 6 (record {index}): subtable truncated (first={first}, count={count})"
                    ),
                    loc,
                )]
            } else {
                Vec::new()
            }
        }
        CmapSubtable::Format12 { groups, .. } => {
            let mut issues = Vec::new();
            let mut prev_end: Option<u32> = None;
            for (g, group) in groups.iter().enumerate() {
                let (start, end) = (group.start_char_code, group.end_char_code);
                if start > end {
                    issues.push(issue(
                        Severity::Error,
                        format!(
                            "cmap format 12 (record {index}): group {g} has startCharCode 0x{start:x} > endCharCode 0x{end:x}"
                        ),
                        loc.clone(),
                    ));
                }
                if let Some(prev) = prev_end.filter(|&p| start <= p) {
                    issues.push(issue(
                        Severity::Error,
                        format!(
                            "cmap format 12 (record {index}): group {g} overlaps or is out of order (startCharCode 0x{start:x} \u{2264} previous endCharCode 0x{prev:x})"
                        ),
                        loc.clone(),
                    ));
                }
                prev_end = Some(end);
            }
            issues
        }
        CmapSubtable::Unknown(other) => vec![issue(
            Severity::Warning,
            format!("cmap subtable at record {index} uses unknown format {other}"),
            loc,
        )],
    }
}
