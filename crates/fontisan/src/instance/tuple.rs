//! Port of `Variation::Instancing::TupleScalar` and `CvarReader`.

use super::bytes::*;

/// `TupleScalar.scalar(peak, start, finish, norm)`.
pub(crate) fn tuple_scalar(
    peak: &[f64],
    start: Option<&[f64]>,
    end: Option<&[f64]>,
    norm: &[f64],
) -> f64 {
    let mut value = 1.0f64;
    for (i, &p) in peak.iter().enumerate() {
        if p == 0.0 {
            continue;
        }
        let v = norm.get(i).copied().unwrap_or(0.0);
        if v == p {
            continue;
        }
        let (lo, hi) = match (start, end) {
            (Some(s), Some(e)) => (s[i], e[i]),
            _ => (0.0f64.min(p), 0.0f64.max(p)),
        };
        if lo > p || p > hi || (lo < 0.0 && hi > 0.0) {
            continue;
        }
        if v <= lo || hi <= v {
            return 0.0;
        }
        value *= if v < p {
            (v - lo) / (p - lo)
        } else {
            (hi - v) / (hi - p)
        };
    }
    value
}

const SHARED_POINTS: u16 = 0x8000;
const COUNT_MASK: u16 = 0x0FFF;
const EMBEDDED_PEAK: u16 = 0x8000;
const INTERMEDIATE: u16 = 0x4000;
const PRIVATE_POINTS: u16 = 0x2000;

type TupleCoordinates = (Vec<f64>, Option<Vec<f64>>, Option<Vec<f64>>);

pub(crate) struct CvarReader<'a> {
    data: &'a [u8],
    axis_count: usize,
}

fn f2dot14_list(data: &[u8], pos: usize, n: usize) -> R<Vec<f64>> {
    let bytes = bbytes(data, pos, n * 2)?;
    Ok(bytes
        .chunks_exact(2)
        .map(|b| f64::from(i16::from_be_bytes([b[0], b[1]])) / 16384.0)
        .collect())
}

impl<'a> CvarReader<'a> {
    pub fn new(data: &'a [u8], axis_count: usize) -> Self {
        Self { data, axis_count }
    }

    pub fn deltas(&self, norm: &[f64], cvt_count: usize) -> R<Vec<f64>> {
        if cvt_count == 0 {
            return Ok(Vec::new());
        }
        let count_field = u16_(self.data, 4)?;
        let data_offset = usize::from(u16_(self.data, 6)?);
        let headers = self.parse_headers(usize::from(count_field & COUNT_MASK))?;
        let mut data_pos = data_offset;
        let mut shared_points: Vec<usize> = Vec::new();
        if count_field & SHARED_POINTS != 0 {
            let (p, n) = read_points(self.data, data_pos, cvt_count)?;
            shared_points = p;
            data_pos = n;
        }
        let mut totals = vec![0.0f64; cvt_count];
        for h in headers {
            let tuple_end = data_pos + h.size;
            let scalar = tuple_scalar(&h.peak, h.start.as_deref(), h.end.as_deref(), norm);
            if scalar == 0.0 {
                data_pos = tuple_end;
                continue;
            }
            let mut points = shared_points.clone();
            if h.index & PRIVATE_POINTS != 0 {
                let (p, n) = read_points(self.data, data_pos, cvt_count)?;
                points = p;
                data_pos = n;
            }
            let (values, _) = read_deltas(self.data, data_pos, points.len())?;
            for (i, &point) in points.iter().enumerate() {
                if point >= cvt_count {
                    continue;
                }
                if let Some(&v) = values.get(i) {
                    totals[point] += scalar * v;
                }
            }
            data_pos = tuple_end;
        }
        Ok(totals)
    }

    fn parse_headers(&self, count: usize) -> R<Vec<Header>> {
        let mut pos = 8usize;
        let ac = self.axis_count;
        let mut headers = Vec::with_capacity(count);
        for _ in 0..count {
            let size = usize::from(u16_(self.data, pos)?);
            let index = u16_(self.data, pos + 2)?;
            pos += 4;
            let (peak, start, end) = self.parse_tuple_coordinates(index, pos)?;
            pos += if index & EMBEDDED_PEAK != 0 {
                ac * 2
            } else {
                0
            };
            pos += if index & INTERMEDIATE != 0 { ac * 4 } else { 0 };
            headers.push(Header {
                size,
                index,
                peak,
                start,
                end,
            });
        }
        Ok(headers)
    }

    fn parse_tuple_coordinates(&self, index: u16, pos: usize) -> R<TupleCoordinates> {
        let ac = self.axis_count;
        let mut cursor = pos;
        let peak = if index & EMBEDDED_PEAK != 0 {
            let p = f2dot14_list(self.data, cursor, ac)?;
            cursor += ac * 2;
            p
        } else {
            vec![0.0f64; ac]
        };
        let (start, end) = if index & INTERMEDIATE != 0 {
            let s = f2dot14_list(self.data, cursor, ac)?;
            cursor += ac * 2;
            let e = f2dot14_list(self.data, cursor, ac)?;
            (Some(s), Some(e))
        } else {
            (None, None)
        };
        Ok((peak, start, end))
    }
}

struct Header {
    size: usize,
    index: u16,
    peak: Vec<f64>,
    start: Option<Vec<f64>>,
    end: Option<Vec<f64>>,
}

/// A zero count means every CVT entry.
fn read_points(data: &[u8], mut pos: usize, cvt_count: usize) -> R<(Vec<usize>, usize)> {
    let mut count = usize::from(byte_at(data, pos)?);
    pos += 1;
    if count & 0x80 != 0 {
        count = ((count & 0x7F) << 8) | usize::from(byte_at(data, pos)?);
        pos += 1;
    }
    if count == 0 {
        return Ok(((0..cvt_count).collect(), pos));
    }
    let mut points = Vec::new();
    let mut last = 0usize;
    while points.len() < count {
        let ctl = byte_at(data, pos)?;
        pos += 1;
        let run = usize::from(ctl & 0x7F) + 1;
        if ctl & 0x80 != 0 {
            let vals = bbytes(data, pos, run * 2)?;
            for i in 0..run {
                let v = usize::from(u16::from_be_bytes([vals[i * 2], vals[i * 2 + 1]]));
                last += v;
                points.push(last);
            }
            pos += run * 2;
        } else {
            let vals = bbytes(data, pos, run)?;
            for &b in vals {
                last += usize::from(b);
                points.push(last);
            }
            pos += run;
        }
    }
    Ok((points, pos))
}

fn read_deltas(data: &[u8], mut pos: usize, count: usize) -> R<(Vec<f64>, usize)> {
    let mut out: Vec<f64> = Vec::new();
    while out.len() < count {
        let ctl = byte_at(data, pos)?;
        pos += 1;
        let run = usize::from(ctl & 0x3F) + 1;
        if ctl & 0x80 != 0 {
            out.extend(std::iter::repeat_n(0.0, run));
        } else if ctl & 0x40 != 0 {
            let vals = bbytes(data, pos, run * 2)?;
            for i in 0..run {
                out.push(f64::from(i16::from_be_bytes([
                    vals[i * 2],
                    vals[i * 2 + 1],
                ])));
            }
            pos += run * 2;
        } else {
            let vals = bbytes(data, pos, run)?;
            for &b in vals {
                out.push(f64::from(b as i8));
            }
            pos += run;
        }
    }
    out.truncate(count);
    Ok((out, pos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_weights_peak_and_intermediate_regions() {
        assert_eq!(tuple_scalar(&[1.0], None, None, &[0.5]), 0.5);
        assert_eq!(
            tuple_scalar(&[0.5], Some(&[0.0]), Some(&[1.0]), &[0.75]),
            0.5
        );
        assert_eq!(tuple_scalar(&[1.0], None, None, &[0.0]), 0.0);
    }

    #[test]
    fn cvar_all_points_tuple_scales_deltas() {
        // count_field 1, data_offset 14; one tuple (size 6, index 0xA000 =
        // embedded peak + private points); peak 8192; point list "all" (0)
        // with 4 int8 deltas.
        let data = [
            0, 1, 0, 0, 0, 1, 0, 14, // major, minor, count_field, data_offset
            0, 6, 0xA0, 0x00, // size, tuple index
            0x20, 0x00, // peak 0.5
            0, 3, 10, 20, 30, 40, // points/deltas
        ];
        let reader = CvarReader::new(&data, 1);
        assert_eq!(
            reader.deltas(&[0.5], 4).unwrap(),
            vec![10.0, 20.0, 30.0, 40.0]
        );
        assert_eq!(
            reader.deltas(&[0.25], 4).unwrap(),
            vec![5.0, 10.0, 15.0, 20.0]
        );
    }
}
