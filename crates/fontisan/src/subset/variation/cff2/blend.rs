//! `Variation::Subsetting::Cff2BlendRewriter`: rewrite CFF2 blend/dict tokens
//! when ItemVariationStore regions are pruned or merged.

use std::collections::{HashMap, HashSet};

use super::super::super::SubsetError;
use super::super::subsetting;
use super::codec::{DictOp, encode_integer, encode_real};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn to_i(self) -> i64 {
        match self {
            Num::Int(v) => v,
            Num::Float(f) => f.trunc() as i64,
        }
    }
    fn to_f(self) -> f64 {
        match self {
            Num::Int(v) => v as f64,
            Num::Float(f) => f,
        }
    }
    fn is_zero(self) -> bool {
        match self {
            Num::Int(v) => v == 0,
            Num::Float(f) => f == 0.0,
        }
    }
    fn abs(self) -> Num {
        match self {
            Num::Int(v) => Num::Int(v.wrapping_abs()),
            Num::Float(f) => Num::Float(f.abs()),
        }
    }
    fn neg(self) -> Num {
        match self {
            Num::Int(v) => Num::Int(v.wrapping_neg()),
            Num::Float(f) => Num::Float(-f),
        }
    }
    fn add(self, other: Num) -> Num {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Num::Int(a.wrapping_add(b)),
            _ => Num::Float(self.to_f() + other.to_f()),
        }
    }
    fn sub(self, other: Num) -> Num {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Num::Int(a.wrapping_sub(b)),
            _ => Num::Float(self.to_f() - other.to_f()),
        }
    }
    fn mul(self, other: Num) -> Num {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Num::Int(a.wrapping_mul(b)),
            _ => Num::Float(self.to_f() * other.to_f()),
        }
    }
    fn eq_num(self, other: Num) -> bool {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => a == b,
            (Num::Float(a), Num::Float(b)) => a == b,
            _ => self.to_f() == other.to_f(),
        }
    }
    fn le(self, other: Num) -> bool {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => a <= b,
            (Num::Float(a), Num::Float(b)) => a <= b,
            _ => self.to_f() <= other.to_f(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RegionPlan {
    pub old_count: usize,
    pub keep: Vec<usize>,
    pub groups: Option<Vec<Vec<usize>>>,
}

impl RegionPlan {
    fn groups(&self) -> Vec<Vec<usize>> {
        match &self.groups {
            Some(groups) => groups.clone(),
            None => self.keep.iter().map(|&k| vec![k]).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ProgramId {
    Charstring(usize),
    GlobalSubr(usize),
    LocalSubr(usize, usize),
}

impl ProgramId {
    fn inspect(self) -> String {
        match self {
            ProgramId::Charstring(g) => format!("[:charstring, {g}]"),
            ProgramId::GlobalSubr(i) => format!("[:global_subr, {i}]"),
            ProgramId::LocalSubr(fd, i) => format!("[:local_subr, {fd}, {i}]"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum TokenData {
    Number(Num),
    Operator(DictOp),
    Mask,
}

#[derive(Clone, Debug)]
struct Token {
    data: TokenData,
    raw: Vec<u8>,
}

impl Token {
    fn number(&self) -> Num {
        match self.data {
            TokenData::Number(n) => n,
            _ => Num::Int(0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    value: Num,
    token_ref: Option<(ProgramId, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Decision {
    Keep,
    Remove,
    Replace(Vec<u8>),
}

type Decisions = HashMap<ProgramId, HashMap<usize, Decision>>;
type PrivateRewrites = (Vec<Option<Vec<u8>>>, Vec<Option<i64>>);

struct Programs {
    charstrings: Vec<Vec<Token>>,
    global_subrs: Vec<Vec<Token>>,
    local_subrs: Vec<Vec<Vec<Token>>>,
}

struct State {
    stack: Vec<Entry>,
    vsindex: i64,
    transient: Vec<Option<Num>>,
    fd_index: usize,
}

pub(crate) struct BlendResult {
    pub charstrings: Vec<Vec<u8>>,
    pub global_subrs: Vec<Vec<u8>>,
    pub local_subrs: Vec<Vec<Vec<u8>>>,
    pub private_dicts: Vec<Option<Vec<u8>>>,
    #[allow(dead_code)]
    pub default_vsindexes: Vec<Option<i64>>,
}

pub(crate) struct BlendRewriter<'a> {
    region_plans: &'a [RegionPlan],
    charstrings: &'a [Vec<u8>],
    fd_select: Option<&'a [u16]>,
    global_subrs: &'a [Vec<u8>],
    local_subrs: &'a [Vec<Vec<u8>>],
    private_dicts: &'a [Option<Vec<u8>>],
}

fn blend_fail(message: impl AsRef<str>) -> SubsetError {
    subsetting(format!("CFF2 axis subsetting failed: {}", message.as_ref()))
}

fn plan_for(plans: &[RegionPlan], vsindex: i64) -> RegionPlan {
    let len = plans.len() as i64;
    let index = if vsindex < 0 {
        let i = len + vsindex;
        if i < 0 { None } else { Some(i) }
    } else {
        Some(vsindex)
    };
    match index {
        Some(i) if i < len => plans[i as usize].clone(),
        _ => RegionPlan::default(),
    }
}

impl<'a> BlendRewriter<'a> {
    pub fn new(
        region_plans: &'a [RegionPlan],
        charstrings: &'a [Vec<u8>],
        fd_select: Option<&'a [u16]>,
        global_subrs: &'a [Vec<u8>],
        local_subrs: &'a [Vec<Vec<u8>>],
        private_dicts: &'a [Option<Vec<u8>>],
    ) -> Self {
        Self {
            region_plans,
            charstrings,
            fd_select,
            global_subrs,
            local_subrs,
            private_dicts,
        }
    }

    pub fn rewrite(&self) -> Result<BlendResult, SubsetError> {
        let (rewritten_private_dicts, default_vsindexes) = self.rewrite_private_dicts()?;
        let programs = self.tokenize_programs()?;
        let mut decisions: Decisions = HashMap::new();
        self.simulate_charstrings(&programs, &default_vsindexes, &mut decisions)?;

        let charstrings: Vec<Vec<u8>> = (0..self.charstrings.len())
            .map(|gid| {
                serialize_program(
                    ProgramId::Charstring(gid),
                    &programs.charstrings[gid],
                    &decisions,
                )
            })
            .collect();
        let global_subrs: Vec<Vec<u8>> = (0..self.global_subrs.len())
            .map(|idx| {
                serialize_program(
                    ProgramId::GlobalSubr(idx),
                    &programs.global_subrs[idx],
                    &decisions,
                )
            })
            .collect();
        let local_subrs: Vec<Vec<Vec<u8>>> = self
            .local_subrs
            .iter()
            .enumerate()
            .map(|(fd, subrs)| {
                (0..subrs.len())
                    .map(|idx| {
                        serialize_program(
                            ProgramId::LocalSubr(fd, idx),
                            &programs.local_subrs[fd][idx],
                            &decisions,
                        )
                    })
                    .collect()
            })
            .collect();
        Ok(BlendResult {
            charstrings,
            global_subrs,
            local_subrs,
            private_dicts: rewritten_private_dicts,
            default_vsindexes,
        })
    }

    // ---- Private DICT blend rewriting --------------------------------

    fn rewrite_private_dicts(&self) -> Result<PrivateRewrites, SubsetError> {
        let mut rewritten = Vec::with_capacity(self.private_dicts.len());
        let mut default_vsindexes = vec![None; self.private_dicts.len()];
        for (fd_index, bytes) in self.private_dicts.iter().enumerate() {
            let Some(bytes) = bytes else {
                rewritten.push(None);
                continue;
            };
            let (out, vsindex) = self.rewrite_dict(bytes)?;
            default_vsindexes[fd_index] = Some(vsindex);
            rewritten.push(Some(out));
        }
        Ok((rewritten, default_vsindexes))
    }

    fn rewrite_dict(&self, bytes: &[u8]) -> Result<(Vec<u8>, i64), SubsetError> {
        let tokens = tokenize_dict(bytes)?;
        let mut operands: Vec<Token> = Vec::new();
        let mut out: Vec<Token> = Vec::new();
        let mut vsindex = 0i64;
        for token in tokens {
            match token.data {
                TokenData::Number(_) => {
                    operands.push(token);
                    continue;
                }
                TokenData::Operator(op) => {
                    if op == DictOp::One(22) {
                        let Some(last) = operands.last() else {
                            return Err(SubsetError::new(
                                "NoMethodError",
                                "undefined method 'to_i' for nil",
                            ));
                        };
                        vsindex = last.number().to_i();
                        out.append(&mut operands);
                        out.push(token);
                    } else if op == DictOp::One(23) {
                        let filtered = self.filter_dict_blend(&operands, vsindex)?;
                        out.extend(filtered);
                        out.push(token);
                        operands.clear();
                    } else {
                        out.append(&mut operands);
                        out.push(token);
                    }
                }
                TokenData::Mask => {
                    out.append(&mut operands);
                    out.push(token);
                }
            }
        }
        out.extend(operands);
        let mut result = Vec::new();
        for token in out {
            result.extend_from_slice(&token.raw);
        }
        Ok((result, vsindex))
    }

    fn filter_dict_blend(
        &self,
        operands: &[Token],
        vsindex: i64,
    ) -> Result<Vec<Token>, SubsetError> {
        let Some(count_token) = operands.last() else {
            return Err(blend_fail("DICT blend without operand count"));
        };
        let count = count_token.number().to_i();
        let plan = plan_for(self.region_plans, vsindex);
        let old_k = plan.old_count;
        let groups = plan.groups();
        let needed = 1i128 + i128::from(count) * (old_k as i128 + 1);
        if needed <= 0 || (operands.len() as i128) < needed {
            return Err(blend_fail(format!(
                "DICT blend requires {needed} operands, got {}",
                operands.len()
            )));
        }
        let needed = needed as usize;
        let body = &operands[operands.len() - needed..operands.len() - 1];
        let count_usize = if count < 0 { 0 } else { count as usize };
        if count_usize > body.len() {
            return Err(blend_fail(format!(
                "DICT blend requires {needed} operands, got {}",
                operands.len()
            )));
        }
        let bases = &body[..count_usize];
        let deltas = &body[count_usize..];
        let mut filtered: Vec<Token> = bases.to_vec();
        for value_index in 0..count_usize {
            for positions in &groups {
                let mut entries: Vec<&Token> = Vec::with_capacity(positions.len());
                for &position in positions {
                    let index = value_index * old_k + position;
                    let Some(entry) = deltas.get(index) else {
                        return Err(SubsetError::new(
                            "NoMethodError",
                            "undefined method 'value' for nil",
                        ));
                    };
                    entries.push(entry);
                }
                if positions.len() == 1 {
                    filtered.push(entries[0].clone());
                } else {
                    let mut sum = Num::Int(0);
                    for entry in &entries {
                        sum = sum.add(entry.number());
                    }
                    filtered.push(Token {
                        data: TokenData::Number(sum),
                        raw: encode_dict_number(sum),
                    });
                }
            }
        }
        filtered.push(count_token.clone());
        Ok(filtered)
    }

    // ---- program tokenization ---------------------------------------

    fn tokenize_programs(&self) -> Result<Programs, SubsetError> {
        let mut charstrings = Vec::with_capacity(self.charstrings.len());
        for bytes in self.charstrings {
            charstrings.push(tokenize_program(bytes, true)?);
        }
        let mut global_subrs = Vec::with_capacity(self.global_subrs.len());
        for bytes in self.global_subrs {
            global_subrs.push(tokenize_program(bytes, false)?);
        }
        let mut local_subrs = Vec::with_capacity(self.local_subrs.len());
        for subrs in self.local_subrs {
            let mut fd = Vec::with_capacity(subrs.len());
            for bytes in subrs {
                fd.push(tokenize_program(bytes, false)?);
            }
            local_subrs.push(fd);
        }
        Ok(Programs {
            charstrings,
            global_subrs,
            local_subrs,
        })
    }

    // ---- simulation ---------------------------------------------------

    fn simulate_charstrings(
        &self,
        programs: &Programs,
        default_vsindexes: &[Option<i64>],
        decisions: &mut Decisions,
    ) -> Result<(), SubsetError> {
        for (gid, bytes) in self.charstrings.iter().enumerate() {
            if bytes.is_empty() {
                continue;
            }
            let fd_index = self
                .fd_select
                .and_then(|fd| fd.get(gid).copied())
                .map(usize::from)
                .unwrap_or(0);
            let vsindex = default_vsindexes
                .get(fd_index)
                .copied()
                .flatten()
                .unwrap_or(0);
            let mut state = State {
                stack: Vec::new(),
                vsindex,
                transient: Vec::new(),
                fd_index,
            };
            run_program(
                ProgramId::Charstring(gid),
                &mut state,
                0,
                programs,
                self.region_plans,
                decisions,
            )?;
        }
        Ok(())
    }
}

fn encode_dict_number(value: Num) -> Vec<u8> {
    match value {
        Num::Float(f) if f != f.trunc() => encode_real(f),
        _ => encode_integer(value.to_i()),
    }
}

fn encode_charstring_number(value: Num) -> Vec<u8> {
    match value {
        Num::Float(f) if f != f.trunc() => {
            let fixed = (f * 65536.0).round();
            let mut out = vec![255];
            out.extend_from_slice(&(fixed as i64 as i32 as u32).to_be_bytes());
            out
        }
        _ => encode_charstring_integer(value.to_i()),
    }
}

fn encode_charstring_integer(value: i64) -> Vec<u8> {
    if (-107..=107).contains(&value) {
        vec![(value + 139) as u8]
    } else if (108..=1131).contains(&value) {
        let v = value - 108;
        vec![((v >> 8) + 247) as u8, (v & 0xFF) as u8]
    } else if (-1131..=-108).contains(&value) {
        let v = -value - 108;
        vec![((-(v >> 8)) + 251) as u8, (-(v & 0xFF) & 0xFF) as u8]
    } else if (-32768..=32767).contains(&value) {
        let mut out = vec![28];
        out.extend_from_slice(&(value as i16 as u16).to_be_bytes());
        out
    } else {
        let fixed = value.wrapping_mul(65536);
        let mut out = vec![255];
        out.extend_from_slice(&(fixed as i32 as u32).to_be_bytes());
        out
    }
}

fn tokenize_dict(bytes: &[u8]) -> Result<Vec<Token>, SubsetError> {
    let data = bytes;
    let mut pos = 0usize;
    let mut tokens = Vec::new();
    while pos < data.len() {
        let start = pos;
        let byte = data[pos];
        pos += 1;
        let token = match byte {
            12 => {
                let second = *data
                    .get(pos)
                    .ok_or_else(|| subsetting("CFF2 DICT escape truncated"))?;
                pos += 1;
                Token {
                    data: TokenData::Operator(DictOp::Two(second)),
                    raw: data[start..pos].to_vec(),
                }
            }
            0..=27 => Token {
                data: TokenData::Operator(DictOp::One(byte)),
                raw: data[start..pos].to_vec(),
            },
            28 => {
                let v = data.get(pos..pos + 2).ok_or_else(|| {
                    SubsetError::new("NoMethodError", "undefined method 'unpack1' for nil")
                })?;
                pos += 2;
                Token {
                    data: TokenData::Number(Num::Int(i64::from(i16::from_be_bytes([v[0], v[1]])))),
                    raw: data[start..pos].to_vec(),
                }
            }
            29 => {
                let v = data.get(pos..pos + 4).ok_or_else(|| {
                    SubsetError::new("NoMethodError", "undefined method 'unpack1' for nil")
                })?;
                pos += 4;
                Token {
                    data: TokenData::Number(Num::Int(i64::from(i32::from_be_bytes([
                        v[0], v[1], v[2], v[3],
                    ])))),
                    raw: data[start..pos].to_vec(),
                }
            }
            30 => {
                let text = read_dict_real_lower(data, &mut pos)?;
                Token {
                    data: TokenData::Number(Num::Float(parse_ruby_float(&text))),
                    raw: data[start..pos].to_vec(),
                }
            }
            32..=246 => Token {
                data: TokenData::Number(Num::Int(i64::from(byte) - 139)),
                raw: data[start..pos].to_vec(),
            },
            247..=250 => {
                let b2 = *data.get(pos).ok_or_else(|| {
                    SubsetError::new("TypeError", "nil can't be coerced into Integer")
                })?;
                pos += 1;
                Token {
                    data: TokenData::Number(Num::Int(
                        (i64::from(byte) - 247) * 256 + i64::from(b2) + 108,
                    )),
                    raw: data[start..pos].to_vec(),
                }
            }
            251..=254 => {
                let b2 = *data.get(pos).ok_or_else(|| {
                    SubsetError::new("TypeError", "nil can't be coerced into Integer")
                })?;
                pos += 1;
                Token {
                    data: TokenData::Number(Num::Int(
                        -((i64::from(byte) - 251) * 256) - i64::from(b2) - 108,
                    )),
                    raw: data[start..pos].to_vec(),
                }
            }
            other => {
                return Err(subsetting(format!("Invalid CFF2 DICT byte {other}")));
            }
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn read_dict_real_lower(data: &[u8], pos: &mut usize) -> Result<String, SubsetError> {
    let mut nibbles = Vec::new();
    loop {
        let byte = *data
            .get(*pos)
            .ok_or_else(|| subsetting("CFF2 DICT real truncated"))?;
        *pos += 1;
        nibbles.push(byte >> 4);
        nibbles.push(byte & 0x0F);
        if byte & 0x0F == 0x0F {
            break;
        }
    }
    let mut text = String::new();
    for nibble in nibbles {
        if nibble == 0x0F {
            break;
        }
        match nibble {
            0..=9 => text.push(char::from(b'0' + nibble)),
            0x0A => text.push('.'),
            0x0B => text.push('e'),
            0x0C => text.push_str("e-"),
            0x0E => text.push('-'),
            _ => {}
        }
    }
    Ok(text)
}

fn parse_ruby_float(text: &str) -> f64 {
    text.parse::<f64>().unwrap_or_else(|_| {
        let bytes = text.as_bytes();
        let mut end = 0usize;
        let mut seen_digit = false;
        let mut seen_dot = false;
        let mut seen_exp = false;
        while end < bytes.len() {
            match bytes[end] {
                b'0'..=b'9' => seen_digit = true,
                b'.' if !seen_dot && !seen_exp => seen_dot = true,
                b'e' | b'E' if seen_digit && !seen_exp => seen_exp = true,
                b'+' | b'-' if end > 0 && matches!(bytes[end - 1], b'e' | b'E') => {}
                b'-' if end == 0 => {}
                _ => break,
            }
            end += 1;
        }
        text[..end].parse::<f64>().unwrap_or(0.0)
    })
}

const STEM_OPS: [u8; 4] = [1, 3, 18, 23];

fn tokenize_program(bytes: &[u8], hintmask: bool) -> Result<Vec<Token>, SubsetError> {
    let data = bytes;
    let mut pos = 0usize;
    let mut tokens = Vec::new();
    let mut operand_count = 0usize;
    let mut stems = 0usize;
    while pos < data.len() {
        let start = pos;
        let byte = data[pos];
        pos += 1;
        let token = if byte == 12 {
            let second = *data
                .get(pos)
                .ok_or_else(|| subsetting("CFF2 charstring escape truncated"))?;
            pos += 1;
            operand_count = 0;
            Token {
                data: TokenData::Operator(DictOp::Two(second)),
                raw: data[start..pos].to_vec(),
            }
        } else if byte <= 31 && byte != 28 {
            if byte == 19 || byte == 20 {
                if !hintmask {
                    return Err(subsetting(
                        "CFF2 subroutine hintmask is not supported for axis subsetting",
                    ));
                }
                stems += operand_count / 2;
                let op_token = Token {
                    data: TokenData::Operator(DictOp::One(byte)),
                    raw: data[start..pos].to_vec(),
                };
                operand_count = 0;
                tokens.push(op_token);
                let mask_len = stems.div_ceil(8);
                if pos + mask_len > data.len() {
                    return Err(subsetting("CFF2 hintmask bytes truncated"));
                }
                tokens.push(Token {
                    data: TokenData::Mask,
                    raw: data[pos..pos + mask_len].to_vec(),
                });
                pos += mask_len;
                continue;
            }
            if STEM_OPS.contains(&byte) {
                stems += operand_count / 2;
            }
            operand_count = 0;
            Token {
                data: TokenData::Operator(DictOp::One(byte)),
                raw: data[start..pos].to_vec(),
            }
        } else if byte == 28 {
            let v = data.get(pos..pos + 2).ok_or_else(|| {
                SubsetError::new("NoMethodError", "undefined method 'unpack1' for nil")
            })?;
            pos += 2;
            operand_count += 1;
            Token {
                data: TokenData::Number(Num::Int(i64::from(i16::from_be_bytes([v[0], v[1]])))),
                raw: data[start..pos].to_vec(),
            }
        } else if (32..=246).contains(&byte) {
            operand_count += 1;
            Token {
                data: TokenData::Number(Num::Int(i64::from(byte) - 139)),
                raw: data[start..pos].to_vec(),
            }
        } else if (247..=250).contains(&byte) {
            let b2 = *data.get(pos).ok_or_else(|| {
                SubsetError::new("TypeError", "nil can't be coerced into Integer")
            })?;
            pos += 1;
            operand_count += 1;
            Token {
                data: TokenData::Number(Num::Int(
                    (i64::from(byte) - 247) * 256 + i64::from(b2) + 108,
                )),
                raw: data[start..pos].to_vec(),
            }
        } else if (251..=254).contains(&byte) {
            let b2 = *data.get(pos).ok_or_else(|| {
                SubsetError::new("TypeError", "nil can't be coerced into Integer")
            })?;
            pos += 1;
            operand_count += 1;
            Token {
                data: TokenData::Number(Num::Int(
                    -((i64::from(byte) - 251) * 256) - i64::from(b2) - 108,
                )),
                raw: data[start..pos].to_vec(),
            }
        } else if byte == 255 {
            let raw = data
                .get(pos..pos + 4)
                .ok_or_else(|| SubsetError::new("NoMethodError", "undefined method '/' for nil"))?;
            pos += 4;
            operand_count += 1;
            let fixed = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            Token {
                data: TokenData::Number(Num::Float(f64::from(fixed) / 65536.0)),
                raw: data[start..pos].to_vec(),
            }
        } else {
            return Err(subsetting(format!("Invalid CFF2 charstring byte {byte}")));
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn run_program(
    id: ProgramId,
    state: &mut State,
    depth: usize,
    programs: &Programs,
    plans: &[RegionPlan],
    decisions: &mut Decisions,
) -> Result<(), SubsetError> {
    if depth > 32 {
        return Err(subsetting("CFF2 subroutine recursion too deep"));
    }
    let tokens: &[Token] = match id {
        ProgramId::Charstring(gid) => match programs.charstrings.get(gid) {
            Some(t) => t,
            None => return Ok(()),
        },
        ProgramId::GlobalSubr(idx) => match programs.global_subrs.get(idx) {
            Some(t) => t,
            None => return Ok(()),
        },
        ProgramId::LocalSubr(fd, idx) => {
            match programs.local_subrs.get(fd).and_then(|v| v.get(idx)) {
                Some(t) => t,
                None => return Ok(()),
            }
        }
    };
    let mut index = 0usize;
    while index < tokens.len() {
        let token = &tokens[index];
        match token.data {
            TokenData::Mask => {}
            TokenData::Number(value) => {
                state.stack.push(Entry {
                    value,
                    token_ref: Some((id, index)),
                });
            }
            TokenData::Operator(op) => {
                let flow =
                    execute_operator(op, id, index, state, depth, programs, plans, decisions)?;
                if flow == Flow::Return {
                    return Ok(());
                }
            }
        }
        index += 1;
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
enum Flow {
    Continue,
    Return,
}

#[allow(clippy::too_many_arguments)]
fn execute_operator(
    operator: DictOp,
    program_id: ProgramId,
    token_index: usize,
    state: &mut State,
    depth: usize,
    programs: &Programs,
    plans: &[RegionPlan],
    decisions: &mut Decisions,
) -> Result<Flow, SubsetError> {
    match operator {
        DictOp::One(15) => {
            let entry = pop_entry(state);
            state.vsindex = entry.value.to_i();
        }
        DictOp::One(16) => {
            handle_charstring_blend(program_id, token_index, state, plans, decisions)?;
        }
        DictOp::One(10) => {
            call_subr(state, depth, true, programs, plans, decisions)?;
        }
        DictOp::One(29) => {
            call_subr(state, depth, false, programs, plans, decisions)?;
        }
        DictOp::One(11) | DictOp::One(14) => return Ok(Flow::Return),
        _ => {
            if is_arithmetic(operator) {
                execute_arithmetic(operator, state);
            } else {
                state.stack.clear();
            }
        }
    }
    Ok(Flow::Continue)
}

fn is_arithmetic(op: DictOp) -> bool {
    matches!(
        op,
        DictOp::Two(3)
            | DictOp::Two(4)
            | DictOp::Two(5)
            | DictOp::Two(9)
            | DictOp::Two(10)
            | DictOp::Two(11)
            | DictOp::Two(12)
            | DictOp::Two(14)
            | DictOp::Two(15)
            | DictOp::Two(18)
            | DictOp::Two(20)
            | DictOp::Two(21)
            | DictOp::Two(22)
            | DictOp::Two(23)
            | DictOp::Two(24)
            | DictOp::Two(26)
            | DictOp::Two(27)
            | DictOp::Two(28)
            | DictOp::Two(29)
            | DictOp::Two(30)
    )
}

fn pop_entry(state: &mut State) -> Entry {
    state.stack.pop().unwrap_or(Entry {
        value: Num::Int(0),
        token_ref: None,
    })
}

fn call_subr(
    state: &mut State,
    depth: usize,
    local: bool,
    programs: &Programs,
    plans: &[RegionPlan],
    decisions: &mut Decisions,
) -> Result<(), SubsetError> {
    let entry = pop_entry(state);
    let target_index = entry.value.to_i();
    if local {
        let count = programs
            .local_subrs
            .get(state.fd_index)
            .map(Vec::len)
            .unwrap_or(0);
        let bias = subr_bias(count);
        let index = target_index + bias;
        if index < 0 || index >= count as i64 {
            return Ok(());
        }
        run_program(
            ProgramId::LocalSubr(state.fd_index, index as usize),
            state,
            depth + 1,
            programs,
            plans,
            decisions,
        )
    } else {
        let count = programs.global_subrs.len();
        let bias = subr_bias(count);
        let index = target_index + bias;
        if index < 0 || index >= count as i64 {
            return Ok(());
        }
        run_program(
            ProgramId::GlobalSubr(index as usize),
            state,
            depth + 1,
            programs,
            plans,
            decisions,
        )
    }
}

fn subr_bias(count: usize) -> i64 {
    if count == 0 {
        0
    } else if count < 1240 {
        107
    } else if count < 33_900 {
        1131
    } else {
        32_768
    }
}

fn handle_charstring_blend(
    id: ProgramId,
    token_index: usize,
    state: &mut State,
    plans: &[RegionPlan],
    decisions: &mut Decisions,
) -> Result<(), SubsetError> {
    let count_entry = pop_entry(state);
    let count = count_entry.value.to_i();
    if count <= 0 {
        return Ok(());
    }
    let count = count as usize;
    let plan = plan_for(plans, state.vsindex);
    let old_k = plan.old_count;
    let groups = plan.groups();
    let included: HashSet<usize> = groups.iter().flatten().copied().collect();
    let needed = (count as u128) * (old_k as u128 + 1);
    if (state.stack.len() as u128) < needed {
        return Err(blend_fail(format!(
            "blend at {} token {} requires {} operands, stack has {}",
            id.inspect(),
            token_index,
            needed,
            state.stack.len()
        )));
    }
    let needed = needed as usize;
    let operands = state.stack.split_off(state.stack.len() - needed);
    let bases = &operands[..count];
    let deltas = &operands[count..];
    for region_index in 0..old_k {
        if included.contains(&region_index) {
            continue;
        }
        for value_index in 0..count {
            let index = value_index * old_k + region_index;
            let entry = deltas.get(index).ok_or_else(|| {
                SubsetError::new("NoMethodError", "undefined method 'token_ref' for nil")
            })?;
            record_decision(entry, Decision::Remove, id, token_index, decisions)?;
        }
    }
    for value_index in 0..count {
        for positions in &groups {
            let entries: Vec<&Entry> = positions
                .iter()
                .map(|&position| {
                    deltas.get(value_index * old_k + position).ok_or_else(|| {
                        SubsetError::new("NoMethodError", "undefined method 'token_ref' for nil")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            if positions.len() == 1 {
                record_decision(entries[0], Decision::Keep, id, token_index, decisions)?;
            } else {
                keep_group_entries(&entries, id, token_index, decisions)?;
            }
        }
    }
    for base in bases {
        state.stack.push(Entry {
            value: base.value,
            token_ref: None,
        });
    }
    Ok(())
}

fn keep_group_entries(
    entries: &[&Entry],
    id: ProgramId,
    token_index: usize,
    decisions: &mut Decisions,
) -> Result<(), SubsetError> {
    if entries.iter().any(|e| e.token_ref.is_none()) {
        return Err(blend_fail(format!(
            "blend at {} token {} merges a computed delta operand",
            id.inspect(),
            token_index
        )));
    }
    let mut sum = Num::Int(0);
    for entry in entries {
        sum = sum.add(entry.value);
    }
    record_decision(
        entries[0],
        Decision::Replace(encode_charstring_number(sum)),
        id,
        token_index,
        decisions,
    )?;
    for entry in &entries[1..] {
        record_decision(entry, Decision::Remove, id, token_index, decisions)?;
    }
    Ok(())
}

fn record_decision(
    entry: &Entry,
    decision: Decision,
    id: ProgramId,
    token_index: usize,
    decisions: &mut Decisions,
) -> Result<(), SubsetError> {
    let reference = entry.token_ref;
    if decision == Decision::Remove && reference.is_none() {
        return Err(blend_fail(format!(
            "blend at {} token {} has a computed delta operand",
            id.inspect(),
            token_index
        )));
    }
    let Some((program_id, tok_index)) = reference else {
        return Ok(());
    };
    let map = decisions.entry(program_id).or_default();
    if let Some(existing) = map.get(&tok_index) {
        if *existing != decision {
            return Err(blend_fail(format!(
                "token {} in {} is kept in one execution context and dropped in another",
                tok_index,
                program_id.inspect()
            )));
        }
    }
    map.insert(tok_index, decision);
    Ok(())
}

fn pop_value(state: &mut State) -> Num {
    state.stack.pop().map(|e| e.value).unwrap_or(Num::Int(0))
}

fn push_value(state: &mut State, value: Num) {
    state.stack.push(Entry {
        value,
        token_ref: None,
    });
}

fn ruby_slice_get<T>(slice: &[T], index: i64) -> Option<&T> {
    if index >= 0 {
        slice.get(index as usize)
    } else {
        let pos = slice.len() as i64 + index;
        if pos < 0 {
            None
        } else {
            slice.get(pos as usize)
        }
    }
}

fn execute_arithmetic(operator: DictOp, state: &mut State) {
    match operator {
        DictOp::Two(3) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, Num::Int(a.to_i() & b.to_i()));
        }
        DictOp::Two(4) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, Num::Int(a.to_i() | b.to_i()));
        }
        DictOp::Two(5) => {
            let v = pop_value(state).to_i();
            push_value(state, Num::Int(if v == 0 { 1 } else { 0 }));
        }
        DictOp::Two(9) => {
            let v = pop_value(state).abs();
            push_value(state, v);
        }
        DictOp::Two(10) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, a.add(b));
        }
        DictOp::Two(11) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, a.sub(b));
        }
        DictOp::Two(12) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(
                state,
                if b.is_zero() {
                    Num::Int(0)
                } else {
                    Num::Float(a.to_f() / b.to_f())
                },
            );
        }
        DictOp::Two(14) => {
            let v = pop_value(state).neg();
            push_value(state, v);
        }
        DictOp::Two(15) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, Num::Int(if a.eq_num(b) { 1 } else { 0 }));
        }
        DictOp::Two(18) => {
            state.stack.pop();
        }
        DictOp::Two(20) => {
            let value = pop_value(state);
            let index = pop_value(state).to_i();
            transient_set(&mut state.transient, index, value);
        }
        DictOp::Two(21) => {
            let index = pop_value(state).to_i();
            let v = transient_get(&state.transient, index).unwrap_or(Num::Int(0));
            push_value(state, v);
        }
        DictOp::Two(22) => {
            let v2 = pop_value(state);
            let v1 = pop_value(state);
            let s2 = pop_value(state);
            let s1 = pop_value(state);
            push_value(state, if v1.le(v2) { s1 } else { s2 });
        }
        DictOp::Two(23) => push_value(state, Num::Float(0.0)),
        DictOp::Two(24) => {
            let b = pop_value(state);
            let a = pop_value(state);
            push_value(state, a.mul(b));
        }
        DictOp::Two(26) => {
            let v = pop_value(state).abs().to_f().sqrt();
            push_value(state, Num::Float(v));
        }
        DictOp::Two(27) => {
            let entry = state.stack.last().copied();
            let value = entry.map_or(Num::Int(0), |e| e.value);
            push_value(state, value);
        }
        DictOp::Two(28) => {
            let a = state.stack.pop();
            let b = state.stack.pop();
            state.stack.push(Entry {
                value: a.map_or(Num::Int(0), |e| e.value),
                token_ref: None,
            });
            state.stack.push(Entry {
                value: b.map_or(Num::Int(0), |e| e.value),
                token_ref: None,
            });
        }
        DictOp::Two(29) => {
            let index = pop_value(state).to_i();
            let entry = ruby_slice_get(&state.stack, (-1i64).saturating_sub(index))
                .or_else(|| state.stack.last())
                .copied();
            let value = entry.map_or(Num::Int(0), |e| e.value);
            push_value(state, value);
        }
        DictOp::Two(30) => {
            let shift = pop_value(state).to_i();
            let count = pop_value(state).to_i();
            if count > 0 && count <= state.stack.len() as i64 {
                let count = count as usize;
                let slice = state.stack.split_off(state.stack.len() - count);
                let shift = (((shift % count as i64) + count as i64) % count as i64) as usize;
                let mut rotated: Vec<Entry> = Vec::with_capacity(count);
                for entry in slice[count - shift..]
                    .iter()
                    .chain(slice[..count - shift].iter())
                {
                    rotated.push(Entry {
                        value: entry.value,
                        token_ref: None,
                    });
                }
                state.stack.extend(rotated);
            }
        }
        _ => state.stack.clear(),
    }
}

fn transient_set(transient: &mut Vec<Option<Num>>, index: i64, value: Num) {
    let idx = if index < 0 {
        transient.len() as i64 + index
    } else {
        index
    };
    if idx < 0 {
        return;
    }
    let idx = idx as usize;
    if idx >= transient.len() {
        transient.resize(idx + 1, None);
    }
    transient[idx] = Some(value);
}

fn transient_get(transient: &[Option<Num>], index: i64) -> Option<Num> {
    let idx = if index < 0 {
        transient.len() as i64 + index
    } else {
        index
    };
    if idx < 0 {
        return None;
    }
    transient.get(idx as usize).copied().flatten()
}

fn serialize_program(pid: ProgramId, tokens: &[Token], decisions: &Decisions) -> Vec<u8> {
    let map = decisions.get(&pid);
    let mut out = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if let Some(decision) = map.and_then(|m| m.get(&index)) {
            match decision {
                Decision::Remove => continue,
                Decision::Replace(bytes) => {
                    out.extend_from_slice(bytes);
                    continue;
                }
                Decision::Keep => {}
            }
        }
        out.extend_from_slice(&token.raw);
    }
    out
}
