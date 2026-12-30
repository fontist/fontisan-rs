//! Blended coordinates and outline commands shared by both conversion
//! directions.

use super::float::ruby_round;

/// One blended coordinate: an integer default plus one integer delta per
/// variation region (`Variation::Conversion::BlendedNumber`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlendedNumber {
    pub base: i64,
    pub deltas: Vec<i64>,
}

impl BlendedNumber {
    /// Round a base float and per-region master floats: the base is rounded
    /// once; each delta is the rounded master minus the rounded base.
    pub fn from_masters(base_value: f64, master_values: &[f64]) -> Self {
        let base = ruby_round(base_value);
        let deltas = master_values
            .iter()
            .map(|master| ruby_round(*master) - base)
            .collect();
        Self { base, deltas }
    }

    pub fn new(base: i64, deltas: Vec<i64>) -> Self {
        Self { base, deltas }
    }

    pub fn zero(region_count: usize) -> Self {
        Self {
            base: 0,
            deltas: vec![0; region_count],
        }
    }

    /// Subtract another blended number (relative offsets in CharStrings).
    pub fn subtract(&self, other: &Self) -> Self {
        let deltas = if self.deltas.len() >= other.deltas.len() {
            self.deltas
                .iter()
                .enumerate()
                .map(|(i, d)| d - other.deltas.get(i).copied().unwrap_or(0))
                .collect()
        } else {
            other
                .deltas
                .iter()
                .enumerate()
                .map(|(i, d)| self.deltas.get(i).copied().unwrap_or(0) - d)
                .collect()
        };
        Self {
            base: self.base - other.base,
            deltas,
        }
    }
}

/// A CFF2 cubic path command with blended coordinates.
#[derive(Clone, Debug)]
pub(crate) enum VarCmd {
    Move {
        x: BlendedNumber,
        y: BlendedNumber,
    },
    Line {
        x: BlendedNumber,
        y: BlendedNumber,
    },
    Curve {
        x1: BlendedNumber,
        y1: BlendedNumber,
        x2: BlendedNumber,
        y2: BlendedNumber,
        x: BlendedNumber,
        y: BlendedNumber,
    },
}

impl VarCmd {
    /// Coordinates in `CubicVariablePath::COORD_KEYS` order.
    pub fn coords(&self) -> Vec<(&'static str, &BlendedNumber)> {
        match self {
            Self::Move { x, y } | Self::Line { x, y } => vec![("x", x), ("y", y)],
            Self::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => vec![
                ("x1", x1),
                ("y1", y1),
                ("x2", x2),
                ("y2", y2),
                ("x", x),
                ("y", y),
            ],
        }
    }
}

/// A numeric (absolute, float) cubic path command, as produced by evaluating
/// a CFF2 charstring at one variation location.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NumCmd {
    Move {
        x: f64,
        y: f64,
    },
    Line {
        x: f64,
        y: f64,
    },
    Curve {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x: f64,
        y: f64,
    },
}

impl NumCmd {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Move { .. } => "move_to",
            Self::Line { .. } => "line_to",
            Self::Curve { .. } => "curve_to",
        }
    }

    #[cfg(test)]
    pub fn coord_keys(&self) -> &'static [&'static str] {
        match self {
            Self::Move { .. } | Self::Line { .. } => &["x", "y"],
            Self::Curve { .. } => &["x1", "y1", "x2", "y2", "x", "y"],
        }
    }

    pub fn get(&self, key: &str) -> f64 {
        match (self, key) {
            (Self::Move { x, .. } | Self::Line { x, .. }, "x") => *x,
            (Self::Move { y, .. } | Self::Line { y, .. }, "y") => *y,
            (Self::Curve { x1, .. }, "x1") => *x1,
            (Self::Curve { y1, .. }, "y1") => *y1,
            (Self::Curve { x2, .. }, "x2") => *x2,
            (Self::Curve { y2, .. }, "y2") => *y2,
            (Self::Curve { x, .. }, "x") => *x,
            (Self::Curve { y, .. }, "y") => *y,
            _ => 0.0,
        }
    }
}
