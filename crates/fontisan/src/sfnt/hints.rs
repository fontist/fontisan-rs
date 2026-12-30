//! TrueType hinting programs and the Control Value Table (`fpgm`, `cvt `)
//! as the hinting checks read them. `prep` lives in [`super::prep`].
//!
//! Ruby's `HintingBytecodeCheck#table_bytes` reads these through
//! `font.table_data(tag)`: absent or mode-gated tables are `None`, never an
//! error. A table body is a raw instruction stream (fpgm) or big-endian
//! int16 control values (cvt, with an odd trailing byte ignored by the
//! verifier's bytesize / 2 count).

use super::font::Font;

/// The `fpgm` Font Program instruction bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fpgm {
    pub instructions: Vec<u8>,
}

impl Fpgm {
    pub fn len(&self) -> usize {
        self.instructions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty()
    }
}

/// The `cvt ` Control Value Table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cvt {
    pub values: Vec<i16>,
}

impl Cvt {
    pub fn parse(data: &[u8]) -> Self {
        let values = data
            .chunks_exact(2)
            .map(|c| i16::from_be_bytes([c[0], c[1]]))
            .collect();
        Self { values }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

impl Font<'_> {
    /// `font.table_data("fpgm")` as a typed program: `None` when the table is
    /// absent or gated out by the loading mode.
    pub fn fpgm(&self) -> Option<Fpgm> {
        self.table_data("fpgm").map(|d| Fpgm {
            instructions: d.to_vec(),
        })
    }

    /// `font.table_data("cvt ")`: `None` when absent or gated out.
    pub fn cvt(&self) -> Option<Cvt> {
        self.table_data("cvt ").map(Cvt::parse)
    }

    /// `font.table_data("prep")` raw bytes (`HintingBytecodeCheck#table_bytes`),
    /// unlike [`Self::prep`] which treats a gated table as an error.
    pub fn hint_prep_bytes(&self) -> Option<Vec<u8>> {
        self.table_data("prep").map(<[u8]>::to_vec)
    }
}
