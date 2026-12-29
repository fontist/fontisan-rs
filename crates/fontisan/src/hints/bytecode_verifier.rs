//! Bounded static verifier for TrueType hinting bytecode.
//!
//! Port of the Ruby reference (`Fontisan::Hints::BytecodeVerifier`):
//! decodes `fpgm`, `prep` and per-glyph instruction streams, validates
//! opcode/operand encodings, follows control flow within instruction
//! boundaries, checks FDEF/IDEF/function usage, CVT indices and abstract
//! stack depth against `maxp.maxStackElements`.
//!
//! Execution is never unbounded: every entry point runs against an
//! instruction/step cap, a call-depth cap and a LOOPCALL bound. A program
//! that exceeds a cap produces a structured finding and stops; malformed
//! data produces findings instead of panicking or hanging.

use crate::audit::Severity;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

/// One structured verification issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
    pub location: String,
}

pub const MAX_STEPS: usize = 20_000;
pub const MAX_CALL_DEPTH: usize = 32;
pub const MAX_LOOPCALL: usize = 1024;
const MAX_FINDINGS: usize = 500;

/// Execution bounds. The defaults match the Ruby reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BytecodeLimits {
    pub steps: usize,
    pub call_depth: usize,
    pub loopcall: usize,
}

impl Default for BytecodeLimits {
    fn default() -> Self {
        Self {
            steps: MAX_STEPS,
            call_depth: MAX_CALL_DEPTH,
            loopcall: MAX_LOOPCALL,
        }
    }
}

/// Parameters for [`BytecodeVerifier`]. `None` disables a `maxp` limit,
/// matching the Ruby verifier's nil arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BytecodeVerifierOptions {
    pub max_stack: Option<i64>,
    pub cvt_count: usize,
    pub max_zones: Option<i64>,
    pub max_function_defs: Option<i64>,
    pub max_instruction_defs: Option<i64>,
    pub axis_count: usize,
    pub limits: BytecodeLimits,
}

impl Default for BytecodeVerifierOptions {
    fn default() -> Self {
        Self {
            max_stack: None,
            cvt_count: 0,
            max_zones: None,
            max_function_defs: None,
            max_instruction_defs: None,
            axis_count: 0,
            limits: BytecodeLimits::default(),
        }
    }
}

/// TrueType instruction set: `(base opcode, variant count, name, pops, pushes)`.
/// Counts are the fixed operand counts from the instruction set; loop- and
/// delta-dependent instructions are handled specially by the interpreter.
const OPCODE_SPECS: &[(u8, u8, &str, usize, usize)] = &[
    (0x00, 2, "SVTCA", 0, 0),
    (0x02, 2, "SPVTCA", 0, 0),
    (0x04, 2, "SFVTCA", 0, 0),
    (0x06, 2, "SPVTL", 2, 0),
    (0x08, 2, "SFVTL", 2, 0),
    (0x0A, 1, "SPVFS", 2, 0),
    (0x0B, 1, "SFVFS", 2, 0),
    (0x0C, 1, "GPV", 0, 2),
    (0x0D, 1, "GFV", 0, 2),
    (0x0E, 1, "SFVTPV", 0, 0),
    (0x0F, 1, "ISECT", 5, 0),
    (0x10, 1, "SRP0", 1, 0),
    (0x11, 1, "SRP1", 1, 0),
    (0x12, 1, "SRP2", 1, 0),
    (0x13, 1, "SZP0", 1, 0),
    (0x14, 1, "SZP1", 1, 0),
    (0x15, 1, "SZP2", 1, 0),
    (0x16, 1, "SZPS", 1, 0),
    (0x17, 1, "SLOOP", 1, 0),
    (0x18, 1, "RTG", 0, 0),
    (0x19, 1, "RTHG", 0, 0),
    (0x1A, 1, "SMD", 1, 0),
    (0x1B, 1, "ELSE", 0, 0),
    (0x1C, 1, "JMPR", 1, 0),
    (0x1D, 1, "SCVTCI", 1, 0),
    (0x1E, 1, "SSWCI", 1, 0),
    (0x1F, 1, "SSW", 1, 0),
    (0x20, 1, "DUP", 1, 2),
    (0x21, 1, "POP", 1, 0),
    (0x22, 1, "CLEAR", 0, 0),
    (0x23, 1, "SWAP", 2, 2),
    (0x24, 1, "DEPTH", 0, 1),
    (0x25, 1, "CINDEX", 1, 1),
    (0x26, 1, "MINDEX", 1, 0),
    (0x27, 1, "ALIGNPTS", 2, 0),
    (0x29, 1, "UTP", 1, 0),
    (0x2A, 1, "LOOPCALL", 2, 0),
    (0x2B, 1, "CALL", 1, 0),
    (0x2C, 1, "FDEF", 1, 0),
    (0x2D, 1, "ENDF", 0, 0),
    (0x2E, 2, "MDAP", 1, 0),
    (0x30, 2, "IUP", 0, 0),
    (0x32, 2, "SHP", 0, 0),
    (0x34, 2, "SHC", 1, 0),
    (0x36, 2, "SHZ", 1, 0),
    (0x38, 1, "SHPIX", 1, 0),
    (0x39, 1, "IP", 0, 0),
    (0x3A, 2, "MSIRP", 2, 0),
    (0x3C, 1, "ALIGNRP", 0, 0),
    (0x3D, 1, "RTDG", 0, 0),
    (0x3E, 2, "MIAP", 2, 0),
    (0x42, 1, "WS", 2, 0),
    (0x43, 1, "RS", 1, 1),
    (0x44, 1, "WCVTP", 2, 0),
    (0x45, 1, "RCVT", 1, 1),
    (0x46, 2, "GC", 1, 1),
    (0x48, 1, "SCFS", 2, 0),
    (0x49, 2, "MD", 2, 1),
    (0x4B, 1, "MPPEM", 0, 1),
    (0x4C, 1, "MPS", 0, 1),
    (0x4D, 1, "FLIPON", 0, 0),
    (0x4E, 1, "FLIPOFF", 0, 0),
    (0x4F, 1, "DEBUG", 1, 0),
    (0x50, 1, "LT", 2, 1),
    (0x51, 1, "LTEQ", 2, 1),
    (0x52, 1, "GT", 2, 1),
    (0x53, 1, "GTEQ", 2, 1),
    (0x54, 1, "EQ", 2, 1),
    (0x55, 1, "NEQ", 2, 1),
    (0x56, 1, "ODD", 1, 1),
    (0x57, 1, "EVEN", 1, 1),
    (0x58, 1, "IF", 1, 0),
    (0x59, 1, "EIF", 0, 0),
    (0x5A, 1, "AND", 2, 1),
    (0x5B, 1, "OR", 2, 1),
    (0x5C, 1, "NOT", 1, 1),
    (0x5D, 1, "DELTAP1", 1, 0),
    (0x5E, 1, "SDB", 1, 0),
    (0x5F, 1, "SDS", 1, 0),
    (0x60, 1, "ADD", 2, 1),
    (0x61, 1, "SUB", 2, 1),
    (0x62, 1, "DIV", 2, 1),
    (0x63, 1, "MUL", 2, 1),
    (0x64, 1, "ABS", 1, 1),
    (0x65, 1, "NEG", 1, 1),
    (0x66, 1, "FLOOR", 1, 1),
    (0x67, 1, "CEILING", 1, 1),
    (0x68, 4, "ROUND", 1, 1),
    (0x6C, 4, "NROUND", 1, 1),
    (0x70, 1, "WCVTF", 2, 0),
    (0x71, 1, "DELTAP2", 1, 0),
    (0x72, 1, "DELTAP3", 1, 0),
    (0x73, 1, "DELTAC1", 1, 0),
    (0x74, 1, "DELTAC2", 1, 0),
    (0x75, 1, "DELTAC3", 1, 0),
    (0x76, 1, "SROUND", 1, 0),
    (0x77, 1, "S45ROUND", 1, 0),
    (0x78, 1, "JROT", 2, 0),
    (0x79, 1, "JROF", 2, 0),
    (0x7A, 1, "ROFF", 0, 0),
    (0x7C, 1, "RUTG", 0, 0),
    (0x7D, 1, "RDTG", 0, 0),
    (0x7E, 1, "SANGW", 1, 0),
    (0x7F, 1, "AA", 1, 0),
    (0x80, 1, "FLIPPT", 0, 0),
    (0x81, 1, "FLIPRGON", 2, 0),
    (0x82, 1, "FLIPRGOFF", 2, 0),
    (0x85, 1, "SCANCTRL", 1, 0),
    (0x86, 2, "SDPVTL", 2, 0),
    (0x88, 1, "GETINFO", 1, 1),
    (0x89, 1, "IDEF", 1, 0),
    (0x8A, 1, "ROLL", 3, 3),
    (0x8B, 1, "MAX", 2, 1),
    (0x8C, 1, "MIN", 2, 1),
    (0x8D, 1, "SCANTYPE", 1, 0),
    (0x8E, 1, "INSTCTRL", 2, 0),
    (0x91, 1, "GETVARIATION", 0, 0),
    (0xC0, 32, "MDRP", 1, 0),
    (0xE0, 32, "MIRP", 2, 0),
];

static OPCODES: LazyLock<HashMap<u8, (&'static str, usize, usize)>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for &(base, count, name, pops, pushes) in OPCODE_SPECS {
        for i in 0..count {
            map.insert(base + i, (name, pops, pushes));
        }
    }
    map
});

#[derive(Clone, Debug)]
struct Instruction {
    offset: usize,
    byte_length: usize,
    opcode: u8,
    name: Option<String>,
    operands: Vec<i64>,
    pops: usize,
    pushes: usize,
    is_push: bool,
}

impl Instruction {
    fn is_push_instruction(&self) -> bool {
        match self.name.as_deref() {
            Some(n) => {
                n.starts_with("PUSHB") || n.starts_with("PUSHW") || n == "NPUSHB" || n == "NPUSHW"
            }
            None => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProgramKind {
    #[default]
    Fpgm,
    Prep,
    Glyph,
}

#[derive(Clone, Debug, Default)]
struct Region {
    label: String,
    start_idx: isize,
    end_idx: isize,
    indices: Option<BTreeMap<usize, bool>>,
}

impl Region {
    fn include(&self, index: usize) -> bool {
        match &self.indices {
            Some(indices) => indices.contains_key(&index),
            None => index as isize >= self.start_idx && index as isize <= self.end_idx,
        }
    }

    fn indices_list(&self) -> Vec<usize> {
        match &self.indices {
            Some(indices) => indices.keys().copied().collect(),
            None => {
                let mut out = Vec::new();
                if self.start_idx <= self.end_idx {
                    let mut i = self.start_idx.max(0) as usize;
                    let end = self.end_idx;
                    while i as isize <= end {
                        out.push(i);
                        i += 1;
                    }
                }
                out
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct IfMatch {
    else_idx: Option<usize>,
    eif_idx: usize,
}

#[derive(Clone, Debug, Default)]
struct Program {
    name: String,
    kind: ProgramKind,
    instructions: Vec<Instruction>,
    by_offset: HashMap<usize, usize>,
    if_matches: HashMap<usize, IfMatch>,
    else_matches: HashMap<usize, usize>,
    def_end_by_idx: HashMap<usize, usize>,
    regions: Vec<Region>,
}

#[derive(Clone, Debug)]
struct Definition {
    id: i64,
    program: usize,
    start_idx: usize,
    region: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Int(i128),
    Unknown,
}

impl Value {
    fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(v) => Some(*v),
            Self::Unknown => None,
        }
    }

    fn inspect(&self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Unknown => ":unknown".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LoopCount {
    Known(i128),
    Unknown,
}

#[derive(Clone, Debug)]
struct Frame {
    program: usize,
    ip: usize,
    region: usize,
    func_id: Option<i64>,
    remaining: i128,
    unknown_after: bool,
    loopcall: bool,
}

#[derive(Clone, Debug)]
struct State {
    program: usize,
    ip: usize,
    region: usize,
    stack: Option<Vec<Value>>,
    loop_count: LoopCount,
    frames: Vec<Frame>,
    overflow_reported: bool,
    stopped: bool,
    storage: HashMap<i128, Value>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum LoopKey {
    Known(i128),
    Unknown,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct StateKey {
    program: usize,
    ip: usize,
    region_label: String,
    frames: Vec<(usize, usize, i128, Option<i64>, bool)>,
    loop_count: LoopKey,
    stack_key: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Continue,
    Stop,
}

/// Bounded TrueType bytecode verifier.
#[derive(Clone, Debug, Default)]
pub struct BytecodeVerifier {
    options: BytecodeVerifierOptions,
    findings: Vec<Finding>,
    finding_keys: HashSet<(Severity, String, String)>,
    /// Ruby's verifier shares one key set between tuple keys and the
    /// loop/jump dedupe keys; the latter live here.
    extra_keys: HashSet<String>,
    programs: Vec<Program>,
    functions: BTreeMap<i64, Definition>,
    idefs: BTreeMap<u8, Definition>,
}

impl BytecodeVerifier {
    pub fn new(options: BytecodeVerifierOptions) -> Self {
        Self {
            options,
            ..Self::default()
        }
    }

    /// Verify a full set of TrueType hinting programs. `glyphs` holds
    /// `(glyph_id, instruction bytes)` pairs; empty instruction streams are
    /// skipped like the Ruby verifier.
    pub fn verify(
        &mut self,
        fpgm: Option<&[u8]>,
        prep: Option<&[u8]>,
        glyphs: &[(usize, &[u8])],
    ) -> Vec<Finding> {
        self.findings.clear();
        self.finding_keys.clear();
        self.extra_keys.clear();
        self.programs.clear();
        self.functions.clear();
        self.idefs.clear();

        let fpgm_program = fpgm.map(|bytes| self.build_program(bytes, "fpgm", ProgramKind::Fpgm));
        let prep_program = prep.map(|bytes| self.build_program(bytes, "prep", ProgramKind::Prep));
        let glyph_programs: Vec<usize> = glyphs
            .iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .map(|(gid, bytes)| {
                self.build_program(bytes, &format!("glyf[{gid}]"), ProgramKind::Glyph)
            })
            .collect();

        for program in [fpgm_program, prep_program].into_iter().flatten() {
            self.collect_definitions(program);
        }
        for &program in &glyph_programs {
            self.prepare_glyph_program(program);
        }
        self.validate_unknown_opcodes();
        for program in 0..self.programs.len() {
            self.validate_structure(program);
            self.static_jump_checks(program);
        }
        self.validate_maxp_limits();

        if let Some(program) = fpgm_program {
            self.execute_program_entry(program, 0);
        }
        if let Some(program) = prep_program {
            self.execute_program_entry(program, 0);
        }
        for program in glyph_programs {
            self.execute_program_entry(program, 0);
        }

        self.findings.clone()
    }

    // ------------------------------------------------------------------
    // Findings
    // ------------------------------------------------------------------

    fn location(&self, program: &str, offset: usize) -> String {
        format!("{program}@0x{:04X}", offset)
    }

    fn add_finding(&mut self, severity: Severity, message: String, location: String) {
        let key = (severity, message.clone(), location.clone());
        if self.finding_keys.contains(&key) {
            return;
        }
        if self.findings.len() >= MAX_FINDINGS {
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
    // Decoding
    // ------------------------------------------------------------------

    fn build_program(&mut self, bytes: &[u8], name: &str, kind: ProgramKind) -> usize {
        let id = self.programs.len();
        let mut program = Program {
            name: name.to_string(),
            kind,
            ..Program::default()
        };
        self.decode_program(&mut program, bytes);
        self.programs.push(program);
        id
    }

    fn decode_program(&mut self, program: &mut Program, bytes: &[u8]) {
        let len = bytes.len();
        let mut pos = 0usize;
        while pos < len {
            let opcode = bytes[pos];
            let Some(instruction) = self.decode_instruction(bytes, pos, opcode, &program.name)
            else {
                break;
            };
            program.by_offset.insert(instruction.offset, program.instructions.len());
            let step = instruction.byte_length;
            program.instructions.push(instruction);
            pos += step;
        }
    }

    fn decode_instruction(
        &mut self,
        bytes: &[u8],
        pos: usize,
        opcode: u8,
        program_name: &str,
    ) -> Option<Instruction> {
        let loc = self.location(program_name, pos);
        if opcode == 0x40 || opcode == 0x41 {
            return self.decode_npush(bytes, pos, opcode, loc);
        }
        if (0xB0..=0xB7).contains(&opcode) {
            return self.decode_pushb(bytes, pos, opcode, loc);
        }
        if (0xB8..=0xBF).contains(&opcode) {
            return self.decode_pushw(bytes, pos, opcode, loc);
        }
        if let Some(&(name, pops, pushes)) = OPCODES.get(&opcode) {
            Some(Instruction {
                offset: pos,
                byte_length: 1,
                opcode,
                name: Some(name.to_string()),
                operands: Vec::new(),
                pops,
                pushes,
                is_push: false,
            })
        } else {
            Some(Instruction {
                offset: pos,
                byte_length: 1,
                opcode,
                name: None,
                operands: Vec::new(),
                pops: 0,
                pushes: 0,
                is_push: false,
            })
        }
    }

    fn decode_npush(
        &mut self,
        bytes: &[u8],
        pos: usize,
        opcode: u8,
        loc: String,
    ) -> Option<Instruction> {
        let name = if opcode == 0x40 { "NPUSHB" } else { "NPUSHW" };
        if pos + 2 > bytes.len() {
            self.add_finding(
                Severity::Error,
                format!("truncated {name}: missing count byte"),
                loc,
            );
            return None;
        }
        let count = usize::from(bytes[pos + 1]);
        let data_size = if opcode == 0x40 { count } else { count * 2 };
        if pos + 2 + data_size > bytes.len() {
            self.add_finding(
                Severity::Error,
                format!(
                    "truncated {name}: expected {data_size} data byte(s), got {}",
                    bytes.len() - pos - 2
                ),
                loc,
            );
            return None;
        }
        let raw = &bytes[pos + 2..pos + 2 + data_size];
        let values: Vec<i64> = if opcode == 0x40 {
            raw.iter().map(|&b| i64::from(b)).collect()
        } else {
            raw.chunks_exact(2)
                .map(|c| i64::from(i16::from_be_bytes([c[0], c[1]])))
                .collect()
        };
        Some(Instruction {
            offset: pos,
            byte_length: 2 + data_size,
            opcode,
            name: Some(name.to_string()),
            operands: values,
            pops: 0,
            pushes: count,
            is_push: true,
        })
    }

    fn decode_pushb(
        &mut self,
        bytes: &[u8],
        pos: usize,
        opcode: u8,
        loc: String,
    ) -> Option<Instruction> {
        let count = usize::from(opcode) - 0xB0 + 1;
        if pos + 1 + count > bytes.len() {
            self.add_finding(
                Severity::Error,
                format!(
                    "truncated PUSHB[{}]: expected {count} data byte(s), got {}",
                    count - 1,
                    bytes.len() - pos - 1
                ),
                loc,
            );
            return None;
        }
        let values: Vec<i64> = bytes[pos + 1..pos + 1 + count]
            .iter()
            .map(|&b| i64::from(b))
            .collect();
        Some(Instruction {
            offset: pos,
            byte_length: 1 + count,
            opcode,
            name: Some(format!("PUSHB[{}]", count - 1)),
            operands: values,
            pops: 0,
            pushes: count,
            is_push: true,
        })
    }

    fn decode_pushw(
        &mut self,
        bytes: &[u8],
        pos: usize,
        opcode: u8,
        loc: String,
    ) -> Option<Instruction> {
        let count = usize::from(opcode) - 0xB8 + 1;
        let data_size = count * 2;
        if pos + 1 + data_size > bytes.len() {
            self.add_finding(
                Severity::Error,
                format!(
                    "truncated PUSHW[{}]: expected {data_size} data byte(s), got {}",
                    count - 1,
                    bytes.len() - pos - 1
                ),
                loc,
            );
            return None;
        }
        let raw = &bytes[pos + 1..pos + 1 + data_size];
        let values: Vec<i64> = raw
            .chunks_exact(2)
            .map(|c| i64::from(i16::from_be_bytes([c[0], c[1]])))
            .collect();
        Some(Instruction {
            offset: pos,
            byte_length: 1 + data_size,
            opcode,
            name: Some(format!("PUSHW[{}]", count - 1)),
            operands: values,
            pops: 0,
            pushes: count,
            is_push: true,
        })
    }

    // ------------------------------------------------------------------
    // Structure: FDEF/IDEF bodies and IF/ELSE/EIF nesting
    // ------------------------------------------------------------------

    fn collect_definitions(&mut self, program_idx: usize) {
        let mut program = std::mem::take(&mut self.programs[program_idx]);
        let mut top_members: BTreeMap<usize, bool> = BTreeMap::new();
        let mut static_stack: Vec<Value> = Vec::new();
        program.regions.push(Region {
            label: format!("{} top level", program.name),
            start_idx: 0,
            end_idx: program.instructions.len() as isize - 1,
            indices: Some(top_members.clone()),
        });
        // Keep the live map in sync with the pushed region.
        let region_slot = program.regions.len() - 1;
        let instructions = program.instructions.clone();
        let mut idx = 0usize;
        while idx < instructions.len() {
            let ins = &instructions[idx];
            let name = ins.name.as_deref();
            if name == Some("FDEF") || name == Some("IDEF") {
                let Some(end_idx) = find_definition_end(&instructions, idx) else {
                    self.add_finding(
                        Severity::Error,
                        format!("unterminated {}", name.unwrap_or_default()),
                        self.location(&program.name, ins.offset),
                    );
                    idx += 1;
                    continue;
                };
                let id = infer_definition_id(&static_stack, &instructions, idx);
                static_stack.pop();
                let body_start = idx + 1;
                program.regions.push(Region {
                    label: format!(
                        "{} function {}",
                        program.name,
                        id.map_or_else(|| "?".to_string(), |v| v.to_string())
                    ),
                    start_idx: body_start as isize,
                    end_idx: end_idx as isize,
                    indices: None,
                });
                let body_region = program.regions.len() - 1;
                program.def_end_by_idx.insert(idx, end_idx);
                self.validate_definition_body(&program, body_start, end_idx);
                let definition = Definition {
                    id: id.unwrap_or(0),
                    program: program_idx,
                    start_idx: body_start,
                    region: body_region,
                };
                if name == Some("FDEF") {
                    self.register_fdef(&mut program, id, definition, ins.offset, body_region);
                } else {
                    self.register_idef(&mut program, id, definition, ins.offset, body_region);
                }
                idx = end_idx + 1;
                continue;
            } else if name == Some("ENDF") {
                self.add_finding(
                    Severity::Error,
                    "ENDF without matching FDEF/IDEF".to_string(),
                    self.location(&program.name, ins.offset),
                );
            } else {
                top_members.insert(idx, true);
                apply_declaration_effect(&mut static_stack, ins);
            }
            idx += 1;
        }
        if let Some(region) = program.regions.get_mut(region_slot) {
            region.indices = Some(top_members);
        }
        self.programs[program_idx] = program;
    }

    fn validate_definition_body(&mut self, program: &Program, start_idx: usize, end_idx: usize) {
        for idx in start_idx..end_idx {
            if let Some(ins) = program.instructions.get(idx) {
                if matches!(ins.name.as_deref(), Some("FDEF") | Some("IDEF")) {
                    self.add_finding(
                        Severity::Error,
                        format!(
                            "nested {} is not allowed inside a function",
                            ins.name.as_deref().unwrap_or_default()
                        ),
                        self.location(&program.name, ins.offset),
                    );
                }
            }
        }
    }

    fn register_fdef(
        &mut self,
        program: &mut Program,
        id: Option<i64>,
        mut definition: Definition,
        offset: usize,
        region: usize,
    ) {
        match id {
            Some(id) => {
                definition.id = id;
                self.functions.insert(id, definition);
                if let Some(region) = program.regions.get_mut(region) {
                    region.label = format!("{} function {id}", program.name);
                }
            }
            None => {
                self.add_finding(
                    Severity::Warning,
                    "FDEF function number is not statically known".to_string(),
                    self.location(&program.name, offset),
                );
                if let Some(region) = program.regions.get_mut(region) {
                    region.label = format!("{} function ?", program.name);
                }
            }
        }
    }

    fn register_idef(
        &mut self,
        program: &mut Program,
        id: Option<i64>,
        definition: Definition,
        offset: usize,
        region: usize,
    ) {
        let valid = matches!(id, Some(v) if (0..=255).contains(&v));
        if !valid {
            let inspect = id.map_or_else(|| "nil".to_string(), |v| v.to_string());
            self.add_finding(
                Severity::Error,
                format!("IDEF instruction number {inspect} is not a valid opcode"),
                self.location(&program.name, offset),
            );
            return;
        }
        let opcode = id.unwrap() as u8;
        self.idefs.insert(opcode, definition);
        if let Some(region) = program.regions.get_mut(region) {
            region.label = format!("{} idef 0x{:02X}", program.name, opcode);
        }
    }

    fn prepare_glyph_program(&mut self, program_idx: usize) {
        let program = &mut self.programs[program_idx];
        program.regions.push(Region {
            label: program.name.clone(),
            start_idx: 0,
            end_idx: program.instructions.len() as isize - 1,
            indices: None,
        });
        let name = program.name.clone();
        let instructions = program.instructions.clone();
        for ins in &instructions {
            let message = match ins.name.as_deref() {
                Some("ENDF") => Some("ENDF without matching FDEF/IDEF".to_string()),
                Some("FDEF") | Some("IDEF") => Some(format!(
                    "{} is not allowed in glyph instructions",
                    ins.name.as_deref().unwrap_or_default()
                )),
                _ => None,
            };
            if let Some(message) = message {
                self.add_finding(
                    Severity::Error,
                    message,
                    self.location(&name, ins.offset),
                );
            }
        }
    }

    fn validate_unknown_opcodes(&mut self) {
        let mut candidates = Vec::new();
        for program in &self.programs {
            for ins in &program.instructions {
                if ins.name.is_none() && !self.idefs.contains_key(&ins.opcode) {
                    candidates.push((
                        Severity::Error,
                        format!("unknown opcode 0x{:02X}", ins.opcode),
                        self.location(&program.name, ins.offset),
                    ));
                }
            }
        }
        for (severity, message, location) in candidates {
            self.add_finding(severity, message, location);
        }
    }

    fn validate_structure(&mut self, program_idx: usize) {
        let mut program = std::mem::take(&mut self.programs[program_idx]);
        let region_count = program.regions.len();
        let region_indices: Vec<Vec<usize>> = (0..region_count)
            .map(|i| program.regions[i].indices_list())
            .collect();
        for indices in region_indices {
            let mut open_ifs: Vec<(usize, Option<usize>)> = Vec::new();
            for idx in indices {
                let Some(ins) = program.instructions.get(idx).cloned() else {
                    continue;
                };
                match ins.name.as_deref() {
                    Some("IF") => open_ifs.push((idx, None)),
                    Some("ELSE") => {
                        if let Some(last) = open_ifs.last_mut() {
                            if last.1.is_some() {
                                self.add_finding(
                                    Severity::Error,
                                    "duplicate ELSE for IF".to_string(),
                                    self.location(&program.name, ins.offset),
                                );
                            } else {
                                last.1 = Some(idx);
                            }
                        } else {
                            self.add_finding(
                                Severity::Error,
                                "ELSE without matching IF".to_string(),
                                self.location(&program.name, ins.offset),
                            );
                        }
                    }
                    Some("EIF") => {
                        if let Some((if_idx, else_idx)) = open_ifs.pop() {
                            program.if_matches.insert(
                                if_idx,
                                IfMatch {
                                    else_idx,
                                    eif_idx: idx,
                                },
                            );
                            if let Some(else_idx) = else_idx {
                                program.else_matches.insert(else_idx, idx);
                            }
                        } else {
                            self.add_finding(
                                Severity::Error,
                                "EIF without matching IF".to_string(),
                                self.location(&program.name, ins.offset),
                            );
                        }
                    }
                    _ => {}
                }
            }
            for (if_idx, _) in open_ifs {
                if let Some(ins) = program.instructions.get(if_idx) {
                    let offset = ins.offset;
                    self.add_finding(
                        Severity::Error,
                        "unterminated IF".to_string(),
                        self.location(&program.name, offset),
                    );
                }
            }
        }
        self.programs[program_idx] = program;
    }

    fn validate_maxp_limits(&mut self) {
        if let Some(max_zones) = self.options.max_zones {
            if !(1..=2).contains(&max_zones) {
                self.add_finding(
                    Severity::Warning,
                    format!("maxp.maxZones is {max_zones} but must be 1 or 2"),
                    "maxp.max_zones".to_string(),
                );
            }
        }
        if let Some(max_function_defs) = self.options.max_function_defs {
            if self.functions.len() as i64 > max_function_defs {
                self.add_finding(
                    Severity::Warning,
                    format!(
                        "{} FDEF definitions exceed maxp.maxFunctionDefs ({max_function_defs})",
                        self.functions.len()
                    ),
                    "maxp.max_function_defs".to_string(),
                );
            }
        }
        if let Some(max_instruction_defs) = self.options.max_instruction_defs {
            if self.idefs.len() as i64 > max_instruction_defs {
                self.add_finding(
                    Severity::Warning,
                    format!(
                        "{} IDEF definitions exceed maxp.maxInstructionDefs ({max_instruction_defs})",
                        self.idefs.len()
                    ),
                    "maxp.max_instruction_defs".to_string(),
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // Static jump-target validation over every instruction
    // ------------------------------------------------------------------

    fn static_jump_checks(&mut self, program_idx: usize) {
        let program = std::mem::take(&mut self.programs[program_idx]);
        let region_count = program.regions.len();
        for region_idx in 0..region_count {
            let indices = program.regions[region_idx].indices_list();
            let mut stack: Vec<Value> = Vec::new();
            for idx in indices {
                let Some(ins) = program.instructions.get(idx) else {
                    continue;
                };
                if ins.name.is_none() {
                    stack.clear();
                    continue;
                }
                if matches!(ins.name.as_deref(), Some("JMPR") | Some("JROT") | Some("JROF")) {
                    let offset = if ins.name.as_deref() == Some("JMPR") {
                        stack.last().cloned()
                    } else {
                        let len = stack.len();
                        if len >= 2 {
                            Some(stack[len - 2].clone())
                        } else {
                            None
                        }
                    };
                    if let Some(Value::Int(offset)) = offset {
                        self.validate_jump_target(
                            &program,
                            region_idx,
                            ins.offset,
                            offset,
                        );
                    }
                }
                apply_declaration_effect(&mut stack, ins);
            }
        }
        self.programs[program_idx] = program;
    }

    fn validate_jump_target(
        &mut self,
        program: &Program,
        region_idx: usize,
        ins_offset: usize,
        offset: i128,
    ) -> Option<usize> {
        let target_offset = i128::from(ins_offset as u64) + offset;
        let target_idx = if target_offset >= 0 && target_offset <= usize::MAX as i128 {
            program.by_offset.get(&(target_offset as usize)).copied()
        } else {
            None
        };
        let loc = self.location(&program.name, ins_offset);
        if target_idx.is_none() {
            self.add_finding(
                Severity::Error,
                format!(
                    "jump target 0x{} (offset {offset}) is not an instruction boundary",
                    ruby_hex4(target_offset)
                ),
                loc,
            );
            return None;
        }
        let target_idx = target_idx.unwrap();
        let region = &program.regions[region_idx];
        if !region.include(target_idx) {
            self.add_finding(
                Severity::Error,
                format!(
                    "jump target 0x{} (offset {offset}) is outside {}",
                    ruby_hex4(target_offset),
                    region.label
                ),
                loc,
            );
            return None;
        }
        Some(target_idx)
    }

    // ------------------------------------------------------------------
    // Execution
    // ------------------------------------------------------------------

    fn execute_program_entry(&mut self, program_idx: usize, region_idx: usize) {
        let region = &self.programs[program_idx].regions[region_idx];
        let ip = match &region.indices {
            Some(indices) => indices.keys().next().copied(),
            None => {
                if region.start_idx >= 0 {
                    Some(region.start_idx as usize)
                } else {
                    None
                }
            }
        };
        let Some(ip) = ip else {
            return;
        };
        let root = State {
            program: program_idx,
            ip,
            region: region_idx,
            stack: Some(Vec::new()),
            loop_count: LoopCount::Known(1),
            frames: Vec::new(),
            overflow_reported: false,
            stopped: false,
            storage: HashMap::new(),
        };
        self.run_states(root);
    }

    fn run_states(&mut self, root: State) {
        let steps_limit = self.options.limits.steps;
        let mut states = vec![root];
        let mut visited: HashSet<StateKey> = HashSet::new();
        let mut steps: i64 = steps_limit as i64;
        let mut limit_hit = false;
        let mut node_count: usize = 0;
        let root_program = states[0].program;
        while let Some(mut state) = states.pop() {
            while !state.stopped {
                if steps <= 0 || node_count >= steps_limit.saturating_mul(4) {
                    limit_hit = true;
                    state.stopped = true;
                    break;
                }
                if state.ip >= self.programs[state.program].instructions.len() {
                    break;
                }
                let key = self.state_key(&state);
                if !visited.insert(key) {
                    state.stopped = true;
                    break;
                }
                steps -= 1;
                node_count += 1;
                let ins = self.programs[state.program].instructions[state.ip].clone();
                let status = self.execute_instruction(&mut state, &ins, &mut states);
                if status == Status::Stop {
                    state.stopped = true;
                }
            }
        }
        if limit_hit {
            let name = self.programs[root_program].name.clone();
            self.add_finding(
                Severity::Warning,
                format!(
                    "analysis step limit ({steps_limit}) reached; possible unbounded or overly complex control flow"
                ),
                name,
            );
        }
    }

    fn state_key(&self, state: &State) -> StateKey {
        let frames = state
            .frames
            .iter()
            .map(|f| {
                (
                    f.program,
                    f.ip,
                    f.remaining,
                    f.func_id,
                    f.unknown_after,
                )
            })
            .collect();
        let region_label = self.programs[state.program]
            .regions
            .get(state.region)
            .map_or_else(String::new, |r| r.label.clone());
        StateKey {
            program: state.program,
            ip: state.ip,
            region_label,
            frames,
            loop_count: match state.loop_count {
                LoopCount::Known(v) => LoopKey::Known(v),
                LoopCount::Unknown => LoopKey::Unknown,
            },
            stack_key: state.stack.as_ref().map(Vec::len),
        }
    }

    fn fork_state(state: &State) -> State {
        State {
            program: state.program,
            ip: state.ip,
            region: state.region,
            stack: state.stack.clone(),
            loop_count: state.loop_count,
            frames: state.frames.clone(),
            overflow_reported: state.overflow_reported,
            stopped: false,
            storage: state.storage.clone(),
        }
    }

    fn execute_instruction(
        &mut self,
        state: &mut State,
        ins: &Instruction,
        states: &mut Vec<State>,
    ) -> Status {
        let Some(name) = ins.name.as_deref() else {
            if let Some(definition) = self.idefs.get(&ins.opcode).cloned() {
                return self.execute_idef(state, &definition, ins);
            }
            state.stopped = true;
            return Status::Stop;
        };

        if name == "NPUSHB" || name == "NPUSHW" || name.starts_with("PUSHB") || name.starts_with("PUSHW") {
            let values: Vec<Value> = ins.operands.iter().map(|&v| Value::Int(i128::from(v))).collect();
            self.push_values(state, &values, ins);
            state.ip += 1;
        } else if matches!(name, "SHP" | "ALIGNRP" | "IP" | "FLIPPT") {
            return self.handle_loop_pop(state, ins, 0);
        } else if name == "SHPIX" {
            return self.handle_loop_pop(state, ins, 1);
        } else if matches!(
            name,
            "DELTAP1" | "DELTAP2" | "DELTAP3" | "DELTAC1" | "DELTAC2" | "DELTAC3"
        ) {
            return self.handle_delta(state, ins);
        } else if name == "CLEAR" {
            state.stack = Some(Vec::new());
            state.ip += 1;
        } else if matches!(
            name,
            "DUP" | "SWAP" | "ROLL" | "POP" | "CINDEX" | "MINDEX" | "DEPTH"
        ) {
            self.handle_stack_op(state, ins);
            state.ip += 1;
        } else if name == "SLOOP" {
            self.handle_sloop(state, ins);
            state.ip += 1;
        } else if name == "JMPR" {
            return self.handle_jmpr(state, ins);
        } else if name == "JROT" || name == "JROF" {
            return self.handle_jrot(state, ins, states);
        } else if name == "IF" {
            return self.handle_if(state, ins, states);
        } else if name == "ELSE" {
            let eif = self.programs[state.program]
                .else_matches
                .get(&state.ip)
                .copied();
            state.ip = eif.map_or(state.ip + 1, |eif| eif + 1);
        } else if name == "EIF" {
            state.ip += 1;
        } else if name == "CALL" {
            self.handle_call(state, ins);
        } else if name == "LOOPCALL" {
            self.handle_loopcall(state, ins);
        } else if name == "FDEF" || name == "IDEF" {
            self.handle_definition_marker(state, ins);
        } else if name == "ENDF" {
            return self.handle_endf(state, ins);
        } else if name == "RCVT" {
            self.handle_rcvt(state, ins);
            state.ip += 1;
        } else if name == "WCVTP" || name == "WCVTF" {
            self.handle_wcvt(state, ins);
            state.ip += 1;
        } else if name == "RS" {
            self.handle_rs(state, ins);
            state.ip += 1;
        } else if name == "WS" {
            self.handle_ws(state, ins);
            state.ip += 1;
        } else if name == "MIAP" {
            self.handle_miap(state, ins);
            state.ip += 1;
        } else if name == "GETVARIATION" {
            let values = vec![Value::Unknown; self.options.axis_count];
            self.push_values(state, &values, ins);
            state.ip += 1;
        } else {
            self.handle_generic(state, ins);
            state.ip += 1;
        }
        Status::Continue
    }

    fn execute_idef(&mut self, state: &mut State, definition: &Definition, ins: &Instruction) -> Status {
        if state.frames.len() >= self.options.limits.call_depth {
            self.add_finding(
                Severity::Warning,
                format!(
                    "function call depth limit ({}) exceeded",
                    self.options.limits.call_depth
                ),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            return Status::Stop;
        }
        state.frames.push(Frame {
            program: state.program,
            ip: state.ip + 1,
            region: state.region,
            func_id: None,
            remaining: 0,
            unknown_after: false,
            loopcall: false,
        });
        state.program = definition.program;
        state.ip = definition.start_idx;
        state.region = definition.region;
        Status::Continue
    }

    fn push_values(&mut self, state: &mut State, values: &[Value], ins: &Instruction) {
        if values.is_empty() {
            return;
        }
        let Some(stack) = state.stack.as_mut() else {
            return;
        };
        stack.extend(values.iter().cloned());
        let len = stack.len();
        if let Some(max_stack) = self.options.max_stack {
            if len as i64 > max_stack && !state.overflow_reported {
                state.overflow_reported = true;
                self.add_finding(
                    Severity::Warning,
                    format!("stack depth {len} exceeds maxp.maxStackElements ({max_stack})"),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
            }
        }
    }

    fn pop_values(&mut self, state: &mut State, count: usize, ins: &Instruction) -> Vec<Value> {
        let op_name = ins.name.as_deref().unwrap_or_default().to_string();
        self.pop_values_named(state, count, ins, &op_name)
    }

    fn pop_values_named(
        &mut self,
        state: &mut State,
        count: usize,
        ins: &Instruction,
        op_name: &str,
    ) -> Vec<Value> {
        let Some(stack) = state.stack.as_ref() else {
            return vec![Value::Unknown; count];
        };
        if stack.len() < count {
            let len = stack.len();
            self.add_finding(
                Severity::Error,
                format!(
                    "stack underflow at {op_name}: needs {count} operand(s), stack has {len}"
                ),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stack = None;
            return vec![Value::Unknown; count];
        }
        let split = stack.len() - count;
        state.stack.as_mut().unwrap().split_off(split)
    }

    fn handle_stack_op(&mut self, state: &mut State, ins: &Instruction) {
        match ins.name.as_deref() {
            Some("DUP") => {
                let vals = self.pop_values(state, 1, ins);
                let mut out = vals.clone();
                out.extend(vals);
                self.push_values(state, &out, ins);
            }
            Some("SWAP") => {
                let vals = self.pop_values(state, 2, ins);
                let out = vec![vals[1].clone(), vals[0].clone()];
                self.push_values(state, &out, ins);
            }
            Some("ROLL") => {
                let vals = self.pop_values(state, 3, ins);
                let out = vec![vals[1].clone(), vals[2].clone(), vals[0].clone()];
                self.push_values(state, &out, ins);
            }
            Some("POP") => {
                self.pop_values(state, 1, ins);
            }
            Some("CINDEX") => {
                let k = self.pop_values(state, 1, ins)[0].clone();
                let stack_len = state.stack.as_ref().map(Vec::len);
                if let (Some(k), Some(len)) = (k.as_int(), stack_len) {
                    if k > 0 && k <= len as i128 {
                        let value = state.stack.as_ref().unwrap()[(len as i128 - k) as usize].clone();
                        self.push_values(state, &[value], ins);
                        return;
                    }
                }
                if let Some(len) = stack_len {
                    self.add_finding(
                        Severity::Warning,
                        format!(
                            "CINDEX index {} out of range (stack depth {len})",
                            k.inspect()
                        ),
                        self.location(&self.programs[state.program].name, ins.offset),
                    );
                    self.push_values(state, &[Value::Unknown], ins);
                }
            }
            Some("MINDEX") => {
                let k = self.pop_values(state, 1, ins)[0].clone();
                let stack_len = state.stack.as_ref().map(Vec::len);
                if let (Some(k), Some(len)) = (k.as_int(), stack_len) {
                    if k > 0 && k <= len as i128 {
                        let at = len - (k as usize);
                        let value = state.stack.as_mut().unwrap().remove(at);
                        state.stack.as_mut().unwrap().push(value);
                        return;
                    }
                }
                if let Some(len) = stack_len {
                    self.add_finding(
                        Severity::Warning,
                        format!(
                            "MINDEX index {} out of range (stack depth {len})",
                            k.inspect()
                        ),
                        self.location(&self.programs[state.program].name, ins.offset),
                    );
                }
            }
            Some("DEPTH") => {
                let depth = match &state.stack {
                    Some(s) => Value::Int(s.len() as i128),
                    None => Value::Unknown,
                };
                self.push_values(state, &[depth], ins);
            }
            _ => {}
        }
    }

    fn handle_sloop(&mut self, state: &mut State, ins: &Instruction) {
        let value = self.pop_values(state, 1, ins)[0].clone();
        if value == Value::Unknown {
            return;
        }
        if let Some(v) = value.as_int() {
            if v < 0 {
                self.add_finding(
                    Severity::Error,
                    format!("SLOOP count is negative: {v}"),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
                state.loop_count = LoopCount::Unknown;
            } else if v > 0xFFFF {
                self.add_finding(
                    Severity::Warning,
                    format!("SLOOP count {v} exceeds 65535; clamped"),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
                state.loop_count = LoopCount::Known(0xFFFF);
            } else {
                state.loop_count = LoopCount::Known(v);
            }
        } else {
            state.loop_count = LoopCount::Unknown;
        }
    }

    fn handle_loop_pop(&mut self, state: &mut State, ins: &Instruction, extra: i128) -> Status {
        let loop_count = match state.loop_count {
            LoopCount::Known(v) => v,
            LoopCount::Unknown => {
                state.stack = None;
                state.ip += 1;
                self.report_unbounded_loop_pop(state, ins);
                return Status::Continue;
            }
        };
        let need = extra + loop_count;
        if need < 0 {
            state.stack = None;
            state.ip += 1;
            return Status::Continue;
        }
        let need_usize = need as usize;
        if let Some(stack) = state.stack.as_ref() {
            if stack.len() < need_usize {
                let len = stack.len();
                self.add_finding(
                    Severity::Error,
                    format!(
                        "stack underflow at {}: needs {need} operand(s), stack has {len}",
                        ins.name.as_deref().unwrap_or_default()
                    ),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
                state.stack = None;
                state.ip += 1;
                return Status::Continue;
            }
        }
        if let Some(stack) = state.stack.as_mut() {
            let keep = stack.len().saturating_sub(need_usize);
            stack.truncate(keep);
        }
        state.ip += 1;
        Status::Continue
    }

    fn report_unbounded_loop_pop(&mut self, state: &State, ins: &Instruction) {
        let key = format!("loop-unknown:{}", state.program);
        if !self.extra_keys.insert(key) {
            return;
        }
        self.add_finding(
            Severity::Warning,
            format!(
                "loop count is not statically known at {}; stack checks skipped",
                ins.name.as_deref().unwrap_or_default()
            ),
            self.location(&self.programs[state.program].name, ins.offset),
        );
    }

    fn handle_delta(&mut self, state: &mut State, ins: &Instruction) -> Status {
        let count = self.pop_values(state, 1, ins)[0].clone();
        let Some(count) = count.as_int() else {
            state.stack = None;
            state.ip += 1;
            return Status::Continue;
        };
        if count < 0 {
            self.add_finding(
                Severity::Error,
                format!(
                    "{} count is negative: {count}",
                    ins.name.as_deref().unwrap_or_default()
                ),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return Status::Stop;
        }
        let need = count.saturating_mul(2);
        if let Some(stack) = state.stack.as_ref() {
            if (stack.len() as i128) < need {
                let len = stack.len() as i128;
                self.add_finding(
                    Severity::Error,
                    format!(
                        "stack underflow at {}: needs {} operand(s), stack has {}",
                        ins.name.as_deref().unwrap_or_default(),
                        1 + need,
                        1 + len
                    ),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
                state.stack = None;
                state.stopped = true;
                return Status::Stop;
            }
        }
        if let Some(stack) = state.stack.as_mut() {
            let keep = stack.len().saturating_sub(need.min(usize::MAX as i128) as usize);
            stack.truncate(keep);
        }
        state.ip += 1;
        Status::Continue
    }

    fn handle_jmpr(&mut self, state: &mut State, ins: &Instruction) -> Status {
        let offset = self.pop_values(state, 1, ins)[0].clone();
        let Some(offset) = offset.as_int() else {
            self.warn_unresolved_jump(state, ins);
            state.stopped = true;
            return Status::Stop;
        };
        let program = std::mem::take(&mut self.programs[state.program]);
        let target = self.validate_jump_target(&program, state.region, ins.offset, offset);
        self.programs[state.program] = program;
        let Some(target) = target else {
            state.stopped = true;
            return Status::Stop;
        };
        state.ip = target;
        Status::Continue
    }

    fn handle_jrot(&mut self, state: &mut State, ins: &Instruction, states: &mut Vec<State>) -> Status {
        let args = self.pop_values(state, 2, ins);
        let offset = args[0].clone();
        let condition = args[1].clone();
        let Some(offset_value) = offset.as_int() else {
            self.warn_unresolved_jump(state, ins);
            state.stopped = true;
            return Status::Stop;
        };
        let program = std::mem::take(&mut self.programs[state.program]);
        let target = self.validate_jump_target(&program, state.region, ins.offset, offset_value);
        self.programs[state.program] = program;
        if let Some(condition) = condition.as_int() {
            let taken = if ins.name.as_deref() == Some("JROT") {
                condition != 0
            } else {
                condition == 0
            };
            if taken {
                let Some(target) = target else {
                    state.stopped = true;
                    return Status::Stop;
                };
                state.ip = target;
            } else {
                state.ip += 1;
            }
            return Status::Continue;
        }
        if let Some(target) = target {
            let mut branch = Self::fork_state(state);
            branch.ip = target;
            states.push(branch);
        }
        state.ip += 1;
        Status::Continue
    }

    fn warn_unresolved_jump(&mut self, state: &State, ins: &Instruction) {
        self.add_finding(
            Severity::Warning,
            format!(
                "jump offset at {} is not statically known",
                ins.name.as_deref().unwrap_or_default()
            ),
            self.location(&self.programs[state.program].name, ins.offset),
        );
    }

    fn handle_if(&mut self, state: &mut State, ins: &Instruction, states: &mut Vec<State>) -> Status {
        let condition = self.pop_values(state, 1, ins)[0].clone();
        let pair = self.programs[state.program].if_matches.get(&state.ip).cloned();
        let false_target = match pair {
            Some(pair) => match pair.else_idx {
                Some(else_idx) => else_idx + 1,
                None => pair.eif_idx + 1,
            },
            None => state.ip + 1,
        };
        if let Some(condition) = condition.as_int() {
            state.ip = if condition == 0 {
                false_target
            } else {
                state.ip + 1
            };
        } else {
            if false_target != state.ip + 1 {
                let mut branch = Self::fork_state(state);
                branch.ip = false_target;
                states.push(branch);
            }
            state.ip += 1;
        }
        Status::Continue
    }

    fn handle_call(&mut self, state: &mut State, ins: &Instruction) {
        let function = self.pop_values(state, 1, ins)[0].clone();
        let Some(function) = function.as_int() else {
            self.add_finding(
                Severity::Warning,
                "CALL target is not statically known".to_string(),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stack = None;
            state.ip += 1;
            return;
        };
        let function = function as i64;
        let Some(definition) = self.functions.get(&function).cloned() else {
            self.add_finding(
                Severity::Error,
                format!("CALL to undefined function {function}"),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return;
        };
        self.enter_definition(
            state,
            &definition,
            ins,
            0,
            false,
            false,
        );
    }

    fn handle_loopcall(&mut self, state: &mut State, ins: &Instruction) {
        let args = self.pop_values(state, 2, ins);
        let count = args[0].clone();
        let function = args[1].clone();
        let Some(function) = function.as_int() else {
            self.add_finding(
                Severity::Warning,
                "LOOPCALL target is not statically known".to_string(),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stack = None;
            state.ip += 1;
            return;
        };
        let function = function as i64;
        let Some(definition) = self.functions.get(&function).cloned() else {
            self.add_finding(
                Severity::Error,
                format!("LOOPCALL to undefined function {function}"),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return;
        };
        if let Some(count) = count.as_int() {
            if count <= 0 {
                state.ip += 1;
                return;
            }
            let limit = self.options.limits.loopcall as i128;
            let count = if count > limit {
                self.add_finding(
                    Severity::Warning,
                    format!(
                        "LOOPCALL count {count} exceeds bound ({})",
                        self.options.limits.loopcall
                    ),
                    self.location(&self.programs[state.program].name, ins.offset),
                );
                limit
            } else {
                count
            };
            self.enter_definition(state, &definition, ins, count - 1, false, true);
        } else {
            let loc = self.location(&self.programs[state.program].name, ins.offset);
            self.add_finding(
                Severity::Warning,
                format!("LOOPCALL count is not statically known at {loc}"),
                loc,
            );
            self.enter_definition(state, &definition, ins, 0, true, true);
        }
    }

    fn enter_definition(
        &mut self,
        state: &mut State,
        definition: &Definition,
        ins: &Instruction,
        remaining: i128,
        unknown_after: bool,
        loopcall: bool,
    ) {
        if state.frames.len() >= self.options.limits.call_depth {
            self.add_finding(
                Severity::Warning,
                format!(
                    "function call depth limit ({}) exceeded",
                    self.options.limits.call_depth
                ),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return;
        }
        state.frames.push(Frame {
            program: state.program,
            ip: state.ip + 1,
            region: state.region,
            func_id: Some(definition.id),
            remaining,
            unknown_after,
            loopcall,
        });
        state.program = definition.program;
        state.ip = definition.start_idx;
        state.region = definition.region;
    }

    fn handle_definition_marker(&mut self, state: &mut State, ins: &Instruction) {
        if self.programs[state.program].kind == ProgramKind::Glyph {
            self.add_finding(
                Severity::Error,
                format!(
                    "{} is not allowed in glyph instructions",
                    ins.name.as_deref().unwrap_or_default()
                ),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return;
        }
        let end_idx = self.programs[state.program]
            .def_end_by_idx
            .get(&state.ip)
            .copied();
        let Some(end_idx) = end_idx else {
            self.add_finding(
                Severity::Error,
                format!("unterminated {}", ins.name.as_deref().unwrap_or_default()),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return;
        };
        self.pop_values(state, 1, ins);
        state.ip = end_idx + 1;
    }

    fn handle_endf(&mut self, state: &mut State, ins: &Instruction) -> Status {
        if state.frames.is_empty() {
            self.add_finding(
                Severity::Error,
                "ENDF without matching FDEF/IDEF".to_string(),
                self.location(&self.programs[state.program].name, ins.offset),
            );
            state.stopped = true;
            return Status::Stop;
        }
        let frame = state.frames.pop().unwrap();
        if frame.unknown_after {
            state.stopped = true;
            return Status::Stop;
        }
        if frame.loopcall && frame.remaining > 0 {
            state.stack = None;
            state.program = frame.program;
            state.ip = frame.ip;
            state.region = frame.region;
            return Status::Continue;
        }
        state.program = frame.program;
        state.ip = frame.ip;
        state.region = frame.region;
        Status::Continue
    }

    fn handle_rcvt(&mut self, state: &mut State, ins: &Instruction) {
        let index = self.pop_values(state, 1, ins)[0].clone();
        self.check_cvt_index(state, &index, "RCVT", ins);
        self.push_values(state, &[Value::Unknown], ins);
    }

    fn handle_wcvt(&mut self, state: &mut State, ins: &Instruction) {
        let args = self.pop_values(state, 2, ins);
        let name = ins.name.as_deref().unwrap_or_default().to_string();
        self.check_cvt_index(state, &args[0], &name, ins);
    }

    fn handle_rs(&mut self, state: &mut State, ins: &Instruction) {
        let index = self.pop_values(state, 1, ins)[0].clone();
        let value = match index.as_int() {
            Some(index) => state
                .storage
                .get(&index)
                .cloned()
                .unwrap_or(Value::Unknown),
            None => Value::Unknown,
        };
        self.push_values(state, &[value], ins);
    }

    fn handle_ws(&mut self, state: &mut State, ins: &Instruction) {
        let args = self.pop_values(state, 2, ins);
        if let Some(index) = args[0].as_int() {
            state.storage.insert(index, args[1].clone());
        }
    }

    fn handle_miap(&mut self, state: &mut State, ins: &Instruction) {
        let args = self.pop_values(state, 2, ins);
        self.check_cvt_index(state, &args[1], "MIAP", ins);
    }

    fn check_cvt_index(&mut self, state: &State, index: &Value, op_name: &str, ins: &Instruction) {
        let Some(index) = index.as_int() else {
            return;
        };
        if index >= 0 && index < self.options.cvt_count as i128 {
            return;
        }
        self.add_finding(
            Severity::Error,
            format!(
                "{op_name} CVT index {index} out of range (cvt has {} entries)",
                self.options.cvt_count
            ),
            self.location(&self.programs[state.program].name, ins.offset),
        );
    }

    fn handle_generic(&mut self, state: &mut State, ins: &Instruction) {
        let args = self.pop_values(state, ins.pops, ins);
        let results = self.compute_generic_results(ins, &args);
        self.push_values(state, &results, ins);
    }

    fn compute_generic_results(&self, ins: &Instruction, args: &[Value]) -> Vec<Value> {
        if ins.pushes == 0 {
            return Vec::new();
        }
        let value = self.compute_value(ins.name.as_deref().unwrap_or_default(), args);
        let mut out = Vec::with_capacity(ins.pushes);
        out.push(value);
        for _ in 1..ins.pushes {
            out.push(Value::Unknown);
        }
        out
    }

    fn compute_value(&self, name: &str, args: &[Value]) -> Value {
        let ints: Option<Vec<i128>> = args.iter().map(Value::as_int).collect();
        let Some(ints) = ints else {
            return Value::Unknown;
        };
        let a = ints.first().copied().unwrap_or(0);
        let b = ints.get(1).copied().unwrap_or(0);
        let result = match name {
            "ADD" => a.checked_add(b),
            "SUB" => a.checked_sub(b),
            "NEG" => a.checked_neg(),
            "ABS" => a.checked_abs(),
            "FLOOR" => Some(a & !63),
            "CEILING" => a.checked_add(63).map(|v| v & !63),
            "MUL" => a.checked_mul(b).and_then(|product| {
                if product % 64 == 0 {
                    Some(product / 64)
                } else {
                    None
                }
            }),
            "DIV" => {
                let numerator = a.checked_mul(64);
                match numerator {
                    Some(n) if b != 0 && n % b == 0 => Some(n / b),
                    _ => None,
                }
            }
            "MIN" => Some(a.min(b)),
            "MAX" => Some(a.max(b)),
            "LT" => Some(i128::from(a < b)),
            "LTEQ" => Some(i128::from(a <= b)),
            "GT" => Some(i128::from(a > b)),
            "GTEQ" => Some(i128::from(a >= b)),
            "EQ" => Some(i128::from(a == b)),
            "NEQ" => Some(i128::from(a != b)),
            "AND" => Some(i128::from(a != 0 && b != 0)),
            "OR" => Some(i128::from(a != 0 || b != 0)),
            "NOT" => Some(i128::from(a == 0)),
            _ => None,
        };
        match result {
            Some(v) => Value::Int(v),
            None => Value::Unknown,
        }
    }
}

fn find_definition_end(instructions: &[Instruction], start_idx: usize) -> Option<usize> {
    let mut idx = start_idx + 1;
    while idx < instructions.len() {
        match instructions[idx].name.as_deref() {
            Some("FDEF") | Some("IDEF") => return None,
            Some("ENDF") => return Some(idx),
            _ => idx += 1,
        }
    }
    None
}

fn infer_definition_id(
    static_stack: &[Value],
    instructions: &[Instruction],
    idx: usize,
) -> Option<i64> {
    if let Some(Value::Int(id)) = static_stack.last() {
        return i64::try_from(*id).ok();
    }
    if idx == 0 {
        return None;
    }
    let prev = &instructions[idx - 1];
    if prev.is_push_instruction() && !prev.operands.is_empty() {
        return prev.operands.last().copied();
    }
    None
}

/// Minimal top-level stack simulation used only to resolve FDEF/IDEF numbers
/// from the usual `PUSHB[n] FDEF` pattern.
fn apply_declaration_effect(stack: &mut Vec<Value>, ins: &Instruction) {
    if ins.is_push {
        stack.extend(ins.operands.iter().map(|&v| Value::Int(i128::from(v))));
        return;
    }
    match ins.name.as_deref() {
        Some("CLEAR") => stack.clear(),
        Some("DUP") => {
            if let Some(last) = stack.last().cloned() {
                stack.push(last);
            }
        }
        Some("POP") => {
            stack.pop();
        }
        Some("SWAP") => {
            let len = stack.len();
            if len >= 2 {
                stack.swap(len - 1, len - 2);
            }
        }
        Some(name @ ("CINDEX" | "MINDEX")) => {
            let k = stack.pop();
            if let Some(Value::Int(k)) = k {
                if k > 0 && k <= stack.len() as i128 {
                    let value = stack[(stack.len() as i128 - k) as usize].clone();
                    if name == "CINDEX" {
                        stack.push(value);
                    }
                }
            }
        }
        Some("DEPTH") => {
            let len = stack.len() as i128;
            stack.push(Value::Int(len));
        }
        _ => {
            for _ in 0..ins.pops {
                stack.pop();
            }
            for _ in 0..ins.pushes {
                stack.push(Value::Unknown);
            }
        }
    }
}

/// Ruby's `format("%04X", value)` for negative and large integers:
/// `-1` is `..FF`, `-17` is `..FEF`, `70000` is `11170`.
fn ruby_hex4(value: i128) -> String {
    if value >= 0 {
        return format!("{value:04X}");
    }
    // Infinite two's-complement hex: build from the 128-bit pattern and trim
    // redundant leading F digits while keeping the sign digit.
    let bits = value as u128;
    let mut digits = format!("{bits:X}");
    while digits.len() > 1 && digits.starts_with("FF") {
        digits.remove(0);
    }
    let min_digits = 2usize;
    while digits.len() < min_digits {
        digits.insert(0, 'F');
    }
    format!("..{digits}")
}
