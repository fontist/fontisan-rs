//! TrueType variable font geometry (`TrueTypeGeometry`): reads glyf, loca,
//! gvar and fvar, flattens composites, and expands gvar tuples with IUP into
//! per-region point and phantom deltas.

use super::region::{Region, RegionSet};
use super::{CORRUPTED_TABLE, MISSING_TABLE, UNSUPPORTED_VARIATION_CONVERSION};
use crate::convert::{ConvertError, Tables};
use crate::instance::gvar::Gvar;
use crate::instance::outline::Outline;
use std::collections::HashMap;

const ARGS_ARE_XY_VALUES: u16 = 0x0002;
const HAVE_SCALE: u16 = 0x0008;
const HAVE_XY_SCALE: u16 = 0x0040;
const HAVE_TWO_BY_TWO: u16 = 0x0080;

fn corrupted(message: impl Into<String>) -> ConvertError {
    ConvertError::new(CORRUPTED_TABLE, message)
}

fn missing(message: impl Into<String>) -> ConvertError {
    ConvertError::new(MISSING_TABLE, message)
}

fn unsupported(message: impl Into<String>) -> ConvertError {
    ConvertError::new(UNSUPPORTED_VARIATION_CONVERSION, message)
}

fn table<'a>(tables: &'a Tables, tag: &[u8; 4]) -> Option<&'a [u8]> {
    tables
        .iter()
        .find(|(t, _)| t == tag)
        .map(|(_, d)| d.as_slice())
}

/// Flattened glyph: default points plus per-region point and phantom deltas.
#[derive(Clone, Debug)]
pub(crate) struct FlattenedGlyph {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub on_curve: Vec<bool>,
    pub end_pts: Vec<usize>,
    pub x_deltas: Vec<Vec<f64>>,
    pub y_deltas: Vec<Vec<f64>>,
    #[allow(dead_code)]
    pub phantom_dx: Vec<[f64; 4]>,
    #[allow(dead_code)]
    pub phantom_dy: Vec<[f64; 4]>,
    pub region_count: usize,
}

impl FlattenedGlyph {
    pub fn delta_x(&self, region: usize) -> Vec<f64> {
        self.x_deltas
            .get(region)
            .cloned()
            .unwrap_or_else(|| vec![0.0; self.x.len()])
    }

    pub fn delta_y(&self, region: usize) -> Vec<f64> {
        self.y_deltas
            .get(region)
            .cloned()
            .unwrap_or_else(|| vec![0.0; self.y.len()])
    }
}

/// A parsed gvar tuple with its region index in the shared RegionSet.
struct ParsedTuple {
    region_index: usize,
    points: Option<Vec<usize>>,
    dx: Vec<i32>,
    dy: Vec<i32>,
}

pub(crate) struct TrueTypeGeometry<'a> {
    #[allow(dead_code)]
    tables: &'a Tables,
    pub num_glyphs: usize,
    glyf: &'a [u8],
    loca_offsets: Vec<usize>,
    pub region_set: RegionSet,
    tuples: HashMap<usize, Vec<ParsedTuple>>,
}

fn determine_axis_count(tables: &Tables) -> usize {
    if let Some(fvar) = table(tables, b"fvar") {
        if fvar.len() >= 10 {
            return usize::from(u16::from_be_bytes([fvar[8], fvar[9]]));
        }
    }
    if let Some(gvar) = table(tables, b"gvar") {
        if gvar.len() >= 20 {
            return usize::from(u16::from_be_bytes([gvar[4], gvar[5]]));
        }
    }
    0
}

fn determine_num_glyphs(tables: &Tables) -> Result<usize, ConvertError> {
    let maxp = table(tables, b"maxp").ok_or_else(|| missing("TrueType font missing maxp table"))?;
    if maxp.len() < 6 {
        return Err(missing("TrueType font missing maxp table"));
    }
    Ok(usize::from(u16::from_be_bytes([maxp[4], maxp[5]])))
}

fn parse_loca(
    tables: &Tables,
    head: Option<&[u8]>,
    num_glyphs: usize,
) -> Result<Vec<usize>, ConvertError> {
    let loca = table(tables, b"loca").ok_or_else(|| missing("TrueType font missing loca table"))?;
    let format = match head {
        Some(h) if h.len() >= 52 => i32::from(i16::from_be_bytes([h[50], h[51]])),
        _ => 1,
    };
    let raw: Vec<usize> = match format {
        0 => loca
            .chunks_exact(2)
            .map(|c| usize::from(u16::from_be_bytes([c[0], c[1]])) * 2)
            .collect(),
        1 => loca
            .chunks_exact(4)
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]) as usize)
            .collect(),
        other => {
            return Err(corrupted(format!("Invalid head.indexToLocFormat: {other}")));
        }
    };
    if raw.len() < num_glyphs + 1 {
        return Err(corrupted(format!(
            "loca table has {} offsets for {} glyphs",
            raw.len(),
            num_glyphs
        )));
    }
    let skip = raw.len() - (num_glyphs + 1);
    Ok(raw.into_iter().skip(skip).collect())
}

fn glyph_bytes<'a>(
    num_glyphs: usize,
    glyf: &'a [u8],
    offsets: &[usize],
    glyph_id: usize,
) -> Result<&'a [u8], ConvertError> {
    if glyph_id >= num_glyphs {
        return Ok(&[]);
    }
    let start = offsets.get(glyph_id).copied();
    let end = offsets.get(glyph_id + 1).copied();
    let (Some(start), Some(end)) = (start, end) else {
        return Err(corrupted(format!(
            "glyf offsets out of range for glyph {glyph_id}"
        )));
    };
    if start > end || end > glyf.len() {
        return Err(corrupted(format!(
            "glyf offsets out of range for glyph {glyph_id}"
        )));
    }
    if start == end {
        return Ok(&[]);
    }
    Ok(&glyf[start..end])
}

fn count_components(data: &[u8]) -> usize {
    let mut pos = 10usize;
    let mut count = 0usize;
    while let Some(h) = data.get(pos..pos + 2) {
        let flags = u16::from_be_bytes([h[0], h[1]]);
        pos += 4;
        pos += if flags & 0x0001 != 0 { 4 } else { 2 };
        pos += if flags & HAVE_TWO_BY_TWO != 0 {
            8
        } else if flags & HAVE_XY_SCALE != 0 {
            4
        } else if flags & HAVE_SCALE != 0 {
            2
        } else {
            0
        };
        count += 1;
        if flags & 0x0020 == 0 {
            break;
        }
    }
    count
}

fn geometry_point_count(
    num_glyphs: usize,
    glyf: &[u8],
    offsets: &[usize],
    glyph_id: usize,
) -> Result<usize, ConvertError> {
    let data = glyph_bytes(num_glyphs, glyf, offsets, glyph_id)?;
    if data.is_empty() {
        return Ok(0);
    }
    if data.len() < 2 {
        return Err(corrupted(format!(
            "Insufficient glyph data for glyph {glyph_id}"
        )));
    }
    let num_contours = i16::from_be_bytes([data[0], data[1]]);
    match num_contours.cmp(&0) {
        std::cmp::Ordering::Equal => Ok(0),
        std::cmp::Ordering::Greater => {
            let n = num_contours as usize;
            let start = 10usize;
            let end = (start + n * 2).min(data.len());
            if start >= end {
                return Ok(0);
            }
            let end_pts: Vec<u16> = data[start..end]
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            match end_pts.last() {
                Some(last) => Ok(usize::from(*last) + 1),
                None => Ok(0),
            }
        }
        std::cmp::Ordering::Less => Ok(count_components(data)),
    }
}

impl<'a> TrueTypeGeometry<'a> {
    pub fn new(tables: &'a Tables) -> Result<Self, ConvertError> {
        let axis_count = determine_axis_count(tables);
        let num_glyphs = determine_num_glyphs(tables)?;
        let head = table(tables, b"head");
        let glyf = table(tables, b"glyf").unwrap_or(&[]);
        let loca_offsets = parse_loca(tables, head, num_glyphs)?;
        let mut region_set = RegionSet::new(axis_count);
        let mut tuples: HashMap<usize, Vec<ParsedTuple>> = HashMap::new();
        let gvar = match table(tables, b"gvar") {
            Some(data) if !data.is_empty() => {
                Some(Gvar::new(data).map_err(|e| corrupted(e.message))?)
            }
            _ => None,
        };
        if let Some(reader) = gvar.as_ref() {
            for glyph_id in 0..num_glyphs {
                let point_count = geometry_point_count(num_glyphs, glyf, &loca_offsets, glyph_id)?;
                let raw_tuples = reader
                    .tuples_for(glyph_id, point_count + 4)
                    .map_err(|e| corrupted(e.message))?;
                if raw_tuples.is_empty() {
                    continue;
                }
                let parsed = raw_tuples
                    .into_iter()
                    .map(|tuple| {
                        let region = Region::from_gvar(
                            &tuple.peak,
                            tuple.start.as_deref(),
                            tuple.end.as_deref(),
                        );
                        let region_index = region_set.add(region);
                        ParsedTuple {
                            region_index,
                            points: tuple.points,
                            dx: tuple.dx,
                            dy: tuple.dy,
                        }
                    })
                    .collect();
                tuples.insert(glyph_id, parsed);
            }
        }
        Ok(Self {
            tables,
            num_glyphs,
            glyf,
            loca_offsets,
            region_set,
            tuples,
        })
    }

    pub fn glyph_bytes(&self, glyph_id: usize) -> Result<&'a [u8], ConvertError> {
        glyph_bytes(self.num_glyphs, self.glyf, &self.loca_offsets, glyph_id)
    }

    pub fn geometry_point_count(&self, glyph_id: usize) -> Result<usize, ConvertError> {
        geometry_point_count(self.num_glyphs, self.glyf, &self.loca_offsets, glyph_id)
    }

    fn outline_for(&self, glyph_id: usize) -> Result<Outline, ConvertError> {
        Outline::parse(self.glyph_bytes(glyph_id)?)
    }

    /// Flatten one glyph to default geometry + per-region deltas.
    pub fn flatten_glyph(&self, glyph_id: usize) -> Result<FlattenedGlyph, ConvertError> {
        let mut memo: HashMap<usize, FlattenedGlyph> = HashMap::new();
        self.flatten(glyph_id, &[], &mut memo)
    }

    fn flatten(
        &self,
        glyph_id: usize,
        stack: &[usize],
        memo: &mut HashMap<usize, FlattenedGlyph>,
    ) -> Result<FlattenedGlyph, ConvertError> {
        if let Some(existing) = memo.get(&glyph_id) {
            return Ok(existing.clone());
        }
        if stack.contains(&glyph_id) {
            return Err(unsupported(format!(
                "Composite glyph cycle involving glyph {glyph_id}"
            )));
        }
        let outline = self.outline_for(glyph_id)?;
        let result = if outline.is_composite() {
            let mut next_stack = stack.to_vec();
            next_stack.push(glyph_id);
            self.flatten_composite(glyph_id, &outline, &next_stack, memo)?
        } else {
            self.flatten_simple(glyph_id, &outline)?
        };
        memo.insert(glyph_id, result.clone());
        Ok(result)
    }

    fn flatten_simple(
        &self,
        glyph_id: usize,
        outline: &Outline,
    ) -> Result<FlattenedGlyph, ConvertError> {
        let (points, on_curve, end_pts) = if outline.is_empty() {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            (
                outline.points.clone(),
                outline.on_curve.clone(),
                outline.end_pts.clone(),
            )
        };
        let count = points.len();
        let xs: Vec<f64> = points.iter().map(|p| p.0).collect();
        let ys: Vec<f64> = points.iter().map(|p| p.1).collect();
        let region_count = self.region_set.size();
        let mut x_deltas = vec![vec![0.0; count]; region_count];
        let mut y_deltas = vec![vec![0.0; count]; region_count];
        let mut phantom_dx = vec![[0.0; 4]; region_count];
        let mut phantom_dy = vec![[0.0; 4]; region_count];

        if let Some(tuples) = self.tuples.get(&glyph_id) {
            for tuple in tuples {
                let region = tuple.region_index;
                let expanded = expand_simple_tuple(tuple, count, &xs, &ys, &end_pts);
                for (index, value) in expanded.dx.iter().enumerate() {
                    x_deltas[region][index] += *value;
                }
                for (index, value) in expanded.dy.iter().enumerate() {
                    y_deltas[region][index] += *value;
                }
                for index in 0..4 {
                    phantom_dx[region][index] += expanded.phantom_dx[index];
                    phantom_dy[region][index] += expanded.phantom_dy[index];
                }
            }
        }
        Ok(FlattenedGlyph {
            x: xs,
            y: ys,
            on_curve,
            end_pts,
            x_deltas,
            y_deltas,
            phantom_dx,
            phantom_dy,
            region_count,
        })
    }

    fn flatten_composite(
        &self,
        glyph_id: usize,
        outline: &Outline,
        stack: &[usize],
        memo: &mut HashMap<usize, FlattenedGlyph>,
    ) -> Result<FlattenedGlyph, ConvertError> {
        let components = &outline.components;
        let region_count = self.region_set.size();
        let mut offset_dx = vec![vec![0.0; components.len()]; region_count];
        let mut offset_dy = vec![vec![0.0; components.len()]; region_count];
        let mut phantom_dx = vec![[0.0; 4]; region_count];
        let mut phantom_dy = vec![[0.0; 4]; region_count];

        if let Some(tuples) = self.tuples.get(&glyph_id) {
            for tuple in tuples {
                let region = tuple.region_index;
                let expanded = expand_composite_tuple(tuple, components.len());
                for (index, value) in expanded.offset_dx.iter().enumerate() {
                    offset_dx[region][index] += *value;
                }
                for (index, value) in expanded.offset_dy.iter().enumerate() {
                    offset_dy[region][index] += *value;
                }
                for index in 0..4 {
                    phantom_dx[region][index] += expanded.phantom_dx[index];
                    phantom_dy[region][index] += expanded.phantom_dy[index];
                }
            }
        }

        let mut xs: Vec<f64> = Vec::new();
        let mut ys: Vec<f64> = Vec::new();
        let mut on_curve: Vec<bool> = Vec::new();
        let mut end_pts: Vec<usize> = Vec::new();
        let mut x_deltas: Vec<Vec<f64>> = vec![Vec::new(); region_count];
        let mut y_deltas: Vec<Vec<f64>> = vec![Vec::new(); region_count];

        for (component_index, component) in components.iter().enumerate() {
            if component.flags & ARGS_ARE_XY_VALUES == 0 {
                return Err(unsupported(format!(
                    "Composite glyph {glyph_id} component {component_index} uses point matching \
                     (ARGS_ARE_XY_VALUES unset); only x/y-offset components can be converted"
                )));
            }
            let (a, b, c, d) = component_matrix(component);
            let offset_x = f64::from(component.arg1);
            let offset_y = f64::from(component.arg2);
            let sub = self.flatten(usize::from(component.gid), stack, memo)?;
            let base = xs.len();
            for index in 0..sub.x.len() {
                let x = sub.x[index];
                let y = sub.y[index];
                xs.push(a * x + c * y + offset_x);
                ys.push(b * x + d * y + offset_y);
                on_curve.push(sub.on_curve[index]);
                for region in 0..region_count {
                    let dx = sub.x_deltas[region][index];
                    let dy = sub.y_deltas[region][index];
                    x_deltas[region].push(a * dx + c * dy + offset_dx[region][component_index]);
                    y_deltas[region].push(b * dx + d * dy + offset_dy[region][component_index]);
                }
            }
            for &last in &sub.end_pts {
                end_pts.push(base + last);
            }
        }

        Ok(FlattenedGlyph {
            x: xs,
            y: ys,
            on_curve,
            end_pts,
            x_deltas,
            y_deltas,
            phantom_dx,
            phantom_dy,
            region_count,
        })
    }

    /// Advance-width delta per region for a glyph (gvar phantom points,
    /// `pp2.x - pp1.x`).
    pub fn advance_deltas(&self, glyph_id: usize) -> Result<Vec<f64>, ConvertError> {
        let mut deltas = vec![0.0; self.region_set.size()];
        let Some(tuples) = self.tuples.get(&glyph_id) else {
            return Ok(deltas);
        };
        if tuples.is_empty() {
            return Ok(deltas);
        }
        let point_count = self.geometry_point_count(glyph_id)?;
        for tuple in tuples {
            let (phantom_dx, _) = phantom_deltas_for(tuple, point_count);
            deltas[tuple.region_index] += phantom_dx[1] - phantom_dx[0];
        }
        Ok(deltas)
    }

    pub fn advance_deltas_all(&self) -> Result<Vec<Vec<f64>>, ConvertError> {
        (0..self.num_glyphs)
            .map(|gid| self.advance_deltas(gid))
            .collect()
    }

    pub fn advance_variation(&self) -> Result<bool, ConvertError> {
        for glyph_id in 0..self.num_glyphs {
            if self.advance_deltas(glyph_id)?.iter().any(|v| *v != 0.0) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn component_matrix(component: &crate::instance::outline::Component) -> (f64, f64, f64, f64) {
    let transform = &component.transform;
    let f = |i: usize| {
        f64::from(i16::from_be_bytes([transform[i * 2], transform[i * 2 + 1]])) / 16384.0
    };
    match transform.len() {
        2 => {
            let scale = f(0);
            (scale, 0.0, 0.0, scale)
        }
        4 => (f(0), 0.0, 0.0, f(1)),
        8 => (f(0), f(1), f(2), f(3)),
        _ => (1.0, 0.0, 0.0, 1.0),
    }
}

fn pad_to(values: &[i32], length: usize) -> Vec<f64> {
    let mut result = vec![0.0; length];
    for (index, value) in values.iter().enumerate() {
        if index >= length {
            break;
        }
        result[index] = f64::from(*value);
    }
    result
}

struct ExpandedSimple {
    dx: Vec<f64>,
    dy: Vec<f64>,
    phantom_dx: [f64; 4],
    phantom_dy: [f64; 4],
}

fn expand_simple_tuple(
    tuple: &ParsedTuple,
    count: usize,
    x_coords: &[f64],
    y_coords: &[f64],
    end_pts: &[usize],
) -> ExpandedSimple {
    if let Some(points) = &tuple.points {
        let mut sparse_x: Vec<Option<f64>> = vec![None; count];
        let mut sparse_y: Vec<Option<f64>> = vec![None; count];
        let mut phantom_dx = [0.0; 4];
        let mut phantom_dy = [0.0; 4];
        for (position, &point_index) in points.iter().enumerate() {
            if point_index >= count + 4 {
                continue;
            }
            if point_index < count {
                sparse_x[point_index] = Some(tuple.dx.get(position).map_or(0.0, |v| f64::from(*v)));
                sparse_y[point_index] = Some(tuple.dy.get(position).map_or(0.0, |v| f64::from(*v)));
            } else {
                let slot = point_index - count;
                phantom_dx[slot] = tuple.dx.get(position).map_or(0.0, |v| f64::from(*v));
                phantom_dy[slot] = tuple.dy.get(position).map_or(0.0, |v| f64::from(*v));
            }
        }
        ExpandedSimple {
            dx: expand_iup(&sparse_x, x_coords, end_pts),
            dy: expand_iup(&sparse_y, y_coords, end_pts),
            phantom_dx,
            phantom_dy,
        }
    } else {
        let dx = pad_to(&tuple.dx, count + 4);
        let dy = pad_to(&tuple.dy, count + 4);
        let mut phantom_dx = [0.0; 4];
        let mut phantom_dy = [0.0; 4];
        phantom_dx.copy_from_slice(&dx[count..count + 4]);
        phantom_dy.copy_from_slice(&dy[count..count + 4]);
        ExpandedSimple {
            dx: dx[..count].to_vec(),
            dy: dy[..count].to_vec(),
            phantom_dx,
            phantom_dy,
        }
    }
}

fn expand_iup(deltas: &[Option<f64>], coordinates: &[f64], end_pts: &[usize]) -> Vec<f64> {
    let mut result = deltas.to_vec();
    let mut start = 0usize;
    for &last in end_pts {
        if start > last {
            continue;
        }
        let touched: Vec<usize> = (start..=last)
            .filter(|&index| index < result.len() && result[index].is_some())
            .collect();
        if touched.is_empty() {
            for index in start..=last {
                if index < result.len() {
                    result[index] = Some(0.0);
                }
            }
        } else if touched.len() == 1 {
            let value = result[touched[0]];
            for index in start..=last {
                if index < result.len() {
                    result[index] = value;
                }
            }
        } else {
            for (position, &point_index) in touched.iter().enumerate() {
                let next_index = touched[(position + 1) % touched.len()];
                let mut index = point_index;
                loop {
                    index = if index == last { start } else { index + 1 };
                    if index == next_index || index >= result.len() {
                        break;
                    }
                    result[index] = Some(iup_value(
                        coordinates.get(index).copied().unwrap_or(0.0),
                        coordinates.get(point_index).copied().unwrap_or(0.0),
                        result[point_index].unwrap_or(0.0),
                        coordinates.get(next_index).copied().unwrap_or(0.0),
                        result[next_index].unwrap_or(0.0),
                    ));
                }
            }
        }
        start = last + 1;
    }
    result.into_iter().map(|v| v.unwrap_or(0.0)).collect()
}

fn iup_value(coord: f64, mut ref1: f64, mut delta1: f64, mut ref2: f64, mut delta2: f64) -> f64 {
    if ref1 == ref2 {
        return if delta1 == delta2 { delta1 } else { 0.0 };
    }
    if ref1 > ref2 {
        std::mem::swap(&mut ref1, &mut ref2);
        std::mem::swap(&mut delta1, &mut delta2);
    }
    if coord <= ref1 {
        return delta1;
    }
    if coord >= ref2 {
        return delta2;
    }
    delta1 + ((coord - ref1) * (delta2 - delta1) / (ref2 - ref1))
}

struct ExpandedComposite {
    offset_dx: Vec<f64>,
    offset_dy: Vec<f64>,
    phantom_dx: [f64; 4],
    phantom_dy: [f64; 4],
}

fn expand_composite_tuple(tuple: &ParsedTuple, component_count: usize) -> ExpandedComposite {
    let mut offset_dx = vec![0.0; component_count];
    let mut offset_dy = vec![0.0; component_count];
    let mut phantom_dx = [0.0; 4];
    let mut phantom_dy = [0.0; 4];
    let total = component_count + 4;
    if let Some(points) = &tuple.points {
        for (position, &point_index) in points.iter().enumerate() {
            if point_index >= total {
                continue;
            }
            if point_index < component_count {
                offset_dx[point_index] = tuple.dx.get(position).map_or(0.0, |v| f64::from(*v));
                offset_dy[point_index] = tuple.dy.get(position).map_or(0.0, |v| f64::from(*v));
            } else {
                let slot = point_index - component_count;
                phantom_dx[slot] = tuple.dx.get(position).map_or(0.0, |v| f64::from(*v));
                phantom_dy[slot] = tuple.dy.get(position).map_or(0.0, |v| f64::from(*v));
            }
        }
    } else {
        let dx = pad_to(&tuple.dx, total);
        let dy = pad_to(&tuple.dy, total);
        offset_dx.copy_from_slice(&dx[..component_count]);
        offset_dy.copy_from_slice(&dy[..component_count]);
        phantom_dx.copy_from_slice(&dx[component_count..component_count + 4]);
        phantom_dy.copy_from_slice(&dy[component_count..component_count + 4]);
    }
    ExpandedComposite {
        offset_dx,
        offset_dy,
        phantom_dx,
        phantom_dy,
    }
}

fn phantom_deltas_for(tuple: &ParsedTuple, point_count: usize) -> ([f64; 4], [f64; 4]) {
    let total = point_count + 4;
    let mut dx = [0.0; 4];
    let mut dy = [0.0; 4];
    if let Some(points) = &tuple.points {
        for (position, &point_index) in points.iter().enumerate() {
            if point_index < point_count || point_index >= total {
                continue;
            }
            let slot = point_index - point_count;
            dx[slot] = tuple.dx.get(position).map_or(0.0, |v| f64::from(*v));
            dy[slot] = tuple.dy.get(position).map_or(0.0, |v| f64::from(*v));
        }
    } else {
        let padded_x = pad_to(&tuple.dx, total);
        let padded_y = pad_to(&tuple.dy, total);
        dx.copy_from_slice(&padded_x[point_count..point_count + 4]);
        dy.copy_from_slice(&padded_y[point_count..point_count + 4]);
    }
    (dx, dy)
}
