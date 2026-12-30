//! Unit tests for CFF2 subsetting, blending and region simplification.

use super::Cff2Table;
use super::codec::{
    Dict, DictOp, DictValue, Operand, build_fd_select, build_header, build_index,
    encode_dict_int32, encode_integer, encode_operator, encode_real, parse_dict, read_fd_select,
    read_index,
};
use crate::subset::variation::axis::AxisSelection;
use crate::subset::variation::glyph_order::GlyphOrder;
use crate::subset::variation::store::{ItemData, ItemVariationStore};

fn sel2(keep: &[usize]) -> AxisSelection {
    AxisSelection::new(vec![b"wght".to_vec(), b"wdth".to_vec()], keep.to_vec())
}

fn scalar(v: i64) -> DictValue {
    DictValue::Scalar(Operand::Int(v))
}

fn encode_top_dict(
    charstrings: usize,
    vstore: Option<usize>,
    fdarray: Option<usize>,
    fdselect: Option<usize>,
) -> Vec<u8> {
    let mut dict = Dict::default();
    dict.set(DictOp::One(17), scalar(charstrings as i64));
    if let Some(off) = vstore {
        dict.set(DictOp::One(24), scalar(off as i64));
    }
    if let Some(off) = fdarray {
        dict.set(DictOp::Two(36), scalar(off as i64));
    }
    if let Some(off) = fdselect {
        dict.set(DictOp::Two(37), scalar(off as i64));
    }
    let mut out = Vec::new();
    for (op, value) in dict.iter() {
        for operand in value.operands() {
            out.extend(encode_integer(operand.to_i()));
        }
        out.extend(encode_operator(*op));
    }
    out
}

fn build_fdarray(privates: &[Vec<u8>], offsets: &[usize]) -> Vec<u8> {
    let mut items = Vec::with_capacity(privates.len());
    for (i, private) in privates.iter().enumerate() {
        let mut fd = encode_dict_int32(private.len() as i64);
        fd.extend(encode_dict_int32(offsets[i] as i64));
        fd.extend(encode_operator(DictOp::One(18)));
        items.push(fd);
    }
    build_index(&items)
}

/// Minimal CFF2 builder mirroring the production layout.
fn build_cff2(
    charstrings: &[Vec<u8>],
    gsubrs: &[Vec<u8>],
    vstore: Option<&[u8]>,
    privates: &[Vec<u8>],
    fdselect: Option<&[u16]>,
) -> Vec<u8> {
    let charstrings_index = build_index(charstrings);
    let gsubr_index = build_index(gsubrs);
    let vstore_bytes = vstore.map(|store| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(store.len() as u16).to_be_bytes());
        bytes.extend_from_slice(store);
        bytes
    });
    let fdselect_bytes = fdselect.map(build_fd_select);
    let mut top_size = 0usize;
    for _ in 0..16 {
        let mut pos = 5 + top_size;
        let gsubr_offset = pos;
        pos += gsubr_index.len();
        let vstore_offset = vstore_bytes.as_ref().map(|v| {
            let off = pos;
            pos += v.len();
            off
        });
        let (fdarray_offset, private_offsets, fdarray_bytes) = if privates.is_empty() {
            (None, Vec::new(), None)
        } else {
            let placeholder = build_fdarray(privates, &vec![0; privates.len()]);
            let fd_off = pos;
            let mut off = fd_off + placeholder.len();
            let mut offsets = Vec::new();
            for private in privates {
                offsets.push(off);
                off += private.len();
            }
            let bytes = build_fdarray(privates, &offsets);
            assert_eq!(bytes.len(), placeholder.len());
            pos = off;
            (Some(fd_off), offsets, Some(bytes))
        };
        let fdselect_offset = fdselect_bytes.as_ref().map(|b| {
            let off = pos;
            pos += b.len();
            off
        });
        let charstrings_offset = pos;
        pos += charstrings_index.len();
        let _ = pos;
        let top = encode_top_dict(
            charstrings_offset,
            vstore_offset,
            fdarray_offset,
            fdselect_offset,
        );
        if top.len() == top_size {
            let mut out = Vec::new();
            out.extend(build_header(top_size as u16));
            out.extend_from_slice(&top);
            out.extend_from_slice(&gsubr_index);
            if let Some(vb) = &vstore_bytes {
                out.extend_from_slice(vb);
            }
            let _ = gsubr_offset;
            if let Some(fb) = &fdarray_bytes {
                out.extend_from_slice(fb);
            }
            for (private, _) in privates.iter().zip(&private_offsets) {
                out.extend_from_slice(private);
            }
            if let Some(fds) = &fdselect_bytes {
                out.extend_from_slice(fds);
            }
            out.extend_from_slice(&charstrings_index);
            return out;
        }
        top_size = top.len();
    }
    panic!("top dict did not converge");
}

fn two_region_store() -> Vec<u8> {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 0, 0], [0, 16384, 16384]],
    ];
    let item = ItemData {
        item_count: 0,
        word_delta_count: 2,
        region_indices: vec![0, 1],
        delta_rows: Vec::new(),
    };
    ItemVariationStore::build(&regions, &[item], Some(2))
}

fn field(fields: &Dict, op: DictOp) -> i64 {
    match fields.get(op) {
        Some(DictValue::Scalar(Operand::Int(v))) => *v,
        other => panic!("missing scalar {op:?}: {other:?}"),
    }
}

fn private_of(table: &Cff2Table, fd: usize) -> Vec<u8> {
    let fdarray = table.fdarray.as_ref().unwrap();
    let dict = parse_dict(&fdarray.items[fd]).unwrap();
    let Some(DictValue::Array(values)) = dict.get(DictOp::One(18)) else {
        panic!("no private");
    };
    let size = values[0].to_i() as usize;
    let offset = values[1].to_i() as usize;
    table.raw[offset..offset + size].to_vec()
}

#[test]
fn static_cff2_filters_charstrings_fdselect_and_fdarray() {
    let charstrings = vec![vec![14], vec![139, 20, 14], vec![139, 30, 14]];
    let privates = vec![Vec::new(), vec![139, 140, 6]];
    let raw = build_cff2(&charstrings, &[], None, &privates, Some(&[0, 1, 0]));
    let table = Cff2Table::new(&raw).unwrap();
    assert_eq!(table.charstrings.as_ref().unwrap().count(), 3);
    assert_eq!(table.fd_select, Some(vec![0, 1, 0]));
    assert_eq!(private_of(&table, 1), vec![139, 140, 6]);

    let identity = GlyphOrder::new(vec![Some(0), Some(1), Some(2)]);
    assert_eq!(table.subset(Some(&identity), None).unwrap(), raw);

    let order = GlyphOrder::new(vec![Some(2), Some(1)]);
    let out = table.subset(Some(&order), None).unwrap();
    let parsed = Cff2Table::new(&out).unwrap();
    assert_eq!(
        parsed.charstrings.as_ref().unwrap().items,
        vec![vec![139, 30, 14], vec![139, 20, 14]]
    );
    assert_eq!(parsed.fd_select, Some(vec![0, 1]));
    assert_eq!(parsed.fdarray.as_ref().unwrap().items.len(), 2);
    assert_eq!(private_of(&parsed, 0), Vec::<u8>::new());
    assert_eq!(private_of(&parsed, 1), vec![139, 140, 6]);
    assert!(parsed.vstore_offset.is_none());
}

#[test]
fn cff2_without_charstrings_returns_raw() {
    // A top DICT with no CharStrings operator (17), followed by an empty
    // Global Subr INDEX.
    let mut raw = build_header(1);
    raw.push(0); // operator 0 with no operands
    raw.extend_from_slice(&[0, 0, 0, 0]);
    let table = Cff2Table::new(&raw).unwrap();
    assert_eq!(table.subset(None, None).unwrap(), raw);
}

#[test]
fn variable_cff2_axis_pruning_rewrites_charstring_blends() {
    let store = two_region_store();
    let charstrings = vec![vec![239, 149, 159, 140, 16, 14], vec![14]];
    let raw = build_cff2(&charstrings, &[], Some(&store), &[], None);
    let table = Cff2Table::new(&raw).unwrap();
    assert_eq!(table.subset(None, Some(&sel2(&[0, 1]))).unwrap(), raw);

    let out = table.subset(None, Some(&sel2(&[0]))).unwrap();
    let parsed = Cff2Table::new(&out).unwrap();
    assert_eq!(
        parsed.charstrings.as_ref().unwrap().items,
        vec![vec![239, 149, 140, 16, 14], vec![14]]
    );
    let vstore_bytes = parsed.source_vstore_bytes().unwrap().unwrap();
    let store = ItemVariationStore::parse(&vstore_bytes[2..]).unwrap();
    assert_eq!(store.axis_count, 1);
    assert_eq!(store.regions, vec![vec![[0i16, 16384, 16384]]]);
    assert_eq!(store.item_data[0].region_indices, vec![0]);
    assert_eq!(store.item_data[0].word_delta_count, 1);
}

#[test]
fn cff2_axis_pruning_keeps_computed_base_but_rejects_computed_dropped_delta() {
    let store = two_region_store();
    // base = 50 + 50 (computed), delta0 = 10, delta1 = 20, count 1, blend
    let charstrings = vec![vec![189, 189, 12, 10, 149, 159, 140, 16, 14]];
    let raw = build_cff2(&charstrings, &[], Some(&store), &[], None);
    let out = Cff2Table::new(&raw)
        .unwrap()
        .subset(None, Some(&sel2(&[0])))
        .unwrap();
    let parsed = Cff2Table::new(&out).unwrap();
    assert_eq!(
        parsed.charstrings.as_ref().unwrap().items,
        vec![vec![189, 189, 12, 10, 149, 140, 16, 14]]
    );

    // Drop every region: the computed delta cannot be removed.
    let one_region = ItemVariationStore::build(
        &[vec![[0i16, 16384, 16384], [0, 0, 0]]],
        &[ItemData {
            item_count: 0,
            word_delta_count: 1,
            region_indices: vec![0],
            delta_rows: Vec::new(),
        }],
        Some(2),
    );
    let charstrings = vec![vec![239, 149, 159, 12, 10, 140, 16, 14]];
    let raw = build_cff2(&charstrings, &[], Some(&one_region), &[], None);
    let e = Cff2Table::new(&raw)
        .unwrap()
        .subset(None, Some(&sel2(&[])))
        .unwrap_err();
    assert_eq!(e.class, "Fontisan::SubsettingError");
    assert_eq!(
        e.message,
        "CFF2 axis subsetting failed: blend at [:charstring, 0] token 5 has a computed delta operand"
    );
}

#[test]
fn cff2_private_dict_blend_is_rewritten_on_axis_pruning() {
    let store = two_region_store();
    // Private DICT: number 0, vsindex, base 10, delta0 1, delta1 2, count 1, blend
    let private = vec![139, 22, 149, 140, 141, 140, 23];
    let charstrings = vec![vec![14]];
    let raw = build_cff2(
        &charstrings,
        &[],
        Some(&store),
        std::slice::from_ref(&private),
        Some(&[0]),
    );
    let table = Cff2Table::new(&raw).unwrap();
    assert_eq!(private_of(&table, 0), private);
    let out = table.subset(None, Some(&sel2(&[0]))).unwrap();
    let parsed = Cff2Table::new(&out).unwrap();
    assert_eq!(private_of(&parsed, 0), vec![139, 22, 149, 140, 140, 23]);
}

#[test]
fn cff2_simplify_regions_merges_duplicate_regions_and_blends() {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 16384, 16384], [0, 0, 0]],
    ];
    let item = ItemData {
        item_count: 1,
        word_delta_count: 2,
        region_indices: vec![0, 1],
        delta_rows: vec![vec![10, 20]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(2));
    let private = vec![139, 22, 149, 140, 141, 140, 23];
    // base 100, delta0 10, delta1 20, count 1, blend, endchar
    let charstrings = vec![vec![239, 149, 159, 140, 16, 14]];
    let raw = build_cff2(
        &charstrings,
        &[],
        Some(&store),
        std::slice::from_ref(&private),
        Some(&[0]),
    );
    let (out, dropped) = Cff2Table::new(&raw).unwrap().simplify_regions(0.0).unwrap();
    assert_eq!(dropped, 1);
    let parsed = Cff2Table::new(&out).unwrap();
    assert_eq!(
        parsed.charstrings.as_ref().unwrap().items,
        vec![vec![239, 169, 140, 16, 14]]
    );
    assert_eq!(private_of(&parsed, 0), vec![139, 22, 149, 142, 140, 23]);
    let vstore = parsed.source_vstore_bytes().unwrap().unwrap();
    let store = ItemVariationStore::parse(&vstore[2..]).unwrap();
    assert_eq!(store.regions.len(), 1);
    assert_eq!(store.axis_count, 2);
    assert_eq!(store.item_data[0].region_indices, vec![0]);
    assert_eq!(store.item_data[0].delta_rows, vec![vec![30]]);
    assert_eq!(store.item_data[0].word_delta_count, 1);

    let (same, dropped) = Cff2Table::new(&out).unwrap().simplify_regions(0.0).unwrap();
    assert_eq!(dropped, 0);
    assert_eq!(same, out);
}

#[test]
fn cff2_errors_match_ruby_classes_and_messages() {
    let e = Cff2Table::new(&[1, 0, 5, 0, 0]).err().unwrap();
    assert_eq!(e.class, "Fontisan::CorruptedTableError");
    assert_eq!(e.message, "Invalid CFF2 version: 1.0");

    let e = Cff2Table::new(&[2, 0]).err().unwrap();
    assert_eq!(e.class, "Fontisan::CorruptedVariationDataError");
    assert_eq!(
        e.message,
        "Corrupted variation data in CFF2: Unexpected EOF while reading uint8"
    );

    let raw = build_header(10);
    let e = Cff2Table::new(&raw).err().unwrap();
    assert_eq!(
        e.message,
        "Corrupted variation data in CFF2: no implicit conversion of nil into String"
    );

    // Unsupported FDSelect format: patch the format byte in place.
    let raw = build_cff2(&[vec![14]], &[], None, &[vec![]], Some(&[0]));
    let table = Cff2Table::new(&raw).unwrap();
    let mut bad = raw.clone();
    bad[table.fdselect_offset.unwrap()] = 9;
    let e = Cff2Table::new(&bad).err().unwrap();
    assert_eq!(e.class, "Fontisan::CorruptedTableError");
    assert_eq!(e.message, "unsupported FDSelect format: 9");
}

#[test]
fn dict_encoder_matches_ruby_encoding_quirks() {
    assert_eq!(encode_integer(-107), vec![32]);
    assert_eq!(encode_integer(107), vec![246]);
    assert_eq!(encode_integer(108), vec![247, 0]);
    assert_eq!(encode_integer(1131), vec![250, 255]);
    assert_eq!(encode_integer(-108), vec![251, 0]);
    // Existing Ruby encoder arithmetic, reproduced byte-for-byte.
    assert_eq!(encode_integer(-109), vec![251, 255]);
    assert_eq!(encode_integer(-364), vec![250, 0]);
    assert_eq!(encode_integer(-32768), vec![28, 128, 0]);
    assert_eq!(encode_integer(32768), vec![29, 0, 0, 128, 0]);
    assert_eq!(encode_real(0.5), vec![30, 0x0A, 0x5F]);
    assert_eq!(encode_real(1.5e-5), vec![30, 0x1A, 0x5B, 0xE0, 0x5F]);
}

#[test]
fn fd_select_reads_formats_3_and_4() {
    let mut f3 = vec![3];
    f3.extend_from_slice(&2u16.to_be_bytes());
    f3.extend_from_slice(&0u16.to_be_bytes());
    f3.push(0);
    f3.extend_from_slice(&2u16.to_be_bytes());
    f3.push(1);
    f3.extend_from_slice(&4u16.to_be_bytes());
    assert_eq!(read_fd_select(&f3, 0, 4).unwrap(), vec![0, 0, 1, 1]);
    assert_eq!(read_fd_select(&f3, 0, 3).unwrap(), vec![0, 0, 1]);

    let mut f4 = vec![4];
    f4.extend_from_slice(&2u32.to_be_bytes());
    f4.extend_from_slice(&1u32.to_be_bytes());
    f4.extend_from_slice(&1u16.to_be_bytes());
    f4.extend_from_slice(&3u32.to_be_bytes());
    f4.extend_from_slice(&0u16.to_be_bytes());
    f4.extend_from_slice(&4u32.to_be_bytes());
    assert_eq!(read_fd_select(&f4, 0, 4).unwrap(), vec![0, 1, 1, 0]);
}

#[test]
fn parse_dict_preserves_operator_order_and_operand_shapes() {
    // operand 5, op 17; operands 1,2, op 18; real 0.5; op 24; duplicate op 17 -> 7
    let mut raw = Vec::new();
    raw.push(144); // 5
    raw.push(17);
    raw.extend_from_slice(&[140, 141, 18]);
    raw.extend_from_slice(&[30, 0x0A, 0x5F, 24]);
    raw.push(146); // 7
    raw.push(17);
    let dict = parse_dict(&raw).unwrap();
    assert_eq!(field(&dict, DictOp::One(17)), 7);
    match dict.get(DictOp::One(18)) {
        Some(DictValue::Array(values)) => {
            assert_eq!(values[0].to_i(), 1);
            assert_eq!(values[1].to_i(), 2);
        }
        other => panic!("expected array: {other:?}"),
    }
    match dict.get(DictOp::One(24)) {
        Some(DictValue::Scalar(Operand::Real(v))) => assert_eq!(*v, 0.5),
        other => panic!("expected real scalar: {other:?}"),
    }
    let order: Vec<DictOp> = dict.iter().map(|(op, _)| *op).collect();
    assert_eq!(
        order,
        vec![DictOp::One(17), DictOp::One(18), DictOp::One(24)]
    );
}

#[test]
fn index_read_checks_offsets_and_sizes() {
    let index = build_index(&[vec![1, 2], vec![3]]);
    let parsed = read_index(&index, 0).unwrap();
    assert_eq!(parsed.items, vec![vec![1, 2], vec![3]]);
    assert_eq!(parsed.total_size, index.len());
    assert_eq!(build_index(&[]), vec![0, 0, 0, 0]);

    let mut bad = index.clone();
    bad[5] = 2; // first offset 2, not 1
    let e = read_index(&bad, 0).unwrap_err();
    assert_eq!(e.class, "Fontisan::CorruptedTableError");
    assert_eq!(e.message, "CFF2 INDEX first offset must be 1, got 2");
}
