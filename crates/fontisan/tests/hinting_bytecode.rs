//! Hinting bytecode / CFF hint verification, the `hinting_bytecode` audit
//! check and its `hint_bytecode` validation profile (fontisan#537).

use fontisan::audit::{Severity, check_by_code};
use fontisan::hints::{
    BytecodeLimits, BytecodeVerifier, BytecodeVerifierOptions, CffHintVerifier, Finding,
};
use fontisan::sfnt::Font;
use fontisan::validation::RequirementKind;

fn default_options() -> BytecodeVerifierOptions {
    BytecodeVerifierOptions::default()
}

fn verify_glyph(bytes: &[u8], options: BytecodeVerifierOptions) -> Vec<Finding> {
    let mut verifier = BytecodeVerifier::new(options);
    verifier.verify(None, None, &[(1, bytes)])
}

fn messages(findings: &[Finding]) -> Vec<&str> {
    findings.iter().map(|f| f.message.as_str()).collect()
}

fn triples(findings: &[Finding]) -> Vec<(Severity, &str, &str)> {
    findings
        .iter()
        .map(|f| (f.severity, f.message.as_str(), f.location.as_str()))
        .collect()
}

#[test]
fn accepts_a_balanced_trivial_program() {
    let findings = verify_glyph(&[0xB0, 0x01, 0x21], default_options());
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn stack_underflow_is_an_error_at_the_instruction() {
    let findings = verify_glyph(&[0x21], default_options());
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "stack underflow at POP: needs 1 operand(s), stack has 0",
            "glyf[1]@0x0000"
        )]
    );
}

#[test]
fn stack_overflow_is_a_warning_against_max_stack() {
    let options = BytecodeVerifierOptions {
        max_stack: Some(1),
        ..default_options()
    };
    let findings = verify_glyph(&[0xB1, 0x01, 0x02], options);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "stack depth 2 exceeds maxp.maxStackElements (1)",
            "glyf[1]@0x0000"
        )]
    );
}

#[test]
fn truncated_push_encodings_are_structured_errors() {
    for (bytes, message) in [
        (
            &[0x40u8, 0x03, 0x01][..],
            "truncated NPUSHB: expected 3 data byte(s), got 1",
        ),
        (&[0x40u8][..], "truncated NPUSHB: missing count byte"),
        (
            &[0xB2u8, 0x01][..],
            "truncated PUSHB[2]: expected 3 data byte(s), got 1",
        ),
        (
            &[0xB8u8, 0xFF][..],
            "truncated PUSHW[0]: expected 2 data byte(s), got 1",
        ),
    ] {
        let findings = verify_glyph(bytes, default_options());
        assert_eq!(
            triples(&findings),
            [(Severity::Error, message, "glyf[1]@0x0000")]
        );
    }
}

#[test]
fn unknown_opcode_is_reported() {
    let findings = verify_glyph(&[0x8F], default_options());
    assert_eq!(
        triples(&findings),
        [(Severity::Error, "unknown opcode 0x8F", "glyf[1]@0x0000")]
    );
}

#[test]
fn every_single_byte_program_returns_without_panicking() {
    for opcode in 0u8..=255 {
        let findings = verify_glyph(&[opcode], default_options());
        // A lone opcode either decodes cleanly (with findings for
        // underflow/unknown op) or is a truncation error; never a panic.
        assert!(
            findings
                .iter()
                .all(|f| matches!(f.severity, Severity::Error | Severity::Warning)),
            "opcode {opcode:#04X}: {findings:?}"
        );
    }
}

#[test]
fn jump_target_must_be_an_instruction_boundary() {
    let findings = verify_glyph(&[0xB0, 0x05, 0x1C], default_options());
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "jump target 0x0007 (offset 5) is not an instruction boundary",
            "glyf[1]@0x0002"
        )]
    );
}

#[test]
fn infinite_jump_loop_is_bounded_by_the_step_limit() {
    let options = BytecodeVerifierOptions {
        limits: BytecodeLimits {
            steps: 40,
            ..BytecodeLimits::default()
        },
        ..default_options()
    };
    // PUSHB 1; PUSHW -5; JMPR -> back to offset 0 while growing the stack.
    let findings = verify_glyph(&[0xB0, 0x01, 0xB8, 0xFF, 0xFB, 0x1C], options);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "analysis step limit (40) reached; possible unbounded or overly complex control flow",
            "glyf[1]"
        )]
    );
}

#[test]
fn calls_to_undefined_functions_are_errors() {
    let findings = verify_glyph(&[0xB0, 0x09, 0x2B], default_options());
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CALL to undefined function 9",
            "glyf[1]@0x0002"
        )]
    );
}

#[test]
fn recursive_function_calls_are_bounded() {
    let fpgm = [0xB0, 0x00, 0x2C, 0xB0, 0x00, 0x2B, 0x2D];
    let options = BytecodeVerifierOptions {
        limits: BytecodeLimits {
            call_depth: 4,
            steps: 200,
            ..BytecodeLimits::default()
        },
        ..default_options()
    };
    let mut verifier = BytecodeVerifier::new(options);
    let findings = verifier.verify(Some(&fpgm), None, &[(1, &[0xB0, 0x00, 0x2B])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "function call depth limit (4) exceeded",
            "fpgm@0x0005"
        )]
    );
}

#[test]
fn cvt_indices_are_checked_against_cvt_count() {
    let options = BytecodeVerifierOptions {
        cvt_count: 2,
        ..default_options()
    };
    let findings = verify_glyph(&[0xB0, 0x05, 0x45], options);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "RCVT CVT index 5 out of range (cvt has 2 entries)",
            "glyf[1]@0x0002"
        )]
    );
}

#[test]
fn max_zones_must_be_one_or_two() {
    let options = BytecodeVerifierOptions {
        max_zones: Some(3),
        ..default_options()
    };
    let findings = verify_glyph(&[], options);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "maxp.maxZones is 3 but must be 1 or 2",
            "maxp.max_zones"
        )]
    );
}

#[test]
fn fdef_definitions_and_limits_are_checked() {
    let fpgm_ok = [0xB0, 0x01, 0x2C, 0x2D];
    let mut verifier = BytecodeVerifier::new(default_options());
    assert!(
        verifier
            .verify(Some(&fpgm_ok), None, &[(1, &[0xB0, 0x01, 0x2B])])
            .is_empty()
    );

    let findings = verifier.verify(Some(&fpgm_ok), None, &[(1, &[0xB0, 0x02, 0x2B])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CALL to undefined function 2",
            "glyf[1]@0x0002"
        )]
    );

    let findings = verifier.verify(Some(&[0xB0, 0x01, 0x2C]), None, &[]);
    assert_eq!(
        triples(&findings),
        [(Severity::Error, "unterminated FDEF", "fpgm@0x0002")]
    );

    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x01, 0x2C, 0x2D])]);
    assert_eq!(
        triples(&findings),
        [
            (
                Severity::Error,
                "FDEF is not allowed in glyph instructions",
                "glyf[1]@0x0002"
            ),
            (
                Severity::Error,
                "ENDF without matching FDEF/IDEF",
                "glyf[1]@0x0003"
            )
        ]
    );

    let options = BytecodeVerifierOptions {
        max_function_defs: Some(0),
        max_instruction_defs: Some(0),
        ..default_options()
    };
    let mut verifier = BytecodeVerifier::new(options);
    let findings = verifier.verify(Some(&fpgm_ok), None, &[]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "1 FDEF definitions exceed maxp.maxFunctionDefs (0)",
            "maxp.max_function_defs"
        )]
    );
    let idef = [0xB0, 0x90, 0x89, 0x2D];
    let findings = verifier.verify(Some(&idef), None, &[]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "1 IDEF definitions exceed maxp.maxInstructionDefs (0)",
            "maxp.max_instruction_defs"
        )]
    );
}

#[test]
fn if_else_eif_structure_is_validated() {
    let mut verifier = BytecodeVerifier::new(default_options());
    // PUSHB 1; IF; PUSHB 2; ELSE; EIF
    assert!(
        verifier
            .verify(
                None,
                None,
                &[(1, &[0xB0, 0x01, 0x58, 0xB0, 0x02, 0x1B, 0x59])]
            )
            .is_empty()
    );

    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x01, 0x58])]);
    assert_eq!(
        triples(&findings),
        [(Severity::Error, "unterminated IF", "glyf[1]@0x0002")]
    );

    let findings = verifier.verify(None, None, &[(1, &[0x1B])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "ELSE without matching IF",
            "glyf[1]@0x0000"
        )]
    );

    let findings = verifier.verify(None, None, &[(1, &[0x59])]);
    assert_eq!(
        triples(&findings),
        [(Severity::Error, "EIF without matching IF", "glyf[1]@0x0000")]
    );

    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x01, 0x58, 0x1B, 0x1B, 0x59])]);
    assert_eq!(
        triples(&findings),
        [(Severity::Error, "duplicate ELSE for IF", "glyf[1]@0x0004")]
    );
}

#[test]
fn loop_and_delta_counts_are_validated() {
    let mut verifier = BytecodeVerifier::new(default_options());
    // SLOOP 3; SHP
    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x03, 0x17, 0x32])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "stack underflow at SHP: needs 3 operand(s), stack has 0",
            "glyf[1]@0x0003"
        )]
    );

    // PUSHW -5; SLOOP; SHP
    let findings = verifier.verify(None, None, &[(1, &[0xB8, 0xFF, 0xFB, 0x17, 0x32])]);
    assert_eq!(
        triples(&findings),
        [
            (
                Severity::Error,
                "SLOOP count is negative: -5",
                "glyf[1]@0x0003"
            ),
            (
                Severity::Warning,
                "loop count is not statically known at SHP; stack checks skipped",
                "glyf[1]@0x0004"
            )
        ]
    );

    // PUSHW -5; DELTAP1
    let findings = verifier.verify(None, None, &[(1, &[0xB8, 0xFF, 0xFB, 0x5D])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "DELTAP1 count is negative: -5",
            "glyf[1]@0x0003"
        )]
    );

    // PUSHB 2; DELTAP1 needs 2 * 2 + 1 operands
    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x02, 0x5D])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "stack underflow at DELTAP1: needs 5 operand(s), stack has 1",
            "glyf[1]@0x0002"
        )]
    );

    // PUSHB 10; LOOPCALL bound
    let options = BytecodeVerifierOptions {
        limits: BytecodeLimits {
            loopcall: 4,
            steps: 500,
            ..BytecodeLimits::default()
        },
        ..default_options()
    };
    let mut verifier = BytecodeVerifier::new(options);
    let findings = verifier.verify(
        Some(&[0xB0, 0x00, 0x2C, 0x2D]),
        None,
        &[(1, &[0xB0, 0x0A, 0xB0, 0x00, 0x2A])],
    );
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "LOOPCALL count 10 exceeds bound (4)",
            "glyf[1]@0x0004"
        )]
    );
}

#[test]
fn miap_cvt_and_getvariation_limits_are_checked() {
    let options = BytecodeVerifierOptions {
        cvt_count: 1,
        axis_count: 2,
        max_stack: Some(1),
        ..default_options()
    };
    let mut verifier = BytecodeVerifier::new(options);
    let findings = verifier.verify(None, None, &[(1, &[0xB0, 0x05, 0xB0, 0x01, 0x3E])]);
    assert!(messages(&findings).contains(&"MIAP CVT index 1 out of range (cvt has 1 entries)"));

    let findings = verifier.verify(None, None, &[(1, &[0x91, 0x21])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Warning,
            "stack depth 2 exceeds maxp.maxStackElements (1)",
            "glyf[1]@0x0000"
        )]
    );
}

#[test]
fn ws_rs_and_unknown_opcode_idef_are_handled() {
    let mut verifier = BytecodeVerifier::new(default_options());
    // PUSHB 1; PUSHB 5; WS; PUSHW 2 -5; RS; POP
    assert!(
        verifier
            .verify(
                None,
                None,
                &[(
                    1,
                    &[0xB0, 0x01, 0xB0, 0x05, 0x42, 0xB1, 0x02, 0xFB, 0x43, 0x21]
                )]
            )
            .is_empty()
    );

    // IDEF for an otherwise unknown opcode 0x88
    let fpgm = [0xB0, 0x88, 0x89, 0x2D];
    let findings = verifier.verify(Some(&fpgm), None, &[(1, &[0x88, 0x21])]);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "stack underflow at GETINFO: needs 1 operand(s), stack has 0",
            "glyf[1]@0x0000"
        )]
    );
}

// ---------------------------------------------------------------------------
// CFF1 / CFF2 raw-table helpers
// ---------------------------------------------------------------------------

fn cff_index(items: &[&[u8]]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0];
    }
    let mut offsets = vec![1usize];
    for item in items {
        offsets.push(offsets.last().unwrap() + item.len());
    }
    let max = *offsets.last().unwrap();
    let off_size = if max <= 0xFF {
        1
    } else if max <= 0xFFFF {
        2
    } else {
        3
    };
    let mut out = Vec::new();
    out.extend((items.len() as u16).to_be_bytes());
    out.push(off_size as u8);
    for off in &offsets {
        let bytes = (*off as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn cff2_index(items: &[&[u8]]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0, 0, 0];
    }
    let mut offsets = vec![1usize];
    for item in items {
        offsets.push(offsets.last().unwrap() + item.len());
    }
    let max = *offsets.last().unwrap();
    let off_size = if max <= 0xFF {
        1
    } else if max <= 0xFFFF {
        2
    } else {
        3
    };
    let mut out = Vec::new();
    out.extend((items.len() as u32).to_be_bytes());
    out.push(off_size as u8);
    for off in &offsets {
        let bytes = (*off as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn dict_int(out: &mut Vec<u8>, value: i64) {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let a = value - 108;
        out.push((247 + a / 256) as u8);
        out.push((a % 256) as u8);
    } else if (-1131..=-108).contains(&value) {
        let a = -value - 108;
        out.push((251 + a / 256) as u8);
        out.push((a % 256) as u8);
    } else if (-32768..=32767).contains(&value) {
        out.push(28);
        out.extend_from_slice(&(value as i16).to_be_bytes());
    } else {
        out.push(29);
        out.extend_from_slice(&(value as i32).to_be_bytes());
    }
}

fn dict_long_int(out: &mut Vec<u8>, value: i64) {
    out.push(29);
    out.extend_from_slice(&(value as i32).to_be_bytes());
}

fn dict_op(out: &mut Vec<u8>, op: u16) {
    if op >= 0x0C00 {
        out.push(12);
        out.push((op & 0xFF) as u8);
    } else {
        out.push(op as u8);
    }
}

fn private_dict(ops: &[(u16, Vec<i64>)], with_local_subrs: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (op, values) in ops {
        for value in values {
            dict_int(&mut out, *value);
        }
        dict_op(&mut out, *op);
    }
    if with_local_subrs {
        // The Subrs offset points just past the Private DICT; its own five-byte
        // operand keeps the length stable.
        let offset = out.len() + 6;
        dict_long_int(&mut out, offset as i64);
        out.push(19);
    }
    out
}

fn build_cff1(
    charstrings: &[&[u8]],
    private_ops: &[(u16, Vec<i64>)],
    global_subrs: Option<&[u8]>,
    local_subrs: Option<&[u8]>,
) -> Vec<u8> {
    let name = cff_index(&[b"TestCFF"]);
    let strings = cff_index(&[]);
    let gsubrs = global_subrs
        .map(<[u8]>::to_vec)
        .unwrap_or_else(|| cff_index(&[]));
    let charset = if charstrings.len() > 1 {
        let mut c = vec![0u8];
        c.resize(1 + 2 * (charstrings.len() - 1), 0);
        c
    } else {
        Vec::new()
    };
    let charstrings_index = cff_index(charstrings);
    let has_local = local_subrs.is_some_and(|s| !s.is_empty());
    let private = private_dict(private_ops, has_local);

    // The Top DICT always uses five-byte operands for offsets, so its length
    // does not depend on the offset values.
    let top_len = 23usize;
    let top_index_len = 2 + 1 + 2 + top_len;
    let post_top = 4 + name.len() + top_index_len + strings.len() + gsubrs.len();
    let charset_off = post_top;
    let charstrings_off = charset_off + charset.len();
    let private_off = charstrings_off + charstrings_index.len();

    let mut top = Vec::new();
    dict_long_int(&mut top, charset_off as i64);
    top.push(15);
    dict_long_int(&mut top, charstrings_off as i64);
    top.push(17);
    dict_long_int(&mut top, private.len() as i64);
    dict_long_int(&mut top, private_off as i64);
    top.push(18);
    assert_eq!(top.len(), top_len);
    let top_index = cff_index(&[&top]);
    assert_eq!(top_index.len(), top_index_len);

    let mut out = vec![1, 0, 4, 1];
    out.extend_from_slice(&name);
    out.extend_from_slice(&top_index);
    out.extend_from_slice(&strings);
    out.extend_from_slice(&gsubrs);
    out.extend_from_slice(&charset);
    out.extend_from_slice(&charstrings_index);
    out.extend_from_slice(&private);
    if let Some(local) = local_subrs {
        if has_local {
            out.extend_from_slice(local);
        }
    }
    out
}

fn build_cff2(
    charstrings: &[&[u8]],
    global_subrs: Option<&[u8]>,
    private_ops: Option<&[(u16, Vec<i64>)]>,
) -> Vec<u8> {
    let gsubrs = global_subrs
        .map(<[u8]>::to_vec)
        .unwrap_or_else(|| cff2_index(&[]));
    let charstrings_index = cff2_index(charstrings);

    // Header (5) + Top DICT + Global Subrs + CharStrings INDEX + FDArray +
    // Private DICT. Offsets use five-byte operands so the Top DICT length is
    // stable.
    let top_len = if private_ops.is_some() { 13 } else { 6 };
    let charstrings_off = 5 + top_len + gsubrs.len();
    let mut top = Vec::new();
    dict_long_int(&mut top, charstrings_off as i64);
    top.push(17);

    let mut tail = Vec::new();
    if let Some(ops) = private_ops {
        let private = private_dict(ops, false);
        let fd_dict_len = 11; // [size, offset] five-byte operands + op 18
        let fd_index_len = 4 + 1 + 2 + fd_dict_len;
        let fd_array_off = charstrings_off + charstrings_index.len();
        let private_off = fd_array_off + fd_index_len;

        dict_long_int(&mut top, fd_array_off as i64);
        dict_op(&mut top, 0x0C24); // FDArray (12 36)
        assert_eq!(top.len(), top_len);

        let mut fd = Vec::new();
        dict_long_int(&mut fd, private.len() as i64);
        dict_long_int(&mut fd, private_off as i64);
        fd.push(18);
        assert_eq!(fd.len(), fd_dict_len);
        tail.extend_from_slice(&cff2_index(&[&fd]));
        tail.extend_from_slice(&private);

        let mut out = vec![2, 0, 5];
        out.extend((top_len as u16).to_be_bytes());
        out.extend_from_slice(&top);
        out.extend_from_slice(&gsubrs);
        out.extend_from_slice(&charstrings_index);
        out.extend_from_slice(&tail);
        return out;
    }
    let mut out = vec![2, 0, 5];
    out.extend((top_len as u16).to_be_bytes());
    out.extend_from_slice(&top);
    out.extend_from_slice(&gsubrs);
    out.extend_from_slice(&charstrings_index);
    out
}

fn hintmask_endchar() -> &'static [u8] {
    &[139, 203, 1, 19, 0x80, 14]
}

#[test]
fn cff1_accepts_well_formed_stem_and_hintmask() {
    let cs = hintmask_endchar();
    let raw = build_cff1(&[cs, cs], &[], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn cff1_reports_truncated_hintmask() {
    let cs = hintmask_endchar();
    let raw = build_cff1(&[&[139, 203, 1, 19], cs], &[], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [
            (
                Severity::Error,
                "truncated hintmask: needs 1 mask byte(s), got 0",
                "CFF glyph[0]@0x0003"
            ),
            (
                Severity::Warning,
                "charstring ends without endchar",
                "CFF glyph[0]@0x0004"
            )
        ]
    );
}

#[test]
fn cff1_reports_hintmask_with_no_stem_hints() {
    let cs = hintmask_endchar();
    let raw = build_cff1(&[&[19, 14], cs], &[], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "hintmask used with no stem hints",
            "CFF glyph[0]@0x0000"
        )]
    );
}

#[test]
fn cff1_reports_malformed_stem_operand_counts() {
    let cs = hintmask_endchar();
    // 0 vmoveto(0,0) then three operands for hstem.
    let raw = build_cff1(&[&[139, 4, 139, 203, 140, 1, 14], cs], &[], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "stem operator hstem has 3 coordinate operand(s) (must be pairs)",
            "CFF glyph[0]@0x0005"
        )]
    );
}

#[test]
fn cff1_reports_missing_local_subrs_and_negative_pop_quirk() {
    let cs = hintmask_endchar();
    let raw = build_cff1(&[&[139, 10, 14], cs], &[], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "callsubr used but local subrs are missing",
            "CFF glyph[0]@0x0001"
        )]
    );

    // Ruby's escape effect table pops -2 operands for 12 10, raising
    // ArgumentError ("negative array size") which the glyph scope reports.
    let raw = build_cff1(&[&[139, 139, 12, 10, 14], cs], &[], None, None);
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CFF glyph[0] could not be verified: ArgumentError: negative array size",
            "CFF glyph[0]"
        )]
    );
}

#[test]
fn cff1_private_dict_hint_parameters_are_validated() {
    let endchar: &[u8] = &[14];
    let raw = build_cff1(&[endchar, endchar], &[(6, vec![0])], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CFF Private DICT: BlueValues has odd length 1 (must be pairs)",
            "CFF Private DICT BlueValues"
        )]
    );

    let raw = build_cff1(&[endchar, endchar], &[(10, vec![0])], None, None);
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CFF Private DICT: StdHW must be positive (got 0)",
            "CFF Private DICT StdHW"
        )]
    );

    let raw = build_cff1(
        &[endchar, endchar],
        &[
            (6, vec![-20, 0, 700, 720]),
            (7, vec![-200, 20]),
            (10, vec![80]),
            (11, vec![90]),
            (0x0C0C, vec![70, 80]),
        ],
        None,
        None,
    );
    let findings = verifier.verify_cff1_raw(&raw);
    assert!(findings.is_empty(), "{findings:?}");

    let raw = build_cff1(
        &[endchar, endchar],
        &[
            (6, vec![10, -20]),
            (0x0C09, vec![0]),
            (0x0C11, vec![2]),
            (0x0C0C, vec![0]),
        ],
        None,
        None,
    );
    let issues = messages(&verifier.verify_cff1_raw(&raw)).join("\n");
    assert!(
        issues.contains("BlueValues pair [10, -10] is not ascending"),
        "{issues}"
    );
    assert!(
        issues.contains("BlueScale must be positive (got 0)"),
        "{issues}"
    );
    assert!(
        issues.contains("LanguageGroup must be 0 or 1 (got 2)"),
        "{issues}"
    );
    assert!(
        issues.contains("StemSnapH contains non-positive width"),
        "{issues}"
    );
}

#[test]
fn cff1_local_subrs_and_global_subrs_are_followed() {
    let cs = hintmask_endchar();
    // Local subr 0 (bias 107): 0 -> index -107 -> callsubr; subr returns.
    // Charstring pushes -107 (32? -107 => byte 32) then callsubr, endchar.
    let local = cff_index(&[&[11]]);
    let raw = build_cff1(&[&[32, 10, 14], cs], &[], None, Some(&local));
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff1_raw(&raw);
    assert!(findings.is_empty(), "{findings:?}");

    // Global subr call with an empty global subr INDEX: the 0-count INDEX is
    // present, so the call resolves against bias 107 and is out of range.
    let raw = build_cff1(&[&[32, 29, 14], cs], &[], None, None);
    let findings = verifier.verify_cff1_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "global subr index -107 out of range (0 global subrs, bias 107)",
            "CFF glyph[0]@0x0001"
        )]
    );
}

#[test]
fn cff2_accepts_well_formed_hintmask_and_reports_truncation() {
    let cs = hintmask_endchar();
    let raw = build_cff2(&[cs, cs], None, None);
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff2_raw(&raw);
    assert!(findings.is_empty(), "{findings:?}");

    let raw = build_cff2(&[&[139, 203, 1, 19], cs], None, None);
    let findings = verifier.verify_cff2_raw(&raw);
    assert_eq!(
        triples(&findings),
        [
            (
                Severity::Error,
                "truncated hintmask: needs 1 mask byte(s), got 0",
                "CFF2 glyph[0]@0x0003"
            ),
            (
                Severity::Warning,
                "charstring ends without endchar",
                "CFF2 glyph[0]@0x0004"
            )
        ]
    );
}

#[test]
fn cff2_private_dict_hint_parameters_are_validated() {
    let endchar: &[u8] = &[14];
    let raw = build_cff2(&[endchar, endchar], None, Some(&[(10, vec![0])]));
    let mut verifier = CffHintVerifier::new();
    let findings = verifier.verify_cff2_raw(&raw);
    assert_eq!(
        triples(&findings),
        [(
            Severity::Error,
            "CFF2 FD[0] Private DICT: StdHW must be positive (got 0)",
            "CFF2 FD[0] Private DICT StdHW"
        )]
    );

    // BlueValues are delta-decoded twice for CFF2 (Ruby's PrivateDict already
    // applies the deltas, then the verifier's decode_deltas applies them
    // again); [0, 10, 10, 10] becomes [0, 10, 20, 30] then
    // [0, 10, 30, 60], whose pairs are ascending and therefore valid.
    let raw = build_cff2(
        &[endchar, endchar],
        None,
        Some(&[(6, vec![0, 10, 10, 10]), (10, vec![80])]),
    );
    let findings = verifier.verify_cff2_raw(&raw);
    assert!(findings.is_empty(), "{findings:?}");
}

// ---------------------------------------------------------------------------
// `hinting_bytecode` audit check, registry and profile
// ---------------------------------------------------------------------------

fn sfnt(version: [u8; 4], tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = version.to_vec();
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0u8; 6]);
    let mut off = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend(*tag);
        out.extend(0u32.to_be_bytes());
        out.extend((off as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        off += data.len();
    }
    for (_, data) in tables {
        out.extend(data);
    }
    out
}

fn head(loca_format: i16) -> Vec<u8> {
    let mut d = vec![0u8; 54];
    d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    d[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    d[18..20].copy_from_slice(&1000u16.to_be_bytes());
    d[50..52].copy_from_slice(&loca_format.to_be_bytes());
    d
}

fn maxp_truetype(num_glyphs: u16) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend(0x0001_0000u32.to_be_bytes());
    d.extend(num_glyphs.to_be_bytes());
    let fields = [
        0u16, // maxPoints
        0,    // maxContours
        0,    // maxCompositePoints
        0,    // maxCompositeContours
        1,    // maxZones
        0,    // maxTwilightPoints
        0,    // maxStorage
        1,    // maxFunctionDefs
        1,    // maxInstructionDefs
        16,   // maxStackElements
        20,   // maxSizeOfInstructions
        0,    // maxComponentElements
        0,    // maxComponentDepth
    ];
    for field in fields {
        d.extend(field.to_be_bytes());
    }
    d
}

/// A two-glyph TrueType font: an empty `.notdef` and a one-point glyph with
/// the given instruction stream.
fn truetype_with_instructions(instructions: &[u8]) -> Vec<u8> {
    let mut glyph = Vec::new();
    glyph.extend(1i16.to_be_bytes());
    for value in [0i16, 0, 100, 100] {
        glyph.extend(value.to_be_bytes());
    }
    glyph.extend(0u16.to_be_bytes()); // endPtsOfContours[0]
    glyph.extend((instructions.len() as u16).to_be_bytes());
    glyph.extend_from_slice(instructions);
    glyph.extend([0x07u8, 0, 0]); // one on-curve point, short x/y deltas
    while glyph.len() % 4 != 0 {
        glyph.push(0);
    }
    let glyph_len = glyph.len() as u16;
    let mut loca = Vec::new();
    loca.extend(0u16.to_be_bytes());
    loca.extend(0u16.to_be_bytes());
    loca.extend((glyph_len / 2).to_be_bytes());
    sfnt(
        [0, 1, 0, 0],
        &[
            (b"head", head(0)),
            (b"maxp", maxp_truetype(2)),
            (b"loca", loca),
            (b"glyf", glyph),
        ],
    )
}

#[test]
fn hinting_bytecode_check_and_profile_are_registered() {
    assert!(check_by_code("hinting_bytecode").is_some());
    assert!(fontisan::validation::is_profile("hint_bytecode"));
    assert!(
        fontisan::validation::profile_names()
            .unwrap()
            .contains(&"hint_bytecode")
    );

    let profile = fontisan::validation::profile("hint_bytecode").unwrap();
    assert_eq!(profile.name, "hint_bytecode");
    assert_eq!(profile.requirements.len(), 1);
    let req = &profile.requirements[0];
    assert_eq!(req.id, "hinting_bytecode");
    assert_eq!(
        req.kind,
        RequirementKind::Check {
            check: "hinting_bytecode".to_string()
        }
    );
}

#[test]
fn hinting_bytecode_check_reports_glyph_stack_underflow() {
    let bytes = truetype_with_instructions(&[0x21]); // POP on an empty stack
    let font = Font::from_bytes(&bytes).unwrap();
    let issues = fontisan::validation::validate(&font, "hint_bytecode").unwrap();
    assert!(!issues.is_empty());
    assert!(issues.iter().all(|i| i.category == "hinting_bytecode"));
    assert!(
        issues.iter().any(|i| i.message
            == "stack underflow at POP: needs 1 operand(s), stack has 0"
            && i.severity == Severity::Error),
        "{issues:?}"
    );
}

#[test]
fn hinting_bytecode_check_passes_a_balanced_glyph_program() {
    let bytes = truetype_with_instructions(&[0xB0, 0x01, 0x21]); // PUSHB 1; POP
    let font = Font::from_bytes(&bytes).unwrap();
    let issues = fontisan::validation::validate(&font, "hint_bytecode").unwrap();
    assert!(
        issues.iter().all(|i| i.severity != Severity::Error),
        "{issues:?}"
    );
}

#[test]
fn hinting_bytecode_check_reports_cff_hintmask_issues() {
    let cs = hintmask_endchar();
    let cff = build_cff1(&[&[139, 203, 1, 19], cs], &[], None, None);
    let bytes = sfnt(
        *b"OTTO",
        &[
            (b"head", head(0)),
            (b"maxp", maxp_truetype(2)),
            (b"CFF ", cff),
        ],
    );
    let font = Font::from_bytes(&bytes).unwrap();
    let issues = fontisan::validation::validate(&font, "hint_bytecode").unwrap();
    assert!(
        issues.iter().any(|i| i.category == "hinting_bytecode"
            && i.message
                .contains("truncated hintmask: needs 1 mask byte(s), got 0")),
        "{issues:?}"
    );
}
