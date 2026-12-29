//! CFF2 CharString interpretation into a path, static CharString writing and
//! path bounds (ports of `Tables::Cff::CharString` in CFF2 mode,
//! `Cff2CharstringWriter` and `Cff2Instancer#path_bounds`).

use super::super::bytes::*;
use super::varstore::VarStore;

#[derive(Clone, Debug)]
pub(crate) enum PathCmd {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    CurveTo {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x: f64,
        y: f64,
    },
}

pub(crate) struct CharStringContext<'a> {
    pub global_subrs: &'a [Vec<u8>],
    pub local_subrs: Option<&'a [Vec<u8>]>,
    pub var_store: Option<&'a VarStore>,
    pub coords: &'a [f64],
}

const MAX_OPS: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Hstem,
    Vstem,
    Vmoveto,
    Rlineto,
    Hlineto,
    Vlineto,
    Rrcurveto,
    Callsubr,
    Return,
    Endchar,
    Hstemhm,
    Hintmask,
    Cntrmask,
    Rmoveto,
    Hmoveto,
    Vstemhm,
    Rcurveline,
    Rlinecurve,
    Vvcurveto,
    Hhcurveto,
    Callgsubr,
    Vhcurveto,
    Hvcurveto,
    And,
    Or,
    Not,
    Abs,
    Add,
    Sub,
    Div,
    Neg,
    Eq,
    Drop,
    Put,
    Get,
    Ifelse,
    Random,
    Mul,
    Sqrt,
    Dup,
    Exch,
    Index,
    Roll,
    Hflex,
    Flex,
    Hflex1,
    Flex1,
    Vsindex,
    Blend,
    Unknown,
}

struct Frame<'a> {
    bytes: &'a [u8],
    pos: usize,
    is_subr: bool,
}

struct Interp<'a> {
    ctx: &'a CharStringContext<'a>,
    stack: Vec<f64>,
    transients: Vec<f64>,
    stems: usize,
    x: f64,
    y: f64,
    path: Vec<PathCmd>,
    store_index: i64,
    ops: usize,
    frames: Vec<Frame<'a>>,
}

fn read_operator(bytes: &[u8], pos: &mut usize, first: u8) -> R<Op> {
    if first == 12 {
        let second = *bytes
            .get(*pos)
            .ok_or_else(|| corrupted("Unexpected end of CharString"))?;
        *pos += 1;
        Ok(match second {
            3 => Op::And,
            4 => Op::Or,
            5 => Op::Not,
            9 => Op::Abs,
            10 => Op::Add,
            11 => Op::Sub,
            12 => Op::Div,
            14 => Op::Neg,
            15 => Op::Eq,
            18 => Op::Drop,
            20 => Op::Put,
            21 => Op::Get,
            22 => Op::Ifelse,
            23 => Op::Random,
            24 => Op::Mul,
            26 => Op::Sqrt,
            27 => Op::Dup,
            28 => Op::Exch,
            29 => Op::Index,
            30 => Op::Roll,
            34 => Op::Hflex,
            35 => Op::Flex,
            36 => Op::Hflex1,
            37 => Op::Flex1,
            _ => Op::Unknown,
        })
    } else if first == 15 {
        Ok(Op::Vsindex)
    } else if first == 16 {
        Ok(Op::Blend)
    } else {
        Ok(match first {
            1 => Op::Hstem,
            3 => Op::Vstem,
            4 => Op::Vmoveto,
            5 => Op::Rlineto,
            6 => Op::Hlineto,
            7 => Op::Vlineto,
            8 => Op::Rrcurveto,
            10 => Op::Callsubr,
            11 => Op::Return,
            14 => Op::Endchar,
            18 => Op::Hstemhm,
            19 => Op::Hintmask,
            20 => Op::Cntrmask,
            21 => Op::Rmoveto,
            22 => Op::Hmoveto,
            23 => Op::Vstemhm,
            24 => Op::Rcurveline,
            25 => Op::Rlinecurve,
            26 => Op::Vvcurveto,
            27 => Op::Hhcurveto,
            29 => Op::Callgsubr,
            30 => Op::Vhcurveto,
            31 => Op::Hvcurveto,
            _ => Op::Unknown,
        })
    }
}

fn read_number(bytes: &[u8], pos: &mut usize) -> R<f64> {
    let byte = *bytes
        .get(*pos)
        .ok_or_else(|| corrupted("Unexpected end of CharString"))?;
    *pos += 1;
    let next = |pos: &mut usize| -> R<u8> {
        let b = *bytes
            .get(*pos)
            .ok_or_else(|| corrupted("Unexpected end of CharString"))?;
        *pos += 1;
        Ok(b)
    };
    match byte {
        28 => {
            let b1 = bytes
                .get(*pos)
                .ok_or_else(|| corrupted("Unexpected end of CharString reading shortint"))?;
            let b2 = bytes
                .get(*pos + 1)
                .ok_or_else(|| corrupted("Unexpected end of CharString reading shortint"))?;
            *pos += 2;
            Ok(f64::from(i16::from_be_bytes([*b1, *b2])))
        }
        32..=246 => Ok(f64::from(i32::from(byte) - 139)),
        247..=250 => {
            let b2 = next(pos)
                .map_err(|_| corrupted("Unexpected end of CharString reading positive integer"))?;
            Ok((f64::from(byte) - 247.0) * 256.0 + f64::from(b2) + 108.0)
        }
        251..=254 => {
            let b2 = next(pos)
                .map_err(|_| corrupted("Unexpected end of CharString reading negative integer"))?;
            Ok(-(f64::from(byte) - 251.0) * 256.0 - f64::from(b2) - 108.0)
        }
        255 => {
            let b = bytes
                .get(*pos..*pos + 4)
                .ok_or_else(|| corrupted("Unexpected end of CharString reading fixed-point"))?;
            *pos += 4;
            let value = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            Ok(f64::from(value) / 65536.0)
        }
        other => Err(corrupted(format!(
            "Invalid CharString number byte: {other}"
        ))),
    }
}

fn bias_for(count: usize) -> f64 {
    if count < 1240 {
        107.0
    } else if count < 33900 {
        1131.0
    } else {
        32768.0
    }
}

impl<'a> Interp<'a> {
    fn count_op(&mut self) -> R<()> {
        self.ops += 1;
        if self.ops > MAX_OPS {
            return Err(corrupted("charstring operation budget exceeded"));
        }
        Ok(())
    }

    fn move_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.path.push(PathCmd::MoveTo {
            x: self.x,
            y: self.y,
        });
    }

    fn line_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.path.push(PathCmd::LineTo {
            x: self.x,
            y: self.y,
        });
    }

    fn curve_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x: f64, y: f64) {
        self.x = x;
        self.y = y;
        self.path.push(PathCmd::CurveTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        });
    }

    fn add_curve(&mut self, dx1: f64, dy1: f64, dx2: f64, dy2: f64, dx3: f64, dy3: f64) {
        let x1 = self.x + dx1;
        let y1 = self.y + dy1;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        let x = x2 + dx3;
        let y = y2 + dy3;
        self.curve_to(x1, y1, x2, y2, x, y);
    }

    fn rrcurveto(&mut self) {
        while self.stack.len() >= 6 {
            let dx1 = self.stack.remove(0);
            let dy1 = self.stack.remove(0);
            let dx2 = self.stack.remove(0);
            let dy2 = self.stack.remove(0);
            let dx3 = self.stack.remove(0);
            let dy3 = self.stack.remove(0);
            let x1 = self.x + dx1;
            let y1 = self.y + dy1;
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
        }
        self.stack.clear();
    }

    fn hhcurveto(&mut self) {
        if self.stack.len() % 2 == 1 {
            let dy1 = self.stack.remove(0);
            self.y += dy1;
        }
        while self.stack.len() >= 4 {
            let dx1 = self.stack.remove(0);
            let dx2 = self.stack.remove(0);
            let dy2 = self.stack.remove(0);
            let dx3 = self.stack.remove(0);
            let x1 = self.x + dx1;
            let y1 = self.y;
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2;
            self.curve_to(x1, y1, x2, y2, x, y);
        }
        self.stack.clear();
    }

    fn vvcurveto(&mut self) {
        if self.stack.len() % 2 == 1 {
            let dx1 = self.stack.remove(0);
            self.x += dx1;
        }
        while self.stack.len() >= 4 {
            let dy1 = self.stack.remove(0);
            let dx2 = self.stack.remove(0);
            let dy2 = self.stack.remove(0);
            let dy3 = self.stack.remove(0);
            let x1 = self.x;
            let y1 = self.y + dy1;
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
        }
        self.stack.clear();
    }

    fn hvcurveto(&mut self) {
        let mut horizontal_first = true;
        while self.stack.len() >= 4 {
            let (x1, y1, dx2, dy2, dx3, dy3);
            if horizontal_first {
                let dx1 = self.stack.remove(0);
                dx2 = self.stack.remove(0);
                dy2 = self.stack.remove(0);
                dy3 = self.stack.remove(0);
                dx3 = if self.stack.len() == 1 {
                    self.stack.remove(0)
                } else {
                    0.0
                };
                x1 = self.x + dx1;
                y1 = self.y;
            } else {
                let dy1 = self.stack.remove(0);
                dx2 = self.stack.remove(0);
                dy2 = self.stack.remove(0);
                dx3 = self.stack.remove(0);
                dy3 = if self.stack.len() == 1 {
                    self.stack.remove(0)
                } else {
                    0.0
                };
                x1 = self.x;
                y1 = self.y + dy1;
            }
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
            horizontal_first = !horizontal_first;
        }
        self.stack.clear();
    }

    fn vhcurveto(&mut self) {
        let mut vertical_first = true;
        while self.stack.len() >= 4 {
            let (x1, y1, dx2, dy2, dx3, dy3);
            if vertical_first {
                let dy1 = self.stack.remove(0);
                dx2 = self.stack.remove(0);
                dy2 = self.stack.remove(0);
                dx3 = self.stack.remove(0);
                dy3 = if self.stack.len() == 1 {
                    self.stack.remove(0)
                } else {
                    0.0
                };
                x1 = self.x;
                y1 = self.y + dy1;
            } else {
                let dx1 = self.stack.remove(0);
                dx2 = self.stack.remove(0);
                dy2 = self.stack.remove(0);
                dy3 = self.stack.remove(0);
                dx3 = if self.stack.len() == 1 {
                    self.stack.remove(0)
                } else {
                    0.0
                };
                x1 = self.x + dx1;
                y1 = self.y;
            }
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
            vertical_first = !vertical_first;
        }
        self.stack.clear();
    }

    fn rcurveline(&mut self) {
        while self.stack.len() > 2 {
            if self.stack.len() < 6 {
                break;
            }
            let dx1 = self.stack.remove(0);
            let dy1 = self.stack.remove(0);
            let dx2 = self.stack.remove(0);
            let dy2 = self.stack.remove(0);
            let dx3 = self.stack.remove(0);
            let dy3 = self.stack.remove(0);
            let x1 = self.x + dx1;
            let y1 = self.y + dy1;
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
        }
        if self.stack.len() == 2 {
            let dx = self.stack.remove(0);
            let dy = self.stack.remove(0);
            self.x += dx;
            self.y += dy;
            self.path.push(PathCmd::LineTo {
                x: self.x,
                y: self.y,
            });
        }
        self.stack.clear();
    }

    fn rlinecurve(&mut self) {
        while self.stack.len() > 6 {
            let dx = self.stack.remove(0);
            let dy = self.stack.remove(0);
            self.x += dx;
            self.y += dy;
            self.path.push(PathCmd::LineTo {
                x: self.x,
                y: self.y,
            });
        }
        if self.stack.len() == 6 {
            let dx1 = self.stack.remove(0);
            let dy1 = self.stack.remove(0);
            let dx2 = self.stack.remove(0);
            let dy2 = self.stack.remove(0);
            let dx3 = self.stack.remove(0);
            let dy3 = self.stack.remove(0);
            let x1 = self.x + dx1;
            let y1 = self.y + dy1;
            let x2 = x1 + dx2;
            let y2 = y1 + dy2;
            let x = x2 + dx3;
            let y = y2 + dy3;
            self.curve_to(x1, y1, x2, y2, x, y);
        }
        self.stack.clear();
    }

    fn flex_operator(&mut self, op: Op) -> R<()> {
        match op {
            Op::Hflex => {
                let a = self.shift_args(7)?;
                self.add_curve(a[0], 0.0, a[1], a[2], a[3], 0.0);
                self.add_curve(a[4], 0.0, a[5], -a[2], a[6], 0.0);
            }
            Op::Flex => {
                let a = self.shift_args(13)?;
                self.add_curve(a[0], a[1], a[2], a[3], a[4], a[5]);
                self.add_curve(a[6], a[7], a[8], a[9], a[10], a[11]);
            }
            Op::Hflex1 => {
                let a = self.shift_args(9)?;
                self.add_curve(a[0], a[1], a[2], a[3], a[4], 0.0);
                self.add_curve(a[5], 0.0, a[6], a[7], a[8], -(a[1] + a[3] + a[7]));
            }
            Op::Flex1 => {
                let a = self.shift_args(11)?;
                let dx = a[0] + a[2] + a[4] + a[6] + a[8];
                let dy = a[1] + a[3] + a[5] + a[7] + a[9];
                self.add_curve(a[0], a[1], a[2], a[3], a[4], a[5]);
                if dx.abs() > dy.abs() {
                    self.add_curve(a[6], a[7], a[8], a[9], a[10], -dy);
                } else {
                    self.add_curve(a[6], a[7], a[8], a[9], -dx, a[10]);
                }
            }
            _ => unreachable!(),
        }
        self.stack.clear();
        Ok(())
    }

    fn shift_args(&mut self, n: usize) -> R<Vec<f64>> {
        if self.stack.len() < n {
            return Err(corrupted("Operator is missing operands"));
        }
        Ok(self.stack.drain(0..n).collect())
    }

    fn transient_index(index: f64, len: usize) -> R<usize> {
        if index.fract() != 0.0 {
            return Err(corrupted("no implicit conversion of Float into Integer"));
        }
        let i = index as i64;
        if i < 0 {
            let real = len as i64 + i;
            if real < 0 {
                return Err(corrupted("index too small for array"));
            }
            Ok(real as usize)
        } else {
            Ok(i as usize)
        }
    }

    fn blend(&mut self) -> R<()> {
        if self.stack.is_empty() {
            return Ok(());
        }
        let count = self.stack.pop().unwrap() as i64;
        if count <= 0 {
            return Ok(());
        }
        let count = count as usize;
        let regions = self
            .ctx
            .var_store
            .map(|s| s.region_count(self.store_index))
            .unwrap_or(0);
        let needed = count * (regions + 1);
        if self.stack.len() < needed {
            return Err(corrupted(format!(
                "Blend operator requires {needed} operands, got {}",
                self.stack.len()
            )));
        }
        let operands = self.stack.split_off(self.stack.len() - needed);
        let scalars = self
            .ctx
            .var_store
            .map(|s| s.scalars(self.store_index, Some(self.ctx.coords)))
            .unwrap_or_default();
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            let mut delta = 0.0f64;
            for r in 0..regions {
                delta += operands[count + i * regions + r] * scalars.get(r).copied().unwrap_or(0.0);
            }
            let delta = (delta + 0.5).floor();
            values.push(operands[i] + delta);
        }
        self.stack.extend(values);
        Ok(())
    }

    fn execute(&mut self, op: Op, frame_idx: usize) -> R<()> {
        match op {
            Op::Rmoveto => {
                if self.stack.len() < 2 {
                    return Ok(());
                }
                let dy = self.stack.pop().unwrap();
                let dx = self.stack.pop().unwrap();
                self.move_to(dx, dy);
                self.stack.clear();
            }
            Op::Hmoveto => {
                if self.stack.is_empty() {
                    return Ok(());
                }
                let dx = self.stack.pop().unwrap();
                self.move_to(dx, 0.0);
                self.stack.clear();
            }
            Op::Vmoveto => {
                if self.stack.is_empty() {
                    return Ok(());
                }
                let dy = self.stack.pop().unwrap();
                self.move_to(0.0, dy);
                self.stack.clear();
            }
            Op::Rlineto => {
                while self.stack.len() >= 2 {
                    let dx = self.stack.remove(0);
                    let dy = self.stack.remove(0);
                    self.line_to(dx, dy);
                }
                self.stack.clear();
            }
            Op::Hlineto => {
                let mut horizontal = true;
                while !self.stack.is_empty() {
                    let delta = self.stack.remove(0);
                    if horizontal {
                        self.line_to(delta, 0.0);
                    } else {
                        self.line_to(0.0, delta);
                    }
                    horizontal = !horizontal;
                }
                self.stack.clear();
            }
            Op::Vlineto => {
                let mut vertical = true;
                while !self.stack.is_empty() {
                    let delta = self.stack.remove(0);
                    if vertical {
                        self.line_to(0.0, delta);
                    } else {
                        self.line_to(delta, 0.0);
                    }
                    vertical = !vertical;
                }
                self.stack.clear();
            }
            Op::Rrcurveto => self.rrcurveto(),
            Op::Hhcurveto => self.hhcurveto(),
            Op::Vvcurveto => self.vvcurveto(),
            Op::Hvcurveto => self.hvcurveto(),
            Op::Vhcurveto => self.vhcurveto(),
            Op::Rcurveline => self.rcurveline(),
            Op::Rlinecurve => self.rlinecurve(),
            Op::Endchar => self.stack.clear(),
            Op::Hstem | Op::Vstem | Op::Hstemhm | Op::Vstemhm => {
                self.stems = self.stems.saturating_add(self.stack.len() / 2);
                self.stack.clear();
            }
            Op::Hintmask | Op::Cntrmask => {
                self.stems = self.stems.saturating_add(self.stack.len() / 2);
                self.stack.clear();
                let hint_bytes = (self.stems + 7) / 8;
                let pos = &mut self.frames[frame_idx].pos;
                *pos = pos.saturating_add(hint_bytes);
            }
            Op::Callsubr => {
                if self.stack.is_empty() {
                    return Ok(());
                }
                let subr_num = self.stack.pop().unwrap();
                let Some(subrs) = self.ctx.local_subrs else {
                    return Ok(());
                };
                let bias = bias_for(subrs.len());
                let at = subr_num + bias;
                if at >= 0.0 && at < subrs.len() as f64 {
                    let idx = at as usize;
                    self.frames.push(Frame {
                        bytes: &subrs[idx],
                        pos: 0,
                        is_subr: true,
                    });
                }
            }
            Op::Callgsubr => {
                if self.stack.is_empty() {
                    return Ok(());
                }
                let subr_num = self.stack.pop().unwrap();
                let subrs = self.ctx.global_subrs;
                let bias = bias_for(subrs.len());
                let at = subr_num + bias;
                if at >= 0.0 && at < subrs.len() as f64 {
                    let idx = at as usize;
                    self.frames.push(Frame {
                        bytes: &subrs[idx],
                        pos: 0,
                        is_subr: true,
                    });
                }
            }
            Op::Return => {}
            Op::Add => {
                if self.stack.len() >= 2 {
                    let b = self.stack.pop().unwrap();
                    let a = self.stack.pop().unwrap();
                    self.stack.push(a + b);
                }
            }
            Op::Sub => {
                if self.stack.len() >= 2 {
                    let b = self.stack.pop().unwrap();
                    let a = self.stack.pop().unwrap();
                    self.stack.push(a - b);
                }
            }
            Op::Mul => {
                if self.stack.len() >= 2 {
                    let b = self.stack.pop().unwrap();
                    let a = self.stack.pop().unwrap();
                    self.stack.push(a * b);
                }
            }
            Op::Div => {
                if self.stack.len() >= 2 {
                    let b = self.stack.pop().unwrap();
                    let a = self.stack.pop().unwrap();
                    if b != 0.0 {
                        self.stack.push(a / b);
                    }
                }
            }
            Op::Neg => {
                if let Some(a) = self.stack.pop() {
                    self.stack.push(-a);
                }
            }
            Op::Abs => {
                if let Some(a) = self.stack.pop() {
                    self.stack.push(a.abs());
                }
            }
            Op::Sqrt => {
                if let Some(a) = self.stack.pop() {
                    if a >= 0.0 {
                        self.stack.push(a.sqrt());
                    }
                }
            }
            Op::Drop => {
                self.stack.pop();
            }
            Op::Exch => {
                let n = self.stack.len();
                if n >= 2 {
                    self.stack.swap(n - 1, n - 2);
                } else {
                    return Err(corrupted("index too small for array"));
                }
            }
            Op::Dup => {
                if let Some(&last) = self.stack.last() {
                    self.stack.push(last);
                }
            }
            Op::Put => {
                if self.stack.len() < 2 {
                    return Err(corrupted("no implicit conversion of nil into Integer"));
                }
                let value = self.stack.pop().unwrap();
                let index = self.stack.pop().unwrap();
                let at = Self::transient_index(index, self.transients.len())?;
                if self.transients.len() <= at {
                    self.transients.resize(at + 1, 0.0);
                }
                self.transients[at] = value;
            }
            Op::Get => {
                if self.stack.is_empty() {
                    return Err(corrupted("no implicit conversion of nil into Integer"));
                }
                let index = self.stack.pop().unwrap();
                let len = self.transients.len();
                let value = Self::transient_index(index, len)
                    .ok()
                    .and_then(|i| self.transients.get(i).copied())
                    .unwrap_or(0.0);
                self.stack.push(value);
            }
            Op::Vsindex => {
                let index = self.stack.pop().unwrap_or(0.0) as i64;
                self.store_index = if index < 0 { 0 } else { index };
            }
            Op::Blend => self.blend()?,
            Op::Hflex | Op::Flex | Op::Hflex1 | Op::Flex1 => self.flex_operator(op)?,
            Op::And
            | Op::Or
            | Op::Not
            | Op::Eq
            | Op::Ifelse
            | Op::Random
            | Op::Index
            | Op::Roll => {}
            Op::Unknown => self.stack.clear(),
        }
        Ok(())
    }

    fn run(&mut self, main: &'a [u8]) -> R<Vec<PathCmd>> {
        self.frames.push(Frame {
            bytes: main,
            pos: 0,
            is_subr: false,
        });
        while let Some(top) = self.frames.last() {
            if top.pos >= top.bytes.len() {
                self.frames.pop();
                continue;
            }
            self.count_op()?;
            let idx = self.frames.len() - 1;
            let byte = self.frames[idx].bytes[self.frames[idx].pos];
            self.frames[idx].pos += 1;
            if byte <= 31 && byte != 28 {
                let bytes = self.frames[idx].bytes;
                let mut pos = self.frames[idx].pos;
                let op = read_operator(bytes, &mut pos, byte)?;
                self.frames[idx].pos = pos;
                if op == Op::Return && self.frames[idx].is_subr {
                    self.frames.pop();
                    continue;
                }
                self.execute(op, idx)?;
                if op == Op::Endchar && !self.frames[idx].is_subr {
                    break;
                }
            } else {
                let bytes = self.frames[idx].bytes;
                let mut pos = self.frames[idx].pos - 1;
                let number = read_number(bytes, &mut pos)?;
                self.frames[idx].pos = pos;
                self.stack.push(number);
            }
        }
        Ok(std::mem::take(&mut self.path))
    }
}

pub(crate) fn interpret(data: &[u8], ctx: &CharStringContext) -> R<Vec<PathCmd>> {
    let mut interp = Interp {
        ctx,
        stack: Vec::new(),
        transients: Vec::new(),
        stems: 0,
        x: 0.0,
        y: 0.0,
        path: Vec::new(),
        store_index: 0,
        ops: 0,
        frames: Vec::new(),
    };
    interp
        .run(data)
        .map_err(|e| corrupted(format!("Failed to parse CharString: {}", e.message)))
}

pub(crate) fn write_path(path: &[PathCmd]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut x = 0.0f64;
    let mut y = 0.0f64;
    for cmd in path {
        match *cmd {
            PathCmd::MoveTo { x: nx, y: ny } => {
                emit_operands(&mut out, &[nx - x, ny - y]);
                out.push(21);
                x = nx;
                y = ny;
            }
            PathCmd::LineTo { x: nx, y: ny } => {
                emit_operands(&mut out, &[nx - x, ny - y]);
                out.push(5);
                x = nx;
                y = ny;
            }
            PathCmd::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x: nx,
                y: ny,
            } => {
                emit_operands(
                    &mut out,
                    &[x1 - x, y1 - y, x2 - x1, y2 - y1, nx - x2, ny - y2],
                );
                out.push(8);
                x = nx;
                y = ny;
            }
        }
    }
    out
}

fn emit_operands(out: &mut Vec<u8>, values: &[f64]) {
    for &value in values {
        emit_number(out, value);
    }
}

fn emit_number(out: &mut Vec<u8>, value: f64) {
    let integer = value.round() as i64;
    if (value - integer as f64).abs() < 1e-6 {
        emit_integer(out, integer);
    } else {
        out.push(255);
        let scaled = (value * 65_536.0).round() as i64;
        out.extend((scaled as i32).to_be_bytes());
    }
}

fn emit_integer(out: &mut Vec<u8>, value: i64) {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let adjusted = value - 108;
        out.push((247 + adjusted / 256) as u8);
        out.push((adjusted % 256) as u8);
    } else if (-1131..=-108).contains(&value) {
        let adjusted = -value - 108;
        out.push((251 + adjusted / 256) as u8);
        out.push((adjusted % 256) as u8);
    } else if (-32768..=32767).contains(&value) {
        out.push(28);
        out.extend((value as i16).to_be_bytes());
    } else {
        out.push(255);
        out.extend(((value.wrapping_mul(65_536)) as i32).to_be_bytes());
    }
}

pub(crate) fn path_bounds(path: &[PathCmd]) -> Option<[f64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut cx = 0.0f64;
    let mut cy = 0.0f64;
    for cmd in path {
        match *cmd {
            PathCmd::MoveTo { x, y } | PathCmd::LineTo { x, y } => {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                cx = x;
                cy = y;
            }
            PathCmd::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let xs = cubic_distribution(cx, x1, x2, x);
                let ys = cubic_distribution(cy, y1, y2, y);
                min_x = min_x.min(xs[0]);
                max_x = max_x.max(xs[1]);
                min_y = min_y.min(ys[0]);
                max_y = max_y.max(ys[1]);
                cx = x;
                cy = y;
            }
        }
    }
    if min_x == f64::INFINITY {
        return None;
    }
    Some([min_x, min_y, max_x, max_y])
}

fn cubic_distribution(start: f64, ctrl1: f64, ctrl2: f64, finish: f64) -> [f64; 2] {
    let mut values = vec![start, finish];
    let a = -start + (3.0 * ctrl1) - (3.0 * ctrl2) + finish;
    let b = (2.0 * start) - (4.0 * ctrl1) + (2.0 * ctrl2);
    let c = -start + ctrl1;
    for t in quadratic_roots(a, b, c) {
        if t > 0.0 && t < 1.0 {
            let u = 1.0 - t;
            values.push(
                (u * u * u * start)
                    + (3.0 * u * u * t * ctrl1)
                    + (3.0 * u * t * t * ctrl2)
                    + (t * t * t * finish),
            );
        }
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    [min, max]
}

fn quadratic_roots(a: f64, b: f64, c: f64) -> Vec<f64> {
    if a.abs() < 1e-12 {
        return if b.abs() < 1e-12 {
            Vec::new()
        } else {
            vec![-c / b]
        };
    }
    let discriminant = (b * b) - (4.0 * a * c);
    if discriminant < 0.0 {
        return Vec::new();
    }
    let root = discriminant.sqrt();
    vec![(-b + root) / (2.0 * a), (-b - root) / (2.0 * a)]
}

fn ruby_round_digits(value: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (value * f).round() / f
}

pub(crate) fn floor_bound(value: f64) -> i64 {
    ruby_round_digits(value, 6).floor() as i64
}

pub(crate) fn ceil_bound(value: f64) -> i64 {
    ruby_round_digits(value, 6).ceil() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CharStringContext<'static> {
        CharStringContext {
            global_subrs: &[],
            local_subrs: None,
            var_store: None,
            coords: &[],
        }
    }

    fn points(path: &[PathCmd]) -> Vec<(f64, f64)> {
        path.iter()
            .map(|c| match *c {
                PathCmd::MoveTo { x, y } | PathCmd::LineTo { x, y } => (x, y),
                PathCmd::CurveTo { x, y, .. } => (x, y),
            })
            .collect()
    }

    #[test]
    fn moveto_lineto_and_curveto_build_a_path() {
        // 100 100 rmoveto 50 0 rlineto 0 0 10 10 10 0 rrcurveto endchar
        let program = [
            139 + 100,
            139 + 100,
            21,
            139 + 50,
            139,
            5,
            139,
            139,
            139 + 10,
            139 + 10,
            139 + 10,
            139,
            8,
            14,
        ];
        let path = interpret(&program, &ctx()).unwrap();
        assert_eq!(path.len(), 3);
        assert_eq!(
            points(&path),
            vec![(100.0, 100.0), (150.0, 100.0), (170.0, 110.0)]
        );
    }

    #[test]
    fn blend_at_location_with_rounding() {
        let store_data = {
            let mut store = Vec::new();
            store.extend(1u16.to_be_bytes());
            store.extend(12u32.to_be_bytes());
            store.extend(1u16.to_be_bytes());
            store.extend(22u32.to_be_bytes());
            store.extend(1u16.to_be_bytes());
            store.extend(1u16.to_be_bytes());
            for v in [0i16, 16_384, 16_384] {
                store.extend(v.to_be_bytes());
            }
            for v in [1u16, 1, 1, 0] {
                store.extend(v.to_be_bytes());
            }
            let mut data = Vec::new();
            data.extend((store.len() as u16).to_be_bytes());
            data.extend(&store);
            data
        };
        let store = VarStore::read(&store_data, 0).unwrap();
        let coords = [0.5f64];
        let c = CharStringContext {
            global_subrs: &[],
            local_subrs: None,
            var_store: Some(&store),
            coords: &coords,
        };
        // 10 20 5 2 blend rmoveto 0 5 rlineto endchar: bases 10,20 deltas 5,2
        // at 0.5 -> 12.5 rounded to 13 and 21.
        let program = [
            139 + 10,
            139 + 20,
            139 + 5,
            139 + 2,
            139 + 2,
            16,
            21,
            139,
            139 + 5,
            5,
            14,
        ];
        let path = interpret(&program, &c).unwrap();
        assert_eq!(points(&path), vec![(13.0, 21.0), (13.0, 26.0)]);
        let written = write_path(&path);
        assert_eq!(written, [139 + 13, 139 + 21, 21, 139, 139 + 5, 5]);
    }

    #[test]
    fn bounds_of_a_curve_match_ruby() {
        let path = vec![
            PathCmd::MoveTo { x: 0.0, y: 0.0 },
            PathCmd::CurveTo {
                x1: 0.0,
                y1: 100.0,
                x2: 100.0,
                y2: 100.0,
                x: 100.0,
                y: 0.0,
            },
        ];
        let b = path_bounds(&path).unwrap();
        assert_eq!(b, [0.0, 0.0, 100.0, 75.0]);
    }
}
