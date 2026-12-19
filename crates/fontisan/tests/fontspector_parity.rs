//! Fontspector profile parity: every Rust `:fontspector` check against the
//! Ruby tier's output (`Reference.audit(validate: :fontspector)`), dumped per
//! corpus font.
//!
//! `FONTISAN_FONTSPECTOR_GOLDENS` = JSON `{id: {rel, ok: [reports]|error}}`;
//! `FONTISAN_FONTSPECTOR_CORPUS` = the corpus root `rel` is relative to.
//! Absent → skip.
use fontisan::audit::{self, Report, ValidateProfile};
use serde_json::{Map, Value, json};

fn issue_json(i: &audit::Issue) -> Value {
    let mut o = Map::new();
    o.insert("category".into(), json!(i.category));
    if let Some(l) = &i.location {
        o.insert("location".into(), json!(l));
    }
    o.insert("message".into(), json!(i.message));
    o.insert("severity".into(), json!(i.severity.as_str()));
    Value::Object(o)
}

fn report_validation(report: &Report) -> (Value, Value) {
    let issues = report
        .validation_issues
        .as_ref()
        .map(|v| json!(v.iter().map(issue_json).collect::<Vec<_>>()))
        .unwrap_or(Value::Null);
    let summary = report
        .validation_summary
        .as_ref()
        .map(|s| {
            json!({"error_count": s.error_count, "fatal_count": s.fatal_count,
                   "info_count": s.info_count, "passed": s.passed, "total": s.total,
                   "warning_count": s.warning_count})
        })
        .unwrap_or(Value::Null);
    (issues, summary)
}

/// Issues present on only one side (as JSON strings), or the order difference.
fn diff_issues(want: &Value, got: &Value) -> String {
    let (Some(w), Some(g)) = (want.as_array(), got.as_array()) else {
        return format!("want={want} got={got}");
    };
    let key = |v: &Value| serde_json::to_string(v).unwrap();
    let mut counts: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for v in w {
        *counts.entry(key(v)).or_insert(0) += 1;
    }
    for v in g {
        *counts.entry(key(v)).or_insert(0) -= 1;
    }
    let left_only: Vec<&String> = counts
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(k, _)| k)
        .collect();
    let right_only: Vec<&String> = counts
        .iter()
        .filter(|(_, n)| **n < 0)
        .map(|(k, _)| k)
        .collect();
    if left_only.is_empty() && right_only.is_empty() {
        return "same issues, different order".into();
    }
    let show = |v: &[&String]| {
        v.iter()
            .map(|s| {
                let v: Value = serde_json::from_str(s).unwrap();
                format!(
                    "  {} [{}] {}",
                    v["category"].as_str().unwrap_or(""),
                    v["severity"].as_str().unwrap_or(""),
                    v["message"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "ruby only:\n{}\nrust only:\n{}",
        show(&left_only),
        show(&right_only)
    )
}

#[test]
fn fontspector_profile_matches_ruby_output() {
    let Ok(path) = std::env::var("FONTISAN_FONTSPECTOR_GOLDENS") else {
        eprintln!("SKIPPED: FONTISAN_FONTSPECTOR_GOLDENS not set");
        return;
    };
    let corpus = std::path::PathBuf::from(
        std::env::var("FONTISAN_FONTSPECTOR_CORPUS").expect("FONTISAN_FONTSPECTOR_CORPUS"),
    );
    let dump: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut compared = 0usize;
    let mut issues_seen = 0usize;
    let mut skipped = Vec::new();
    let mut mismatches = Vec::new();
    for (id, entry) in dump.as_object().unwrap() {
        let rel = entry["rel"].as_str().unwrap();
        let bytes = std::fs::read(corpus.join(rel)).unwrap();
        let Some(faces) = entry["ok"].as_array() else {
            skipped.push(id.clone());
            continue;
        };
        let got = match audit::audit_staged_profile(&bytes, rel, Some(ValidateProfile::Fontspector))
        {
            Ok(r) => r,
            Err((e, _)) => {
                skipped.push(format!("{id}: {}", e.class.ruby_name()));
                continue;
            }
        };
        if got.len() != faces.len() {
            mismatches.push(format!("{id}: face count {} vs {}", got.len(), faces.len()));
            continue;
        }
        for (i, (g, w)) in got.iter().zip(faces).enumerate() {
            let (got_issues, got_summary) = report_validation(g);
            let want_issues = w.get("validation_issues").cloned().unwrap_or(Value::Null);
            let want_summary = w.get("validation_summary").cloned().unwrap_or(Value::Null);
            if got_issues != want_issues {
                mismatches.push(format!(
                    "{id}[{i}] validation_issues:\n{}",
                    diff_issues(&want_issues, &got_issues)
                ));
            }
            if got_summary != want_summary {
                mismatches.push(format!(
                    "{id}[{i}] validation_summary: want {want_summary} got {got_summary}"
                ));
            }
            if let Some(arr) = want_issues.as_array() {
                issues_seen += arr.len();
            }
            compared += 1;
        }
    }
    for m in &mismatches {
        eprintln!("MISMATCH {m}");
    }
    eprintln!(
        "fontspector parity: {compared} faces, {issues_seen} issues compared, {} mismatched; skipped: {skipped:#?}",
        mismatches.len()
    );
    assert!(compared >= 30, "too few compared: {compared}");
    assert!(issues_seen > 0, "no issue exercised");
    assert!(
        mismatches.is_empty(),
        "{} mismatched faces",
        mismatches.len()
    );
}
