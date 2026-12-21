//! The profile and requirement data model, parsed from the embedded profile
//! YAML (`profiles/*.yml`). See `docs/validation.md`.
use crate::audit::Severity;
use crate::sfnt::LoadingMode;
use regex::Regex;
use yaml_rust2::yaml::Hash;
use yaml_rust2::{Yaml, YamlLoader};

/// One named bundle of requirements plus metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub description: String,
    /// Profiles composed before this one; their requirements come first.
    pub import: Vec<String>,
    pub loading_mode: Option<LoadingMode>,
    pub severity_threshold: Option<Severity>,
    pub requirements: Vec<Requirement>,
}

/// One rule in a profile. `id` is the issue category of the issues the rule
/// raises (a `check` requirement keeps its check's own category).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub description: Option<String>,
    pub severity: Severity,
    pub kind: RequirementKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl RelOp {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "<" => Self::Lt,
            "<=" => Self::Le,
            ">" => Self::Gt,
            ">=" => Self::Ge,
            "==" => Self::Eq,
            "!=" => Self::Ne,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Eq => "==",
            Self::Ne => "!=",
        }
    }
}

/// The evaluator a requirement names. Generic model requirements read
/// `table.field` paths through [`super::model`]; semantic requirements evaluate
/// one table model; `Check` runs a registered spot check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequirementKind {
    TablesRequired {
        tables: Vec<String>,
    },
    FieldOneOf {
        table: String,
        field: String,
        values: Vec<i64>,
    },
    FieldRange {
        table: String,
        field: String,
        min: Option<i64>,
        max: Option<i64>,
        abs: bool,
    },
    FieldRelation {
        left: String,
        op: RelOp,
        right: String,
    },
    FieldAnyNonzero {
        table: String,
        fields: Vec<String>,
    },
    FieldAllNonzero {
        table: String,
        fields: Vec<String>,
    },
    FieldNonempty {
        table: String,
        field: String,
    },
    NameRecord {
        platform_id: i64,
        encoding_id: i64,
        language_id: i64,
    },
    NameValue {
        name_id: i64,
        pattern: Option<String>,
    },
    CmapUnicodeMapping,
    CmapBmpCoverage,
    CmapFormat4,
    CmapGlyphIndices,
    GlyfAccessible,
    GlyfNoClipping,
    GlyfValidContours,
    Check {
        check: String,
    },
}

const COMMON_KEYS: [&str; 4] = ["id", "type", "description", "severity"];

/// Parse one profile YAML source. `file` only labels error messages.
pub fn parse(src: &str, file: &str) -> Result<Profile, String> {
    let docs = YamlLoader::load_from_str(src).map_err(|e| format!("{file}: {e}"))?;
    let doc = docs
        .first()
        .ok_or_else(|| format!("{file}: empty profile"))?;
    let h = as_map(doc, file)?;
    check_keys(
        h,
        &[
            "name",
            "description",
            "import",
            "loading_mode",
            "severity_threshold",
            "requirements",
        ],
        file,
    )?;
    let name = req_string(h, "name", file)?;
    let description = opt_string(h, "description", file)?.unwrap_or_default();
    let import = match lookup(h, "import") {
        Some(v) => str_list(v, file)?,
        None => Vec::new(),
    };
    let loading_mode = match opt_string(h, "loading_mode", file)?.as_deref() {
        None => None,
        Some("metadata") => Some(LoadingMode::Metadata),
        Some("full") => Some(LoadingMode::Full),
        Some(other) => return Err(format!("{file}: unknown loading_mode `{other}`")),
    };
    let severity_threshold = match opt_string(h, "severity_threshold", file)?.as_deref() {
        None => None,
        Some(s) => {
            Some(parse_severity(s).ok_or_else(|| format!("{file}: unknown severity `{s}`"))?)
        }
    };
    let requirements = match lookup(h, "requirements") {
        None => Vec::new(),
        Some(v) => {
            let items = v
                .as_vec()
                .ok_or_else(|| format!("{file}: requirements must be a list"))?;
            let mut out = Vec::with_capacity(items.len());
            let mut seen = std::collections::BTreeSet::new();
            for item in items {
                let req = parse_requirement(item, file)?;
                if !seen.insert(req.id.clone()) {
                    return Err(format!("{file}: duplicate requirement id `{}`", req.id));
                }
                out.push(req);
            }
            out
        }
    };
    Ok(Profile {
        name,
        description,
        import,
        loading_mode,
        severity_threshold,
        requirements,
    })
}

fn parse_requirement(v: &Yaml, file: &str) -> Result<Requirement, String> {
    let h = as_map(v, file)?;
    let id = req_string(h, "id", file)?;
    let ctx = format!("{file}: requirement `{id}`");
    let ty = req_string(h, "type", &ctx)?;
    let description = opt_string(h, "description", &ctx)?;
    let severity = match opt_string(h, "severity", &ctx)? {
        Some(s) => parse_severity(&s).ok_or_else(|| format!("{ctx}: unknown severity `{s}`"))?,
        None => Severity::Error,
    };
    let (kind, extra): (RequirementKind, &[&str]) = match ty.as_str() {
        "tables_required" => (
            RequirementKind::TablesRequired {
                tables: req_str_list(h, "tables", &ctx)?,
            },
            &["tables"],
        ),
        "field_one_of" => (
            RequirementKind::FieldOneOf {
                table: req_string(h, "table", &ctx)?,
                field: req_string(h, "field", &ctx)?,
                values: req_int_list(h, "values", &ctx)?,
            },
            &["table", "field", "values"],
        ),
        "field_range" => {
            let min = opt_int(h, "min", &ctx)?;
            let max = opt_int(h, "max", &ctx)?;
            if min.is_none() && max.is_none() {
                return Err(format!("{ctx}: field_range needs min or max"));
            }
            (
                RequirementKind::FieldRange {
                    table: req_string(h, "table", &ctx)?,
                    field: req_string(h, "field", &ctx)?,
                    min,
                    max,
                    abs: opt_bool(h, "abs", &ctx)?.unwrap_or(false),
                },
                &["table", "field", "min", "max", "abs"],
            )
        }
        "field_relation" => {
            let left = req_string(h, "left", &ctx)?;
            let right = req_string(h, "right", &ctx)?;
            check_path(&left, &ctx)?;
            check_path(&right, &ctx)?;
            let op_s = req_string(h, "op", &ctx)?;
            let op = RelOp::parse(&op_s).ok_or_else(|| format!("{ctx}: unknown op `{op_s}`"))?;
            (
                RequirementKind::FieldRelation { left, op, right },
                &["left", "op", "right"],
            )
        }
        "field_any_nonzero" => (
            RequirementKind::FieldAnyNonzero {
                table: req_string(h, "table", &ctx)?,
                fields: req_str_list(h, "fields", &ctx)?,
            },
            &["table", "fields"],
        ),
        "field_all_nonzero" => (
            RequirementKind::FieldAllNonzero {
                table: req_string(h, "table", &ctx)?,
                fields: req_str_list(h, "fields", &ctx)?,
            },
            &["table", "fields"],
        ),
        "field_nonempty" => (
            RequirementKind::FieldNonempty {
                table: req_string(h, "table", &ctx)?,
                field: req_string(h, "field", &ctx)?,
            },
            &["table", "field"],
        ),
        "name_record" => (
            RequirementKind::NameRecord {
                platform_id: req_int(h, "platform_id", &ctx)?,
                encoding_id: req_int(h, "encoding_id", &ctx)?,
                language_id: req_int(h, "language_id", &ctx)?,
            },
            &["platform_id", "encoding_id", "language_id"],
        ),
        "name_value" => {
            let pattern = opt_string(h, "pattern", &ctx)?;
            if let Some(p) = &pattern {
                Regex::new(p).map_err(|e| format!("{ctx}: invalid pattern `{p}`: {e}"))?;
            }
            (
                RequirementKind::NameValue {
                    name_id: req_int(h, "name_id", &ctx)?,
                    pattern,
                },
                &["name_id", "pattern"],
            )
        }
        "cmap_unicode_mapping" => (RequirementKind::CmapUnicodeMapping, &[][..]),
        "cmap_bmp_coverage" => (RequirementKind::CmapBmpCoverage, &[][..]),
        "cmap_format4" => (RequirementKind::CmapFormat4, &[][..]),
        "cmap_glyph_indices" => (RequirementKind::CmapGlyphIndices, &[][..]),
        "glyf_accessible" => (RequirementKind::GlyfAccessible, &[][..]),
        "glyf_no_clipping" => (RequirementKind::GlyfNoClipping, &[][..]),
        "glyf_valid_contours" => (RequirementKind::GlyfValidContours, &[][..]),
        "check" => (
            RequirementKind::Check {
                check: req_string(h, "check", &ctx)?,
            },
            &["check"],
        ),
        other => return Err(format!("{ctx}: unknown requirement type `{other}`")),
    };
    let mut keys: Vec<&str> = COMMON_KEYS.to_vec();
    keys.extend_from_slice(extra);
    check_keys(h, &keys, &ctx)?;
    Ok(Requirement {
        id,
        description,
        severity,
        kind,
    })
}

fn parse_severity(s: &str) -> Option<Severity> {
    Some(match s {
        "info" => Severity::Info,
        "warning" => Severity::Warning,
        "error" => Severity::Error,
        "fatal" => Severity::Fatal,
        _ => return None,
    })
}

fn check_path(path: &str, ctx: &str) -> Result<(), String> {
    match path.split_once('.') {
        Some((t, f)) if !t.is_empty() && !f.is_empty() => Ok(()),
        _ => Err(format!("{ctx}: `{path}` is not a table.field path")),
    }
}

fn as_map<'a>(v: &'a Yaml, ctx: &str) -> Result<&'a Hash, String> {
    v.as_hash()
        .ok_or_else(|| format!("{ctx}: expected a mapping"))
}

/// A present, non-null value under `key`.
fn lookup<'a>(h: &'a Hash, key: &str) -> Option<&'a Yaml> {
    match h.get(&Yaml::String(key.to_string())) {
        None | Some(Yaml::Null) => None,
        Some(v) => Some(v),
    }
}

fn check_keys(h: &Hash, allowed: &[&str], ctx: &str) -> Result<(), String> {
    for k in h.keys() {
        let k = k
            .as_str()
            .ok_or_else(|| format!("{ctx}: mapping keys must be strings"))?;
        if !allowed.contains(&k) {
            return Err(format!("{ctx}: unknown key `{k}`"));
        }
    }
    Ok(())
}

fn str_list(v: &Yaml, ctx: &str) -> Result<Vec<String>, String> {
    let items = v
        .as_vec()
        .ok_or_else(|| format!("{ctx}: expected a list of strings"))?;
    items
        .iter()
        .map(|x| {
            x.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{ctx}: expected a list of strings"))
        })
        .collect()
}

fn req_string(h: &Hash, key: &str, ctx: &str) -> Result<String, String> {
    let v = lookup(h, key).ok_or_else(|| format!("{ctx}: missing `{key}`"))?;
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{ctx}: `{key}` must be a string"))
}

fn opt_string(h: &Hash, key: &str, ctx: &str) -> Result<Option<String>, String> {
    match lookup(h, key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| format!("{ctx}: `{key}` must be a string")),
    }
}

fn req_int(h: &Hash, key: &str, ctx: &str) -> Result<i64, String> {
    let v = lookup(h, key).ok_or_else(|| format!("{ctx}: missing `{key}`"))?;
    v.as_i64()
        .ok_or_else(|| format!("{ctx}: `{key}` must be an integer"))
}

fn opt_int(h: &Hash, key: &str, ctx: &str) -> Result<Option<i64>, String> {
    match lookup(h, key) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{ctx}: `{key}` must be an integer")),
    }
}

fn opt_bool(h: &Hash, key: &str, ctx: &str) -> Result<Option<bool>, String> {
    match lookup(h, key) {
        None => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("{ctx}: `{key}` must be a boolean")),
    }
}

fn req_str_list(h: &Hash, key: &str, ctx: &str) -> Result<Vec<String>, String> {
    let v = lookup(h, key).ok_or_else(|| format!("{ctx}: missing `{key}`"))?;
    str_list(v, &format!("{ctx}: `{key}`"))
}

fn req_int_list(h: &Hash, key: &str, ctx: &str) -> Result<Vec<i64>, String> {
    let v = lookup(h, key).ok_or_else(|| format!("{ctx}: missing `{key}`"))?;
    let items = v
        .as_vec()
        .ok_or_else(|| format!("{ctx}: `{key}` must be a list of integers"))?;
    items
        .iter()
        .map(|x| {
            x.as_i64()
                .ok_or_else(|| format!("{ctx}: `{key}` must be a list of integers"))
        })
        .collect()
}
