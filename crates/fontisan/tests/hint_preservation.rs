//! Hint preservation and explicit hint-loss policy (fontisan#537):
//! TrueType glyph instructions through read/write, same-outline conversion and
//! subsetting; CFF/CFF2 hint data through same-outline conversion and CFF
//! subsetting; the Ruby-compatible `HintLossError` policy.

mod common;

use common::hints::*;
use fontisan::convert::{
    ConvertOptions, HINT_LOSS_ERROR_CLASS, HintLoss, SourceType, Target, convert_with_options,
};
use fontisan::sfnt::{CffNumber, CffValue, Font};
use fontisan::subset::subset;

fn convert(
    bytes: &[u8],
    target: Target,
    hint_loss: HintLoss,
) -> Result<Vec<u8>, fontisan::convert::ConvertError> {
    convert_with_options(
        bytes,
        target,
        SourceType::Ttc,
        0,
        &ConvertOptions { hint_loss },
    )
}

fn cff_numbers(value: &CffValue) -> Vec<i64> {
    match value {
        CffValue::Scalar(CffNumber::Int(i)) => vec![*i],
        CffValue::Scalar(CffNumber::Real(r)) => vec![*r as i64],
        CffValue::Array(values) => values
            .iter()
            .map(|n| match n {
                CffNumber::Int(i) => *i,
                CffNumber::Real(r) => *r as i64,
            })
            .collect(),
    }
}

#[test]
fn truetype_instructions_survive_read_and_same_outline_write() {
    let simple = [0xB0u8, 0x01, 0x21];
    let composite = [0xB0u8, 0x02, 0x20];
    let bytes = truetype_with_simple_and_composite(&simple, &composite);
    let font = Font::from_bytes(&bytes).unwrap();
    let outlines = font.outlines().unwrap().unwrap();
    assert_eq!(outlines.glyf_instructions(0).unwrap(), Vec::<u8>::new());
    assert_eq!(outlines.glyf_instructions(1).unwrap(), simple);
    assert_eq!(outlines.glyf_instructions(2).unwrap(), composite);
    let comp = outlines.glyf_composite(2).unwrap().unwrap();
    assert_eq!(comp.instruction_length, Some(composite.len() as u16));
    assert_eq!(comp.instructions, composite);

    let out = convert(&bytes, Target::Ttf, HintLoss::Error).expect("same-outline conversion");
    assert_eq!(
        Font::from_bytes(&out)
            .unwrap()
            .table_data("glyf")
            .unwrap(),
        font.table_data("glyf").unwrap()
    );
    let round = Font::from_bytes(&out).unwrap();
    let round_outlines = round.outlines().unwrap().unwrap();
    assert_eq!(round_outlines.glyf_instructions(1).unwrap(), simple);
    assert_eq!(round_outlines.glyf_instructions(2).unwrap(), composite);
}

#[test]
fn truetype_instructions_survive_subsetting() {
    let simple = [0xB0u8, 0x01, 0x21];
    let composite = [0xB0u8, 0x02, 0x20];
    let bytes = truetype_with_simple_and_composite(&simple, &composite);

    for (requested, simple_gid, composite_gid) in [
        (&[0u32, 1, 2][..], 1usize, 2usize),
        (&[1u32][..], 1, usize::MAX),
        (&[2u32][..], 1, 2),
    ] {
        let out = subset(&bytes, requested, "pdf").expect("subset");
        let font = Font::from_bytes(&out).unwrap();
        let outlines = font.outlines().unwrap().unwrap();
        assert_eq!(outlines.glyf_instructions(simple_gid).unwrap(), simple);
        if composite_gid != usize::MAX {
            assert_eq!(
                outlines.glyf_instructions(composite_gid).unwrap(),
                composite
            );
        }
    }
}

#[test]
fn cff_hints_survive_same_outline_conversion() {
    let hinted: &[u8] = &[139, 203, 1, 19, 0x80, 20, 0x80, 14];
    let plain: &[u8] = &[14];
    let cff = build_cff1(
        &[hinted, plain, hinted],
        &[
            (6, vec![-20, 0, 700, 720]),
            (7, vec![-200, -180]),
            (10, vec![80]),
            (11, vec![90]),
            (0x0C0C, vec![70, 80]),
        ],
        None,
        None,
    );
    let bytes = cff_font(3, &[".notdef", "g1", "g2"], cff.clone());
    let out = convert(&bytes, Target::Otf, HintLoss::Error).expect("same-outline conversion");
    let font = Font::from_bytes(&out).unwrap();
    assert_eq!(font.table_data("CFF ").unwrap(), cff.as_slice());

    let parsed = font.cff().unwrap().unwrap();
    let charstrings = parsed.charstrings_index(0).unwrap().unwrap();
    assert_eq!(charstrings[0], hinted);
    assert_eq!(charstrings[1], plain);
    assert_eq!(charstrings[2], hinted);
    let private = parsed.private_dict(0).unwrap();
    assert_eq!(
        cff_numbers(private.get(6).unwrap()),
        [-20, 0, 700, 720]
    );
    assert_eq!(cff_numbers(private.get(7).unwrap()), [-200, -180]);
    assert_eq!(cff_numbers(private.get(10).unwrap()), [80]);
    assert_eq!(cff_numbers(private.get(11).unwrap()), [90]);
    assert_eq!(cff_numbers(private.get(0x0C0C).unwrap()), [70, 80]);
}

#[test]
fn cff_hints_survive_subsetting() {
    let hinted: &[u8] = &[139, 203, 1, 19, 0x80, 20, 0x80, 14];
    let plain: &[u8] = &[14];
    let cff = build_cff1(
        &[hinted, plain, hinted],
        &[
            (6, vec![-20, 0, 700, 720]),
            (7, vec![-200, -180]),
            (10, vec![80]),
            (11, vec![90]),
            (0x0C0C, vec![70, 80]),
        ],
        None,
        None,
    );
    let bytes = cff_font(3, &[".notdef", "g1", "g2"], cff);
    let out = subset(&bytes, &[0, 1], "pdf").expect("cff subset");
    let font = Font::from_bytes(&out).unwrap();
    let parsed = font.cff().unwrap().unwrap();
    let charstrings = parsed.charstrings_index(0).unwrap().unwrap();
    assert_eq!(charstrings.len(), 2);
    assert_eq!(charstrings[0], hinted);
    assert_eq!(charstrings[1], plain);
    // The hintmask/cntrmask bytes survived verbatim.
    assert!(charstrings[0].contains(&0x80));

    let private = parsed.private_dict(0).unwrap();
    assert_eq!(
        cff_numbers(private.get(6).unwrap()),
        [-20, 0, 700, 720]
    );
    assert_eq!(cff_numbers(private.get(7).unwrap()), [-200, -180]);
    assert_eq!(cff_numbers(private.get(10).unwrap()), [80]);
    assert_eq!(cff_numbers(private.get(11).unwrap()), [90]);
    assert_eq!(cff_numbers(private.get(0x0C0C).unwrap()), [70, 80]);
}

#[test]
fn cff_local_and_global_subrs_survive_subsetting() {
    let local = cff_index(&[&[11]]); // subr 0: return
    let global = cff_index(&[&[11]]);
    // -107 (local subr 0 with bias 107); 10 callsubr; -107; 29 callgsubr; 14
    let hinted: &[u8] = &[32, 10, 32, 29, 14];
    let plain: &[u8] = &[14];
    let cff = build_cff1(
        &[hinted, plain],
        &[(6, vec![-20, 0, 700, 720])],
        Some(&global),
        Some(&local),
    );
    let bytes = cff_font(2, &[".notdef", "g1"], cff);
    let out = subset(&bytes, &[0, 1], "pdf").expect("cff subset");
    let parsed = Font::from_bytes(&out).unwrap().cff().unwrap().unwrap();
    let charstrings = parsed.charstrings_index(0).unwrap().unwrap();
    assert_eq!(charstrings[0], hinted);
    assert_eq!(charstrings[1], plain);
    assert_eq!(parsed.global_subr_index().len(), 1);
    let private = parsed.private_dict(0).unwrap();
    let subrs_offset = match private.get(19) {
        Some(CffValue::Scalar(CffNumber::Int(v))) => *v as usize,
        other => panic!("missing Subrs offset: {other:?}"),
    };
    assert!(subrs_offset > 0);
    assert_eq!(cff_numbers(private.get(6).unwrap()), [-20, 0, 700, 720]);
}

#[test]
fn hint_loss_policy_raises_hint_loss_error_for_cross_outline_conversions() {
    let ttf = truetype_with_instructions(&[0xB0, 0x01, 0x21]);
    let e = convert(&ttf, Target::Otf, HintLoss::Error).expect_err("hinted TTF -> OTF");
    assert_eq!(e.class, HINT_LOSS_ERROR_CLASS);
    assert_eq!(
        e.message,
        "conversion TTF -> OTF cannot represent source hinting exactly; hinting information may be lost or approximated"
    );

    let cff = build_cff1(
        &[hintmask_endchar(), &[14]],
        &[(6, vec![-20, 0, 700, 720])],
        None,
        None,
    );
    let otf = cff_font(2, &[".notdef", "g1"], cff);
    let e = convert(&otf, Target::Ttf, HintLoss::Error).expect_err("hinted OTF -> TTF");
    assert_eq!(e.class, HINT_LOSS_ERROR_CLASS);
    assert_eq!(
        e.message,
        "conversion OTF -> TTF cannot represent source hinting exactly; hinting information may be lost or approximated"
    );

    // A font whose only hint data is in fpgm is still hinted.
    let glyphs = vec![Vec::new(), simple_glyph(&[])];
    let mut loca = Vec::new();
    let mut offsets = vec![0u16];
    for g in &glyphs {
        offsets.push(*offsets.last().unwrap() + (g.len() / 2) as u16);
    }
    for o in offsets {
        loca.extend(o.to_be_bytes());
    }
    let fpgm_only = sfnt(
        [0, 1, 0, 0],
        &[
            (b"head", head(0)),
            (b"hhea", hhea(2)),
            (b"maxp", maxp_truetype(2)),
            (b"hmtx", hmtx(2)),
            (b"fpgm", vec![0x00]),
            (b"loca", loca),
            (b"glyf", glyphs.concat()),
        ],
    );
    let e = convert(&fpgm_only, Target::Otf, HintLoss::Error).expect_err("fpgm-only TTF -> OTF");
    assert_eq!(e.class, HINT_LOSS_ERROR_CLASS);
    assert_eq!(
        e.message,
        "conversion TTF -> OTF cannot represent source hinting exactly; hinting information may be lost or approximated"
    );
}

#[test]
fn hint_loss_policy_does_not_fire_for_unhinted_cff_or_same_outline_cff2() {
    // Unhinted CFF: the policy passes; the later conversion may fail for this
    // minimal font, but never as HintLossError.
    let plain = build_cff1(&[&[14], &[14]], &[], None, None);
    let otf = cff_font(2, &[".notdef", "g1"], plain);
    match convert(&otf, Target::Ttf, HintLoss::Error) {
        Ok(_) => {}
        Err(e) => assert_ne!(e.class, HINT_LOSS_ERROR_CLASS, "{e:?}"),
    }

    // Hinted CFF2 converted to OpenType is the same outline container: CFF2
    // stays CFF2 and the policy must not warn or raise.
    let cff2 = build_cff2(
        &[hintmask_endchar()],
        None,
        Some(&[(6, vec![-20, 0, 700, 720]), (10, vec![80])]),
    );
    let font = sfnt(
        *b"OTTO",
        &[
            (b"head", head(0)),
            (b"hhea", hhea(1)),
            (b"maxp", maxp_truetype(1)),
            (b"hmtx", hmtx(1)),
            (b"CFF2", cff2.clone()),
        ],
    );
    let out = convert(&font, Target::Otf, HintLoss::Error)
        .expect("same-outline CFF2 conversion must not trigger hint loss");
    assert_eq!(
        Font::from_bytes(&out).unwrap().table_data("CFF2").unwrap(),
        cff2.as_slice()
    );

    // CFF2 -> TTF is cross-outline and does report the loss.
    let e = convert(&font, Target::Ttf, HintLoss::Error).expect_err("hinted CFF2 -> TTF");
    assert_eq!(e.class, HINT_LOSS_ERROR_CLASS);
    assert_eq!(
        e.message,
        "conversion CFF2 -> TTF cannot represent source hinting exactly; hinting information may be lost or approximated"
    );
}

#[test]
fn hint_loss_policy_parses_policy_names() {
    assert_eq!(HintLoss::parse("warn"), Some(HintLoss::Warn));
    assert_eq!(HintLoss::parse("error"), Some(HintLoss::Error));
    assert_eq!(HintLoss::parse("ignore"), Some(HintLoss::Ignore));
    assert_eq!(HintLoss::parse("other"), None);
    assert_eq!(HintLoss::default(), HintLoss::Warn);
    assert_eq!(HintLoss::Error.as_str(), "error");
}
