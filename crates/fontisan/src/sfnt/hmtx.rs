//! `hmtx` (Horizontal Metrics), mirroring the Ruby `Fontisan::Tables::Hmtx`
//! parser's context contract:
//!
//! * the table is context-dependent: `parse_with_context(number_of_h_metrics,
//!   num_glyphs)` validates the hhea/maxp context first (`ArgumentError`), then
//!   reads `hMetrics` (uint16 advanceWidth, int16 lsb) and the trailing int16
//!   left side bearings, failing with `CorruptedTableError` at the first short
//!   record;
//! * `metric_for(gid)` repeats the last advance width for glyphs beyond
//!   `numberOfHMetrics` and returns `None` outside `0...numGlyphs`;
//! * Ruby warns on stderr about more than 3 trailing bytes; the Rust model
//!   accepts trailing data silently (the warning is not part of any output).
use super::error::{Error, ErrorClass};
use super::font::Font;

/// One `LongHorMetric` record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LongHorMetric {
    pub advance_width: u16,
    pub lsb: i16,
}

/// A parsed `hmtx` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hmtx {
    pub number_of_h_metrics: u16,
    pub num_glyphs: u16,
    pub h_metrics: Vec<LongHorMetric>,
    pub left_side_bearings: Vec<i16>,
}

impl Hmtx {
    /// `Hmtx#parse_with_context(number_of_h_metrics, num_glyphs)`.
    pub fn parse(data: &[u8], number_of_h_metrics: u16, num_glyphs: u16) -> Result<Self, Error> {
        let arg = |message: String| Error::new(ErrorClass::Argument, message);
        if number_of_h_metrics < 1 {
            return Err(arg(format!(
                "numberOfHMetrics must be >= 1, got: {number_of_h_metrics}"
            )));
        }
        if num_glyphs < 1 {
            return Err(arg(format!("numGlyphs must be >= 1, got: {num_glyphs}")));
        }
        if number_of_h_metrics > num_glyphs {
            return Err(arg(format!(
                "numberOfHMetrics ({number_of_h_metrics}) cannot exceed numGlyphs ({num_glyphs})"
            )));
        }
        let corrupted = |message: String| Error::new(ErrorClass::CorruptedTable, message);
        let n = usize::from(number_of_h_metrics);
        let mut h_metrics = Vec::with_capacity(n);
        for i in 0..n {
            let off = i * 4;
            let Some(metric) = data.get(off..off + 4) else {
                return Err(corrupted(format!(
                    "Insufficient data for hMetric at index {i}"
                )));
            };
            h_metrics.push(LongHorMetric {
                advance_width: u16::from_be_bytes([metric[0], metric[1]]),
                lsb: i16::from_be_bytes([metric[2], metric[3]]),
            });
        }
        let lsb_count = usize::from(num_glyphs) - n;
        let mut left_side_bearings = Vec::with_capacity(lsb_count);
        for j in 0..lsb_count {
            let off = n * 4 + j * 2;
            let Some(lsb) = data.get(off..off + 2) else {
                return Err(corrupted(format!("Insufficient data for LSB at index {j}")));
            };
            left_side_bearings.push(i16::from_be_bytes([lsb[0], lsb[1]]));
        }
        Ok(Self {
            number_of_h_metrics,
            num_glyphs,
            h_metrics,
            left_side_bearings,
        })
    }

    /// `Hmtx#metric_for(glyph_id)`: `None` for a negative id or one at or past
    /// `numGlyphs`; carries the last advance width for glyphs beyond
    /// `numberOfHMetrics`.
    pub fn metric_for(&self, glyph_id: i64) -> Option<LongHorMetric> {
        if glyph_id < 0 || glyph_id >= i64::from(self.num_glyphs) {
            return None;
        }
        let gid = glyph_id as usize;
        if let Some(metric) = self.h_metrics.get(gid) {
            return Some(*metric);
        }
        let advance_width = self.h_metrics.last()?.advance_width;
        let lsb = *self.left_side_bearings.get(gid - self.h_metrics.len())?;
        Some(LongHorMetric { advance_width, lsb })
    }

    /// `metric_for(gid)[:advance_width]` for an unsigned glyph id.
    pub fn advance_width(&self, glyph_id: u32) -> Option<u16> {
        if glyph_id >= u32::from(self.num_glyphs) {
            return None;
        }
        self.metric_for(i64::from(glyph_id))
            .map(|m| m.advance_width)
    }
}

impl Font<'_> {
    /// `font.table("hmtx").parse_with_context(hhea.number_of_h_metrics,
    /// maxp.num_glyphs)`: the typed metrics table parsed with the hhea/maxp
    /// context its callers hold. Absent or unreadable `hmtx` data is the empty
    /// slice, which fails at the first hMetric like Ruby's `read("")`.
    pub fn hmtx(&self, number_of_h_metrics: u16, num_glyphs: u16) -> Result<Hmtx, Error> {
        Hmtx::parse(
            self.table_data("hmtx").unwrap_or(&[]),
            number_of_h_metrics,
            num_glyphs,
        )
    }
}

/// Borrowed advance-width lookup over the `hmtx` table: the same values
/// [`Hmtx::advance_width`] gives after a successful parse, without allocating
/// the per-glyph metric vectors on every shape call. `None` when the table
/// would fail `Hmtx::parse` (absent, bad counts, short records).
pub(crate) struct HmtxAdvance<'a> {
    data: &'a [u8],
    long_metrics: u16,
    num_glyphs: u16,
}

impl<'a> HmtxAdvance<'a> {
    pub(crate) fn for_font(font: &'a Font<'_>) -> Option<Self> {
        let hhea = font.hhea().ok().flatten()?;
        let maxp = font.maxp().ok().flatten()?;
        let number_of_h_metrics = hhea.number_of_h_metrics;
        let num_glyphs = maxp.num_glyphs;
        if number_of_h_metrics < 1 || num_glyphs < 1 || number_of_h_metrics > num_glyphs {
            return None;
        }
        let data = font.table_data("hmtx")?;
        let needed = usize::from(number_of_h_metrics) * 4
            + (usize::from(num_glyphs) - usize::from(number_of_h_metrics)) * 2;
        if data.len() < needed {
            return None;
        }
        Some(Self {
            data,
            long_metrics: number_of_h_metrics,
            num_glyphs,
        })
    }

    pub(crate) fn advance_width(&self, glyph_id: u32) -> Option<u16> {
        if glyph_id >= u32::from(self.num_glyphs) {
            return None;
        }
        let index = (glyph_id as usize).min(usize::from(self.long_metrics) - 1);
        let at = index * 4;
        let b = self.data.get(at..at + 2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Vec<u8> {
        // 2 hMetrics: (500, 10), (600, -20); 2 extra LSBs: 30, -40
        let mut d = Vec::new();
        d.extend(500u16.to_be_bytes());
        d.extend(10i16.to_be_bytes());
        d.extend(600u16.to_be_bytes());
        d.extend((-20i16).to_be_bytes());
        d.extend(30i16.to_be_bytes());
        d.extend((-40i16).to_be_bytes());
        d
    }

    #[test]
    fn parses_metrics_and_repeats_the_last_advance() {
        let h = Hmtx::parse(&data(), 2, 4).unwrap();
        assert_eq!(h.h_metrics.len(), 2);
        assert_eq!(h.left_side_bearings, vec![30, -40]);
        assert_eq!(
            h.metric_for(0),
            Some(LongHorMetric {
                advance_width: 500,
                lsb: 10
            })
        );
        assert_eq!(
            h.metric_for(3),
            Some(LongHorMetric {
                advance_width: 600,
                lsb: -40
            })
        );
        assert_eq!(h.metric_for(4), None);
        assert_eq!(h.metric_for(-1), None);
        assert_eq!(h.advance_width(2), Some(600));
        assert_eq!(h.advance_width(4), None);
    }

    #[test]
    fn context_errors_are_argument_errors_with_ruby_messages() {
        let e = Hmtx::parse(&data(), 0, 4).unwrap_err();
        assert_eq!(e.class, ErrorClass::Argument);
        assert_eq!(e.message, "numberOfHMetrics must be >= 1, got: 0");
        let e = Hmtx::parse(&data(), 1, 0).unwrap_err();
        assert_eq!(e.message, "numGlyphs must be >= 1, got: 0");
        let e = Hmtx::parse(&data(), 3, 2).unwrap_err();
        assert_eq!(
            e.message,
            "numberOfHMetrics (3) cannot exceed numGlyphs (2)"
        );
    }

    #[test]
    fn short_records_fail_at_the_first_index() {
        let d = data();
        let e = Hmtx::parse(&d[..3], 2, 4).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(e.message, "Insufficient data for hMetric at index 0");
        let e = Hmtx::parse(&d[..5], 2, 4).unwrap_err();
        assert_eq!(e.message, "Insufficient data for hMetric at index 1");
        let e = Hmtx::parse(&d[..9], 2, 4).unwrap_err();
        assert_eq!(e.message, "Insufficient data for LSB at index 0");
        let e = Hmtx::parse(&d[..11], 2, 4).unwrap_err();
        assert_eq!(e.message, "Insufficient data for LSB at index 1");
    }
}
