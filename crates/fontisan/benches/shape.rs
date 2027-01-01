//! Criterion benches for text shaping (`Font::shape_text`): a 45-character
//! sentence plus 4.5 KB and 45 KB single runs on Source Sans 3, matching the
//! audit workload (`BENCHMARKS.md`). The corpus benches are skipped, with a
//! message, when the corpus is not fetched (`cargo xtask corpus-fetch`, or
//! `FONTISAN_CORPUS_DIR`).
use criterion::{Criterion, criterion_group, criterion_main};
use fontisan::sfnt::{Font, ShapeContext};
use std::hint::black_box;
use std::path::PathBuf;

fn fonts_dir() -> Option<PathBuf> {
    let root = std::env::var_os("FONTISAN_CORPUS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.corpus/fontisan")
        });
    let dir = root.join("corpus/fonts");
    dir.is_dir().then_some(dir)
}

fn bench_shape(c: &mut Criterion) {
    let Some(dir) = fonts_dir() else {
        eprintln!("SKIPPED shape benches: corpus fonts not found (cargo xtask corpus-fetch)");
        return;
    };
    let bytes = std::fs::read(dir.join("SourceSans3-Regular.ttf")).unwrap();
    let font = Font::from_bytes(&bytes).unwrap();
    let sentence = "The quick brown fox jumps over the lazy dogs.";
    assert_eq!(sentence.len(), 45);
    let medium = sentence.repeat(100); // 4,500 bytes
    let long = sentence.repeat(1000); // 45,000 bytes
    assert_eq!(medium.len(), 4_500);
    assert_eq!(long.len(), 45_000);

    let shape = |text: &str| {
        black_box(
            font.shape_text(black_box(text), &[], |c| c, ShapeContext::default())
                .unwrap(),
        )
    };

    let mut group = c.benchmark_group("shape");
    group.bench_function("text_45_chars", |b| b.iter(|| shape(sentence)));
    group.sample_size(20);
    group.bench_function("text_4_5kb", |b| b.iter(|| shape(&medium)));
    group.bench_function("text_45kb", |b| b.iter(|| shape(&long)));
    group.finish();

    // A CJK long run exercises the best-Unicode cmap lookup and CJK layout
    // tables on a second script.
    if let Ok(jp) = std::fs::read(dir.join("NotoSansJP-Regular.otf")) {
        let jp_font = Font::from_bytes(&jp).unwrap();
        let sentence = "日本語のテキストを一文ずつ並べて組版の処理時間を測ります。";
        let cjk = sentence.repeat(45_000usize.div_ceil(sentence.len()));
        assert!(cjk.len() >= 45_000);
        let mut group = c.benchmark_group("shape_cjk");
        group.sample_size(10);
        group.bench_function("text_cjk_45kb", |b| {
            b.iter(|| {
                black_box(
                    jp_font
                        .shape_text_vertical(black_box(&cjk), &[], |c| c, ShapeContext::default())
                        .unwrap(),
                )
            })
        });
        group.finish();
    }
}

criterion_group!(shape, bench_shape);
criterion_main!(shape);
