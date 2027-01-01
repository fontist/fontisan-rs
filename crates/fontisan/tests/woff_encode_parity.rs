//! WOFF encode byte parity with the Ruby tier (#192).
//!
//! The Ruby tier's `Converters::WoffWriter` compresses each table with libz's
//! `Zlib::Deflate.deflate(data, 6)` (zlib 1.3.1). The engine compresses with
//! the pure-Rust port of zlib 1.3.1's level-6 deflate in
//! `convert::zlib_deflate` (the no-C rule bans linking libz), so the streams
//! are byte-identical whichever tier serves the conversion. The vectors below
//! are Ruby's exact output for these corpus fonts (timestamp 1_735_689_600;
//! WOFF 1.0 carries no timestamp).

mod common;

use common::corpus;
use fontisan::convert::{SourceType, Target, convert};
use sha2::{Digest, Sha256};

struct Vector {
    input: &'static str,
    size: usize,
    sha256: &'static str,
}

const WOFF_VECTORS: &[Vector] = &[
    Vector {
        input: "TestTTF.ttf",
        size: 1416,
        sha256: "8df8ceea2ba3eac191a0611622c56c0aede753e18a3d2a1d850b6d5627e49334",
    },
    Vector {
        input: "TestOTF.otf",
        size: 1356,
        sha256: "45506d5c1e158c123f0287f2cde81f1ba7b4ef986cb21b4d41feb14d70adc45b",
    },
    Vector {
        input: "TestWOFF.woff",
        size: 1356,
        sha256: "d921dbc2b6c1ad0c79e04fbbd822f887974ecde50bcfd38c16cf26b1f8b2550b",
    },
    Vector {
        input: "TestWOFF2.woff2",
        size: 1388,
        sha256: "09f9d43434f78df2402682ee2fe809121a0f2f7ffd41f755e651548521f52612",
    },
    Vector {
        input: "SourceSans3-Regular.ttf",
        size: 201_024,
        sha256: "8e76c4dd90d18d3dab30da4c1d810af1f199e3c6c39d5da94c50bc5c1aa5bd8f",
    },
    Vector {
        input: "SourceSans3-Regular.otf",
        size: 195_632,
        sha256: "5e8c4c30a282edc27e8ec7be7661d9a76a359b66326392108f05bad057c927cd",
    },
];

fn sha_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[test]
fn woff_encode_matches_ruby_byte_for_byte() {
    let Some(dir) = corpus() else {
        return;
    };
    for v in WOFF_VECTORS {
        let path = dir.join("fonts").join(v.input);
        let Some(input) = std::fs::read(&path).ok() else {
            // A font the corpus tier did not fetch (the large tier) is skipped.
            eprintln!("SKIPPED: {} not in the corpus", v.input);
            continue;
        };
        let out = convert(&input, Target::Woff, SourceType::Ttc, 1_735_689_600)
            .unwrap_or_else(|e| panic!("{}: {}", v.input, e.message));
        assert_eq!(out.len(), v.size, "{}: size", v.input);
        assert_eq!(sha_hex(&out), v.sha256, "{}: sha256", v.input);
    }
}
