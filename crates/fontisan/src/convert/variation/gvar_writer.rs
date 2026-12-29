//! Builds a gvar table from per-glyph tuple deltas (`GvarTableWriter`).

use super::VARIATION_CONVERSION;
use super::float::f2dot14;
use super::region::Region;
use crate::convert::ConvertError;

const EMBEDDED_PEAK_TUPLE: u16 = 0x8000;
const INTERMEDIATE_REGION: u16 = 0x4000;
const PRIVATE_POINT_NUMBERS: u16 = 0x2000;
const LONG_OFFSETS: u16 = 0x0001;
const HEADER_SIZE: usize = 20;
const MAX_RUN: usize = 64;

#[derive(Clone)]
pub(crate) struct Tuple {
    pub region: Region,
    pub dx: Vec<i64>,
    pub dy: Vec<i64>,
}

fn variation_error(message: impl Into<String>) -> ConvertError {
    ConvertError::new(VARIATION_CONVERSION, message)
}

/// Build gvar table bytes (`GvarTableWriter.build`).
pub(crate) fn build(
    axis_count: usize,
    glyph_count: usize,
    tuples_by_glyph: &[Vec<Tuple>],
) -> Result<Vec<u8>, ConvertError> {
    let mut blobs: Vec<Vec<u8>> = Vec::with_capacity(glyph_count);
    for glyph_id in 0..glyph_count {
        let tuples = tuples_by_glyph
            .get(glyph_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        blobs.push(serialize_glyph(tuples)?);
    }
    let mut offsets: Vec<u32> = vec![0];
    for blob in &blobs {
        let last = *offsets.last().unwrap();
        offsets.push(last + blob.len() as u32);
    }
    let array_offset = HEADER_SIZE + offsets.len() * 4;

    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(axis_count as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(glyph_count as u16).to_be_bytes());
    out.extend_from_slice(&LONG_OFFSETS.to_be_bytes());
    out.extend_from_slice(&(array_offset as u32).to_be_bytes());
    for offset in offsets {
        out.extend_from_slice(&offset.to_be_bytes());
    }
    for blob in blobs {
        out.extend_from_slice(&blob);
    }
    Ok(out)
}

fn serialize_glyph(tuples: &[Tuple]) -> Result<Vec<u8>, ConvertError> {
    if tuples.is_empty() {
        return Ok(Vec::new());
    }
    let mut headers: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    for tuple in tuples {
        let mut packed = Vec::new();
        packed.push(0u8); // ALL_POINTS
        packed.extend_from_slice(&pack_deltas(&tuple.dx)?);
        packed.extend_from_slice(&pack_deltas(&tuple.dy)?);
        let region = &tuple.region;
        let mut flags = EMBEDDED_PEAK_TUPLE | PRIVATE_POINT_NUMBERS;
        let intermediate = !region.implied();
        if intermediate {
            flags |= INTERMEDIATE_REGION;
        }
        headers.extend_from_slice(&(packed.len() as u16).to_be_bytes());
        headers.extend_from_slice(&flags.to_be_bytes());
        for value in &region.peak {
            headers.extend_from_slice(&f2dot14(*value).to_be_bytes());
        }
        if intermediate {
            for value in &region.start {
                headers.extend_from_slice(&f2dot14(*value).to_be_bytes());
            }
            for value in &region.finish {
                headers.extend_from_slice(&f2dot14(*value).to_be_bytes());
            }
        }
        data.extend_from_slice(&packed);
    }
    let data_offset = 4 + headers.len();
    if data_offset > 0xFFFF {
        return Err(variation_error(
            "gvar glyph headers exceed the uint16 dataOffset",
        ));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(tuples.len() as u16).to_be_bytes());
    out.extend_from_slice(&(data_offset as u16).to_be_bytes());
    out.extend_from_slice(&headers);
    out.extend_from_slice(&data);
    Ok(out)
}

fn validate_delta(value: i64) -> Result<(), ConvertError> {
    if (-32_768..=32_767).contains(&value) {
        Ok(())
    } else {
        Err(variation_error(format!(
            "gvar delta {value} cannot be stored as int16"
        )))
    }
}

fn pack_deltas(values: &[i64]) -> Result<Vec<u8>, ConvertError> {
    let mut out = Vec::new();
    let mut index = 0usize;
    let length = values.len();
    while index < length {
        let value = values[index];
        validate_delta(value)?;
        let mut run = 1usize;
        if value == 0 {
            while index + run < length && run < MAX_RUN && values[index + run] == 0 {
                run += 1;
            }
            out.push(0x80 | ((run - 1) as u8));
        } else if (-128..=127).contains(&value) {
            while index + run < length && run < MAX_RUN {
                let next = values[index + run];
                if next == 0 || !(-128..=127).contains(&next) {
                    break;
                }
                run += 1;
            }
            out.push((run - 1) as u8);
            for value in &values[index..index + run] {
                out.push(*value as i8 as u8);
            }
        } else {
            while index + run < length && run < MAX_RUN {
                let next = values[index + run];
                if next == 0 {
                    break;
                }
                run += 1;
            }
            for value in &values[index..index + run] {
                validate_delta(*value)?;
            }
            out.push(0x40 | ((run - 1) as u8));
            for value in &values[index..index + run] {
                out.extend_from_slice(&(*value as i16).to_be_bytes());
            }
        }
        index += run;
    }
    Ok(out)
}
