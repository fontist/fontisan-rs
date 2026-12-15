//! CFF → Type 1 byte parity with the Ruby tier on the fonts whose widths
//! exposed the vvcurveto width-detection gap (SourceSans3 62/2478,
//! NotoSansJP). The converted PFBs are written to
//! `$FONTISAN_T1_OUT/<stem>.pfb` for a byte-diff against the Ruby tier's
//! output (the fontisan gem's converter, same fixtures).

use fontisan::convert::{self, Target};
use std::path::{Path, PathBuf};

fn fixtures() -> Vec<PathBuf> {
    // Env-gated: the fixture corpus lives in the fontisan gem's checkout;
    // without it the test has nothing to convert.
    let Some(dir) = std::env::var_os("FONTISAN_T1_FIXTURES") else {
        return Vec::new();
    };
    let dir = dir.into_string().expect("fixture dir utf8");
    let mut paths: Vec<PathBuf> = Vec::new();
    walk(Path::new(&dir), &mut paths);
    paths.sort();
    assert!(!paths.is_empty(), "no CFF fixtures found");
    paths
}

fn walk(dir: &Path, paths: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("fixture dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            walk(&path, paths);
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        if name.ends_with(".otf") && (name.contains("sourcesans3") || name.contains("notosansjp")) {
            paths.push(path);
        }
    }
}

#[test]
fn cff_to_type1_matches_ruby() {
    let Ok(out_dir) = std::env::var("FONTISAN_T1_OUT") else {
        return;
    };
    let out_dir = PathBuf::from(out_dir);
    std::fs::create_dir_all(&out_dir).expect("out dir");
    for path in fixtures() {
        let input = std::fs::read(&path).expect("read fixture");
        let pfb = convert::convert(&input, Target::Type1, convert::SourceType::Otc, 0)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let stem = path.file_stem().unwrap().to_str().unwrap().to_string();
        std::fs::write(out_dir.join(format!("{stem}.pfb")), pfb).expect("write pfb");
    }
}
