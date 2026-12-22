//! The scan gate: the `indexability` validation profile (basic checks over
//! name/head/maxp/hhea, loading mode `metadata`) rendered as the scan row's
//! `validation` object. The profile is canonical in
//! `crates/fontisan/src/validation/profiles/indexability.yml`.
use crate::audit::{Issue, Severity};
use crate::sfnt::Font;
use crate::validation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexIssue {
    /// `"error"`, `"warning"` or `"info"` (the report's issue severities;
    /// fatal evaluation errors are reported as `"error"`).
    pub severity: &'static str,
    pub category: String,
    pub message: String,
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexabilityReport {
    pub valid: bool,
    /// `invalid`, `valid_with_warnings` or `valid`.
    pub status: &'static str,
    pub issues: Vec<IndexIssue>,
    /// `"category: message"` of each error, joined with `"; "`.
    pub error_summary: String,
}

fn severity_str(s: Severity) -> &'static str {
    match s {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error | Severity::Fatal => "error",
    }
}

fn convert(issue: Issue) -> IndexIssue {
    IndexIssue {
        severity: severity_str(issue.severity),
        category: issue.category,
        message: issue.message,
        location: issue.location,
    }
}

/// Validate a face (loaded in `metadata` mode by the caller).
pub fn validate(font: &Font<'_>) -> IndexabilityReport {
    let issues: Vec<IndexIssue> = validation::validate(font, "indexability")
        .expect("embedded indexability profile is valid")
        .into_iter()
        .map(convert)
        .collect();
    let errors: Vec<_> = issues.iter().filter(|i| i.severity == "error").collect();
    let error_summary = errors
        .iter()
        .map(|i| format!("{}: {}", i.category, i.message))
        .collect::<Vec<_>>()
        .join("; ");
    let status = if !errors.is_empty() {
        "invalid"
    } else if issues.iter().any(|i| i.severity == "warning") {
        "valid_with_warnings"
    } else {
        "valid"
    };
    IndexabilityReport {
        valid: errors.is_empty(),
        status,
        error_summary,
        issues,
    }
}
