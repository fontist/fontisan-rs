//! `read`: the facade's `Reference.read` document for every face of a font file
//! (table directory, names, header fields, cmap / post / outline / layout /
//! variation digests, and the COLR table when present), rendered as canonical
//! JSON. A failure is the first error Ruby's `read` would raise
//! ([`error_json`] renders it).
use crate::json::{Json, obj};
use crate::sfnt::{
    Affine2x3, AxisValue, ClipBox, ColorLine, ColorStop, Colr, DigestFailure, Error, ErrorClass,
    Font, GlyphDigests, HvarDigest, IvsDigest, LayoutTable, MapDigest, Options, Paint, PaintKind,
    Tag, Value, VarAffine2x3, VarColorLine, VarColorStop, face_count,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn sha_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Digest of the whole file. Hashing the file is the costly step of `read` on a
/// large collection, so it runs once per file, never once per face.
pub(crate) fn file_digest(bytes: &[u8]) -> String {
    #[cfg(test)]
    FILE_HASHES.with(|c| c.set(c.get() + 1));
    sha_hex(bytes)
}

/// SHA-256 of table data, memoised by the table's location in the file. Faces of a
/// collection share tables (same offset and length), so each shared table is hashed
/// once per read rather than once per face.
#[derive(Default)]
struct TableDigests(
    std::collections::HashMap<(usize, usize), String>,
    GlyphDigests,
);

impl TableDigests {
    fn hex(&mut self, data: &[u8]) -> String {
        // `data` always borrows from the one input buffer, so address+length is its location.
        self.0
            .entry((data.as_ptr() as usize, data.len()))
            .or_insert_with(|| {
                #[cfg(test)]
                TABLE_BYTES.with(|c| c.set(c.get() + data.len()));
                sha_hex(data)
            })
            .clone()
    }
}

#[cfg(test)]
thread_local! {
    static TABLE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static FILE_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `{class, message, causes: [{class, message}]}`: the error surface the 0e
/// malformed goldens record (`error_class` is `class` here).
pub fn error_json(e: &Error) -> Json {
    obj! {
        "class" => e.class.ruby_name(),
        "message" => e.message.clone(),
        "causes" => e.cause.iter()
            .map(|(c, m)| obj! {"class" => c.ruby_name(), "message" => m.clone()})
            .collect::<Vec<_>>(),
    }
}

/// A table that is gated out by the mode reads as absent, like the facade's `available_table`.
fn gated<T>(r: Result<Option<T>, Error>) -> Result<Option<T>, Error> {
    match r {
        Err(e) if e.class == ErrorClass::Argument => Ok(None),
        other => other,
    }
}

fn snapshot(s: &[(&'static str, Value)]) -> Json {
    fn v(x: &Value) -> Json {
        match x {
            Value::Int(i) => Json::Int(*i),
            Value::Text(t) => Json::Str(t.clone()),
            Value::List(l) => Json::Arr(l.iter().map(v).collect()),
        }
    }
    Json::Map(s.iter().map(|(k, x)| (k.to_string(), v(x))).collect())
}

fn tag(t: &Tag) -> String {
    String::from_utf8_lossy(t).into_owned()
}

/// Ruby's `layout_data` rescues only the mode-gating ArgumentError; a GSUB/GPOS body too short
/// for its header raises (EOFError) out of `read`.
fn layout_value(r: Result<Option<LayoutTable>, Error>) -> Result<Json, Error> {
    Ok(match gated(r)? {
        Some(t) => {
            let per_script = t.script_features();
            let scripts: Vec<Tag> = per_script.iter().map(|(s, _)| *s).collect();
            let features: BTreeMap<String, Vec<String>> = per_script
                .iter()
                .map(|(s, f)| (tag(s), f.iter().map(tag).collect()))
                .collect();
            obj! {
                "scripts" => scripts.iter().map(tag).collect::<Vec<_>>(),
                "features" => Json::Map(features.into_iter().map(|(k, v)| (k, v.into())).collect()),
            }
        }
        None => Json::Null,
    })
}

fn ver(v: (u16, u16)) -> Json {
    Json::Arr(vec![v.0.into(), v.1.into()])
}

fn ivs(s: &IvsDigest) -> Json {
    obj! {"region_count" => s.region_count, "item_data_count" => s.item_data_count,
    "regions_sha256" => s.regions_sha256.clone(), "data_digest" => s.data_digest.clone(),
    "data_sha256" => s.data_sha256.clone()}
}

fn map(m: &Option<MapDigest>) -> Json {
    m.as_ref().map_or(Json::Null, |m| {
        obj! {"format" => m.format, "entry_format" => m.entry_format,
        "map_count" => m.map_count, "sha256" => m.sha256.clone()}
    })
}

fn hvar(h: &HvarDigest) -> Json {
    obj! {"version" => ver(h.version), "item_variation_store" => ivs(&h.item_variation_store),
    "advance_mapping" => map(&h.advance_mapping), "lsb_mapping" => map(&h.lsb_mapping),
    "rsb_mapping" => map(&h.rsb_mapping)}
}

fn wrap<T>(r: Result<Option<T>, DigestFailure>, f: impl Fn(&T) -> Json) -> Json {
    match r {
        Ok(None) => Json::Null,
        Ok(Some(t)) => f(&t),
        Err(e) => obj! {"error" => e.ruby_name()},
    }
}

fn axis_value(v: &AxisValue) -> Json {
    match v {
        AxisValue::Fixed {
            format,
            axis_index,
            flags,
            value_name_id,
            values,
        } => {
            let mut o = vec![
                ("format".to_string(), Json::from(*format)),
                ("axis_index".into(), (*axis_index).into()),
                ("flags".into(), (*flags).into()),
                ("value_name_id".into(), (*value_name_id).into()),
            ];
            for (n, raw) in values {
                o.push((format!("{n}_raw"), (*raw).into()));
            }
            Json::Map(o)
        }
        AxisValue::Multi {
            flags,
            value_name_id,
            axis_values,
        } => obj! {"format" => 4, "flags" => *flags, "value_name_id" => *value_name_id,
        "axis_values" => axis_values.iter()
            .map(|(i, v)| obj! {"axis_index" => *i, "value" => *v}).collect::<Vec<_>>()},
        AxisValue::Unsupported { format } => obj! {"format" => *format, "unsupported" => true},
    }
}

fn variation(f: &Font) -> Json {
    obj! {
        "gvar" => wrap(f.gvar_digest(), |g| obj! {
            "version" => ver(g.version), "axis_count" => g.axis_count, "flags" => g.flags,
            "glyph_count" => g.glyph_count, "glyphs_with_data" => g.glyphs_with_data,
            "glyphs_digest" => g.glyphs_digest.clone(), "shared_tuple_count" => g.shared_tuple_count,
            "shared_tuples_sha256" => g.shared_tuples_sha256.clone()}),
        "HVAR" => wrap(f.hvar_digest(), hvar),
        "VVAR" => wrap(f.vvar_digest(), hvar),
        "MVAR" => wrap(f.mvar_digest(), |m| obj! {
            "version" => ver(m.version),
            "value_records" => m.value_records.iter()
                .map(|r| obj! {"tag" => r.tag.clone(), "outer" => r.outer, "inner" => r.inner})
                .collect::<Vec<_>>(),
            "item_variation_store" => m.item_variation_store.as_ref().map_or(Json::Null, ivs)}),
        "STAT" => wrap(f.stat_digest(), |s| obj! {
            "version" => ver(s.version), "elided_fallback_name_id" => s.elided_fallback_name_id,
            "axes" => s.axes.iter()
                .map(|a| obj! {"tag" => a.tag.clone(), "name_id" => a.name_id, "ordering" => a.ordering})
                .collect::<Vec<_>>(),
            "axis_values" => s.axis_values.iter().map(axis_value).collect::<Vec<_>>()}),
    }
}

fn fvar(f: &Font) -> Json {
    match f.fvar() {
        Err(e) => obj! {"error" => e.class.ruby_name()},
        Ok(None) => Json::Null,
        Ok(Some(t)) => obj! {
            "axes" => t.axes.iter().map(|a| obj! {
                "axis_tag" => a.tag.clone(), "axis_name_id" => a.name_id, "flags" => a.flags,
                "min_value_raw" => a.min_value_raw, "default_value_raw" => a.default_value_raw,
                "max_value_raw" => a.max_value_raw}).collect::<Vec<_>>(),
            "instances" => t.instances.iter().map(|i| obj! {
                "name_id" => i.name_id, "flags" => i.flags,
                "postscript_name_id" => i.postscript_name_id,
                "coordinates_raw" => i.coordinates_raw.clone()}).collect::<Vec<_>>(),
        },
    }
}

/// Digest of the decoded per-glyph horizontal metrics, as the facade's
/// `hmtx_metrics`: SHA-256 over every glyph's advance (u32 BE) then lsb (i32 BE).
/// `null` when `hmtx`/`hhea`/`maxp` is absent or gated out by the mode, `{error}`
/// when decoding fails (numberOfHMetrics 0 or above numGlyphs, short table).
fn hmtx_metrics(font: &Font) -> Json {
    fn err(e: &Error) -> Json {
        obj! {"error" => e.class.ruby_name()}
    }
    if font.has_table("HMTX") || font.has_table("MAXP") || font.has_table("HHEA") {
        return match font.hmtx_profile() {
            Err(e) => err(&e),
            Ok(None) => Json::Null,
            Ok(Some(h)) => {
                let mut packed = Vec::with_capacity(h.num_glyphs as usize * 8);
                for gid in 0..h.num_glyphs {
                    let Some(m) = h.metric_for(gid) else {
                        return err(&Error::new(
                            ErrorClass::CorruptedTable,
                            "short hmtx".to_string(),
                        ));
                    };
                    packed.extend_from_slice(&u32::from(m.advance_width).to_be_bytes());
                    packed.extend_from_slice(&i32::from(m.lsb).to_be_bytes());
                }
                obj! {"count" => h.num_glyphs, "sha256" => sha_hex(&packed)}
            }
        };
    }
    let hmtx = match font.available("hmtx") {
        Ok(Some(Some(d))) => d,
        Ok(_) | Err(_) => return Json::Null,
    };
    let (hhea, maxp) = match (gated(font.hhea()), gated(font.maxp())) {
        (Err(e), _) | (_, Err(e)) => return err(&e),
        (Ok(Some(h)), Ok(Some(m))) => (h, m),
        _ => return Json::Null,
    };
    let (nhm, glyphs) = (
        usize::from(hhea.number_of_h_metrics),
        usize::from(maxp.num_glyphs),
    );
    if nhm < 1 || glyphs < 1 || nhm > glyphs {
        return err(&Error::new(
            ErrorClass::Argument,
            "invalid hmtx context".to_string(),
        ));
    }
    let need = nhm * 4 + (glyphs - nhm) * 2;
    if hmtx.len() < need {
        return err(&Error::new(
            ErrorClass::CorruptedTable,
            "short hmtx".to_string(),
        ));
    }
    let mut packed = Vec::with_capacity(glyphs * 8);
    let mut advance = 0u32;
    for gid in 0..glyphs {
        let lsb = if gid < nhm {
            advance = u32::from(u16::from_be_bytes([hmtx[gid * 4], hmtx[gid * 4 + 1]]));
            i16::from_be_bytes([hmtx[gid * 4 + 2], hmtx[gid * 4 + 3]])
        } else {
            let o = nhm * 4 + (gid - nhm) * 2;
            i16::from_be_bytes([hmtx[o], hmtx[o + 1]])
        };
        packed.extend_from_slice(&advance.to_be_bytes());
        packed.extend_from_slice(&i32::from(lsb).to_be_bytes());
    }
    obj! {"count" => glyphs, "sha256" => sha_hex(&packed)}
}

fn color_stop_json(stop: &ColorStop) -> Json {
    obj! {
        "stop_offset_raw" => stop.stop_offset_raw,
        "palette_index" => stop.palette_index,
        "alpha_raw" => stop.alpha_raw,
    }
}

fn var_color_stop_json(stop: &VarColorStop) -> Json {
    obj! {
        "stop_offset_raw" => stop.stop_offset_raw,
        "palette_index" => stop.palette_index,
        "alpha_raw" => stop.alpha_raw,
        "var_index_base" => stop.var_index_base,
    }
}

fn color_line_json(line: &ColorLine, budget: &mut usize) -> Option<Json> {
    let stops = line.color_stops.len();
    if *budget < stops {
        return None;
    }
    *budget -= stops;
    Some(obj! {
        "extend_mode" => line.extend.raw(),
        "stops" => line.color_stops.iter().map(color_stop_json).collect::<Vec<_>>(),
    })
}

fn var_color_line_json(line: &VarColorLine, budget: &mut usize) -> Option<Json> {
    let stops = line.color_stops.len();
    if *budget < stops {
        return None;
    }
    *budget -= stops;
    Some(obj! {
        "extend_mode" => line.extend.raw(),
        "stops" => line.color_stops.iter().map(var_color_stop_json).collect::<Vec<_>>(),
    })
}

fn affine_json(t: &Affine2x3) -> Json {
    obj! {
        "xx_raw" => t.xx_raw,
        "yx_raw" => t.yx_raw,
        "xy_raw" => t.xy_raw,
        "yy_raw" => t.yy_raw,
        "dx_raw" => t.dx_raw,
        "dy_raw" => t.dy_raw,
    }
}

fn var_affine_json(t: &VarAffine2x3) -> Json {
    obj! {
        "xx_raw" => t.xx_raw,
        "yx_raw" => t.yx_raw,
        "xy_raw" => t.xy_raw,
        "yy_raw" => t.yy_raw,
        "dx_raw" => t.dx_raw,
        "dy_raw" => t.dy_raw,
        "var_index_base" => t.var_index_base,
    }
}

/// One paint-graph node with its children resolved, mirroring the Ruby
/// `Tables::Colr::Paint*` attribute names (raw integers only). Each paint node
/// and color stop charges the shared `budget`; `None` once it is exhausted
/// (the whole colr section then reports the parse error class, like the Ruby
/// tier's eager parser budget).
fn paint_json(paint: &Paint, budget: &mut usize) -> Option<Json> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let format = paint.format;
    let out = match &paint.kind {
        PaintKind::ColrLayers {
            num_layers,
            first_layer_index,
            layers,
        } => obj! {
            "format" => format,
            "num_layers" => *num_layers,
            "first_layer_index" => *first_layer_index,
            "layers" => layers.iter().map(|layer| paint_json(layer, budget)).collect::<Option<Vec<_>>>()?,
        },
        PaintKind::Solid {
            palette_index,
            alpha_raw,
        } => obj! {
            "format" => format,
            "palette_index" => *palette_index,
            "alpha_raw" => *alpha_raw,
        },
        PaintKind::VarSolid {
            palette_index,
            alpha_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "palette_index" => *palette_index,
            "alpha_raw" => *alpha_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::LinearGradient {
            color_line,
            x0,
            y0,
            x1,
            y1,
            x2,
            y2,
        } => obj! {
            "format" => format,
            "color_line" => color_line_json(color_line, budget)?,
            "x0" => *x0, "y0" => *y0, "x1" => *x1, "y1" => *y1, "x2" => *x2, "y2" => *y2,
        },
        PaintKind::VarLinearGradient {
            color_line,
            x0,
            y0,
            x1,
            y1,
            x2,
            y2,
            var_index_base,
        } => obj! {
            "format" => format,
            "color_line" => var_color_line_json(color_line, budget)?,
            "x0" => *x0, "y0" => *y0, "x1" => *x1, "y1" => *y1, "x2" => *x2, "y2" => *y2,
            "var_index_base" => *var_index_base,
        },
        PaintKind::RadialGradient {
            color_line,
            x0,
            y0,
            radius0,
            x1,
            y1,
            radius1,
        } => obj! {
            "format" => format,
            "color_line" => color_line_json(color_line, budget)?,
            "x0" => *x0, "y0" => *y0, "radius0" => *radius0,
            "x1" => *x1, "y1" => *y1, "radius1" => *radius1,
        },
        PaintKind::VarRadialGradient {
            color_line,
            x0,
            y0,
            radius0,
            x1,
            y1,
            radius1,
            var_index_base,
        } => obj! {
            "format" => format,
            "color_line" => var_color_line_json(color_line, budget)?,
            "x0" => *x0, "y0" => *y0, "radius0" => *radius0,
            "x1" => *x1, "y1" => *y1, "radius1" => *radius1,
            "var_index_base" => *var_index_base,
        },
        PaintKind::SweepGradient {
            color_line,
            center_x,
            center_y,
            start_angle_raw,
            end_angle_raw,
        } => obj! {
            "format" => format,
            "color_line" => color_line_json(color_line, budget)?,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "start_angle_raw" => *start_angle_raw,
            "end_angle_raw" => *end_angle_raw,
        },
        PaintKind::VarSweepGradient {
            color_line,
            center_x,
            center_y,
            start_angle_raw,
            end_angle_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "color_line" => var_color_line_json(color_line, budget)?,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "start_angle_raw" => *start_angle_raw,
            "end_angle_raw" => *end_angle_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::Glyph { glyph_id, paint } => obj! {
            "format" => format,
            "glyph_id" => *glyph_id,
            "paint" => paint_json(paint, budget)?,
        },
        PaintKind::ColrGlyph { glyph_id, paint } => obj! {
            "format" => format,
            "glyph_id" => *glyph_id,
            "paint" => paint_json(paint, budget)?,
        },
        PaintKind::Transform { paint, transform } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "transform" => affine_json(transform),
        },
        PaintKind::VarTransform { paint, transform } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "transform" => var_affine_json(transform),
        },
        PaintKind::Translate { paint, dx, dy } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "dx" => *dx,
            "dy" => *dy,
        },
        PaintKind::VarTranslate {
            paint,
            dx,
            dy,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "dx" => *dx,
            "dy" => *dy,
            "var_index_base" => *var_index_base,
        },
        PaintKind::Scale {
            paint,
            scale_x_raw,
            scale_y_raw,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_x_raw" => *scale_x_raw,
            "scale_y_raw" => *scale_y_raw,
        },
        PaintKind::VarScale {
            paint,
            scale_x_raw,
            scale_y_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_x_raw" => *scale_x_raw,
            "scale_y_raw" => *scale_y_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::ScaleAroundCenter {
            paint,
            scale_x_raw,
            scale_y_raw,
            center_x,
            center_y,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_x_raw" => *scale_x_raw,
            "scale_y_raw" => *scale_y_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
        },
        PaintKind::VarScaleAroundCenter {
            paint,
            scale_x_raw,
            scale_y_raw,
            center_x,
            center_y,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_x_raw" => *scale_x_raw,
            "scale_y_raw" => *scale_y_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "var_index_base" => *var_index_base,
        },
        PaintKind::ScaleUniform { paint, scale_raw } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_raw" => *scale_raw,
        },
        PaintKind::VarScaleUniform {
            paint,
            scale_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_raw" => *scale_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::ScaleUniformAroundCenter {
            paint,
            scale_raw,
            center_x,
            center_y,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_raw" => *scale_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
        },
        PaintKind::VarScaleUniformAroundCenter {
            paint,
            scale_raw,
            center_x,
            center_y,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "scale_raw" => *scale_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "var_index_base" => *var_index_base,
        },
        PaintKind::Rotate { paint, angle_raw } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "angle_raw" => *angle_raw,
        },
        PaintKind::VarRotate {
            paint,
            angle_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "angle_raw" => *angle_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::RotateAroundCenter {
            paint,
            angle_raw,
            center_x,
            center_y,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "angle_raw" => *angle_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
        },
        PaintKind::VarRotateAroundCenter {
            paint,
            angle_raw,
            center_x,
            center_y,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "angle_raw" => *angle_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "var_index_base" => *var_index_base,
        },
        PaintKind::Skew {
            paint,
            x_skew_angle_raw,
            y_skew_angle_raw,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "x_skew_angle_raw" => *x_skew_angle_raw,
            "y_skew_angle_raw" => *y_skew_angle_raw,
        },
        PaintKind::VarSkew {
            paint,
            x_skew_angle_raw,
            y_skew_angle_raw,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "x_skew_angle_raw" => *x_skew_angle_raw,
            "y_skew_angle_raw" => *y_skew_angle_raw,
            "var_index_base" => *var_index_base,
        },
        PaintKind::SkewAroundCenter {
            paint,
            x_skew_angle_raw,
            y_skew_angle_raw,
            center_x,
            center_y,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "x_skew_angle_raw" => *x_skew_angle_raw,
            "y_skew_angle_raw" => *y_skew_angle_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
        },
        PaintKind::VarSkewAroundCenter {
            paint,
            x_skew_angle_raw,
            y_skew_angle_raw,
            center_x,
            center_y,
            var_index_base,
        } => obj! {
            "format" => format,
            "paint" => paint_json(paint, budget)?,
            "x_skew_angle_raw" => *x_skew_angle_raw,
            "y_skew_angle_raw" => *y_skew_angle_raw,
            "center_x" => *center_x,
            "center_y" => *center_y,
            "var_index_base" => *var_index_base,
        },
        PaintKind::Composite {
            source,
            composite_mode,
            backdrop,
        } => obj! {
            "format" => format,
            "source" => paint_json(source, budget)?,
            "composite_mode" => composite_mode.raw(),
            "backdrop" => paint_json(backdrop, budget)?,
        },
    };
    Some(out)
}

fn clip_box_json(clip_box: &ClipBox) -> Json {
    match clip_box {
        ClipBox::Format1 {
            x_min,
            y_min,
            x_max,
            y_max,
        } => obj! {
            "format" => 1u8,
            "x_min" => *x_min,
            "y_min" => *y_min,
            "x_max" => *x_max,
            "y_max" => *y_max,
        },
        ClipBox::Format2 {
            x_min,
            y_min,
            x_max,
            y_max,
            var_index_base,
        } => obj! {
            "format" => 2u8,
            "x_min" => *x_min,
            "y_min" => *y_min,
            "x_max" => *x_max,
            "y_max" => *y_max,
            "var_index_base" => *var_index_base,
        },
    }
}

fn colr_json(colr: &Colr) -> Json {
    // The Rust parser has no paint-offset cache, so one logical node per
    // rendered node is also one parsed node; cap the total work like the Ruby
    // parser's node budget and report the error class when exhausted.
    const NODE_BUDGET: usize = 65_536;
    let mut budget = NODE_BUDGET;
    let mut paints: Vec<Json> = Vec::new();
    for record in colr.base_glyph_paint_records() {
        match colr.paint_for_record(record) {
            Ok(paint) => match paint_json(&paint, &mut budget) {
                Some(json) => paints.push(obj! {
                    "glyph_id" => record.glyph_id,
                    "paint" => json,
                }),
                None => return obj! {"error" => "Fontisan::CorruptedTableError"},
            },
            Err(e) => return obj! {"error" => e.class.ruby_name()},
        }
    }
    let clip_list = match colr.clip_list() {
        None => Json::Null,
        Some(list) => obj! {
            "format" => list.format,
            "clips" => list.clips.iter().map(|record| obj! {
                "start_glyph_id" => record.start_glyph_id,
                "end_glyph_id" => record.end_glyph_id,
                "clip_box" => record.clip_box.as_ref().map_or(Json::Null, clip_box_json),
            }).collect::<Vec<_>>(),
        },
    };
    obj! {
        "version" => colr.version,
        "num_color_glyphs" => colr.num_color_glyphs(),
        "color_glyph_ids" => colr.color_glyph_ids(),
        "base_glyph_records" => colr.base_glyph_records.iter().map(|r| obj! {
            "glyph_id" => r.glyph_id,
            "first_layer_index" => r.first_layer_index,
            "num_layers" => r.num_layers,
        }).collect::<Vec<_>>(),
        "layer_records" => colr.layer_records.iter().map(|r| obj! {
            "glyph_id" => r.glyph_id,
            "palette_index" => r.palette_index,
        }).collect::<Vec<_>>(),
        "base_glyph_paint_records" => paints,
        "clip_list" => clip_list,
        "has_var_index_map" => colr.var_index_map_offset.is_some(),
        "has_item_variation_store" => colr.item_variation_store_offset.is_some(),
    }
}

/// The `colr` read section: `None` when the font has no COLR table or the
/// loading mode gates it out; `{error}` when it fails to parse.
fn colr_value(font: &Font) -> Option<Json> {
    match gated(font.colr()) {
        Ok(None) => None,
        Ok(Some(colr)) => Some(colr_json(&colr)),
        Err(e) => Some(obj! {"error" => e.class.ruby_name()}),
    }
}

/// The 5th-edition document: present only on faces that carry an
/// ISO/IEC 14496-22:2026 feature (so legacy read goldens stay byte-identical).
fn edition5_info(font: &Font) -> Option<Json> {
    use crate::sfnt::edition5;
    let f = font.edition5_features();
    if !f.any() {
        return None;
    }
    let ext: Vec<Json> = edition5::extended::PAIRS
        .iter()
        .filter(|(_, e)| font.has_table(e))
        .map(|(_, e)| Json::from(*e))
        .collect();
    let mut row: Vec<(&'static str, Json)> = vec![
        ("varc", Json::from(f.varc)),
        ("avar2", Json::from(f.avar2)),
        ("extended_tables", Json::Arr(ext)),
        ("wide_glyphs", Json::from(f.wide_glyphs)),
        ("cubic_glyf", Json::from(f.cubic_glyf)),
        ("glyph_data_format", Json::from(f.glyph_data_format)),
        (
            "glyph_count",
            font.glyph_count()
                .ok()
                .flatten()
                .map_or(Json::Null, Json::from),
        ),
    ];
    if let Ok(Some(v)) = font.varc() {
        let components: usize = v.glyph_records.iter().map(Vec::len).sum();
        row.push((
            "varc_table",
            obj! {
                "version" => Json::Arr(vec![Json::from(v.version.0), Json::from(v.version.1)]),
                "covered_glyphs" => v.coverage.len(),
                "components" => components,
                "multi_var_store" => v.multi_var_store.is_some(),
                "conditions" => v.conditions.as_ref().map_or(0, Vec::len),
                "axis_indices" => v.axis_indices.as_ref().map_or(0, Vec::len),
            },
        ));
    }
    if let Ok(Some(a)) = font.avar() {
        if a.version.0 >= 2 {
            row.push((
                "avar_table",
                obj! {
                    "version" => Json::Arr(vec![Json::from(a.version.0), Json::from(a.version.1)]),
                    "axis_index_map" => a.v2.as_ref().is_some_and(|v| v.axis_index_map.is_some()),
                    "var_store" => a.v2.as_ref().is_some_and(|v| v.var_store.is_some()),
                },
            ));
        }
    }
    if let Ok(Some(g)) = font.gvar_extended() {
        let glyphs_with_data = font.table_data("GVAR").and_then(|d| g.validate(d).ok());
        row.push((
            "gvar_table",
            obj! {
                "version" => Json::Arr(vec![Json::from(g.version.0), Json::from(g.version.1)]),
                "axis_count" => g.axis_count,
                "glyph_count" => g.glyph_count,
                "shared_tuple_count" => g.shared_tuple_count,
                "flags" => g.flags,
                "glyphs_with_data" => glyphs_with_data.map_or(Json::Null, Json::from),
            },
        ));
    }
    if let Ok(Some(d)) = font.dmap() {
        row.push((
            "dmap_table",
            obj! {
                "version" => d.version,
                "num_tables" => d.num_tables,
                "format15_subtables" => d.uvs_subtables().len(),
                "mappings" => d.mappings().len(),
            },
        ));
    }
    Some(Json::Obj(row))
}

/// One face of `bytes` as the facade's read entry, or the first error `read` raises.
pub fn read_face(bytes: &[u8], font: &Font, index: usize) -> Result<Json, Error> {
    read_face_digested(&file_digest(bytes), font, index)
}

/// [`read_face`] with the whole-file digest already computed by the caller
/// (the handle caches it alongside its parsed font).
pub fn read_face_digested(file_sha256: &str, font: &Font, index: usize) -> Result<Json, Error> {
    read_face_hashed(file_sha256, &mut TableDigests::default(), font, index)
}

/// [`read_face`] with the whole-file digest supplied, so a collection hashes the
/// file once rather than once per face.
fn read_face_hashed(
    file_sha256: &str,
    digests: &mut TableDigests,
    font: &Font,
    index: usize,
) -> Result<Json, Error> {
    let tables: Vec<Json> = font
        .table_summaries()
        .into_iter()
        .map(|t| {
            let sha = t
                .length
                .and_then(|_| font.table_data(&t.tag))
                .map(|d| digests.hex(d));
            obj! {"tag" => t.tag, "length" => t.length, "sha256" => sha,
            "error" => t.error.map(|c| c.ruby_name())}
        })
        .collect();
    let names: Vec<Json> = match gated(font.name())? {
        None => vec![],
        Some(n) => n
            .records
            .iter()
            .map(|r| {
                obj! {"platform_id" => r.platform_id, "encoding_id" => r.encoding_id,
                "language_id" => r.language_id, "name_id" => r.name_id,
                "string" => n.decode(r)}
            })
            .collect(),
    };
    let snap = |s: Option<Vec<(&'static str, Value)>>| s.map_or(Json::Null, |s| snapshot(&s));
    let features = font.edition5_features();
    let header_fields = if features.extended_tables {
        // The 5th edition's uppercase MAXP/HHEA stand in for maxp/hhea; the
        // profile snapshots carry the same Ruby field names.
        let hhea = gated(font.hhea_profile())?.map(|p| p.snapshot());
        let maxp = gated(font.maxp_profile())?.map(|p| p.snapshot());
        obj! {
            "head" => snap(gated(font.head())?.map(|t| t.snapshot())),
            "hhea" => snap(hhea),
            "maxp" => snap(maxp),
            "OS/2" => snap(gated(font.os2())?.map(|t| t.snapshot())),
        }
    } else {
        obj! {
            "head" => snap(gated(font.head())?.map(|t| t.snapshot())),
            "hhea" => snap(gated(font.hhea())?.map(|t| t.snapshot())),
            "maxp" => snap(gated(font.maxp())?.map(|t| t.snapshot())),
            "OS/2" => snap(gated(font.os2())?.map(|t| t.snapshot())),
        }
    };
    let cmap = if font.has_table("DMAP") {
        let cps: Vec<u32> = font
            .effective_mappings()?
            .into_iter()
            .map(|(cp, _)| cp)
            .collect();
        if cps.is_empty() && !font.has_table("cmap") {
            Json::Null
        } else {
            let be: Vec<u8> = cps.iter().flat_map(|c| c.to_be_bytes()).collect();
            obj! {"count" => cps.len(), "sha256" => sha_hex(&be),
            "subtable_formats" => font.effective_cmap_formats()?}
        }
    } else {
        match gated(font.cmap())? {
            None => Json::Null,
            Some(c) => {
                let cps = c.codepoints();
                let be: Vec<u8> = cps.iter().flat_map(|c| c.to_be_bytes()).collect();
                obj! {"count" => cps.len(), "sha256" => sha_hex(&be),
                "subtable_formats" => c.subtable_formats()}
            }
        }
    };
    let post = match gated(font.post())? {
        None => Json::Null,
        Some(p) => {
            let g = p.glyph_names_raw();
            obj! {"glyph_name_count" => g.len(), "glyph_names_sha256" => sha_hex(&g.join(&b'\n')),
            "version_raw" => p.version_raw, "italic_angle_raw" => p.italic_angle_raw,
            "underline_position" => p.underline_position,
            "underline_thickness" => p.underline_thickness,
            "is_fixed_pitch" => p.is_fixed_pitch,
            "min_mem_type42" => p.min_mem_type42, "max_mem_type42" => p.max_mem_type42,
            "min_mem_type1" => p.min_mem_type1, "max_mem_type1" => p.max_mem_type1}
        }
    };
    let layout = obj! {"GSUB" => layout_value(font.gsub())?, "GPOS" => layout_value(font.gpos())?};
    let o = font.outline_summary_with(&mut digests.1);
    let mut outlines = vec![
        ("kind", Json::from(o.kind.map(|k| k.as_str()))),
        ("count", o.count.into()),
        ("digest", o.digest.into()),
    ];
    if let Some(e) = o.error {
        outlines.push(("error", e.ruby_name().into()));
    }
    let mut out: Vec<(&'static str, Json)> = vec![
        ("format", Json::from(font.format().as_str())),
        ("file_sha256", Json::from(file_sha256)),
        ("index", Json::from(index)),
        ("mode", Json::from(font.mode().as_str())),
        ("lazy", Json::from(font.lazy())),
        ("tables", Json::from(tables)),
        ("names", Json::from(names)),
        ("header_fields", header_fields),
        ("cmap", cmap),
        ("post", post),
        ("fvar", fvar(font)),
        ("variation", variation(font)),
        ("outlines", Json::Obj(outlines)),
        ("hmtx_metrics", hmtx_metrics(font)),
        ("layout", layout),
    ];
    if let Some(colr) = colr_value(font) {
        out.push(("colr", colr));
    }
    if let Some(e) = edition5_info(font) {
        out.push(("edition5", e));
    }
    Ok(Json::Obj(out))
}

/// `Reference.read(bytes, mode:, lazy:)`: one entry per face (every collection
/// member), or the first error.
pub fn read(bytes: &[u8], options: Options) -> Result<Vec<Json>, Error> {
    let faces = face_count(bytes).unwrap_or(1);
    let file_sha256 = file_digest(bytes);
    let mut digests = TableDigests::default();
    (0..faces)
        .map(|i| {
            let font = Font::load(bytes, i, options).map_err(crate::t1::read_surface_if_type1)?;
            read_face_hashed(&file_sha256, &mut digests, &font, i)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `faces` empty-directory sfnt faces in one collection.
    fn collection(faces: u32) -> Vec<u8> {
        let header = 12 + 4 * faces as usize;
        let mut b = b"ttcf\0\x01\0\0".to_vec();
        b.extend_from_slice(&faces.to_be_bytes());
        for i in 0..faces {
            b.extend_from_slice(&((header + 12 * i as usize) as u32).to_be_bytes());
        }
        for _ in 0..faces {
            b.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
        b
    }

    #[test]
    fn a_collection_hashes_the_whole_file_once_and_every_face_carries_it() {
        let bytes = collection(3);
        FILE_HASHES.with(|c| c.set(0));
        let faces = read(&bytes, Options::default()).expect("read");
        assert_eq!(faces.len(), 3);
        assert_eq!(FILE_HASHES.with(|c| c.get()), 1, "file hashed per face");
        let want = sha_hex(&bytes);
        for face in &faces {
            let Json::Obj(m) = face else {
                panic!("not an object")
            };
            let got = m.iter().find(|(k, _)| *k == "file_sha256").map(|(_, v)| v);
            assert!(matches!(got, Some(Json::Str(s)) if *s == want), "{got:?}");
        }
    }

    /// `faces` faces whose directories all point one `DATA` table at the same bytes.
    fn shared_table_collection(faces: u32, data: &[u8]) -> Vec<u8> {
        let header = 12 + 4 * faces as usize;
        let face_len = 12 + 16;
        let data_at = header + face_len * faces as usize;
        let mut b = b"ttcf\0\x01\0\0".to_vec();
        b.extend_from_slice(&faces.to_be_bytes());
        for i in 0..faces as usize {
            b.extend_from_slice(&((header + face_len * i) as u32).to_be_bytes());
        }
        for _ in 0..faces {
            b.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
            b.extend_from_slice(b"DATA\0\0\0\0");
            b.extend_from_slice(&(data_at as u32).to_be_bytes());
            b.extend_from_slice(&(data.len() as u32).to_be_bytes());
        }
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn a_table_shared_by_faces_is_hashed_once_with_the_same_digest() {
        let data: Vec<u8> = (0..200u8).collect();
        let bytes = shared_table_collection(4, &data);
        TABLE_BYTES.with(|c| c.set(0));
        let faces = read(&bytes, Options::default()).expect("read");
        assert_eq!(faces.len(), 4);
        assert_eq!(
            TABLE_BYTES.with(|c| c.get()),
            data.len(),
            "shared table hashed per face"
        );
        let want = sha_hex(&data);
        for face in &faces {
            let rendered = format!("{face:?}");
            assert!(
                rendered.contains(&want),
                "face lacks the table digest {want}: {rendered}"
            );
        }
    }

    /// A TrueType sfnt holding only `hhea`, `maxp` and `hmtx`.
    fn metrics_font(nhm: u16, glyphs: u16, hmtx: &[u8]) -> Vec<u8> {
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&nhm.to_be_bytes());
        let mut maxp = 0x0000_5000u32.to_be_bytes().to_vec();
        maxp.extend_from_slice(&glyphs.to_be_bytes());
        let tables: [(&[u8; 4], &[u8]); 3] = [(b"hhea", &hhea), (b"hmtx", hmtx), (b"maxp", &maxp)];
        let mut b = vec![0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
        let mut at = 12 + 16 * tables.len();
        for (tag, d) in &tables {
            b.extend_from_slice(*tag);
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&(at as u32).to_be_bytes());
            b.extend_from_slice(&(d.len() as u32).to_be_bytes());
            at += d.len();
        }
        for (_, d) in &tables {
            b.extend_from_slice(d);
        }
        b
    }

    fn metrics_of(bytes: &[u8], options: Options) -> String {
        let faces = read(bytes, options).expect("read");
        let Json::Obj(m) = &faces[0] else {
            panic!("not an object")
        };
        let (_, v) = m.iter().find(|(k, _)| *k == "hmtx_metrics").expect("key");
        format!("{v:?}")
    }

    #[test]
    fn hmtx_metrics_digests_advance_u32_then_lsb_i32_with_the_last_advance_repeated() {
        // 2 hMetrics (advance 500/lsb -3, advance 700/lsb 40), then lsb -5 and 6 for gids 2, 3.
        let hmtx = [0x01, 0xF4, 0xFF, 0xFD, 0x02, 0xBC, 0, 40, 0xFF, 0xFB, 0, 6];
        let mut want = Vec::new();
        for (adv, lsb) in [(500u32, -3i32), (700, 40), (700, -5), (700, 6)] {
            want.extend_from_slice(&adv.to_be_bytes());
            want.extend_from_slice(&lsb.to_be_bytes());
        }
        let got = metrics_of(&metrics_font(2, 4, &hmtx), Options::default());
        assert!(got.contains(&sha_hex(&want)) && got.contains('4'), "{got}");
    }

    #[test]
    fn hmtx_metrics_reports_the_error_class_ruby_raises() {
        let bad_nhm = metrics_of(&metrics_font(0, 2, &[0; 8]), Options::default());
        assert!(bad_nhm.contains("ArgumentError"), "{bad_nhm}");
        let too_many = metrics_of(&metrics_font(3, 2, &[0; 12]), Options::default());
        assert!(too_many.contains("ArgumentError"), "{too_many}");
        let short = metrics_of(&metrics_font(2, 4, &[0; 11]), Options::default());
        assert!(short.contains("Fontisan::CorruptedTableError"), "{short}");
    }

    #[test]
    fn hmtx_metrics_is_null_in_metadata_mode_and_without_hmtx() {
        let font = metrics_font(1, 1, &[0; 4]);
        let meta = Options {
            mode: crate::sfnt::LoadingMode::Metadata,
            ..Options::default()
        };
        assert_eq!(metrics_of(&font, meta), "Null");
        let no_hmtx = [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(metrics_of(&no_hmtx, Options::default()), "Null");
    }

    fn colr_section(bytes: &[u8], options: Options) -> Option<String> {
        let faces = read(bytes, options).expect("read");
        let Json::Obj(m) = &faces[0] else {
            panic!("not an object")
        };
        m.iter()
            .find(|(k, _)| *k == "colr")
            .map(|(_, v)| v.render())
    }

    #[test]
    fn read_face_includes_the_parsed_colr_section() {
        let bytes = include_bytes!("../../../fuzz/seeds/colrv1-var-mini.ttf");
        let colr = colr_section(bytes, Options::default()).expect("colr section");
        assert!(colr.contains("\"version\":1"), "{colr}");
        assert!(colr.contains("\"num_color_glyphs\":3"), "{colr}");
        assert!(colr.contains("\"color_glyph_ids\":[1,2,3]"), "{colr}");
        assert!(colr.contains("\"has_var_index_map\":true"), "{colr}");
        assert!(colr.contains("\"has_item_variation_store\":true"), "{colr}");
        // glyph 1: PaintVarSolid, glyph 2: PaintVarTransform over a
        // PaintVarLinearGradient, glyph 3: PaintColrLayers.
        assert!(
            colr.contains(
                "\"base_glyph_paint_records\":[{\"glyph_id\":1,\"paint\":{\"format\":3,\
                 \"palette_index\":0,\"alpha_raw\":8192,\"var_index_base\":0}}"
            ),
            "{colr}"
        );
        assert!(
            colr.contains("\"format\":13,\"paint\":{\"format\":5"),
            "{colr}"
        );
        assert!(colr.contains("\"clip_list\":{\"format\":1"), "{colr}");
        assert!(colr.contains("\"var_index_base\":40"), "{colr}");
    }

    #[test]
    fn read_face_omits_the_colr_section_when_gated_or_absent() {
        let bytes = include_bytes!("../../../fuzz/seeds/colrv1-var-mini.ttf");
        let metadata = Options {
            mode: crate::sfnt::LoadingMode::Metadata,
            ..Options::default()
        };
        assert!(colr_section(bytes, metadata).is_none());
        let no_colr = [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(colr_section(&no_colr, Options::default()).is_none());
    }
}
