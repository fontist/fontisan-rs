//! Port of Ruby's variation conversion (`Variation::Conversion`):
//! variation-preserving TrueType <-> CFF2 outline conversion.

mod cff2_to_ttf;
mod cff2_writer;
mod command;
mod float;
mod geometry;
mod glyf_writer;
mod gvar_writer;
mod hvar_writer;
mod linear_path;
mod quadratic;
mod region;
mod ttf_to_cff2;

pub(crate) use cff2_to_ttf::cff2_to_ttf;
pub(crate) use ttf_to_cff2::ttf_to_cff2;

/// Ruby `Fontisan::VariationConversionError`.
pub(crate) const VARIATION_CONVERSION: &str = "Fontisan::VariationConversionError";
/// Ruby `Fontisan::UnsupportedVariationConversionError`.
pub(crate) const UNSUPPORTED_VARIATION_CONVERSION: &str =
    "Fontisan::UnsupportedVariationConversionError";
/// Ruby `Fontisan::CorruptedTableError`.
pub(crate) const CORRUPTED_TABLE: &str = "Fontisan::CorruptedTableError";
/// Ruby `Fontisan::MissingTableError`.
pub(crate) const MISSING_TABLE: &str = "Fontisan::MissingTableError";

#[cfg(test)]
mod tests {
    use super::command::{BlendedNumber, NumCmd, VarCmd};
    use super::geometry::TrueTypeGeometry;
    use super::glyf_writer::{self, Glyph};
    use super::gvar_writer::{self, Tuple as GvarTuple};
    use super::hvar_writer;
    use super::linear_path;
    use super::region::{Region, RegionSet};
    use super::{UNSUPPORTED_VARIATION_CONVERSION, VARIATION_CONVERSION};
    use super::{cff2_to_ttf, cff2_writer, ttf_to_cff2};
    use crate::convert::Tables;
    use crate::sfnt::parse_cff2;
    use crate::t2interp::{Interp, Seg};

    fn table_bytes<'a>(tables: &'a Tables, tag: &[u8; 4]) -> Option<&'a [u8]> {
        tables
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, data)| data.as_slice())
    }

    fn be_u16(bytes: &[u8]) -> u16 {
        u16::from_be_bytes([bytes[0], bytes[1]])
    }

    fn be_i16(bytes: &[u8]) -> i16 {
        i16::from_be_bytes([bytes[0], bytes[1]])
    }

    fn be_u32(bytes: &[u8]) -> u32 {
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// One varied quadratic contour with phantom advance delta +50.
    fn synthetic_variable_ttf() -> Tables {
        let glyph = Glyph {
            x: vec![0, 100, 150, 50, 0],
            y: vec![0, 0, 100, 150, 100],
            on_curve: vec![true, false, true, false, true],
            end_pts: vec![4],
        };
        let (glyf, loca, _) = glyf_writer::build_tables(&[glyph]);
        let mut head = vec![0u8; 54];
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
        let mut maxp = vec![0u8; 6];
        maxp[1] = 1;
        maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
        let mut fvar = vec![0u8; 16];
        fvar[8..10].copy_from_slice(&1u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
        let hmtx = vec![0x01, 0xF4, 0x00, 0x00];
        let tuple = GvarTuple {
            region: Region::from_gvar(&[1.0], None, None),
            dx: vec![10, 0, 20, 0, 5, 0, 50, 0, 0],
            dy: vec![0, 10, 0, 15, 0, 0, 0, 0, 0],
        };
        let gvar = gvar_writer::build(1, 1, &[vec![tuple]]).expect("gvar");
        vec![
            (*b"head", head),
            (*b"maxp", maxp),
            (*b"fvar", fvar),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"glyf", glyf),
            (*b"loca", loca),
            (*b"gvar", gvar),
        ]
    }

    fn minimal_cff2_tables(cff2: Vec<u8>, axis_count: usize) -> Tables {
        let mut fvar = vec![0u8; 16];
        fvar[8..10].copy_from_slice(&(axis_count as u16).to_be_bytes());
        let mut maxp = vec![0u8; 6];
        maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
        vec![
            (*b"CFF2", cff2),
            (*b"maxp", maxp),
            (*b"head", vec![0u8; 54]),
            (*b"hhea", hhea),
            (*b"hmtx", vec![0x01, 0xF4, 0, 0]),
            (*b"fvar", fvar),
        ]
    }

    fn segs_to_num(segs: &[Seg]) -> Vec<NumCmd> {
        segs.iter()
            .map(|seg| match *seg {
                Seg::Move(x, y) => NumCmd::Move { x, y },
                Seg::Line(x, y) => NumCmd::Line { x, y },
                Seg::Curve(c) => NumCmd::Curve {
                    x1: c[0],
                    y1: c[1],
                    x2: c[2],
                    y2: c[3],
                    x: c[4],
                    y: c[5],
                },
            })
            .collect()
    }

    fn path_coords(commands: &[NumCmd]) -> Vec<(u8, Vec<f64>)> {
        commands
            .iter()
            .map(|command| match command {
                NumCmd::Move { x, y } => (0u8, vec![*x, *y]),
                NumCmd::Line { x, y } => (1u8, vec![*x, *y]),
                NumCmd::Curve {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => (2u8, vec![*x1, *y1, *x2, *y2, *x, *y]),
            })
            .collect()
    }

    fn path_from_coords(entries: Vec<(u8, Vec<f64>)>) -> Vec<NumCmd> {
        entries
            .into_iter()
            .map(|(kind, c)| match kind {
                0 => NumCmd::Move { x: c[0], y: c[1] },
                1 => NumCmd::Line { x: c[0], y: c[1] },
                _ => NumCmd::Curve {
                    x1: c[0],
                    y1: c[1],
                    x2: c[2],
                    y2: c[3],
                    x: c[4],
                    y: c[5],
                },
            })
            .collect()
    }

    fn combine_into(
        result: &mut [(u8, Vec<f64>)],
        base: &[(u8, Vec<f64>)],
        basis: &[(u8, Vec<f64>)],
        scalar: f64,
    ) {
        assert_eq!(base.len(), basis.len(), "basis topology changed");
        for (index, (b, v)) in base.iter().zip(basis.iter()).enumerate() {
            assert_eq!(b.0, v.0, "basis command type changed");
            assert_eq!(result[index].0, b.0);
            for (slot, (bv, vv)) in b.1.iter().zip(v.1.iter()).enumerate() {
                result[index].1[slot] += (vv - bv) * scalar;
            }
        }
    }

    /// Evaluate a CFF2 glyph at a normalized location by blending each global
    /// region's basis path with the region's scalar.
    fn cff2_path_at(data: &[u8], glyph_id: usize, coords: &[f64]) -> (Vec<NumCmd>, bool) {
        let (glyphs, state) = parse_cff2(data).expect("parse CFF2");
        let item_region_indices: Vec<Vec<u16>> = state
            .var_store
            .as_ref()
            .map(|store| store.item_region_indices().to_vec())
            .unwrap_or_default();
        let mut base_interp = Interp::new(&state.gsubrs, None);
        base_interp.enable_cff2(None, item_region_indices.clone());
        base_interp.run_main(glyphs[glyph_id]).expect("charstring");
        let base = path_coords(&segs_to_num(&base_interp.path));
        let mut result = base.clone();
        let used_blend = !base_interp.used_store_indexes().is_empty();
        if let Some(store) = state.var_store.as_ref() {
            for region in 0..store.regions().len() {
                let scalar = Region::from_cff2(store.regions()[region].as_slice()).scalar(coords);
                if scalar == 0.0 {
                    continue;
                }
                let mut basis_interp = Interp::new(&state.gsubrs, None);
                basis_interp.enable_cff2(Some(region), item_region_indices.clone());
                basis_interp
                    .run_main(glyphs[glyph_id])
                    .expect("basis charstring");
                let basis = path_coords(&segs_to_num(&basis_interp.path));
                if basis == base {
                    continue;
                }
                combine_into(&mut result, &base, &basis, scalar);
            }
        }
        (path_from_coords(result), used_blend)
    }

    fn ttf_path_at(tables: &Tables, glyph_id: usize, coords: &[f64]) -> Vec<NumCmd> {
        let geometry = TrueTypeGeometry::new(tables).expect("geometry");
        let glyph = geometry.flatten_glyph(glyph_id).expect("flatten glyph");
        let scalars: Vec<f64> = geometry
            .region_set
            .regions()
            .iter()
            .map(|region| region.scalar(coords))
            .collect();
        let mut xs = glyph.x.clone();
        let mut ys = glyph.y.clone();
        for (region, scalar) in scalars.iter().enumerate() {
            if *scalar == 0.0 {
                continue;
            }
            let dx = glyph.delta_x(region);
            let dy = glyph.delta_y(region);
            for index in 0..xs.len() {
                xs[index] += dx[index] * scalar;
                ys[index] += dy[index] * scalar;
            }
        }
        let linear = linear_path::cubic_commands(&glyph.end_pts, &glyph.on_curve);
        linear_path::evaluate_commands(&linear, &xs, &ys)
    }

    fn assert_paths_close(expected: &[NumCmd], actual: &[NumCmd], tolerance: f64, context: &str) {
        assert_eq!(
            expected.len(),
            actual.len(),
            "{context}: command count differs"
        );
        for (index, (expected_cmd, actual_cmd)) in expected.iter().zip(actual).enumerate() {
            assert_eq!(
                expected_cmd.kind_name(),
                actual_cmd.kind_name(),
                "{context}: command {index} type differs"
            );
            for key in expected_cmd.coord_keys() {
                let expected_value = expected_cmd.get(key);
                let actual_value = actual_cmd.get(key);
                let difference = (expected_value - actual_value).abs();
                assert!(
                    difference <= tolerance,
                    "{context}: command {index} {key} differs by {difference} \
                     ({expected_value} vs {actual_value})"
                );
            }
        }
    }

    #[test]
    fn variable_ttf_to_cff2_to_ttf_preserves_outlines_and_metrics() {
        let source = synthetic_variable_ttf();
        let otf = ttf_to_cff2(&source, true).expect("TTF -> CFF2");

        for removed in [b"glyf", b"loca", b"gvar", b"cvar"] {
            assert!(
                table_bytes(&otf, removed).is_none(),
                "should drop {removed:?}"
            );
        }
        assert_eq!(table_bytes(&otf, b"fvar"), table_bytes(&source, b"fvar"));
        assert_eq!(table_bytes(&otf, b"hmtx"), table_bytes(&source, b"hmtx"));
        assert_eq!(table_bytes(&otf, b"hhea"), table_bytes(&source, b"hhea"));
        let maxp = table_bytes(&otf, b"maxp").expect("maxp");
        assert_eq!(be_u32(&maxp[0..4]), 0x0000_5000);
        assert_eq!(be_u16(&maxp[4..6]), 1);
        let head = table_bytes(&otf, b"head").expect("head");
        assert_eq!(be_u16(&head[50..52]), 0);

        // HVAR is synthesized from the gvar phantom advance delta (pp2 - pp1).
        let hvar = table_bytes(&otf, b"HVAR").expect("HVAR synthesized");
        assert_eq!(&hvar[0..4], &[0, 1, 0, 0]);
        assert_eq!(be_u32(&hvar[4..8]), 20);
        let store = &hvar[20..];
        assert_eq!(be_u16(&store[0..2]), 1);
        let region_list_offset = be_u32(&store[2..6]) as usize;
        assert_eq!(region_list_offset, 12);
        assert_eq!(be_u16(&store[6..8]), 1);
        let data_offset = be_u32(&store[8..12]) as usize;
        let region_list = &store[region_list_offset..region_list_offset + 10];
        assert_eq!(be_u16(&region_list[0..2]), 1);
        assert_eq!(be_u16(&region_list[2..4]), 1);
        assert_eq!(be_i16(&region_list[4..6]), 0);
        assert_eq!(be_i16(&region_list[6..8]), 16384);
        assert_eq!(be_i16(&region_list[8..10]), 16384);
        let item_data = &store[data_offset..];
        assert_eq!(be_u16(&item_data[0..2]), 1);
        assert_eq!(be_u16(&item_data[2..4]), 1);
        assert_eq!(be_u16(&item_data[4..6]), 1);
        assert_eq!(be_u16(&item_data[6..8]), 0);
        assert_eq!(be_i16(&item_data[8..10]), 50);

        let cff2 = table_bytes(&otf, b"CFF2").expect("CFF2");
        let (_, state) = parse_cff2(cff2).expect("parse generated CFF2");
        assert!(state.var_store.is_some(), "CFF2 carries a variation store");
        let item_region_indices: Vec<Vec<u16>> = state
            .var_store
            .as_ref()
            .unwrap()
            .item_region_indices()
            .to_vec();
        let mut probe = Interp::new(&state.gsubrs, None);
        probe.enable_cff2(None, item_region_indices);
        probe.run_main(parse_cff2(cff2).unwrap().0[0]).unwrap();
        assert_eq!(probe.used_store_indexes(), &[0]);

        for &coord in &[0.0, 0.5, 1.0] {
            let source_path = ttf_path_at(&source, 0, &[coord]);
            let cff2_path = cff2_path_at(cff2, 0, &[coord]);
            assert!(cff2_path.1, "blend operator was executed");
            assert_paths_close(
                &source_path,
                &cff2_path.0,
                2.0,
                &format!("TTF vs CFF2 at {coord}"),
            );
        }

        let ttf_back = cff2_to_ttf(&otf, true).expect("CFF2 -> TTF");
        assert!(table_bytes(&ttf_back, b"CFF2").is_none());
        assert!(table_bytes(&ttf_back, b"glyf").is_some());
        assert!(table_bytes(&ttf_back, b"loca").is_some());
        assert!(table_bytes(&ttf_back, b"gvar").is_some());
        assert_eq!(table_bytes(&ttf_back, b"fvar"), table_bytes(&otf, b"fvar"));
        assert_eq!(table_bytes(&ttf_back, b"HVAR"), table_bytes(&otf, b"HVAR"));
        let maxp_back = table_bytes(&ttf_back, b"maxp").expect("maxp back");
        assert_eq!(be_u32(&maxp_back[0..4]), 0x0001_0000);
        assert_eq!(be_u16(&maxp_back[4..6]), 1);
        let head_back = table_bytes(&ttf_back, b"head").expect("head back");
        assert_eq!(be_u16(&head_back[50..52]), 1);
        let hmtx_back = table_bytes(&ttf_back, b"hmtx").expect("hmtx back");
        assert_eq!(be_u16(&hmtx_back[0..2]), 500);
        let hhea_back = table_bytes(&ttf_back, b"hhea").expect("hhea back");
        assert_eq!(be_u16(&hhea_back[34..36]), 1);

        for &coord in &[0.0, 0.5, 1.0] {
            let source_path = ttf_path_at(&source, 0, &[coord]);
            let back_path = ttf_path_at(&ttf_back, 0, &[coord]);
            assert_paths_close(
                &source_path,
                &back_path,
                2.5,
                &format!("TTF round trip at {coord}"),
            );
        }
    }

    #[test]
    fn preserve_variation_false_builds_static_outlines() {
        let source = synthetic_variable_ttf();
        let static_otf = ttf_to_cff2(&source, false).expect("static TTF -> CFF2");
        for tag in [
            b"fvar", b"avar", b"STAT", b"HVAR", b"VVAR", b"MVAR", b"glyf", b"loca", b"gvar",
            b"cvar",
        ] {
            assert!(
                table_bytes(&static_otf, tag).is_none(),
                "static CFF2 drops {tag:?}"
            );
        }
        let cff2 = table_bytes(&static_otf, b"CFF2").expect("CFF2");
        let (glyphs, state) = parse_cff2(cff2).expect("parse static CFF2");
        assert!(state.var_store.is_none(), "no variation store when static");
        assert_eq!(glyphs.len(), 1);
        let maxp = table_bytes(&static_otf, b"maxp").expect("maxp");
        assert_eq!(be_u32(&maxp[0..4]), 0x0000_5000);

        let static_ttf = cff2_to_ttf(&static_otf, false).expect("static CFF2 -> TTF");
        for tag in [
            b"CFF2", b"fvar", b"avar", b"STAT", b"HVAR", b"VVAR", b"MVAR", b"gvar", b"cvar",
        ] {
            assert!(
                table_bytes(&static_ttf, tag).is_none(),
                "static TTF drops {tag:?}"
            );
        }
        assert!(table_bytes(&static_ttf, b"glyf").is_some());
        assert!(table_bytes(&static_ttf, b"loca").is_some());
        let hmtx = table_bytes(&static_ttf, b"hmtx").expect("hmtx");
        assert_eq!(be_u16(&hmtx[0..2]), 500);
        let maxp = table_bytes(&static_ttf, b"maxp").expect("maxp");
        assert_eq!(be_u32(&maxp[0..4]), 0x0001_0000);
    }

    #[test]
    fn composite_point_matching_is_rejected_as_unsupported() {
        // Glyph 0 empty; glyph 1 composite references glyph 0 without
        // ARGS_ARE_XY_VALUES (point matching).
        let mut composite = Vec::new();
        composite.extend_from_slice(&(-1i16).to_be_bytes());
        composite.extend_from_slice(&[0u8; 8]);
        composite.extend_from_slice(&0u16.to_be_bytes()); // flags
        composite.extend_from_slice(&0u16.to_be_bytes()); // gid 0
        composite.extend_from_slice(&[0u8; 2]); // unsigned byte args
        assert_eq!(composite.len(), 16);
        let mut loca = Vec::new();
        for offset in [0u32, 0, 16] {
            loca.extend_from_slice(&offset.to_be_bytes());
        }
        let mut maxp = vec![0u8; 6];
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
        let mut fvar = vec![0u8; 16];
        fvar[8..10].copy_from_slice(&1u16.to_be_bytes());
        let mut head = vec![0u8; 54];
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
        let tables: Tables = vec![
            (*b"head", head),
            (*b"maxp", maxp),
            (*b"fvar", fvar),
            (*b"glyf", composite),
            (*b"loca", loca),
        ];
        let error = ttf_to_cff2(&tables, true).expect_err("composite must fail");
        assert_eq!(error.class, UNSUPPORTED_VARIATION_CONVERSION);
        assert_eq!(
            error.message,
            "Composite glyph 1 component 0 uses point matching (ARGS_ARE_XY_VALUES unset); \
             only x/y-offset components can be converted"
        );
    }

    #[test]
    fn nonlinear_cff2_charstring_operator_is_rejected() {
        // `0 0 mul endchar`.
        let charstring = vec![139, 139, 12, 24, 14];
        let cff2 = cff2_writer::cff2_table(&[charstring], None, None);
        let tables = minimal_cff2_tables(cff2, 0);
        let error = cff2_to_ttf(&tables, true).expect_err("mul must fail");
        assert_eq!(error.class, UNSUPPORTED_VARIATION_CONVERSION);
        assert_eq!(
            error.message,
            "CFF2 glyph 0 uses non-linear CharString operator(s) mul; \
             cannot convert to linear gvar tuple deltas"
        );
    }

    #[test]
    fn cff2_region_axes_must_match_fvar_axis_count() {
        let mut regions = RegionSet::new(1);
        regions.add(Region::from_gvar(&[1.0], None, None));
        let cff2 = cff2_writer::cff2_table(&[vec![14]], Some(&regions), Some(&[vec![0]]));
        let tables = minimal_cff2_tables(cff2, 2);
        let error = cff2_to_ttf(&tables, true).expect_err("axis mismatch must fail");
        assert_eq!(error.class, VARIATION_CONVERSION);
        assert_eq!(
            error.message,
            "CFF2 variation region axis count (1) does not match fvar axis count (2)"
        );
    }

    #[test]
    fn writer_range_errors_match_ruby_variation_conversion_error() {
        let region = Region::from_gvar(&[1.0], None, None);

        let gvar_error = gvar_writer::build(
            1,
            1,
            &[vec![GvarTuple {
                region: region.clone(),
                dx: vec![40_000],
                dy: vec![0],
            }]],
        )
        .expect_err("gvar delta out of range");
        assert_eq!(gvar_error.class, VARIATION_CONVERSION);
        assert_eq!(
            gvar_error.message,
            "gvar delta 40000 cannot be stored as int16"
        );

        let mut regions = RegionSet::new(1);
        regions.add(region);
        let hvar_error =
            hvar_writer::build(&regions, &[vec![40_000]]).expect_err("HVAR delta out of range");
        assert_eq!(hvar_error.class, VARIATION_CONVERSION);
        assert_eq!(
            hvar_error.message,
            "Advance delta 40000 for glyph 0 region 0 cannot be stored in HVAR (int16 range)"
        );

        let commands = vec![VarCmd::Move {
            x: BlendedNumber::new(32_768, Vec::new()),
            y: BlendedNumber::zero(0),
        }];
        let charstring_error = cff2_writer::encode_charstring(&commands, 0, None, 0)
            .expect_err("coordinate out of range");
        assert_eq!(charstring_error.class, VARIATION_CONVERSION);
        assert_eq!(
            charstring_error.message,
            "CharString coordinate 32768 exceeds the 16.16 fixed range"
        );
    }

    #[test]
    fn region_scalar_and_blended_number_match_ruby_semantics() {
        let region = Region::from_gvar(&[1.0], None, None);
        assert_eq!(region.scalar(&[0.0]), 0.0);
        assert_eq!(region.scalar(&[0.5]), 0.5);
        assert_eq!(region.scalar(&[1.0]), 1.0);
        assert_eq!(region.scalar(&[1.5]), 0.0);
        let intermediate = Region::from_gvar(&[0.5], Some(&[0.0]), Some(&[1.0]));
        assert_eq!(intermediate.scalar(&[0.25]), 0.5);
        assert_eq!(intermediate.scalar(&[0.75]), 0.5);
        assert_eq!(intermediate.scalar(&[0.5]), 1.0);

        assert_eq!(
            BlendedNumber::from_masters(10.5, &[12.0, 9.4]),
            BlendedNumber::new(11, vec![1, -2])
        );
    }
}
