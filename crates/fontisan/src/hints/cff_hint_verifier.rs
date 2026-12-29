//! Bounded validator for CFF1/CFF2 hint data and hint operators.
//!
//! Port of the Ruby reference (`Fontisan::Hints::CffHintVerifier`): checks
//! Private DICT hint parameters (BlueValues/OtherBlues/StdHW/StdVW/StemSnapH/V/
//! BlueScale/...) and walks every CharString/Subr checking stem operators,
//! implicit vstem before hintmask/cntrmask, mask byte length and truncation,
//! subroutine bounds/recursion, operand stack limits, and malformed operators.
//! Traversal is capped by step, depth and finding limits so hostile input
//! cannot hang the check.

use crate::audit::Severity;
use crate::hints::bytecode_verifier::Finding;
use crate::sfnt::cff::{CffNumber, CffPrivateDict, CffPrivateSource};
use crate::sfnt::{Cff, CffValue, Font, cff2_hint_data};
use std::collections::HashSet;

pub const MAX_STACK_CFF1: usize = 48;
pub const MAX_STACK_CFF2: usize = 513;
pub const MAX_SUBR_DEPTH: usize = 16;
pub const MAX_STEPS: usize = 8000;
pub const MAX_FINDINGS: usize = 500;
pub const MAX_STEMS: usize = 96;

/// Bounds for the CFF hint verifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CffHintLimits {
    pub steps: usize,
    pub subr_depth: usize,
    pub findings: usize,
}

impl Default for CffHintLimits {
    fn default() -> Self {
        Self {
            steps: MAX_STEPS,
            subr_depth: MAX_SUBR_DEPTH,
            findings: MAX_FINDINGS,
        }
    }
}

/// A verifier error that Ruby raises out of a verification scope; the scope's
/// `rescue` turns it into a structured finding carrying the Ruby class name.
#[derive(Clone, Debug)]
struct VErr {
    class: String,
    message: String,
}

impl VErr {
    fn new(class: &str, message: impl Into<String>) -> Self {
        Self {
            class: class.to_string(),
            message: message.into(),
        }
    }

    fn corrupted(message: impl Into<String>) -> Self {
        Self::new("Fontisan::CorruptedTableError", message)
    }

    fn argument(message: impl Into<String>) -> Self {
        Self::new("ArgumentError", message)
    }

    fn from_sfnt(e: crate::sfnt::Error) -> Self {
        Self::new(e.class.ruby_name(), e.message)
    }
}

/// Bounded CFF1/CFF2 hint verifier.
#[derive(Clone, Debug)]
pub struct CffHintVerifier {
    limits: CffHintLimits,
    findings: Vec<Finding>,
    finding_keys: HashSet<(Severity, String, String)>,
}

impl Default for CffHintVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl CffHintVerifier {
    pub fn new() -> Self {
        Self::with_limits(CffHintLimits::default())
    }

    pub fn with_limits(limits: CffHintLimits) -> Self {
        Self {
            limits,
            findings: Vec::new(),
            finding_keys: HashSet::new(),
        }
    }

    /// Verify the hinting data of a loaded font's CFF or CFF2 table
    /// (`verify_font`).
    pub fn verify_font(&mut self, font: &Font<'_>) -> Vec<Finding> {
        self.findings.clear();
        self.finding_keys.clear();
        if font.has_table("CFF ") {
            if let Some(raw) = font.table_data("CFF ") {
                if !raw.is_empty() {
                    self.verify_cff1(raw);
                }
            }
        }
        if font.has_table("CFF2") {
            if let Some(raw) = font.table_data("CFF2") {
                if !raw.is_empty() {
                    self.verify_cff2(raw);
                }
            }
        }
        self.findings.clone()
    }

    /// Verify a raw CFF1 table (`verify_cff1` entry point).
    pub fn verify_cff1_raw(&mut self, raw: &[u8]) -> Vec<Finding> {
        self.findings.clear();
        self.finding_keys.clear();
        self.verify_cff1(raw);
        self.findings.clone()
    }

    /// Verify a raw CFF2 table (`verify_cff2` entry point).
    pub fn verify_cff2_raw(&mut self, raw: &[u8]) -> Vec<Finding> {
        self.findings.clear();
        self.finding_keys.clear();
        self.verify_cff2(raw);
        self.findings.clone()
    }

    // ------------------------------------------------------------------
    // Findings
    // ------------------------------------------------------------------

    fn add_finding(&mut self, severity: Severity, message: String, location: String) {
        let key = (severity, message.clone(), location.clone());
        if self.finding_keys.contains(&key) {
            return;
        }
        if self.findings.len() >= self.limits.findings {
            return;
        }
        self.finding_keys.insert(key);
        self.findings.push(Finding {
            severity,
            message,
            location,
        });
    }

    // ------------------------------------------------------------------
    // CFF1 entry
    // ------------------------------------------------------------------

    fn verify_cff1(&mut self, raw: &[u8]) {
        match self.verify_cff1_inner(raw) {
            Ok(()) => {}
            Err(e) => self.add_finding(
                Severity::Error,
                format!("CFF table could not be verified: {}: {}", e.class, e.message),
                "CFF".to_string(),
            ),
        }
    }

    fn verify_cff1_inner(&mut self, raw: &[u8]) -> Result<(), VErr> {
        let cff = Cff::parse(raw).map_err(VErr::from_sfnt)?;
        self.validate_cff1_private_dicts(&cff);

        let global_subr_refs: Vec<&[u8]> = cff
            .global_subr_index()
            .iter()
            .map(Vec::as_slice)
            .collect();
        let charstrings = cff.charstrings_index(0).map_err(VErr::from_sfnt)?;
        let Some(charstrings) = charstrings else {
            self.add_finding(
                Severity::Error,
                "CFF table has no CharStrings INDEX".to_string(),
                "CFF".to_string(),
            );
            return Ok(());
        };

        let sources = cff_sources(&cff)?;
        for (gid, bytes) in charstrings.iter().enumerate() {
            if bytes.is_empty() {
                continue;
            }
            let label = format!("CFF glyph[{gid}]");
            let local = match &sources {
                CffSources::Cid { fds, fd_select } => {
                    let fd_idx = fd_select.get(gid).copied().unwrap_or(0) as usize;
                    let chosen = fds.get(fd_idx).or_else(|| fds.first());
                    chosen
                        .and_then(|source| source.as_ref())
                        .and_then(|source| source.local_subrs.as_deref())
                }
                CffSources::Single(source) => source
                    .as_ref()
                    .and_then(|source| source.local_subrs.as_deref()),
            };
            self.verify_charstring(
                bytes,
                &label,
                false,
                local,
                Some(global_subr_refs.as_slice()),
                0,
            );
        }
        Ok(())
    }

    fn validate_cff1_private_dicts(&mut self, cff: &Cff) {
        if let Err(e) = self.validate_cff1_private_dicts_inner(cff) {
            self.add_finding(
                Severity::Error,
                format!(
                    "CFF Private DICT could not be parsed: {}: {}",
                    e.class, e.message
                ),
                "CFF Private DICT".to_string(),
            );
        }
    }

    fn validate_cff1_private_dicts_inner(&mut self, cff: &Cff) -> Result<(), VErr> {
        if cff.is_cid(0) {
            let fds = cff.font_dicts(0).map_err(VErr::from_sfnt)?;
            for (idx, fd) in fds.iter().enumerate() {
                let source = cff.private_source(fd.get(18)).map_err(VErr::from_sfnt)?;
                if let Some(source) = source {
                    let label = format!("CFF FD[{idx}] Private DICT");
                    self.validate_private_dict(&source.private, &label);
                }
            }
        } else {
            let info = cff.top_dicts().get(0).and_then(|top| top.get(18));
            let source = cff.private_source(info).map_err(VErr::from_sfnt)?;
            if let Some(source) = source {
                self.validate_private_dict(&source.private, "CFF Private DICT");
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // CFF2 entry
    // ------------------------------------------------------------------

    fn verify_cff2(&mut self, raw: &[u8]) {
        match self.verify_cff2_inner(raw) {
            Ok(()) => {}
            Err(e) => self.add_finding(
                Severity::Error,
                format!(
                    "CFF2 table could not be verified: {}: {}",
                    e.class, e.message
                ),
                "CFF2".to_string(),
            ),
        }
    }

    fn verify_cff2_inner(&mut self, raw: &[u8]) -> Result<(), VErr> {
        let data = cff2_hint_data(raw).map_err(VErr::from_sfnt)?;
        let sources = data.private_sources();
        for (idx, source) in sources.iter().enumerate() {
            if let Some(private) = &source.private {
                let label = format!("CFF2 FD[{idx}] Private DICT");
                self.validate_private_dict(private, &label);
            }
        }
        let Some(charstrings) = data.charstrings.clone() else {
            self.add_finding(
                Severity::Error,
                "CFF2 table has no CharStrings INDEX".to_string(),
                "CFF2".to_string(),
            );
            return Ok(());
        };
        let region_count = data.region_axis_count();
        let global_subrs = data.global_subrs.clone();
        for (gid, bytes) in charstrings.iter().enumerate() {
            if bytes.is_empty() {
                continue;
            }
            let label = format!("CFF2 glyph[{gid}]");
            let fd = data
                .fd_select
                .as_ref()
                .map_or(0, |select| select.get(gid).copied().unwrap_or(0) as usize);
            let source = sources.get(fd).or_else(|| sources.first());
            let local = source.and_then(|s| s.local_subrs.as_deref());
            self.verify_charstring(
                bytes,
                &label,
                true,
                local,
                Some(global_subrs.as_slice()),
                region_count,
            );
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Private DICT hint parameter validation
    // ------------------------------------------------------------------

    fn validate_private_dict(&mut self, priv_dict: &CffPrivateDict, label: &str) {
        self.check_pairs(
            decode_deltas(priv_dict.get(6)),
            label,
            "BlueValues",
            14,
        );
        self.check_pairs(
            decode_deltas(priv_dict.get(7)),
            label,
            "OtherBlues",
            10,
        );
        self.check_pairs(
            decode_deltas(priv_dict.get(8)),
            label,
            "FamilyBlues",
            14,
        );
        self.check_pairs(
            decode_deltas(priv_dict.get(9)),
            label,
            "FamilyOtherBlues",
            10,
        );
        self.check_stem_snaps(decode_deltas(priv_dict.get(0x0C0C)), label, "StemSnapH");
        self.check_stem_snaps(decode_deltas(priv_dict.get(0x0C0D)), label, "StemSnapV");
        self.check_positive_scalar(priv_dict.get(10), label, "StdHW");
        self.check_positive_scalar(priv_dict.get(11), label, "StdVW");
        self.check_blue_scale(priv_dict.get(0x0C09), label);
        self.check_non_negative(priv_dict.get(0x0C0A), label, "BlueShift");
        self.check_non_negative(priv_dict.get(0x0C0B), label, "BlueFuzz");
        self.check_language_group(priv_dict.get(0x0C11), label);
        self.check_force_bold(priv_dict.get(0x0C0E), label);
        if let Some(CffValue::Scalar(n)) = priv_dict.get(19) {
            if n.as_f64() < 0.0 {
                self.add_finding(
                    Severity::Error,
                    format!("{label}: Subrs offset is negative ({})", n.ruby_to_s()),
                    format!("{label} subrs"),
                );
            }
        }
    }

    fn check_pairs(&mut self, values: Option<Vec<CffNumber>>, label: &str, name: &str, max: usize) {
        let Some(values) = values else {
            return;
        };
        let loc = format!("{label} {name}");
        if values.len() % 2 != 0 {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: {name} has odd length {} (must be pairs)",
                    values.len()
                ),
                loc.clone(),
            );
        }
        if values.len() > max {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: {name} has {} entries (maximum {max})",
                    values.len()
                ),
                loc.clone(),
            );
        }
        for pair in values.chunks(2) {
            if pair.len() == 2 && pair[0].as_f64() > pair[1].as_f64() {
                self.add_finding(
                    Severity::Error,
                    format!(
                        "{label}: {name} pair [{}, {}] is not ascending",
                        pair[0].ruby_to_s(),
                        pair[1].ruby_to_s()
                    ),
                    loc.clone(),
                );
            }
        }
    }

    fn check_stem_snaps(&mut self, values: Option<Vec<CffNumber>>, label: &str, name: &str) {
        let Some(values) = values else {
            return;
        };
        let loc = format!("{label} {name}");
        if values.len() > 12 {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: {name} has {} entries (maximum 12)",
                    values.len()
                ),
                loc.clone(),
            );
        }
        if values.iter().any(|v| v.as_f64() <= 0.0) {
            self.add_finding(
                Severity::Error,
                format!("{label}: {name} contains non-positive width"),
                loc,
            );
        }
    }

    fn check_positive_scalar(&mut self, value: Option<&CffValue>, label: &str, name: &str) {
        let Some(value) = value else {
            return;
        };
        if matches!(value, CffValue::Scalar(n) if n.as_f64() > 0.0) {
            return;
        }
        self.add_finding(
            Severity::Error,
            format!(
                "{label}: {name} must be positive (got {})",
                value.ruby_inspect()
            ),
            format!("{label} {name}"),
        );
    }

    fn check_blue_scale(&mut self, value: Option<&CffValue>, label: &str) {
        let Some(value) = value else {
            return;
        };
        let Some(n) = value.scalar().filter(|n| n.as_f64() > 0.0) else {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: BlueScale must be positive (got {})",
                    value.ruby_inspect()
                ),
                format!("{label} BlueScale"),
            );
            return;
        };
        if n.as_f64() > 1.0 {
            self.add_finding(
                Severity::Warning,
                format!("{label}: BlueScale {} exceeds 1.0", n.ruby_to_s()),
                format!("{label} BlueScale"),
            );
        }
    }

    fn check_non_negative(&mut self, value: Option<&CffValue>, label: &str, name: &str) {
        let Some(value) = value else {
            return;
        };
        if matches!(value, CffValue::Scalar(n) if n.as_f64() >= 0.0) {
            return;
        }
        self.add_finding(
            Severity::Error,
            format!(
                "{label}: {name} must be non-negative (got {})",
                value.ruby_inspect()
            ),
            format!("{label} {name}"),
        );
    }

    fn check_language_group(&mut self, value: Option<&CffValue>, label: &str) {
        let Some(value) = value else {
            return;
        };
        let ok = matches!(value, CffValue::Scalar(n) if n.as_f64() == 0.0 || n.as_f64() == 1.0);
        if !ok {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: LanguageGroup must be 0 or 1 (got {})",
                    value.ruby_inspect()
                ),
                format!("{label} LanguageGroup"),
            );
        }
    }

    fn check_force_bold(&mut self, value: Option<&CffValue>, label: &str) {
        let Some(value) = value else {
            return;
        };
        let ok = matches!(value, CffValue::Scalar(n) if n.as_f64() == 0.0 || n.as_f64() == 1.0);
        if !ok {
            self.add_finding(
                Severity::Error,
                format!(
                    "{label}: ForceBold must be 0 or 1 (got {})",
                    value.ruby_inspect()
                ),
                format!("{label} ForceBold"),
            );
        }
    }

    // ------------------------------------------------------------------
    // CharString traversal
    // ------------------------------------------------------------------

    fn verify_charstring<'a>(
        &mut self,
        bytes: &'a [u8],
        label: &str,
        cff2: bool,
        local_subrs: Option<&'a [&'a [u8]]>,
        global_subrs: Option<&'a [&'a [u8]]>,
        region_count: usize,
    ) {
        let max_stack = if cff2 {
            MAX_STACK_CFF2
        } else {
            MAX_STACK_CFF1
        };
        let mut state = RunState {
            stack: Vec::new(),
            stems: 0,
            width_seen: cff2,
            steps: 0,
            done: false,
            label: label.to_string(),
            cff2,
            region_count,
        };
        let mut frames = vec![Frame {
            bytes,
            pos: 0,
            kind: FrameKind::Charstring,
            index: 0,
            active_key: None,
        }];
        if let Err(e) = self.run_frames(
            &mut frames,
            &mut state,
            max_stack,
            local_subrs,
            global_subrs,
        ) {
            self.add_finding(
                Severity::Error,
                format!("{label} could not be verified: {}: {}", e.class, e.message),
                label.to_string(),
            );
        }
    }

    fn location(&self, state: &RunState, frame: &Frame<'_>, pos: Option<usize>) -> String {
        let offset = pos.unwrap_or(frame.pos);
        if frame.kind == FrameKind::Subr {
            format!("{} subr{}@0x{offset:04X}", state.label, frame.index)
        } else {
            format!("{}@0x{offset:04X}", state.label)
        }
    }

    fn run_frames<'a>(
        &mut self,
        frames: &mut Vec<Frame<'a>>,
        state: &mut RunState,
        max_stack: usize,
        local_subrs: Option<&'a [&'a [u8]]>,
        global_subrs: Option<&'a [&'a [u8]]>,
    ) -> Result<(), VErr> {
        while !frames.is_empty() && !state.done {
            let frame_idx = frames.len() - 1;
            if frames[frame_idx].pos >= frames[frame_idx].bytes.len() {
                if frames[frame_idx].kind == FrameKind::Subr {
                    let index = frames[frame_idx].index;
                    let loc = self.location(state, &frames[frame_idx], None);
                    self.add_finding(
                        Severity::Error,
                        format!("subroutine {index} fell off end without return"),
                        loc,
                    );
                    frames.pop();
                    continue;
                }
                let loc = self.location(state, &frames[frame_idx], None);
                self.add_finding(
                    Severity::Warning,
                    "charstring ends without endchar".to_string(),
                    loc,
                );
                break;
            }

            state.steps += 1;
            if state.steps > self.limits.steps {
                let loc = self.location(state, &frames[frame_idx], None);
                self.add_finding(
                    Severity::Warning,
                    format!(
                        "charstring analysis step limit ({}) reached",
                        self.limits.steps
                    ),
                    loc,
                );
                break;
            }

            let start_pos = frames[frame_idx].pos;
            let byte = frames[frame_idx].bytes[start_pos];
            if type2_number_byte(byte) {
                let Some((value, consumed)) = read_number(frames[frame_idx].bytes, start_pos)
                else {
                    let loc = self.location(state, &frames[frame_idx], None);
                    self.add_finding(
                        Severity::Error,
                        "truncated number in charstring".to_string(),
                        loc,
                    );
                    break;
                };
                frames[frame_idx].pos += consumed;
                state.stack.push(value);
                if state.stack.len() > max_stack {
                    let loc = self.location(state, &frames[frame_idx], Some(start_pos));
                    self.add_finding(
                        Severity::Error,
                        format!("operand stack exceeds {max_stack} entries"),
                        loc,
                    );
                    let drop = state.stack.len() - max_stack;
                    state.stack.drain(0..drop);
                }
                continue;
            }

            frames[frame_idx].pos += 1;
            let opcode = byte;
            if opcode == 12 {
                let second = frames[frame_idx].bytes.get(frames[frame_idx].pos).copied();
                let Some(second) = second else {
                    let loc = self.location(state, &frames[frame_idx], Some(start_pos));
                    self.add_finding(
                        Severity::Error,
                        "truncated escaped charstring operator".to_string(),
                        loc,
                    );
                    break;
                };
                frames[frame_idx].pos += 1;
                let frame = frames[frame_idx].clone();
                self.handle_escape(state, &frame, second, start_pos)?;
                continue;
            }

            self.handle_main_operator(
                state,
                frames,
                frame_idx,
                opcode,
                max_stack,
                start_pos,
                local_subrs,
                global_subrs,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_main_operator<'a>(
        &mut self,
        state: &mut RunState,
        frames: &mut Vec<Frame<'a>>,
        frame_idx: usize,
        opcode: u8,
        max_stack: usize,
        start_pos: usize,
        local_subrs: Option<&'a [&'a [u8]]>,
        global_subrs: Option<&'a [&'a [u8]]>,
    ) -> Result<(), VErr> {
        let frame = frames[frame_idx].clone();
        match opcode {
            1 | 3 | 18 | 23 => self.handle_stem_operator(state, &frame, opcode, start_pos),
            19 | 20 => {
                self.handle_mask_operator(state, &mut frames[frame_idx], opcode, start_pos);
            }
            10 | 29 => {
                self.handle_subr_call(
                    state,
                    frames,
                    &frame,
                    opcode,
                    start_pos,
                    local_subrs,
                    global_subrs,
                )?;
            }
            11 => {
                if frames.len() == 1 {
                    let loc = self.location(state, &frame, Some(start_pos));
                    self.add_finding(
                        Severity::Error,
                        "return outside subroutine".to_string(),
                        loc,
                    );
                    state.done = true;
                } else {
                    frames.pop();
                }
            }
            14 => self.finish_charstring(state, &frame, start_pos),
            4 | 21 | 22 => self.handle_moveto(state, &frame, opcode, start_pos),
            5 | 6 | 7 | 8 | 24 | 25 | 26 | 27 | 30 | 31 => state.stack.clear(),
            15 => {
                if state.cff2 {
                    self.handle_vsindex(state, &frame, start_pos);
                }
            }
            16 => {
                if state.cff2 {
                    self.handle_blend(state, &frame, start_pos);
                }
            }
            _ => {
                let loc = self.location(state, &frame, Some(start_pos));
                self.add_finding(
                    Severity::Error,
                    format!("unknown charstring operator {opcode}"),
                    loc,
                );
                state.stack.clear();
            }
        }
        Ok(())
    }

    fn handle_stem_operator(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        opcode: u8,
        start_pos: usize,
    ) {
        let args = self.consume_stem_operands(state, frame, opcode, start_pos);
        if args >= 2 {
            state.stems += args / 2;
        }
        if state.stems > MAX_STEMS {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "stem hint count {} exceeds CFF maximum {MAX_STEMS}",
                    state.stems
                ),
                loc,
            );
        }
    }

    fn consume_stem_operands(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        opcode: u8,
        start_pos: usize,
    ) -> usize {
        let mut count = state.stack.len();
        state.stack.clear();
        if !state.width_seen && count % 2 == 1 {
            state.width_seen = true;
            count -= 1;
        } else if !state.width_seen {
            state.width_seen = true;
        }
        state.width_seen = true;
        if count % 2 != 0 {
            let name = stem_name(opcode);
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "stem operator {name} has {count} coordinate operand(s) (must be pairs)"
                ),
                loc,
            );
            return 0;
        }
        count
    }

    fn handle_mask_operator(
        &mut self,
        state: &mut RunState,
        frame: &mut Frame<'_>,
        opcode: u8,
        start_pos: usize,
    ) {
        if state.stack.is_empty() {
            state.width_seen = true;
        } else {
            let snapshot = frame.clone();
            let count = self.consume_stem_operands(state, &snapshot, opcode, start_pos);
            if count >= 2 {
                state.stems += count / 2;
            }
            if state.stems > MAX_STEMS {
                let loc = self.location(state, &snapshot, Some(start_pos));
                self.add_finding(
                    Severity::Error,
                    format!(
                        "stem hint count {} exceeds CFF maximum {MAX_STEMS}",
                        state.stems
                    ),
                    loc,
                );
            }
        }
        let name = if opcode == 19 { "hintmask" } else { "cntrmask" };
        if state.stems == 0 {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("{name} used with no stem hints"),
                loc,
            );
            return;
        }
        let mask_bytes = (state.stems + 7) / 8;
        if frame.pos + mask_bytes > frame.bytes.len() {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "truncated {name}: needs {mask_bytes} mask byte(s), got {}",
                    frame.bytes.len() - frame.pos
                ),
                loc,
            );
            frame.pos = frame.bytes.len();
            return;
        }
        frame.pos += mask_bytes;
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_subr_call<'a>(
        &mut self,
        state: &mut RunState,
        frames: &mut Vec<Frame<'a>>,
        frame: &Frame<'a>,
        opcode: u8,
        start_pos: usize,
        local_subrs: Option<&'a [&'a [u8]]>,
        global_subrs: Option<&'a [&'a [u8]]>,
    ) -> Result<(), VErr> {
        let index = state.stack.pop();
        let kind = if opcode == 10 {
            SubrKind::Local
        } else {
            SubrKind::Global
        };
        let kind_name = kind.as_str();
        let subrs = if kind == SubrKind::Local {
            local_subrs
        } else {
            global_subrs
        };
        let Some(index) = index.and_then(|v| match v {
            T2Value::Int(i) => Some(i),
            _ => None,
        }) else {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Warning,
                format!("{kind_name} subr index is not statically known"),
                loc,
            );
            state.stack.clear();
            return Ok(());
        };
        let Some(subrs) = subrs else {
            let call = if kind == SubrKind::Local {
                "callsubr"
            } else {
                "callgsubr"
            };
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("{call} used but {kind_name} subrs are missing"),
                loc,
            );
            state.stack.clear();
            return Ok(());
        };
        let bias = subr_bias(subrs.len());
        let resolved = i128::from(index) + i128::from(bias);
        if resolved < 0 || resolved >= subrs.len() as i128 {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "{kind_name} subr index {index} out of range ({} {kind_name} subrs, bias {bias})",
                    subrs.len()
                ),
                loc,
            );
            state.stack.clear();
            return Ok(());
        }
        if frames.len() > self.limits.subr_depth {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "subroutine call depth limit ({}) exceeded",
                    self.limits.subr_depth
                ),
                loc,
            );
            state.done = true;
            return Ok(());
        }
        let resolved = resolved as usize;
        let key = (kind, resolved);
        if frames.iter().any(|f| f.active_key == Some(key)) {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("recursive subroutine call to {kind_name} subr {resolved}"),
                loc,
            );
            state.done = true;
            return Ok(());
        }
        let data = subrs[resolved];
        if data.is_empty() {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("{kind_name} subr {resolved} is empty or unreadable"),
                loc,
            );
            state.stack.clear();
            return Ok(());
        }
        frames.push(Frame {
            bytes: data,
            pos: 0,
            kind: FrameKind::Subr,
            index: resolved,
            active_key: Some(key),
        });
        Ok(())
    }

    fn handle_moveto(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        opcode: u8,
        start_pos: usize,
    ) {
        let count = state.stack.len();
        state.stack.clear();
        let valid = match opcode {
            4 | 22 => count == 1 || (count == 2 && !state.width_seen),
            _ => count == 2 || (count == 3 && !state.width_seen),
        };
        if !valid {
            let name = match opcode {
                4 => "vmoveto",
                21 => "rmoveto",
                _ => "hmoveto",
            };
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("{name} has unexpected operand count {count}"),
                loc,
            );
        }
        state.width_seen = true;
    }

    fn finish_charstring(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        start_pos: usize,
    ) {
        let count = state.stack.len();
        state.stack.clear();
        if state.cff2 {
            if count > 0 {
                let loc = self.location(state, frame, Some(start_pos));
                self.add_finding(
                    Severity::Error,
                    format!("CFF2 endchar has {count} unexpected operand(s)"),
                    loc,
                );
            }
        } else if count > 5 || count == 2 || count == 3 {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("endchar has unexpected operand count {count}"),
                loc,
            );
        }
        state.done = true;
    }

    fn handle_vsindex(&mut self, state: &mut RunState, frame: &Frame<'_>, start_pos: usize) {
        let arg = state.stack.pop();
        if matches!(arg, Some(T2Value::Int(v)) if v >= 0) {
            return;
        }
        let loc = self.location(state, frame, Some(start_pos));
        self.add_finding(
            Severity::Error,
            "CFF2 vsindex requires a non-negative integer operand".to_string(),
            loc,
        );
    }

    fn handle_blend(&mut self, state: &mut RunState, frame: &Frame<'_>, start_pos: usize) {
        let count = match state.stack.last().cloned() {
            Some(T2Value::Int(count)) if count > 0 => count,
            _ => {
                let loc = self.location(state, frame, Some(start_pos));
                self.add_finding(
                    Severity::Error,
                    "CFF2 blend requires a positive count as its last operand".to_string(),
                    loc,
                );
                state.stack.clear();
                return;
            }
        };
        let regions = state.region_count as i128;
        let Some(needed) = i128::from(count)
            .checked_mul(regions + 1)
            .and_then(|v| v.checked_add(1))
        else {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                "CFF2 blend operand count overflows".to_string(),
                loc,
            );
            state.stack.clear();
            return;
        };
        if (state.stack.len() as i128) < needed {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "CFF2 blend needs {needed} operand(s), stack has {}",
                    state.stack.len()
                ),
                loc,
            );
            state.stack.clear();
            return;
        }
        let needed = needed as usize;
        let keep = state.stack.len() - needed;
        state.stack.truncate(keep);
        state
            .stack
            .extend(std::iter::repeat_n(T2Value::Unknown, count as usize));
    }

    fn handle_escape(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        second: u8,
        start_pos: usize,
    ) -> Result<(), VErr> {
        let effect: Option<(i64, usize)> = match second {
            3 | 4 | 10 | 11 | 12 | 15 | 24 => Some((-2, 1)),
            5 | 9 | 14 | 21 | 26 | 29 => Some((-1, 1)),
            18 => Some((-1, 0)),
            20 => Some((-2, 0)),
            22 => Some((-4, 1)),
            23 => Some((0, 1)),
            27 => Some((-1, 2)),
            28 => Some((-2, 2)),
            _ => None,
        };
        let Some((pop_count, push_count)) = effect else {
            match second {
                34 => self.check_flex_operands(state, frame, second, 7, start_pos),
                35 => self.check_flex_operands(state, frame, second, 13, start_pos),
                36 => self.check_flex_operands(state, frame, second, 9, start_pos),
                37 => self.check_flex_operands(state, frame, second, 11, start_pos),
                30 => {
                    if state.stack.len() >= 2 {
                        let keep = state.stack.len() - 2;
                        state.stack.truncate(keep);
                    }
                }
                _ => {
                    let loc = self.location(state, frame, Some(start_pos));
                    self.add_finding(
                        Severity::Error,
                        format!("unknown escaped charstring operator 12 {second}"),
                        loc,
                    );
                    state.stack.clear();
                }
            }
            return Ok(());
        };
        if pop_count < 0 {
            // Ruby's reference calls `Array#pop` with the negative stack
            // effect, which raises ArgumentError, rescued by
            // `verify_charstring` into the structured finding below.
            return Err(VErr::argument("negative array size"));
        }
        let pop_count = pop_count as usize;
        if state.stack.len() < pop_count {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!("charstring operator 12 {second} operand underflow"),
                loc,
            );
            state.stack.clear();
            return Ok(());
        }
        let keep = state.stack.len() - pop_count;
        state.stack.truncate(keep);
        for _ in 0..push_count {
            state.stack.push(T2Value::Unknown);
        }
        Ok(())
    }

    fn check_flex_operands(
        &mut self,
        state: &mut RunState,
        frame: &Frame<'_>,
        opcode: u8,
        expected: usize,
        start_pos: usize,
    ) {
        if state.stack.len() < expected {
            let loc = self.location(state, frame, Some(start_pos));
            self.add_finding(
                Severity::Error,
                format!(
                    "flex operator 12 {opcode} needs {expected} operands, got {}",
                    state.stack.len()
                ),
                loc,
            );
        }
        state.stack.clear();
    }
}

// ---------------------------------------------------------------------------
// CFF1 sources
// ---------------------------------------------------------------------------

enum CffSources<'a> {
    Cid {
        fds: Vec<Option<CffPrivateSource<'a>>>,
        fd_select: Vec<u16>,
    },
    Single(Option<CffPrivateSource<'a>>),
}

fn cff_sources<'a>(cff: &'a Cff) -> Result<CffSources<'a>, VErr> {
    if cff.is_cid(0) {
        let fds = cff.font_dicts(0).map_err(VErr::from_sfnt)?;
        let mut sources = Vec::with_capacity(fds.len());
        for fd in &fds {
            sources.push(cff.private_source(fd.get(18)).map_err(VErr::from_sfnt)?);
        }
        let fd_select = cff.fd_select(0).map_err(VErr::from_sfnt)?.unwrap_or_default();
        Ok(CffSources::Cid {
            fds: sources,
            fd_select,
        })
    } else {
        let info = cff.top_dicts().get(0).and_then(|top| top.get(18));
        let source = cff.private_source(info).map_err(VErr::from_sfnt)?;
        Ok(CffSources::Single(source))
    }
}

// ---------------------------------------------------------------------------
// Private DICT delta decoding
// ---------------------------------------------------------------------------

fn num_add(a: CffNumber, b: CffNumber) -> CffNumber {
    match (a, b) {
        (CffNumber::Int(x), CffNumber::Int(y)) => match x.checked_add(y) {
            Some(v) => CffNumber::Int(v),
            None => CffNumber::Real(x as f64 + y as f64),
        },
        _ => CffNumber::Real(a.as_f64() + b.as_f64()),
    }
}

/// BlueValues/OtherBlues/FamilyBlues/FamilyOtherBlues/StemSnapH/V are
/// delta-encoded in CFF Private DICTs: the first operand is absolute and
/// every following operand is a delta from the previous value.
fn decode_deltas(values: Option<&CffValue>) -> Option<Vec<CffNumber>> {
    let values = values?;
    match values {
        CffValue::Scalar(n) => Some(vec![*n]),
        CffValue::Array(items) => {
            let mut total = CffNumber::Int(0);
            let mut out = Vec::with_capacity(items.len());
            for n in items {
                total = num_add(total, *n);
                out.push(total);
            }
            Some(out)
        }
    }
}

// ---------------------------------------------------------------------------
// Type 2 charstring walk
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum T2Value {
    Int(i64),
    Real(f64),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    Charstring,
    Subr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SubrKind {
    Local,
    Global,
}

impl SubrKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Global => "global",
        }
    }
}

#[derive(Clone)]
struct Frame<'a> {
    bytes: &'a [u8],
    pos: usize,
    kind: FrameKind,
    index: usize,
    active_key: Option<(SubrKind, usize)>,
}

struct RunState {
    stack: Vec<T2Value>,
    stems: usize,
    width_seen: bool,
    steps: usize,
    done: bool,
    label: String,
    cff2: bool,
    region_count: usize,
}

fn type2_number_byte(byte: u8) -> bool {
    byte == 28 || byte == 255 || byte >= 32
}

/// Reads one Type 2 number at `pos`; returns `(value, consumed)`.
fn read_number(bytes: &[u8], pos: usize) -> Option<(T2Value, usize)> {
    let byte = *bytes.get(pos)?;
    match byte {
        28 => {
            if pos + 3 > bytes.len() {
                return None;
            }
            let val = i16::from_be_bytes([bytes[pos + 1], bytes[pos + 2]]);
            Some((T2Value::Int(i64::from(val)), 3))
        }
        255 => {
            if pos + 5 > bytes.len() {
                return None;
            }
            let val = i32::from_be_bytes([
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
                bytes[pos + 4],
            ]);
            Some((T2Value::Real(f64::from(val) / 65536.0), 5))
        }
        32..=246 => Some((T2Value::Int(i64::from(byte) - 139), 1)),
        247..=250 => {
            if pos + 2 > bytes.len() {
                return None;
            }
            let next = i64::from(bytes[pos + 1]);
            Some((
                T2Value::Int((i64::from(byte) - 247) * 256 + next + 108),
                2,
            ))
        }
        251..=254 => {
            if pos + 2 > bytes.len() {
                return None;
            }
            let next = i64::from(bytes[pos + 1]);
            Some((
                T2Value::Int(-((i64::from(byte) - 251) * 256) - next - 108),
                2,
            ))
        }
        _ => None,
    }
}

fn stem_name(opcode: u8) -> &'static str {
    match opcode {
        1 => "hstem",
        3 => "vstem",
        18 => "hstemhm",
        23 => "vstemhm",
        _ => "?",
    }
}

fn subr_bias(count: usize) -> i64 {
    if count < 1240 {
        107
    } else if count < 33_900 {
        1131
    } else {
        32_768
    }
}
