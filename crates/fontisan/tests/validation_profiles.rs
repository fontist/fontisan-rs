//! The profile YAML is shared with fontisan: the embedded copies must be
//! byte-identical to `lib/fontisan/validation/profiles/*.yml` in the fetched
//! fontisan checkout (the same `FONTISAN_SHA` as the goldens).
use std::path::{Path, PathBuf};

fn corpus_dir() -> PathBuf {
    match std::env::var_os("FONTISAN_CORPUS_DIR") {
        Some(d) => PathBuf::from(d),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.corpus/fontisan"),
    }
}

#[test]
fn profiles_match_the_fontisan_mirror() {
    let dir = corpus_dir().join("lib/fontisan/validation/profiles");
    if !dir.is_dir() {
        assert!(
            std::env::var_os("FONTISAN_SPIKE_REQUIRE_CORPUS").is_none(),
            "profiles mirror missing at {}; run `cargo xtask corpus-fetch`",
            dir.display()
        );
        eprintln!("SKIPPED: profiles mirror not fetched ({})", dir.display());
        return;
    }
    let sources: &[(&str, &str)] = fontisan::validation::SOURCES;
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "yml"))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    let mut embedded: Vec<&str> = sources.iter().map(|(f, _)| *f).collect();
    embedded.sort();
    assert_eq!(files, embedded, "profile file sets differ");
    for (file, src) in sources {
        let want = std::fs::read_to_string(dir.join(file)).unwrap();
        assert_eq!(
            *src, want,
            "profile {file} drifted from the fontisan mirror"
        );
    }
}
