//! COLR v1 variation instancing: resolves every `PaintVar*` paint,
//! `VarColorLine` stop, `VarAffine2x3` transform and `ClipBoxFormat2` clip box
//! at the instance's normalized location and rewrites the COLR table as a
//! static version 1 table (no `DeltaSetIndexMap`, no `ItemVariationStore`).
//!
//! Mirrors Ruby's `Variation::Instancing::ColrInstancer`: the same base/sequence
//! delta lookup (`varIndexBase + field` -> DeltaSetIndexMap -> ItemVariationStore,
//! identity mapping when the map is absent, the last map entry for indices past
//! `mapCount`, `0xFFFFFFFF` / `0xFFFF`/`0xFFFF` meaning no variation), the same
//! `ot_round` rounding, clamping (alpha to `[0, 1]`, F2DOT14/FWORD to i16,
//! UFWORD to u16, Fixed to i32; variable ClipBox bounds expand outward via
//! floor/ceil) and the same canonical output layout, so the Ruby tier and the
//! engine tiers produce byte-identical instanced COLR tables.
//!
//! Output layout: 34-byte v1 header, the v0 base glyph / layer records (when
//! any), `BaseGlyphList`, `LayerList`, `ClipList`; paints are emitted depth-first
//! with each child / color line / transform placed right after its parent
//! header (Offset24 relative to the parent's start); paint offsets in
//! `BaseGlyphList` and `LayerList` are Offset32 relative to their table start.

use super::bytes::*;
use super::hvar::ItemVariationStore;
use crate::convert::Tables;
use crate::sfnt::{
    Affine2x3, ClipBox, ColorLine, Colr, DeltaSetIndexMap, NO_VARIATION_INDEX, Paint, PaintKind,
    VarColorLine,
};

const COLR_HEADER_LEN: usize = 34;
const MAX_OFFSET24: u32 = 0xFF_FFFF;

/// Rewrite `out["COLR"]` as a static COLR v1 table when it is version 1.
/// Version 0 tables (and fonts without a COLR table) are left untouched.
pub(crate) fn resolve_colr(out: &mut Tables, norm: &[f64]) -> R<()> {
    let Some(idx) = out.iter().position(|(t, _)| t == b"COLR") else {
        return Ok(());
    };
    if out[idx].1.len() < 2 {
        return Ok(());
    }
    let data = out[idx].1.clone();
    let static_data = instance_colr(&data, norm)?;
    out[idx].1 = static_data;
    Ok(())
}

/// Resolve the COLR v1 table `data` at the normalized location `norm` into a
/// static COLR v1 table. Version 0 input is returned byte-identical.
pub fn instance_colr(data: &[u8], norm: &[f64]) -> R<Vec<u8>> {
    let colr = Colr::parse(data).map_err(|e| corrupted(e.message))?;
    if colr.version != 1 {
        return Ok(data.to_vec());
    }
    let map = match colr.var_index_map() {
        Some(Ok(map)) => Some(map),
        Some(Err(e)) => return Err(corrupted(e.message)),
        None => None,
    };
    let store = match colr.item_variation_store_offset {
        Some(offset) => {
            let offset = usize::try_from(offset)
                .map_err(|_| corrupted("COLR itemVariationStoreOffset is out of bounds"))?;
            if offset >= data.len() {
                return Err(corrupted(format!(
                    "COLR itemVariationStoreOffset {offset} is out of bounds"
                )));
            }
            Some(ItemVariationStore::read(data, offset)?)
        }
        None => None,
    };
    Builder {
        norm,
        map,
        store,
        layer_paints: Vec::new(),
    }
    .build(&colr)
}

struct Builder<'a> {
    norm: &'a [f64],
    map: Option<DeltaSetIndexMap>,
    store: Option<ItemVariationStore>,
    /// Serialized LayerList paint tables, in LayerList order.
    layer_paints: Vec<Vec<u8>>,
}

impl Builder<'_> {
    /// Unrounded scaled delta for variable field `k` of a `varIndexBase`
    /// record: `varIndexBase + k` -> DeltaSetIndexMap (identity when absent)
    /// -> item variation store delta at `norm`. A `NO_VARIATION_INDEX` base,
    /// an overflowed sequence index, a `0xFFFF`/`0xFFFF` delta-set index, a
    /// missing store or an empty map all mean no variation (0.0).
    fn delta_float(&self, var_index_base: u32, k: u32) -> R<f64> {
        if var_index_base == NO_VARIATION_INDEX {
            return Ok(0.0);
        }
        let Some(index) = var_index_base.checked_add(k) else {
            return Ok(0.0);
        };
        let Some(store) = &self.store else {
            return Ok(0.0);
        };
        let (outer, inner) = match &self.map {
            Some(map) => match map.map(index) {
                Some(pair) => pair,
                None => return Ok(0.0),
            },
            None => (index >> 16, index & 0xFFFF),
        };
        if outer == 0xFFFF && inner == 0xFFFF {
            return Ok(0.0);
        }
        store.delta(outer as usize, inner as usize, self.norm)
    }

    /// The `ot_round`ed delta for variable field `k`.
    fn delta(&self, var_index_base: u32, k: u32) -> R<i64> {
        Ok(ot_round(self.delta_float(var_index_base, k)?))
    }

    fn build(&mut self, colr: &Colr) -> R<Vec<u8>> {
        // Resolve and serialize every base glyph paint graph, in record order.
        // Serializing a PaintColrLayers node appends its layer paints to
        // `self.layer_paints` (depth-first).
        let mut paint_data: Vec<Vec<u8>> = Vec::with_capacity(colr.base_glyph_paint_records.len());
        for record in &colr.base_glyph_paint_records {
            let paint = colr
                .paint_for_record(record)
                .map_err(|e| corrupted(e.message))?;
            paint_data.push(self.serialize_paint(&paint)?);
        }

        let mut out = vec![0u8; COLR_HEADER_LEN];

        // v0 tables (kept as-is when present; they carry no variation data).
        let num_base = u16::try_from(colr.base_glyph_records.len())
            .map_err(|_| corrupted("COLR has too many base glyph records"))?;
        let base_off = if num_base > 0 {
            let at = out.len() as u32;
            for record in &colr.base_glyph_records {
                u16b(&mut out, record.glyph_id);
                u16b(&mut out, record.first_layer_index);
                u16b(&mut out, record.num_layers);
            }
            at
        } else {
            0
        };
        let num_layer = u16::try_from(colr.layer_records.len())
            .map_err(|_| corrupted("COLR has too many layer records"))?;
        let layer_off = if num_layer > 0 {
            let at = out.len() as u32;
            for layer in &colr.layer_records {
                u16b(&mut out, layer.glyph_id);
                u16b(&mut out, layer.palette_index);
            }
            at
        } else {
            0
        };

        // BaseGlyphList: count u32, (glyphID u16, paintOffset u32) records, paints.
        let base_glyph_list_offset = if colr.base_glyph_paint_records.is_empty() {
            0
        } else {
            let at = out.len();
            let count = colr.base_glyph_paint_records.len();
            let data_start = 4 + 6 * count;
            let mut bgl = Vec::with_capacity(data_start);
            u32b(&mut bgl, count as u32);
            let mut next = data_start;
            for (record, paint) in colr.base_glyph_paint_records.iter().zip(&paint_data) {
                u16b(&mut bgl, record.glyph_id);
                u32b(&mut bgl, next as u32);
                next += paint.len();
            }
            for paint in &paint_data {
                bgl.extend_from_slice(paint);
            }
            out.extend_from_slice(&bgl);
            at as u32
        };

        // LayerList: count u32, paintOffsets u32, paints.
        let layer_list_offset = if self.layer_paints.is_empty() {
            0
        } else {
            let at = out.len();
            let count = self.layer_paints.len();
            let data_start = 4 + 4 * count;
            let mut ll = Vec::with_capacity(data_start);
            u32b(&mut ll, count as u32);
            let mut next = data_start;
            for paint in &self.layer_paints {
                if paint.is_empty() {
                    return Err(corrupted("COLR LayerList entry was not serialized"));
                }
                u32b(&mut ll, next as u32);
                next += paint.len();
            }
            for paint in &self.layer_paints {
                ll.extend_from_slice(paint);
            }
            out.extend_from_slice(&ll);
            at as u32
        };

        // ClipList format 1: format, count, ClipRecords, ClipBoxes.
        let clip_list_offset = match &colr.clip_list {
            None => 0,
            Some(clip_list) => {
                let at = out.len();
                let clips = &clip_list.clips;
                let data_start = 5 + 7 * clips.len();
                let mut boxes: Vec<Option<Vec<u8>>> = Vec::with_capacity(clips.len());
                for record in clips {
                    boxes.push(match &record.clip_box {
                        None => None,
                        Some(b) => Some(self.serialize_clip_box(b)?),
                    });
                }
                let mut cl = Vec::with_capacity(data_start);
                cl.push(1u8);
                u32b(&mut cl, clips.len() as u32);
                let mut next = data_start;
                for (i, record) in clips.iter().enumerate() {
                    u16b(&mut cl, record.start_glyph_id);
                    u16b(&mut cl, record.end_glyph_id);
                    match &boxes[i] {
                        Some(b) => {
                            u24b(&mut cl, next as u32)?;
                            next += b.len();
                        }
                        None => u24b(&mut cl, 0)?,
                    }
                }
                for b in boxes.into_iter().flatten() {
                    cl.extend_from_slice(&b);
                }
                out.extend_from_slice(&cl);
                at as u32
            }
        };

        put_u16(&mut out, 0, 1);
        put_u16(&mut out, 2, num_base);
        put_u32(&mut out, 4, base_off);
        put_u32(&mut out, 8, layer_off);
        put_u16(&mut out, 12, num_layer);
        put_u32(&mut out, 14, base_glyph_list_offset);
        put_u32(&mut out, 18, layer_list_offset);
        put_u32(&mut out, 22, clip_list_offset);
        // varIndexMapOffset (26) and itemVariationStoreOffset (30) stay 0.
        Ok(out)
    }

    /// Resolve `paint` to its static form and serialize it. The returned
    /// buffer starts with the paint's format byte; every internal Offset24 is
    /// relative to the buffer start. A `PaintColrLayers` node reserves its
    /// LayerList entries up front and serializes each layer paint (depth-first).
    fn serialize_paint(&mut self, paint: &Paint) -> R<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        match &paint.kind {
            PaintKind::ColrLayers { layers, .. } => {
                let first = self.layer_paints.len();
                let count = layers.len();
                if count > 255 {
                    return Err(corrupted("COLR PaintColrLayers has more than 255 layers"));
                }
                self.layer_paints.resize(first + count, Vec::new());
                for (i, layer) in layers.iter().enumerate() {
                    let bytes = self.serialize_paint(layer)?;
                    self.layer_paints[first + i] = bytes;
                }
                out.push(1);
                out.push(count as u8);
                u32b(&mut out, first as u32);
            }
            PaintKind::Solid {
                palette_index,
                alpha_raw,
            } => {
                out.push(2);
                u16b(&mut out, *palette_index);
                i16b(&mut out, *alpha_raw);
            }
            PaintKind::VarSolid {
                palette_index,
                alpha_raw,
                var_index_base,
            } => {
                out.push(2);
                u16b(&mut out, *palette_index);
                i16b(
                    &mut out,
                    add_alpha(*alpha_raw, self.delta(*var_index_base, 0)?),
                );
            }
            PaintKind::LinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
            } => {
                out.push(4);
                u24b(&mut out, 16)?;
                for v in [x0, y0, x1, y1, x2, y2] {
                    i16b(&mut out, *v);
                }
                out.extend_from_slice(&serialize_color_line(color_line));
            }
            PaintKind::VarLinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
                var_index_base,
            } => {
                let line = self.serialize_var_color_line(color_line)?;
                let base = *var_index_base;
                out.push(4);
                u24b(&mut out, 16)?;
                let fields = [x0, y0, x1, y1, x2, y2];
                for (k, v) in fields.iter().enumerate() {
                    i16b(&mut out, add_i16(**v, self.delta(base, k as u32)?));
                }
                out.extend_from_slice(&line);
            }
            PaintKind::RadialGradient {
                color_line,
                x0,
                y0,
                radius0,
                x1,
                y1,
                radius1,
            } => {
                out.push(6);
                u24b(&mut out, 16)?;
                i16b(&mut out, *x0);
                i16b(&mut out, *y0);
                u16b(&mut out, *radius0);
                i16b(&mut out, *x1);
                i16b(&mut out, *y1);
                u16b(&mut out, *radius1);
                out.extend_from_slice(&serialize_color_line(color_line));
            }
            PaintKind::VarRadialGradient {
                color_line,
                x0,
                y0,
                radius0,
                x1,
                y1,
                radius1,
                var_index_base,
            } => {
                let line = self.serialize_var_color_line(color_line)?;
                let base = *var_index_base;
                out.push(6);
                u24b(&mut out, 16)?;
                i16b(&mut out, add_i16(*x0, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*y0, self.delta(base, 1)?));
                u16b(&mut out, add_u16(*radius0, self.delta(base, 2)?));
                i16b(&mut out, add_i16(*x1, self.delta(base, 3)?));
                i16b(&mut out, add_i16(*y1, self.delta(base, 4)?));
                u16b(&mut out, add_u16(*radius1, self.delta(base, 5)?));
                out.extend_from_slice(&line);
            }
            PaintKind::SweepGradient {
                color_line,
                center_x,
                center_y,
                start_angle_raw,
                end_angle_raw,
            } => {
                out.push(8);
                u24b(&mut out, 12)?;
                i16b(&mut out, *center_x);
                i16b(&mut out, *center_y);
                i16b(&mut out, *start_angle_raw);
                i16b(&mut out, *end_angle_raw);
                out.extend_from_slice(&serialize_color_line(color_line));
            }
            PaintKind::VarSweepGradient {
                color_line,
                center_x,
                center_y,
                start_angle_raw,
                end_angle_raw,
                var_index_base,
            } => {
                let line = self.serialize_var_color_line(color_line)?;
                let base = *var_index_base;
                out.push(8);
                u24b(&mut out, 12)?;
                i16b(&mut out, add_i16(*center_x, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*center_y, self.delta(base, 1)?));
                i16b(&mut out, add_i16(*start_angle_raw, self.delta(base, 2)?));
                i16b(&mut out, add_i16(*end_angle_raw, self.delta(base, 3)?));
                out.extend_from_slice(&line);
            }
            PaintKind::Glyph { glyph_id, paint } => {
                let child = self.serialize_paint(paint)?;
                out.push(10);
                u24b(&mut out, 6)?;
                u16b(&mut out, *glyph_id);
                out.extend_from_slice(&child);
            }
            PaintKind::ColrGlyph { glyph_id, .. } => {
                out.push(11);
                u16b(&mut out, *glyph_id);
            }
            PaintKind::Transform { paint, transform } => {
                let child = self.serialize_paint(paint)?;
                out.push(12);
                u24b(&mut out, 7)?;
                u24b(&mut out, 7 + child.len() as u32)?;
                out.extend_from_slice(&child);
                write_affine(&mut out, transform);
            }
            PaintKind::VarTransform { paint, transform } => {
                let child = self.serialize_paint(paint)?;
                let base = transform.var_index_base;
                out.push(12);
                u24b(&mut out, 7)?;
                u24b(&mut out, 7 + child.len() as u32)?;
                out.extend_from_slice(&child);
                let fields = [
                    transform.xx_raw,
                    transform.yx_raw,
                    transform.xy_raw,
                    transform.yy_raw,
                    transform.dx_raw,
                    transform.dy_raw,
                ];
                for (k, v) in fields.iter().enumerate() {
                    i32b(&mut out, add_i32(*v, self.delta(base, k as u32)?));
                }
            }
            PaintKind::Translate { paint, dx, dy } => {
                let child = self.serialize_paint(paint)?;
                out.push(14);
                u24b(&mut out, 8)?;
                i16b(&mut out, *dx);
                i16b(&mut out, *dy);
                out.extend_from_slice(&child);
            }
            PaintKind::VarTranslate {
                paint,
                dx,
                dy,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(14);
                u24b(&mut out, 8)?;
                i16b(&mut out, add_i16(*dx, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*dy, self.delta(base, 1)?));
                out.extend_from_slice(&child);
            }
            PaintKind::Scale {
                paint,
                scale_x_raw,
                scale_y_raw,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(16);
                u24b(&mut out, 8)?;
                i16b(&mut out, *scale_x_raw);
                i16b(&mut out, *scale_y_raw);
                out.extend_from_slice(&child);
            }
            PaintKind::VarScale {
                paint,
                scale_x_raw,
                scale_y_raw,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(16);
                u24b(&mut out, 8)?;
                i16b(&mut out, add_i16(*scale_x_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*scale_y_raw, self.delta(base, 1)?));
                out.extend_from_slice(&child);
            }
            PaintKind::ScaleAroundCenter {
                paint,
                scale_x_raw,
                scale_y_raw,
                center_x,
                center_y,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(18);
                u24b(&mut out, 12)?;
                i16b(&mut out, *scale_x_raw);
                i16b(&mut out, *scale_y_raw);
                i16b(&mut out, *center_x);
                i16b(&mut out, *center_y);
                out.extend_from_slice(&child);
            }
            PaintKind::VarScaleAroundCenter {
                paint,
                scale_x_raw,
                scale_y_raw,
                center_x,
                center_y,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(18);
                u24b(&mut out, 12)?;
                i16b(&mut out, add_i16(*scale_x_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*scale_y_raw, self.delta(base, 1)?));
                i16b(&mut out, add_i16(*center_x, self.delta(base, 2)?));
                i16b(&mut out, add_i16(*center_y, self.delta(base, 3)?));
                out.extend_from_slice(&child);
            }
            PaintKind::ScaleUniform { paint, scale_raw } => {
                let child = self.serialize_paint(paint)?;
                out.push(20);
                u24b(&mut out, 6)?;
                i16b(&mut out, *scale_raw);
                out.extend_from_slice(&child);
            }
            PaintKind::VarScaleUniform {
                paint,
                scale_raw,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(20);
                u24b(&mut out, 6)?;
                i16b(&mut out, add_i16(*scale_raw, self.delta(base, 0)?));
                out.extend_from_slice(&child);
            }
            PaintKind::ScaleUniformAroundCenter {
                paint,
                scale_raw,
                center_x,
                center_y,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(22);
                u24b(&mut out, 10)?;
                i16b(&mut out, *scale_raw);
                i16b(&mut out, *center_x);
                i16b(&mut out, *center_y);
                out.extend_from_slice(&child);
            }
            PaintKind::VarScaleUniformAroundCenter {
                paint,
                scale_raw,
                center_x,
                center_y,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(22);
                u24b(&mut out, 10)?;
                i16b(&mut out, add_i16(*scale_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*center_x, self.delta(base, 1)?));
                i16b(&mut out, add_i16(*center_y, self.delta(base, 2)?));
                out.extend_from_slice(&child);
            }
            PaintKind::Rotate { paint, angle_raw } => {
                let child = self.serialize_paint(paint)?;
                out.push(24);
                u24b(&mut out, 6)?;
                i16b(&mut out, *angle_raw);
                out.extend_from_slice(&child);
            }
            PaintKind::VarRotate {
                paint,
                angle_raw,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(24);
                u24b(&mut out, 6)?;
                i16b(
                    &mut out,
                    add_i16(*angle_raw, self.delta(*var_index_base, 0)?),
                );
                out.extend_from_slice(&child);
            }
            PaintKind::RotateAroundCenter {
                paint,
                angle_raw,
                center_x,
                center_y,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(26);
                u24b(&mut out, 10)?;
                i16b(&mut out, *angle_raw);
                i16b(&mut out, *center_x);
                i16b(&mut out, *center_y);
                out.extend_from_slice(&child);
            }
            PaintKind::VarRotateAroundCenter {
                paint,
                angle_raw,
                center_x,
                center_y,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(26);
                u24b(&mut out, 10)?;
                i16b(&mut out, add_i16(*angle_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*center_x, self.delta(base, 1)?));
                i16b(&mut out, add_i16(*center_y, self.delta(base, 2)?));
                out.extend_from_slice(&child);
            }
            PaintKind::Skew {
                paint,
                x_skew_angle_raw,
                y_skew_angle_raw,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(28);
                u24b(&mut out, 8)?;
                i16b(&mut out, *x_skew_angle_raw);
                i16b(&mut out, *y_skew_angle_raw);
                out.extend_from_slice(&child);
            }
            PaintKind::VarSkew {
                paint,
                x_skew_angle_raw,
                y_skew_angle_raw,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(28);
                u24b(&mut out, 8)?;
                i16b(&mut out, add_i16(*x_skew_angle_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*y_skew_angle_raw, self.delta(base, 1)?));
                out.extend_from_slice(&child);
            }
            PaintKind::SkewAroundCenter {
                paint,
                x_skew_angle_raw,
                y_skew_angle_raw,
                center_x,
                center_y,
            } => {
                let child = self.serialize_paint(paint)?;
                out.push(30);
                u24b(&mut out, 12)?;
                i16b(&mut out, *x_skew_angle_raw);
                i16b(&mut out, *y_skew_angle_raw);
                i16b(&mut out, *center_x);
                i16b(&mut out, *center_y);
                out.extend_from_slice(&child);
            }
            PaintKind::VarSkewAroundCenter {
                paint,
                x_skew_angle_raw,
                y_skew_angle_raw,
                center_x,
                center_y,
                var_index_base,
            } => {
                let child = self.serialize_paint(paint)?;
                let base = *var_index_base;
                out.push(30);
                u24b(&mut out, 12)?;
                i16b(&mut out, add_i16(*x_skew_angle_raw, self.delta(base, 0)?));
                i16b(&mut out, add_i16(*y_skew_angle_raw, self.delta(base, 1)?));
                i16b(&mut out, add_i16(*center_x, self.delta(base, 2)?));
                i16b(&mut out, add_i16(*center_y, self.delta(base, 3)?));
                out.extend_from_slice(&child);
            }
            PaintKind::Composite {
                source,
                composite_mode,
                backdrop,
            } => {
                let source_bytes = self.serialize_paint(source)?;
                let backdrop_bytes = self.serialize_paint(backdrop)?;
                out.push(32);
                u24b(&mut out, 8)?;
                out.push(composite_mode.raw());
                u24b(&mut out, 8 + source_bytes.len() as u32)?;
                out.extend_from_slice(&source_bytes);
                out.extend_from_slice(&backdrop_bytes);
            }
        }
        Ok(out)
    }

    /// Resolve a `VarColorLine` to a static `ColorLine` body: every stop's
    /// `stopOffset` (`varIndexBase + 0`) and `alpha` (`varIndexBase + 1`) get
    /// their scaled delta (alpha clamped to `[0, 1]`), and the stops are then
    /// ordered by the derived stop offset (stable, ties keep source order).
    fn serialize_var_color_line(&self, line: &VarColorLine) -> R<Vec<u8>> {
        let mut stops: Vec<(i16, u16, i16)> = Vec::with_capacity(line.color_stops.len());
        for stop in &line.color_stops {
            let base = stop.var_index_base;
            let offset = add_i16(stop.stop_offset_raw, self.delta(base, 0)?);
            let alpha = add_alpha(stop.alpha_raw, self.delta(base, 1)?);
            stops.push((offset, stop.palette_index, alpha));
        }
        stops.sort_by_key(|&(offset, _, _)| offset);
        let mut out = Vec::with_capacity(3 + stops.len() * 6);
        out.push(line.extend.raw());
        u16b(&mut out, stops.len() as u16);
        for (offset, palette_index, alpha) in stops {
            i16b(&mut out, offset);
            u16b(&mut out, palette_index);
            i16b(&mut out, alpha);
        }
        Ok(out)
    }

    /// Resolve a `ClipBox` to its static format 1 bytes (9 bytes). A format 2
    /// box expands outward: min bounds floor, max bounds ceil.
    fn serialize_clip_box(&self, clip_box: &ClipBox) -> R<Vec<u8>> {
        let mut out = Vec::with_capacity(9);
        out.push(1);
        let (x_min, y_min, x_max, y_max) = match clip_box {
            ClipBox::Format1 {
                x_min,
                y_min,
                x_max,
                y_max,
            } => (*x_min, *y_min, *x_max, *y_max),
            ClipBox::Format2 {
                x_min,
                y_min,
                x_max,
                y_max,
                var_index_base,
            } => {
                let base = *var_index_base;
                let d0 = self.delta_float(base, 0)?;
                let d1 = self.delta_float(base, 1)?;
                let d2 = self.delta_float(base, 2)?;
                let d3 = self.delta_float(base, 3)?;
                (
                    floor_i16(f64::from(*x_min) + d0),
                    floor_i16(f64::from(*y_min) + d1),
                    ceil_i16(f64::from(*x_max) + d2),
                    ceil_i16(f64::from(*y_max) + d3),
                )
            }
        };
        i16b(&mut out, x_min);
        i16b(&mut out, y_min);
        i16b(&mut out, x_max);
        i16b(&mut out, y_max);
        Ok(out)
    }
}

fn serialize_color_line(line: &ColorLine) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + line.color_stops.len() * 6);
    out.push(line.extend.raw());
    u16b(&mut out, line.color_stops.len() as u16);
    for stop in &line.color_stops {
        i16b(&mut out, stop.stop_offset_raw);
        u16b(&mut out, stop.palette_index);
        i16b(&mut out, stop.alpha_raw);
    }
    out
}

fn write_affine(out: &mut Vec<u8>, t: &Affine2x3) {
    for v in [t.xx_raw, t.yx_raw, t.xy_raw, t.yy_raw, t.dx_raw, t.dy_raw] {
        i32b(out, v);
    }
}

fn u16b(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn i16b(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn u32b(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn i32b(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn u24b(out: &mut Vec<u8>, v: u32) -> R<()> {
    if v > MAX_OFFSET24 {
        return Err(corrupted(format!(
            "COLR offset {v} does not fit in Offset24"
        )));
    }
    out.extend_from_slice(&[(v >> 16) as u8, (v >> 8) as u8, v as u8]);
    Ok(())
}

fn put_u16(out: &mut [u8], at: usize, v: u16) {
    out[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

fn put_u32(out: &mut [u8], at: usize, v: u32) {
    out[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn add_i16(raw: i16, delta: i64) -> i16 {
    (i64::from(raw) + delta).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
}

fn add_u16(raw: u16, delta: i64) -> u16 {
    (i64::from(raw) + delta).clamp(0, i64::from(u16::MAX)) as u16
}

fn add_i32(raw: i32, delta: i64) -> i32 {
    (i64::from(raw) + delta).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Alpha is F2DOT14 constrained to `[0, 1]`; out-of-range values clamp.
fn add_alpha(raw: i16, delta: i64) -> i16 {
    (i64::from(raw) + delta).clamp(0, 0x4000) as i16
}

fn floor_i16(v: f64) -> i16 {
    v.floor().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn ceil_i16(v: f64) -> i16 {
    v.ceil().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::{Affine2x3, ClipBox, ColorStop, Colr, Extend, PaintKind};

    fn write_u24(out: &mut [u8], at: usize, v: u32) {
        out[at..at + 3].copy_from_slice(&[(v >> 16) as u8, (v >> 8) as u8, v as u8]);
    }

    /// One-axis (wght) ItemVariationStore: one region 0..1 peak 1, one item
    /// data subtable of int16 deltas (wordDeltaCount = 1).
    fn item_variation_store(deltas: &[i16]) -> Vec<u8> {
        let mut s = Vec::new();
        s.extend(1u16.to_be_bytes()); // format
        s.extend(12u32.to_be_bytes()); // variationRegionListOffset
        s.extend(1u16.to_be_bytes()); // itemVariationDataCount
        s.extend(22u32.to_be_bytes()); // itemVariationDataOffsets[0]
        s.extend(1u16.to_be_bytes()); // axisCount
        s.extend(1u16.to_be_bytes()); // regionCount
        s.extend(0i16.to_be_bytes()); // startCoord
        s.extend(16384i16.to_be_bytes()); // peakCoord
        s.extend(16384i16.to_be_bytes()); // endCoord
        assert_eq!(s.len(), 22);
        s.extend((deltas.len() as u16).to_be_bytes()); // itemCount
        s.extend(1u16.to_be_bytes()); // wordDeltaCount
        s.extend(1u16.to_be_bytes()); // regionIndexCount
        s.extend(0u16.to_be_bytes()); // regionIndexes[0]
        for d in deltas {
            s.extend(d.to_be_bytes());
        }
        s
    }

    /// DeltaSetIndexMap format 0, entryFormat 0x05 (6 inner bits, 1-byte
    /// entries), mapping index `i` to inner `len - 1 - i` when `reverse`.
    fn delta_index_map(len: usize, reverse: bool) -> Vec<u8> {
        let mut m = Vec::new();
        m.push(0);
        m.push(0x05);
        m.extend((len as u16).to_be_bytes());
        for i in 0..len {
            let inner = if reverse { len - 1 - i } else { i };
            assert!(inner < 64);
            m.push(inner as u8);
        }
        m
    }

    struct Fx {
        d: Vec<u8>,
    }

    impl Fx {
        fn new() -> Self {
            Self {
                d: vec![0u8; COLR_HEADER_LEN],
            }
        }
        fn pos(&self) -> usize {
            self.d.len()
        }
        fn u8(&mut self, v: u8) -> usize {
            let at = self.pos();
            self.d.push(v);
            at
        }
        fn u16(&mut self, v: u16) -> usize {
            let at = self.pos();
            self.d.extend_from_slice(&v.to_be_bytes());
            at
        }
        fn i16(&mut self, v: i16) -> usize {
            let at = self.pos();
            self.d.extend_from_slice(&v.to_be_bytes());
            at
        }
        fn u24(&mut self, v: u32) -> usize {
            let at = self.pos();
            self.d
                .extend_from_slice(&[(v >> 16) as u8, (v >> 8) as u8, v as u8]);
            at
        }
        fn u32(&mut self, v: u32) -> usize {
            let at = self.pos();
            self.d.extend_from_slice(&v.to_be_bytes());
            at
        }
    }

    fn deltas() -> Vec<i16> {
        let mut d = vec![0i16; 44];
        d[0] = 32;
        d[1..=6].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        d[7] = 16; // stop 0 offset
        d[8] = 100; // stop 0 alpha (clamped)
        d[9] = -0x2000; // stop 1 offset
        d[10] = -50; // stop 1 alpha
        d[20] = 500; // transform xx
        d[24] = 600; // transform dx
        d[25] = -700; // transform dy
        d[30] = 20; // layer var solid alpha
        d[40] = -7; // clip xMin / yMin
        d[41] = -7;
        d[42] = 5; // clip xMax / yMax
        d[43] = 5;
        d
    }

    /// COLR v1 with glyph 1 `PaintVarSolid`, glyph 2
    /// `PaintVarLinearGradient` with a `VarColorLine`, glyph 3
    /// `PaintVarTransform`, glyph 4 `PaintColrLayers` (glyph 5 `PaintGlyph`
    /// over `PaintVarSolid`, glyph 6 `PaintGlyph` over `PaintSolid`) and a
    /// `ClipBoxFormat2`.
    fn var_fixture(with_map: bool, with_store: bool) -> Vec<u8> {
        let deltas = deltas();
        let mut f = Fx::new();

        // BaseGlyphList: glyphs 1..4.
        let bgl = f.pos();
        f.u32(4);
        let mut recs = Vec::new();
        for g in [1u16, 2, 3, 4] {
            f.u16(g);
            recs.push(f.u32(0));
        }

        // 1: PaintVarSolid palette 0 alpha 0x2000 varIndexBase 0.
        let p1 = f.pos();
        f.u8(3);
        f.u16(0);
        f.i16(0x2000);
        f.u32(0);
        put_u32(&mut f.d, recs[0], (p1 - bgl) as u32);

        // 2: PaintVarLinearGradient 10..60, varIndexBase 1, VarColorLine.
        let p2 = f.pos();
        f.u8(5);
        let cl_field = f.u24(0);
        for v in [10i16, 20, 30, 40, 50, 60] {
            f.i16(v);
        }
        f.u32(1);
        let vcl = f.pos();
        f.u8(0); // extend pad
        f.u16(2);
        f.i16(0x1000);
        f.u16(1);
        f.i16(0x4000);
        f.u32(7);
        f.i16(0x2000);
        f.u16(2);
        f.i16(0x2000);
        f.u32(9);
        write_u24(&mut f.d, cl_field, (vcl - p2) as u32);
        put_u32(&mut f.d, recs[1], (p2 - bgl) as u32);

        // 3: PaintVarTransform around a PaintSolid; VarAffine2x3 varIndexBase 20.
        let p3 = f.pos();
        f.u8(13);
        let pf = f.u24(0);
        let tf = f.u24(0);
        let child = f.pos();
        f.u8(2);
        f.u16(0);
        f.i16(0x4000);
        let aff = f.pos();
        for v in [0x10000i32, 0, 0, 0x10000, 0, 0] {
            f.u32(v as u32);
        }
        f.u32(20);
        write_u24(&mut f.d, pf, (child - p3) as u32);
        write_u24(&mut f.d, tf, (aff - p3) as u32);
        put_u32(&mut f.d, recs[2], (p3 - bgl) as u32);

        // 4: PaintColrLayers numLayers 2 firstLayerIndex 0.
        let p4 = f.pos();
        f.u8(1);
        f.u8(2);
        f.u32(0);
        put_u32(&mut f.d, recs[3], (p4 - bgl) as u32);

        // LayerList: glyph 5 over PaintVarSolid (base 30), glyph 6 over PaintSolid.
        let ll = f.pos();
        f.u32(2);
        let l0 = f.u32(0);
        let l1 = f.u32(0);
        let lp0 = f.pos();
        f.u8(10);
        let g0 = f.u24(0);
        f.u16(5);
        let c0 = f.pos();
        f.u8(3);
        f.u16(0);
        f.i16(0x2000);
        f.u32(30);
        write_u24(&mut f.d, g0, (c0 - lp0) as u32);
        let lp1 = f.pos();
        f.u8(10);
        let g1 = f.u24(0);
        f.u16(6);
        let c1 = f.pos();
        f.u8(2);
        f.u16(1);
        f.i16(0x4000);
        write_u24(&mut f.d, g1, (c1 - lp1) as u32);
        put_u32(&mut f.d, l0, (lp0 - ll) as u32);
        put_u32(&mut f.d, l1, (lp1 - ll) as u32);

        // ClipList: glyph range 1..4 -> ClipBoxFormat2 (10,10)-(20,20) base 40.
        let cl = f.pos();
        f.u8(1);
        f.u32(1);
        f.u16(1);
        f.u16(4);
        let boxf = f.u24(0);
        let bx = f.pos();
        f.u8(2);
        f.i16(10);
        f.i16(10);
        f.i16(20);
        f.i16(20);
        f.u32(40);
        write_u24(&mut f.d, boxf, (bx - cl) as u32);

        let map_at = if with_map {
            let at = f.pos();
            f.d.extend(delta_index_map(deltas.len(), true));
            at as u32
        } else {
            0
        };
        let store_at = if with_store {
            let at = f.pos();
            f.d.extend(item_variation_store(&deltas));
            at as u32
        } else {
            0
        };

        put_u16(&mut f.d, 0, 1);
        put_u32(&mut f.d, 14, bgl as u32);
        put_u32(&mut f.d, 18, ll as u32);
        put_u32(&mut f.d, 22, cl as u32);
        put_u32(&mut f.d, 26, map_at);
        put_u32(&mut f.d, 30, store_at);
        f.d
    }

    #[test]
    fn instances_var_paints_into_static_paints_at_half_weight() {
        let fixture = var_fixture(false, true);
        let out = instance_colr(&fixture, &[0.5]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        assert_eq!(colr.version, 1);
        assert_eq!(colr.var_index_map_offset, None);
        assert_eq!(colr.item_variation_store_offset, None);
        assert_eq!(colr.base_glyph_paint_records().len(), 4);
        assert!(colr.validate_references(10, Some(4)).is_empty());

        // 1: PaintVarSolid alpha 0x2000 + round(32 * 0.5) = 0x2010.
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2010,
            }
        );

        // 2: PaintVarLinearGradient fields 1..6 at 0.5 -> +1,1,2,2,3,3;
        // the color stops resolve and re-order by stop offset (stop 1 moves
        // to 0x1000, stop 0 to 0x1008); stop 0 alpha clamps to 0x4000.
        match colr.paint_for_glyph(2).unwrap().unwrap().kind {
            PaintKind::LinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
            } => {
                assert_eq!((x0, y0, x1, y1, x2, y2), (11, 21, 32, 42, 53, 63));
                assert_eq!(color_line.extend, Extend::Pad);
                assert_eq!(
                    color_line.color_stops,
                    vec![
                        ColorStop {
                            stop_offset_raw: 0x1000,
                            palette_index: 2,
                            alpha_raw: 0x1FE7,
                        },
                        ColorStop {
                            stop_offset_raw: 0x1008,
                            palette_index: 1,
                            alpha_raw: 0x4000,
                        },
                    ]
                );
            }
            other => panic!("unexpected paint {other:?}"),
        }

        // 3: PaintVarTransform: VarAffine2x3 fields at 0.5 -> xx +250, dx +300,
        // dy -350.
        match colr.paint_for_glyph(3).unwrap().unwrap().kind {
            PaintKind::Transform { paint, transform } => {
                assert_eq!(
                    transform,
                    Affine2x3 {
                        xx_raw: 0x10000 + 250,
                        yx_raw: 0,
                        xy_raw: 0,
                        yy_raw: 0x10000,
                        dx_raw: 300,
                        dy_raw: -350,
                    }
                );
                assert_eq!(
                    paint.kind,
                    PaintKind::Solid {
                        palette_index: 0,
                        alpha_raw: 0x4000,
                    }
                );
            }
            other => panic!("unexpected paint {other:?}"),
        }

        // 4: PaintColrLayers rebuilt with its two layers; layer 0's
        // PaintVarSolid alpha 0x2000 + round(20 * 0.5) = 0x200A.
        match colr.paint_for_glyph(4).unwrap().unwrap().kind {
            PaintKind::ColrLayers {
                num_layers,
                first_layer_index,
                layers,
            } => {
                assert_eq!((num_layers, first_layer_index), (2, 0));
                assert_eq!(layers.len(), 2);
                match &layers[0].kind {
                    PaintKind::Glyph { glyph_id, paint } => {
                        assert_eq!(*glyph_id, 5);
                        assert_eq!(
                            paint.kind,
                            PaintKind::Solid {
                                palette_index: 0,
                                alpha_raw: 0x200A,
                            }
                        );
                    }
                    other => panic!("unexpected layer {other:?}"),
                }
                match &layers[1].kind {
                    PaintKind::Glyph { glyph_id, paint } => {
                        assert_eq!(*glyph_id, 6);
                        assert_eq!(
                            paint.kind,
                            PaintKind::Solid {
                                palette_index: 1,
                                alpha_raw: 0x4000,
                            }
                        );
                    }
                    other => panic!("unexpected layer {other:?}"),
                }
            }
            other => panic!("unexpected paint {other:?}"),
        }

        // ClipBoxFormat2 (10,10)-(20,20) with deltas -3.5/-3.5/+2.5/+2.5
        // expands outward: xMin/yMin floor, xMax/yMax ceil.
        assert_eq!(
            colr.clip_box_for_glyph(2).cloned(),
            Some(ClipBox::Format1 {
                x_min: 6,
                y_min: 6,
                x_max: 23,
                y_max: 23,
            })
        );

        // The rewritten table is already canonical: instancing it again is a
        // no-op.
        assert_eq!(instance_colr(&out, &[0.0]).unwrap(), out);

        // The Ruby tier pins the same SHA-256 for this fixture: both tiers
        // emit byte-identical instanced COLR tables.
        use sha2::{Digest, Sha256};
        use std::fmt::Write as _;
        let mut digest = String::new();
        for b in Sha256::digest(&out) {
            let _ = write!(digest, "{b:02x}");
        }
        assert_eq!(
            digest,
            "e00a89553cca17fad8059328e740c6b7c5a156ac1a8f43aeca0b0bd02360d789"
        );
    }

    #[test]
    fn instances_with_a_delta_set_index_map_and_with_identity_mapping() {
        let out = instance_colr(&var_fixture(true, true), &[0.5]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        // The reversed map points index 0 at item 43 (delta 5): 0x2000 + round(2.5).
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2003,
            }
        );

        let out = instance_colr(&var_fixture(false, true), &[0.5]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        // Identity mapping: index 0 is item 0 (delta 32): 0x2000 + 16.
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2010,
            }
        );
    }

    #[test]
    fn without_an_item_variation_store_var_paints_resolve_to_their_base_values() {
        let out = instance_colr(&var_fixture(false, false), &[0.5]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        assert_eq!(colr.var_index_map_offset, None);
        assert_eq!(colr.item_variation_store_offset, None);
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2000,
            }
        );
        match colr.paint_for_glyph(2).unwrap().unwrap().kind {
            PaintKind::LinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
            } => {
                assert_eq!((x0, y0, x1, y1, x2, y2), (10, 20, 30, 40, 50, 60));
                assert_eq!(color_line.color_stops.len(), 2);
            }
            other => panic!("unexpected paint {other:?}"),
        }
        assert_eq!(
            colr.clip_box_for_glyph(2).cloned(),
            Some(ClipBox::Format1 {
                x_min: 10,
                y_min: 10,
                x_max: 20,
                y_max: 20,
            })
        );
    }

    fn var_solid_table(var_index_base: u32, deltas: &[i16]) -> Vec<u8> {
        let mut f = Fx::new();
        let bgl = f.pos();
        f.u32(1);
        f.u16(1);
        let rec = f.u32(0);
        let p = f.pos();
        f.u8(3);
        f.u16(0);
        f.i16(0x2000);
        f.u32(var_index_base);
        put_u32(&mut f.d, rec, (p - bgl) as u32);
        let store_at = f.pos() as u32;
        f.d.extend(item_variation_store(deltas));
        put_u16(&mut f.d, 0, 1);
        put_u32(&mut f.d, 14, bgl as u32);
        put_u32(&mut f.d, 30, store_at);
        f.d
    }

    #[test]
    fn no_variation_index_base_keeps_the_base_values() {
        let out = instance_colr(&var_solid_table(0xFFFF_FFFF, &[32]), &[1.0]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2000,
            }
        );

        let out = instance_colr(&var_solid_table(0, &[32]), &[1.0]).unwrap();
        let colr = Colr::parse(&out).unwrap();
        assert_eq!(
            colr.paint_for_glyph(1).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 0,
                alpha_raw: 0x2020,
            }
        );
    }

    #[test]
    fn version_0_tables_are_returned_unchanged() {
        let mut data = Vec::new();
        data.extend(0u16.to_be_bytes());
        data.extend(1u16.to_be_bytes());
        data.extend(14u32.to_be_bytes());
        data.extend(20u32.to_be_bytes());
        data.extend(1u16.to_be_bytes());
        data.extend([0u8, 1, 0, 0, 0, 1]);
        data.extend([0, 5, 0, 3]);
        assert_eq!(instance_colr(&data, &[0.5]).unwrap(), data);
    }
}
