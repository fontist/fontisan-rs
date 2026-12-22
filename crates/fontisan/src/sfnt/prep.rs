//! `prep` (Control Value Program): the TrueType instruction byte code table.
//! The table is a raw instruction stream; the typed model carries the bytes
//! and the byte-subsequence query the `smart_dropout` check asks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prep {
    pub instructions: Vec<u8>,
}

impl Prep {
    pub fn parse(data: &[u8]) -> Result<Self, crate::sfnt::Error> {
        Ok(Self {
            instructions: data.to_vec(),
        })
    }

    pub fn len(&self) -> usize {
        self.instructions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty()
    }

    /// Ruby `instructions.include?(sequence)`: whether `sequence` occurs as a
    /// contiguous byte run.
    pub fn contains_sequence(&self, sequence: &[u8]) -> bool {
        sequence.is_empty()
            || self
                .instructions
                .windows(sequence.len())
                .any(|w| w == sequence)
    }
}

impl super::font::Font<'_> {
    /// `font.table("prep")`: `None` when `prep` is absent or its data is not
    /// readable.
    pub fn prep(&self) -> Result<Option<Prep>, crate::sfnt::Error> {
        self.parsed("prep", Prep::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_byte_sequence() {
        let p = Prep::parse(&[1, 2, 3, 4, 5]).unwrap();
        assert!(p.contains_sequence(&[2, 3, 4]));
        assert!(!p.contains_sequence(&[3, 2]));
        assert!(!p.contains_sequence(&[1, 2, 3, 4, 5, 6]));
        assert!(p.contains_sequence(&[]));
        assert_eq!(p.len(), 5);
    }
}
