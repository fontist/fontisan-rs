//! Sparse Bit Set encoding (W3C IFT §5.3.3).
//!
//! A sparse bit set is a B-ary tree of height H (B in {2, 4, 8, 32}) packed as
//! an LSB-first bit string after a one-byte header. An all-zero node means the
//! node's whole interval is in the set; otherwise each 1 bit selects a child
//! (the tuple itself at depth == H). Nodes are visited breadth-first (FIFO).
//!
//! The decoder returns the consumed byte length so a patch map entry can
//! continue parsing the bytes that follow the set.

use super::IftError;
use std::collections::{BTreeSet, VecDeque};

/// The largest Unicode code point; decoded values above it are ignored.
pub const MAX_CODE_POINT: u32 = 0x10_FFFF;

/// Tree branch factor (`Sparse Bit Set` branch factor encoding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchFactor {
    B2,
    B4,
    B8,
    B32,
}

impl BranchFactor {
    /// The encoding's two header bits: 0=2, 1=4, 2=8, 3=32.
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::B2),
            1 => Some(Self::B4),
            2 => Some(Self::B8),
            3 => Some(Self::B32),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::B2 => 0,
            Self::B4 => 1,
            Self::B8 => 2,
            Self::B32 => 3,
        }
    }

    pub fn value(self) -> u32 {
        match self {
            Self::B2 => 2,
            Self::B4 => 4,
            Self::B8 => 8,
            Self::B32 => 32,
        }
    }

    /// Maximum encoded height for this branch factor (spec table).
    pub fn max_height(self) -> u8 {
        match self {
            Self::B2 => 31,
            Self::B4 => 16,
            Self::B8 => 11,
            Self::B32 => 7,
        }
    }
}

/// Recommended branch factor (spec: 4 gives the smallest encodings for most
/// Unicode code point sets).
pub const RECOMMENDED_BRANCH: BranchFactor = BranchFactor::B4;

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl BitReader<'_> {
    /// Read `n` bits (n <= 32), least-significant bit first.
    fn read_bits(&mut self, n: usize) -> Option<u32> {
        let mut value: u64 = 0;
        for i in 0..n {
            let index = self.bit + i;
            let byte = *self.data.get(index / 8)?;
            let bit = (byte >> (index % 8)) & 1;
            value |= u64::from(bit) << i;
        }
        self.bit += n;
        Some(value as u32)
    }

    fn consumed_bytes(&self) -> usize {
        self.bit.div_ceil(8)
    }
}

struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bits: 0,
        }
    }

    /// Append `n` bits (n <= 32) least-significant bit first.
    fn write_bits(&mut self, value: u32, n: usize) {
        for i in 0..n {
            if self.bits % 8 == 0 {
                self.bytes.push(0);
            }
            if (value >> i) & 1 != 0 {
                let byte = self.bits / 8;
                self.bytes[byte] |= 1 << (self.bits % 8);
            }
            self.bits += 1;
        }
    }
}

fn pow_b(b: u64, exp: u32) -> u64 {
    let mut v = 1u64;
    for _ in 0..exp {
        v *= b;
    }
    v
}

/// Decode a sparse bit set: returns the code points (bias applied) and the
/// number of bytes consumed (including the header byte).
pub fn decode(data: &[u8], bias: u32) -> Result<(BTreeSet<u32>, usize), IftError> {
    let invalid = |msg: &str| IftError::invalid(format!("sparse bit set: {msg}"));
    let header = *data.first().ok_or_else(|| invalid("missing header byte"))?;
    if header & 0x80 != 0 {
        return Err(invalid("header reserved bit 7 is set"));
    }
    let branch =
        BranchFactor::from_code(header & 0b11).ok_or_else(|| invalid("bad branch factor"))?;
    let height = (header >> 2) & 0x1F;
    if height > branch.max_height() {
        return Err(invalid(&format!(
            "height {height} exceeds the maximum {} for branch factor {}",
            branch.max_height(),
            branch.value()
        )));
    }
    if height == 0 {
        return Ok((BTreeSet::new(), 1));
    }

    let b = branch.value() as usize;
    let mut reader = BitReader {
        data: &data[1..],
        bit: 0,
    };
    let mut queue: VecDeque<(u64, u8)> = VecDeque::new();
    queue.push_back((0, 1));
    let mut set = BTreeSet::new();

    while let Some((start, depth)) = queue.pop_front() {
        let bits = reader
            .read_bits(b)
            .ok_or_else(|| invalid("tree data ended before the tree was complete"))?;
        if bits == 0 {
            let span = pow_b(u64::from(branch.value()), u32::from(height - depth + 1));
            let lo = start + u64::from(bias);
            if lo <= u64::from(MAX_CODE_POINT) {
                let hi = (lo + span).min(u64::from(MAX_CODE_POINT) + 1);
                for v in lo..hi {
                    set.insert(v as u32);
                }
            }
        } else {
            let child_span = pow_b(u64::from(branch.value()), u32::from(height - depth));
            for i in 0..b {
                if (bits >> i) & 1 == 0 {
                    continue;
                }
                if depth == height {
                    let v = start + i as u64 + u64::from(bias);
                    if v <= u64::from(MAX_CODE_POINT) {
                        set.insert(v as u32);
                    }
                } else {
                    queue.push_back((start + i as u64 * child_span, depth + 1));
                }
            }
        }
    }

    Ok((set, 1 + reader.consumed_bytes()))
}

/// Encode `points` with `bias`: values stored in the set are `point - bias`.
/// Picks the minimal height that covers the largest stored value.
pub fn encode(
    points: &BTreeSet<u32>,
    bias: u32,
    branch: BranchFactor,
) -> Result<Vec<u8>, IftError> {
    let invalid = |msg: String| IftError::invalid(format!("sparse bit set: {msg}"));
    let mut sorted: Vec<u32> = Vec::with_capacity(points.len());
    for &p in points {
        let stored = p
            .checked_sub(bias)
            .ok_or_else(|| invalid(format!("codepoint {p} is below the bias {bias}")))?;
        if stored > MAX_CODE_POINT {
            return Err(invalid(format!("codepoint {p} is above U+10FFFF")));
        }
        sorted.push(stored);
    }

    if sorted.is_empty() {
        return Ok(vec![(branch.code())]);
    }

    let b = branch.value() as usize;
    let max = u64::from(*sorted.last().expect("non-empty"));
    let mut height = 1u8;
    while pow_b(u64::from(branch.value()), u32::from(height)) <= max {
        height += 1;
    }
    if height > branch.max_height() {
        return Err(invalid(format!(
            "value {max} does not fit branch factor {} height limit {}",
            branch.value(),
            branch.max_height()
        )));
    }

    // Number of points in [lo, hi) via binary search (sorted is sorted).
    let count_in = |lo: u64, hi: u64| -> u64 {
        let lo = lo.min(u64::from(u32::MAX) + 1) as u32;
        let hi = hi.min(u64::from(u32::MAX) + 1) as u32;
        let a = sorted.partition_point(|&p| p < lo);
        let b_end = sorted.partition_point(|&p| p < hi);
        (b_end - a) as u64
    };
    let has_in = |lo: u64, hi: u64| -> bool {
        let lo = lo.min(u64::from(u32::MAX) + 1) as u32;
        let hi = hi.min(u64::from(u32::MAX) + 1) as u32;
        let a = sorted.partition_point(|&p| p < lo);
        sorted.get(a).is_some_and(|&p| p < hi)
    };

    let mut writer = BitWriter::new();
    let mut queue: VecDeque<(u64, u8)> = VecDeque::new();
    queue.push_back((0, 1));
    while let Some((start, depth)) = queue.pop_front() {
        let span = pow_b(u64::from(branch.value()), u32::from(height - depth + 1));
        if count_in(start, start + span) == span {
            // All-zero node encodes the whole interval.
            writer.write_bits(0, b);
            continue;
        }
        let child_span = pow_b(u64::from(branch.value()), u32::from(height - depth));
        let mut mask: u32 = 0;
        for i in 0..b {
            let child_start = start + i as u64 * child_span;
            if has_in(child_start, child_start + child_span) {
                mask |= 1 << i;
                if depth < height {
                    queue.push_back((child_start, depth + 1));
                }
            }
        }
        writer.write_bits(mask, b);
    }

    let header = branch.code() | (height << 2);
    let mut out = Vec::with_capacity(1 + writer.bytes.len());
    out.push(header);
    out.extend_from_slice(&writer.bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(values: &[u32]) -> BTreeSet<u32> {
        values.iter().copied().collect()
    }

    #[test]
    fn decodes_the_spec_example_branch_8_height_3() {
        let bytes = [0x0E, 0x21, 0x11, 0x01, 0x04, 0x02, 0x08];
        let (decoded, consumed) = decode(&bytes, 0).unwrap();
        assert_eq!(decoded, set(&[2, 33, 323]));
        assert_eq!(consumed, bytes.len());
        let encoded = encode(&decoded, 0, BranchFactor::B8).unwrap();
        assert_eq!(encoded, bytes);
    }

    #[test]
    fn decodes_the_spec_example_empty_set() {
        let (decoded, consumed) = decode(&[0x00], 0).unwrap();
        assert!(decoded.is_empty());
        assert_eq!(consumed, 1);
        assert_eq!(
            encode(&BTreeSet::new(), 0, BranchFactor::B2).unwrap(),
            vec![0x00]
        );
    }

    #[test]
    fn decodes_the_spec_example_branch_4_height_3_range() {
        let bytes = [0x0D, 0x03, 0x31];
        let (decoded, consumed) = decode(&bytes, 0).unwrap();
        assert_eq!(decoded, set(&(0..=17).collect::<Vec<_>>()));
        assert_eq!(consumed, bytes.len());
        let encoded = encode(&decoded, 0, BranchFactor::B4).unwrap();
        assert_eq!(encoded, bytes);
    }

    #[test]
    fn bias_is_added_and_out_of_range_values_are_ignored() {
        // Branch 4, height 1: bits for 0..4. Point 2 with bias 10 -> 12.
        let (decoded, _) = decode(&[0x05, 0x04], 10).unwrap();
        assert_eq!(decoded, set(&[12]));
        assert_eq!(
            encode(&decoded, 10, BranchFactor::B4).unwrap(),
            vec![0x05, 0x04]
        );
        // An all-zero root at height 1 covers [bias, bias + B); clamp at U+10FFFF.
        let (decoded, _) = decode(&[0x05, 0x00], MAX_CODE_POINT - 1).unwrap();
        assert_eq!(decoded, set(&[MAX_CODE_POINT - 1, MAX_CODE_POINT]));
    }

    #[test]
    fn rejects_invalid_headers() {
        assert!(decode(&[], 0).is_err());
        assert!(decode(&[0x80], 0).is_err()); // reserved bit
        assert!(decode(&[0x04], 0).is_err()); // B=2, H=1 without tree bits
    }

    #[test]
    fn rejects_heights_above_the_branch_maximum() {
        // B=2 max height 31 -> H=32 not representable; B=4 max 16 -> H=17.
        let header = (17u8 << 2) | 1;
        assert!(decode(&[header], 0).is_err());
        let header = (12u8 << 2) | 2; // B=8 max height 11
        assert!(decode(&[header, 0, 0], 0).is_err());
    }

    #[test]
    fn rejects_truncated_tree_data() {
        // B=4 H=1 needs the root's 4 bits.
        assert!(decode(&[0x05], 0).is_err());
        assert!(decode(&[0x05, 0x00], 0).is_ok());
    }

    #[test]
    fn roundtrips_assorted_sets_across_branch_factors() {
        let cases: Vec<BTreeSet<u32>> = vec![
            BTreeSet::new(),
            set(&[0]),
            set(&[1]),
            set(&[0, 1, 2, 3]),
            set(&[0x41, 0x42, 0x7A, 0x10FFFF]),
            set(&(0x20..=0x7E).collect::<Vec<_>>()),
            set(&[0, 63, 64, 65, 1000, 70000, 0x1F600]),
        ];
        for points in cases {
            for branch in [
                BranchFactor::B2,
                BranchFactor::B4,
                BranchFactor::B8,
                BranchFactor::B32,
            ] {
                let bias = points.first().copied().unwrap_or(0);
                let enc = encode(&points, bias, branch).unwrap();
                let (dec, consumed) = decode(&enc, bias).unwrap();
                assert_eq!(dec, points, "{branch:?} {points:?}");
                assert_eq!(consumed, enc.len());
            }
        }
    }
}
