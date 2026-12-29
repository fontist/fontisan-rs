//! Unit tests for the variation-table strategies (fontisan#534).

use super::avar::AvarTable;
use super::axis::AxisSelection;
use super::cvar::CvarTable;
use super::delta_map::DeltaSetIndexMap;
use super::fvar::FvarTable;
use super::glyph_order::GlyphOrder;
use super::gvar::GvarTable;
use super::metrics::MetricsTable;
use super::mvar::MvarTable;
use super::stat::StatTable;
use super::store::{ItemData, ItemVariationStore};
use super::tuple_header::{EMBEDDED_PEAK_TUPLE, INTERMEDIATE_REGION, TupleVariationHeader};
use super::{push_i16, push_u16, push_u32, u16_at};

fn sel2(keep: &[usize]) -> AxisSelection {
    AxisSelection::new(vec![b"wght".to_vec(), b"wdth".to_vec()], keep.to_vec())
}

#[test]
fn axis_selection_projects_vectors_peaks_and_regions() {
    let sel = AxisSelection::new(
        vec![b"wght".to_vec(), b"wdth".to_vec(), b"opsz".to_vec()],
        vec![2, 0],
    );
    assert_eq!(sel.old_axis_count, 3);
    assert_eq!(sel.new_axis_count(), 2);
    assert_eq!(sel.keep_indices, vec![0, 2]);
    assert_eq!(sel.dropped_indices, vec![1]);
    assert!(!sel.identity_axes());
    assert!(sel.keep(0));
    assert!(!sel.keep(1));
    assert_eq!(sel.remap_index(0), Some(0));
    assert_eq!(sel.remap_index(1), None);
    assert_eq!(sel.remap_index(2), Some(1));
    assert_eq!(
        sel.kept_axis_tags(),
        vec![b"wght".to_vec(), b"opsz".to_vec()]
    );
    assert_eq!(sel.dropped_axis_tags(), vec![b"wdth".to_vec()]);
    assert_eq!(sel.project_vector(&[16384, 8192, 4096]), vec![16384, 4096]);
    assert_eq!(sel.project_peak(&[16384, 0, 0]), Some(vec![16384, 0]));
    assert_eq!(sel.project_peak(&[16384, 8192, 0]), None);
    assert_eq!(sel.project_peak(&[0, 0, 4096]), Some(vec![0, 4096]));
    let region = [[0, 16384, 16384], [0, 0, 0], [0, 4096, 4096]];
    assert_eq!(
        sel.project_region(&region),
        Some(vec![[0, 16384, 16384], [0, 4096, 4096]])
    );
    let dropped_region = [[0, 16384, 16384], [0, 8192, 16384], [0, 0, 0]];
    assert_eq!(sel.project_region(&dropped_region), None);

    let ident = AxisSelection::identity(vec![b"wght".to_vec(), b"wdth".to_vec()]);
    assert!(ident.identity_axes());
    assert_eq!(ident.project_peak(&[16384, 8192]), Some(vec![16384, 8192]));
    assert_eq!(
        ident.project_region(&[[0, 0, 0], [0, 4096, 8192]]),
        Some(vec![[0, 0, 0], [0, 4096, 8192]])
    );
}

fn fvar_two_axes() -> Vec<u8> {
    let mut d = Vec::new();
    for v in [1u16, 0, 16, 0, 2, 20, 1, 14] {
        push_u16(&mut d, v);
    }
    for (tag, name_id, default) in [(b"wght", 256u16, 400i32), (b"wdth", 257u16, 100i32)] {
        d.extend_from_slice(tag);
        d.extend_from_slice(&0i32.to_be_bytes());
        d.extend_from_slice(&default.to_be_bytes());
        d.extend_from_slice(&1000i32.to_be_bytes());
        push_u16(&mut d, 0);
        push_u16(&mut d, name_id);
    }
    push_u16(&mut d, 300);
    push_u16(&mut d, 0);
    d.extend_from_slice(&400i32.to_be_bytes());
    d.extend_from_slice(&100i32.to_be_bytes());
    push_u16(&mut d, 301);
    d
}

#[test]
fn fvar_table_reads_records_and_prunes_axes() {
    let raw = fvar_two_axes();
    let table = FvarTable::new(&raw).unwrap();
    assert_eq!(table.axis_tags(), vec![b"wght".to_vec(), b"wdth".to_vec()]);
    assert_eq!(table.axis_name_ids(), vec![256, 257]);
    assert_eq!(table.instance_name_ids(), vec![300, 301]);

    let out = table.subset_axes(&[0]).unwrap();
    assert_eq!(u16_at(&out, 4), Some(16)); // axesArrayOffset
    assert_eq!(u16_at(&out, 8), Some(1)); // axisCount
    assert_eq!(u16_at(&out, 12), Some(1)); // instanceCount
    assert_eq!(u16_at(&out, 14), Some(10)); // instanceSize 4 + 4 + 2
    assert_eq!(&out[16..20], b"wght");
    let inst = &out[36..46];
    assert_eq!(u16_at(inst, 0), Some(300));
    assert_eq!(u16_at(inst, 2), Some(0));
    assert_eq!(&inst[4..8], &400i32.to_be_bytes());
    assert_eq!(u16_at(inst, 8), Some(301));

    let out = table.subset_axes(&[1]).unwrap();
    assert_eq!(&out[16..20], b"wdth");
    assert_eq!(&out[40..44], &100i32.to_be_bytes());
    assert_eq!(table.subset_axes(&[0, 1]).unwrap(), raw);
    let e = table.subset_axes(&[]).unwrap_err();
    assert_eq!(e.class, "Fontisan::SubsettingError");
    assert_eq!(e.message, "Cannot subset fvar to zero axes");

    let e = FvarTable::new(&raw[..15]).err().unwrap();
    assert_eq!(e.class, "Fontisan::CorruptedVariationDataError");
    assert_eq!(
        e.message,
        "Corrupted variation data in fvar: table shorter than header"
    );
}

#[test]
fn axis_selection_from_fvar_matches_tags() {
    let raw = fvar_two_axes();
    let sel = AxisSelection::from_fvar(&raw, &[b"wdth".to_vec()]).unwrap();
    assert_eq!(sel.keep_indices, vec![1]);
    assert_eq!(sel.dropped_axis_tags(), vec![b"wght".to_vec()]);
    let none = AxisSelection::from_fvar(&raw, &[b"xxxx".to_vec()]).unwrap();
    assert!(none.keep_indices.is_empty());
}

fn avar_two_axes() -> Vec<u8> {
    let mut d = Vec::new();
    for v in [1u16, 0, 0, 2] {
        push_u16(&mut d, v);
    }
    push_u16(&mut d, 2);
    for v in [0i16, 0, 16384, 16384] {
        push_i16(&mut d, v);
    }
    push_u16(&mut d, 1);
    for v in [0i16, 0] {
        push_i16(&mut d, v);
    }
    d
}

#[test]
fn avar_prunes_segment_maps_and_checks_version() {
    let raw = avar_two_axes();
    let table = AvarTable::new(&raw).unwrap();
    let out = table.subset_axes(&[0]).unwrap();
    assert_eq!(out.len(), 8 + 10);
    assert_eq!(u16_at(&out, 6), Some(1));
    assert_eq!(&out[8..], &raw[8..18]);
    let out = table.subset_axes(&[1]).unwrap();
    assert_eq!(&out[8..], &raw[18..]);
    assert_eq!(table.subset_axes(&[0, 1]).unwrap(), raw);

    let mut v2 = raw.clone();
    v2[0..2].copy_from_slice(&2u16.to_be_bytes());
    let e = AvarTable::new(&v2).unwrap().subset_axes(&[0]).unwrap_err();
    assert_eq!(e.class, "Fontisan::SubsettingError");
    assert_eq!(e.message, "Cannot prune avar version 2.0");
    let e = table.subset_axes(&[]).unwrap_err();
    assert_eq!(e.message, "Cannot subset avar to zero axes");
}

fn stat_v11_two_axes() -> Vec<u8> {
    let mut d = Vec::new();
    push_u16(&mut d, 1);
    push_u16(&mut d, 1);
    push_u16(&mut d, 8);
    push_u16(&mut d, 2);
    push_u32(&mut d, 20);
    push_u16(&mut d, 2);
    push_u32(&mut d, 36);
    push_u16(&mut d, 300);
    // design axes (8 bytes each)
    d.extend_from_slice(b"wght");
    push_u16(&mut d, 256);
    push_u16(&mut d, 0);
    d.extend_from_slice(b"wdth");
    push_u16(&mut d, 257);
    push_u16(&mut d, 1);
    // offsets to axis values (relative to the offset array): 4 and 16
    push_u16(&mut d, 4);
    push_u16(&mut d, 16);
    // value 0: format 1 on axis 0
    push_u16(&mut d, 1);
    push_u16(&mut d, 0);
    push_u16(&mut d, 0);
    push_u16(&mut d, 301);
    d.extend_from_slice(&400i32.to_be_bytes());
    // value 1: format 4 over both axes
    push_u16(&mut d, 4);
    push_u16(&mut d, 2);
    push_u16(&mut d, 0);
    push_u16(&mut d, 302);
    push_u16(&mut d, 0);
    d.extend_from_slice(&[1, 2, 3, 4]);
    push_u16(&mut d, 1);
    d.extend_from_slice(&[5, 6, 7, 8]);
    d
}

#[test]
fn stat_reads_name_ids_and_prunes_axes_with_format4() {
    let raw = stat_v11_two_axes();
    let table = StatTable::new(&raw).unwrap();
    assert_eq!(
        table.axis_tags().unwrap(),
        vec![b"wght".to_vec(), b"wdth".to_vec()]
    );
    assert_eq!(table.name_ids().unwrap(), vec![300, 256, 257, 301, 302]);
    assert_eq!(table.prune_axes(&[]).unwrap(), raw);
    assert_eq!(table.prune_axes(&[b"xxxx".to_vec()]).unwrap(), raw);

    let out = table.prune_axes(&[b"wdth".to_vec()]).unwrap();
    let mut expected = Vec::new();
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 8);
    push_u16(&mut expected, 1);
    push_u32(&mut expected, 20);
    push_u16(&mut expected, 2);
    push_u32(&mut expected, 28);
    push_u16(&mut expected, 300);
    expected.extend_from_slice(&raw[20..28]); // wght axis record
    push_u16(&mut expected, 4); // first value offset
    push_u16(&mut expected, 16); // second value offset 4 + 12
    expected.extend_from_slice(&raw[40..52]); // format 1 value unchanged
    // format 4 value keeps only axis 0 (remapped index 0) with its 4-byte value.
    push_u16(&mut expected, 4);
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 302);
    push_u16(&mut expected, 0);
    expected.extend_from_slice(&[1, 2, 3, 4]);
    assert_eq!(out, expected);
}

#[test]
fn stat_rebuilds_without_elided_name_in_v10() {
    let mut raw = Vec::new();
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 8);
    push_u16(&mut raw, 2);
    push_u32(&mut raw, 18);
    push_u16(&mut raw, 0);
    push_u32(&mut raw, 0);
    raw.extend_from_slice(b"wght");
    push_u16(&mut raw, 256);
    push_u16(&mut raw, 0);
    raw.extend_from_slice(b"wdth");
    push_u16(&mut raw, 257);
    push_u16(&mut raw, 1);
    let table = StatTable::new(&raw).unwrap();
    assert_eq!(table.name_ids().unwrap(), vec![256, 257]);
    let out = table.prune_axes(&[b"wdth".to_vec()]).unwrap();
    assert_eq!(out.len(), 18 + 8);
    assert_eq!(u16_at(&out, 4), Some(8));
    assert_eq!(u16_at(&out, 6), Some(1));
    assert_eq!(u32_at(&out, 8), Some(18));
    assert_eq!(&out[18..22], b"wght");
}

fn u32_at(d: &[u8], p: usize) -> Option<u32> {
    d.get(p..p + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn cvar_two_tuples() -> Vec<u8> {
    let mut d = Vec::new();
    for v in [1u16, 0, 2, 24] {
        push_u16(&mut d, v);
    }
    for peak in [[16384i16, 0], [0, 16384]] {
        push_u16(&mut d, 2); // variation data size
        push_u16(&mut d, EMBEDDED_PEAK_TUPLE);
        for v in peak {
            push_i16(&mut d, v);
        }
    }
    d.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
    d
}

#[test]
fn cvar_projects_and_filters_tuples() {
    let raw = cvar_two_tuples();
    let table = CvarTable::new(&raw).unwrap();
    let out = table.subset(&sel2(&[0])).unwrap();
    let mut expected = Vec::new();
    for v in [1u16, 0, 1, 14] {
        push_u16(&mut expected, v);
    }
    push_u16(&mut expected, 2);
    push_u16(&mut expected, EMBEDDED_PEAK_TUPLE);
    push_i16(&mut expected, 16384);
    expected.extend_from_slice(&[0xAA, 0xBB]);
    assert_eq!(out, expected);

    let out = table.subset(&sel2(&[1])).unwrap();
    let mut expected = Vec::new();
    for v in [1u16, 0, 1, 14] {
        push_u16(&mut expected, v);
    }
    push_u16(&mut expected, 2);
    push_u16(&mut expected, EMBEDDED_PEAK_TUPLE);
    push_i16(&mut expected, 16384);
    expected.extend_from_slice(&[0xCC, 0xDD]);
    assert_eq!(out, expected);

    assert_eq!(table.subset(&sel2(&[0, 1])).unwrap(), raw);
}

#[test]
fn cvar_empty_when_no_tuple_survives() {
    let mut raw = Vec::new();
    for v in [1u16, 0, 1, 16] {
        push_u16(&mut raw, v);
    }
    push_u16(&mut raw, 0);
    push_u16(&mut raw, EMBEDDED_PEAK_TUPLE);
    push_i16(&mut raw, 0);
    push_i16(&mut raw, 16384);
    let table = CvarTable::new(&raw).unwrap();
    let out = table.subset(&sel2(&[0])).unwrap();
    let mut expected = Vec::new();
    for v in [1u16, 0, 0, 8] {
        push_u16(&mut expected, v);
    }
    assert_eq!(out, expected);
}

#[test]
fn cvar_keeps_shared_point_numbers() {
    let mut raw = Vec::new();
    for v in [1u16, 0, 0x8001, 16] {
        push_u16(&mut raw, v);
    }
    push_u16(&mut raw, 1);
    push_u16(&mut raw, EMBEDDED_PEAK_TUPLE);
    push_i16(&mut raw, 16384);
    push_i16(&mut raw, 0);
    raw.extend_from_slice(&[0x01, 0x00, 0x05]);
    raw.push(0x77);
    let table = CvarTable::new(&raw).unwrap();
    let out = table.subset(&sel2(&[0])).unwrap();
    let mut expected = Vec::new();
    for v in [1u16, 0, 0x8001, 14] {
        push_u16(&mut expected, v);
    }
    push_u16(&mut expected, 1);
    push_u16(&mut expected, EMBEDDED_PEAK_TUPLE);
    push_i16(&mut expected, 16384);
    expected.extend_from_slice(&[0x01, 0x00, 0x05, 0x77]);
    assert_eq!(out, expected);
}

#[test]
fn cvar_requires_embedded_peak() {
    let mut raw = Vec::new();
    for v in [1u16, 0, 1, 16] {
        push_u16(&mut raw, v);
    }
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 0); // no embedded peak
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 0);
    let e = CvarTable::new(&raw)
        .unwrap()
        .subset(&sel2(&[0]))
        .unwrap_err();
    assert_eq!(e.class, "Fontisan::CorruptedVariationDataError");
    assert_eq!(
        e.message,
        "Corrupted variation data in cvar: tuple header lacks embedded peak tuple"
    );
}

#[test]
fn tuple_header_roundtrips_and_projects_intermediate_regions() {
    let mut raw = Vec::new();
    push_u16(&mut raw, 3);
    push_u16(&mut raw, EMBEDDED_PEAK_TUPLE | INTERMEDIATE_REGION);
    for v in [16384i16, 0, 0, 0, 16384, 16384] {
        push_i16(&mut raw, v);
    }
    let (header, end) = TupleVariationHeader::read(&raw, 0, 2).unwrap();
    assert_eq!(end, 16);
    assert_eq!(header.variation_data_size, 3);
    assert_eq!(header.peak, Some(vec![16384, 0]));
    assert_eq!(header.start, Some(vec![0, 0]));
    assert_eq!(header.finish, Some(vec![16384, 16384]));
    assert_eq!(header.to_binary(), raw);

    let projected = header.project(&sel2(&[0]), &[], &[]).unwrap();
    assert_eq!(projected.peak, Some(vec![16384]));
    assert_eq!(projected.start, Some(vec![0]));
    assert_eq!(projected.finish, Some(vec![16384]));
    let bytes = projected.to_binary();
    assert_eq!(u16_at(&bytes, 0), Some(3));
    assert_eq!(
        u16_at(&bytes, 2),
        Some(EMBEDDED_PEAK_TUPLE | INTERMEDIATE_REGION)
    );
    assert_eq!(bytes.len(), 2 + 2 + 6);
}

#[test]
fn tuple_header_shared_index_remaps_or_drops() {
    let mut raw = Vec::new();
    push_u16(&mut raw, 5);
    push_u16(&mut raw, 1); // shared tuple index 1
    let (header, _) = TupleVariationHeader::read(&raw, 0, 2).unwrap();
    assert!(!header.embedded_peak());
    assert_eq!(header.shared_index(), 1);
    let shared = vec![vec![0i16, 16384], vec![16384, 0]];
    let kept = header
        .project(&sel2(&[0]), &[None, Some(0)], &shared)
        .unwrap();
    assert_eq!(kept.flags, 0);
    assert_eq!(kept.peak, None);
    assert!(
        header
            .project(&sel2(&[0]), &[Some(0), None], &shared)
            .is_none()
    );
}

#[test]
fn delta_set_index_map_builds_reads_and_projects() {
    let entries = vec![(0usize, 0usize), (0, 1), (1, 2)];
    let bytes = DeltaSetIndexMap::build(&entries).unwrap();
    assert_eq!(bytes[0], 0); // format 0
    assert_eq!(bytes[1], 1); // entry size 1, inner bits 2
    assert_eq!(u16_at(&bytes, 2), Some(3));
    assert_eq!(bytes.len(), 4 + 3);
    let map = DeltaSetIndexMap::read(&bytes, 0).unwrap();
    assert_eq!(map.entries, entries);
    assert_eq!(map.lookup(0), (0, 0));
    assert_eq!(map.lookup(2), (1, 2));
    assert_eq!(map.lookup(99), (1, 2));

    let order = GlyphOrder::new(vec![Some(2), None, Some(0)]);
    assert_eq!(map.project(&order), vec![(1, 2), (0, 0), (0, 0)]);

    assert_eq!(DeltaSetIndexMap::build(&[]).unwrap(), vec![0, 0, 0, 0]);
    assert_eq!(
        DeltaSetIndexMap::read(&[], 0).unwrap_err().message,
        "Corrupted variation data in DeltaSetIndexMap: map header truncated"
    );
}

#[test]
fn delta_set_index_map_reads_format1_and_errors() {
    let mut raw = Vec::new();
    raw.push(1); // format 1 (uint32 count)
    raw.push(0x10); // entry size 2, inner bits 1
    raw.extend_from_slice(&2u32.to_be_bytes());
    raw.extend_from_slice(&0x0001u16.to_be_bytes()); // outer 0, inner 1
    raw.extend_from_slice(&0x0004u16.to_be_bytes()); // outer 2, inner 0
    let map = DeltaSetIndexMap::read(&raw, 0).unwrap();
    assert_eq!(map.format, 1);
    assert_eq!(map.map_count, 2);
    assert_eq!(map.entries, vec![(0, 1), (2, 0)]);

    let e = DeltaSetIndexMap::build(&[(0, 65536)]).unwrap_err();
    assert_eq!(e.class, "Fontisan::SubsettingError");
    assert!(e.message.contains("DeltaSetIndexMap index out of range"));
    let e = DeltaSetIndexMap::build(&[(1usize << 40, 0)]).unwrap_err();
    assert_eq!(e.message, "DeltaSetIndexMap entry needs 6 bytes");
    let mut truncated = raw.clone();
    truncated.truncate(8);
    assert_eq!(
        DeltaSetIndexMap::read(&truncated, 0).unwrap_err().message,
        "Corrupted variation data in DeltaSetIndexMap: map entries truncated"
    );
}

fn sample_store() -> (Vec<u8>, ItemVariationStore) {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 0, 0], [0, 16384, 16384]],
    ];
    let items = vec![ItemData {
        item_count: 2,
        word_delta_count: 2,
        region_indices: vec![0, 1, 2],
        delta_rows: vec![vec![100, 10, -5], vec![200, 20, -10]],
    }];
    let bytes = ItemVariationStore::build(&regions, &items, Some(2));
    let store = ItemVariationStore::parse(&bytes).unwrap();
    (bytes, store)
}

#[test]
fn item_variation_store_roundtrips_and_prunes_axes() {
    let (bytes, store) = sample_store();
    assert_eq!(store.axis_count, 2);
    assert_eq!(store.regions.len(), 3);
    assert_eq!(store.item_data[0].delta_rows[1], vec![200, 20, -10]);
    assert_eq!(store.to_binary(), bytes);

    let pruned = ItemVariationStore::parse(&store.prune_axes(&sel2(&[0])).unwrap()).unwrap();
    assert_eq!(pruned.axis_count, 1);
    assert_eq!(
        pruned.regions,
        vec![vec![[0i16, 16384, 16384]], vec![[0i16, 16384, 16384]],]
    );
    let data = &pruned.item_data[0];
    assert_eq!(data.region_indices, vec![0, 1]);
    assert_eq!(data.word_count(), 2);
    assert_eq!(data.delta_rows, vec![vec![100, 10], vec![200, 20]]);
    assert_eq!(store.prune_axes(&sel2(&[0, 1])).unwrap(), store.raw);

    let mismatch = AxisSelection::new(
        vec![b"wght".to_vec(), b"wdth".to_vec(), b"opsz".to_vec()],
        vec![0],
    );
    let e = store.prune_axes(&mismatch).unwrap_err();
    assert_eq!(
        e.message,
        "Corrupted variation data in ItemVariationStore: region axis count 2 does not match fvar axis count 3"
    );
}

#[test]
fn item_variation_store_prunes_items_and_renumbers_outers() {
    let regions = vec![vec![[0i16, 16384, 16384]], vec![[0i16, 0, 0]]];
    let outer0 = ItemData {
        item_count: 2,
        word_delta_count: 0x8000 | 1,
        region_indices: vec![0],
        delta_rows: vec![vec![1000], vec![2000]],
    };
    let outer1 = ItemData {
        item_count: 2,
        word_delta_count: 1,
        region_indices: vec![1],
        delta_rows: vec![vec![7], vec![9]],
    };
    let bytes = ItemVariationStore::build(&regions, &[outer0, outer1], Some(1));
    let store = ItemVariationStore::parse(&bytes).unwrap();
    let (new_bytes, remap) = store.prune_items(&[(0, 1), (0, 0), (1, 1)]);
    assert_eq!(remap.get(&(0, 0)), Some(&(0, 0)));
    assert_eq!(remap.get(&(0, 1)), Some(&(0, 1)));
    assert_eq!(remap.get(&(1, 1)), Some(&(1, 0)));
    let new_store = ItemVariationStore::parse(&new_bytes).unwrap();
    assert_eq!(new_store.item_data.len(), 2);
    assert_eq!(
        new_store.item_data[0].delta_rows,
        vec![vec![1000], vec![2000]]
    );
    assert_eq!(new_store.item_data[1].delta_rows, vec![vec![9]]);
    assert_eq!(new_store.item_data[1].item_count, 1);
    // long-word data is preserved through pruning
    assert!(new_store.item_data[0].long_words());

    let (small, remap) = store.prune_items(&[(1, 0)]);
    let small = ItemVariationStore::parse(&small).unwrap();
    assert_eq!(small.item_data.len(), 1);
    assert_eq!(small.item_data[0].delta_rows, vec![vec![7]]);
    assert_eq!(remap.get(&(1, 0)), Some(&(0, 0)));
}

#[test]
fn item_variation_store_simplifies_similar_regions() {
    let (_, store) = sample_store();
    let (bytes, dropped) = store.simplify_regions(0.0).unwrap();
    assert_eq!(dropped, 1);
    let simplified = ItemVariationStore::parse(&bytes).unwrap();
    assert_eq!(
        simplified.regions,
        vec![
            vec![[0i16, 16384, 16384], [0, 0, 0]],
            vec![[0i16, 0, 0], [0, 16384, 16384]],
        ]
    );
    let data = &simplified.item_data[0];
    assert_eq!(data.region_indices, vec![0, 1]);
    assert_eq!(data.word_delta_count, 2);
    assert_eq!(data.delta_rows, vec![vec![110, -5], vec![220, -10]]);
    assert_eq!(store.simplify_regions(0.0).unwrap().1, 1);
    assert_eq!(store.simplify_regions(10.0).unwrap().1, 2);

    let (raw, dropped) = ItemVariationStore::parse(&bytes)
        .unwrap()
        .simplify_regions(0.0)
        .unwrap();
    assert_eq!(dropped, 0);
    assert_eq!(raw, bytes);
}

#[test]
fn item_variation_store_similarity_uses_threshold() {
    let a = [[0i16, 16384, 16384]];
    let close = [[0i16, 16384, 16383]];
    let far = [[0i16, 8192, 16384]];
    assert!(ItemVariationStore::regions_similar(
        &a,
        &close,
        1.0 / 16384.0
    ));
    assert!(!ItemVariationStore::regions_similar(&a, &close, 0.0));
    assert!(!ItemVariationStore::regions_similar(&a, &far, 0.1));
}

#[test]
fn item_variation_store_parse_errors() {
    assert_eq!(
        ItemVariationStore::parse(&[0; 7]).unwrap_err().message,
        "Corrupted variation data in ItemVariationStore: store header truncated"
    );
    let mut bad_format = vec![0u8; 8];
    bad_format[1] = 2;
    assert_eq!(
        ItemVariationStore::parse(&bad_format).unwrap_err().message,
        "Corrupted variation data in ItemVariationStore: unsupported format 2"
    );
    let mut short_offsets = vec![0u8, 1, 0, 0, 0, 0, 0, 2];
    short_offsets.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(
        ItemVariationStore::parse(&short_offsets[..11])
            .unwrap_err()
            .message,
        "Corrupted variation data in ItemVariationStore: data offsets truncated"
    );
}

fn gvar_two_glyphs() -> Vec<u8> {
    let mut d = Vec::new();
    // header: major 1, minor 0, axisCount 2, sharedTupleCount 2,
    // sharedTuplesOffset 26, glyphCount 2, flags 0, glyphDataOffset 34
    push_u16(&mut d, 1);
    push_u16(&mut d, 0);
    push_u16(&mut d, 2);
    push_u16(&mut d, 2);
    push_u32(&mut d, 26);
    push_u16(&mut d, 2);
    push_u16(&mut d, 0);
    push_u32(&mut d, 34);
    // short glyph offsets: gid0 [0,0], gid1 [0,12] -> /2 [0,0,6]
    for v in [0u16, 0, 6] {
        push_u16(&mut d, v);
    }
    // shared tuples [16384,0], [0,16384]
    for v in [16384i16, 0, 0, 16384] {
        push_i16(&mut d, v);
    }
    // gid1 block: 2 tuple headers using shared tuples 0 and 1, no data
    push_u16(&mut d, 2);
    push_u16(&mut d, 12);
    push_u16(&mut d, 0);
    push_u16(&mut d, 0);
    push_u16(&mut d, 0);
    push_u16(&mut d, 1);
    d
}

#[test]
fn gvar_filters_glyphs_and_prunes_shared_tuples() {
    let raw = gvar_two_glyphs();
    let table = GvarTable::new(&raw).unwrap();
    assert_eq!(
        table.shared_tuples().unwrap(),
        vec![vec![16384, 0], vec![0, 16384]]
    );

    let order = GlyphOrder::new(vec![Some(0), Some(1)]);
    let out = table.subset(&order, Some(&sel2(&[0]))).unwrap();
    let mut expected = Vec::new();
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 1);
    push_u32(&mut expected, 26);
    push_u16(&mut expected, 2);
    push_u16(&mut expected, 0);
    push_u32(&mut expected, 28);
    for v in [0u16, 0, 4] {
        push_u16(&mut expected, v);
    }
    push_i16(&mut expected, 16384);
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 8);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 0);
    assert_eq!(out, expected);
}

#[test]
fn gvar_glyph_filter_without_axis_changes_keeps_blocks() {
    let raw = gvar_two_glyphs();
    let table = GvarTable::new(&raw).unwrap();
    let order = GlyphOrder::new(vec![Some(1)]);
    let out = table.subset(&order, None).unwrap();
    assert_eq!(u16_at(&out, 12), Some(1)); // glyphCount
    assert_eq!(u16_at(&out, 4), Some(2)); // axisCount unchanged
    assert_eq!(out.len(), 20 + 4 + 8 + 12);
    assert_eq!(&out[32..], &raw[34..46]);
    assert_eq!(&out[24..32], &raw[26..34]); // shared tuples preserved

    let mismatch = AxisSelection::new(
        vec![b"wght".to_vec(), b"wdth".to_vec(), b"opsz".to_vec()],
        vec![0],
    );
    let e = table.subset(&order, Some(&mismatch)).unwrap_err();
    assert_eq!(
        e.message,
        "Corrupted variation data in gvar: gvar axis count 2 does not match fvar axis count 3"
    );
}

#[test]
fn gvar_pads_odd_glyph_blocks_to_even_offsets() {
    let mut raw = Vec::new();
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 0); // axisCount 0
    push_u16(&mut raw, 0); // sharedTupleCount
    push_u32(&mut raw, 0);
    push_u16(&mut raw, 1); // glyphCount
    push_u16(&mut raw, 1); // long offsets
    push_u32(&mut raw, 28); // glyph data offset after header + 2 u32 offsets
    push_u32(&mut raw, 0);
    push_u32(&mut raw, 5);
    raw.extend_from_slice(&[0, 0, 0, 0, 9]); // 5-byte block, tuple_count 0
    let table = GvarTable::new(&raw).unwrap();
    let order = GlyphOrder::new(vec![Some(0)]);
    let out = table.subset(&order, None).unwrap();
    let mut expected = Vec::new();
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 0);
    push_u32(&mut expected, 0);
    push_u16(&mut expected, 1);
    push_u16(&mut expected, 0); // short offsets once padded
    push_u32(&mut expected, 24);
    push_u16(&mut expected, 0);
    push_u16(&mut expected, 3); // 6 bytes / 2
    expected.extend_from_slice(&[0, 0, 0, 0, 9, 0]);
    assert_eq!(out, expected);
}

fn hvar_with_explicit_map() -> Vec<u8> {
    let regions = vec![vec![[0i16, 16384, 16384]]];
    let item = ItemData {
        item_count: 3,
        word_delta_count: 1,
        region_indices: vec![0],
        delta_rows: vec![vec![10], vec![20], vec![30]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(1));
    let map = DeltaSetIndexMap::build(&[(0, 0), (0, 1), (0, 2)]).unwrap();
    let store_offset = 20 + map.len();
    let mut d = Vec::new();
    push_u16(&mut d, 1);
    push_u16(&mut d, 0);
    push_u32(&mut d, store_offset as u32);
    push_u32(&mut d, 20);
    push_u32(&mut d, 0);
    push_u32(&mut d, 0);
    d.extend_from_slice(&map);
    d.extend_from_slice(&store);
    d
}

#[test]
fn hvar_compacts_glyph_maps_and_prunes_store_items() {
    let raw = hvar_with_explicit_map();
    let table = MetricsTable::new("HVAR", &raw).unwrap();
    let order = GlyphOrder::new(vec![Some(2), Some(0)]);
    let out = table.subset(&order, None).unwrap();
    let map_offset = u32_at(&out, 8).unwrap() as usize;
    let map = DeltaSetIndexMap::read(&out, map_offset).unwrap();
    assert_eq!(map.entries, vec![(0, 1), (0, 0)]);
    assert_eq!(u32_at(&out, 12), Some(0));
    assert_eq!(u32_at(&out, 16), Some(0));
    let store_offset = u32_at(&out, 4).unwrap() as usize;
    let store = ItemVariationStore::parse(&out[store_offset..]).unwrap();
    assert_eq!(store.item_data.len(), 1);
    assert_eq!(store.item_data[0].item_count, 2);
    assert_eq!(store.item_data[0].delta_rows, vec![vec![10], vec![30]]);

    let identity = GlyphOrder::new(vec![Some(0), Some(1), Some(2)]);
    let out = table.subset(&identity, None).unwrap();
    let store_offset = u32_at(&out, 4).unwrap() as usize;
    let store = ItemVariationStore::parse(&out[store_offset..]).unwrap();
    assert_eq!(store.item_data[0].item_count, 3);
    assert_eq!(
        store.item_data[0].delta_rows,
        vec![vec![10], vec![20], vec![30]]
    );
}

#[test]
fn hvar_axis_pruning_compacts_implicit_advance_map() {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 0, 0], [0, 16384, 16384]],
    ];
    let item = ItemData {
        item_count: 3,
        word_delta_count: 2,
        region_indices: vec![0, 1],
        delta_rows: vec![vec![10, 100], vec![20, 200], vec![30, 300]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(2));
    let store_offset = 20usize;
    let mut raw = Vec::new();
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 0);
    push_u32(&mut raw, store_offset as u32);
    for _ in 0..3 {
        push_u32(&mut raw, 0); // implicit advance map, no side-bearing maps
    }
    raw.extend_from_slice(&store);

    let table = MetricsTable::new("HVAR", &raw).unwrap();
    let order = GlyphOrder::new(vec![Some(0), Some(2)]);
    let out = table.subset(&order, Some(&sel2(&[0]))).unwrap();
    let map_offset = u32_at(&out, 8).unwrap() as usize;
    let map = DeltaSetIndexMap::read(&out, map_offset).unwrap();
    assert_eq!(map.entries, vec![(0, 0), (0, 1)]);
    let store_offset = u32_at(&out, 4).unwrap() as usize;
    let store = ItemVariationStore::parse(&out[store_offset..]).unwrap();
    assert_eq!(store.axis_count, 1);
    assert_eq!(store.regions, vec![vec![[0i16, 16384, 16384]]]);
    assert_eq!(store.item_data[0].item_count, 2);
    assert_eq!(store.item_data[0].delta_rows, vec![vec![10], vec![30]]);
}

#[test]
fn vvar_uses_four_map_slots() {
    let regions = vec![vec![[0i16, 16384, 16384]]];
    let item = ItemData {
        item_count: 1,
        word_delta_count: 1,
        region_indices: vec![0],
        delta_rows: vec![vec![5]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(1));
    let mut raw = Vec::new();
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 0);
    push_u32(&mut raw, 24);
    for _ in 0..4 {
        push_u32(&mut raw, 0);
    }
    raw.extend_from_slice(&store);
    let table = MetricsTable::new("VVAR", &raw).unwrap();
    let order = GlyphOrder::new(vec![Some(0)]);
    let out = table.subset(&order, None).unwrap();
    let map_offset = u32_at(&out, 8).unwrap() as usize;
    let map = DeltaSetIndexMap::read(&out, map_offset).unwrap();
    assert_eq!(map.entries, vec![(0, 0)]);
    let store_offset = u32_at(&out, 4).unwrap() as usize;
    let store = ItemVariationStore::parse(&out[store_offset..]).unwrap();
    assert_eq!(store.item_data[0].delta_rows, vec![vec![5]]);
}

#[test]
fn mvar_prunes_regions_and_rewrites_store_offset() {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 0, 0], [0, 16384, 16384]],
    ];
    let item = ItemData {
        item_count: 1,
        word_delta_count: 2,
        region_indices: vec![0, 1],
        delta_rows: vec![vec![12, 34]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(2));
    let mut raw = Vec::new();
    push_u32(&mut raw, 0x0001_0000);
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 8);
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 20);
    raw.extend_from_slice(&[0u8; 8]); // one 8-byte value record
    raw.extend_from_slice(&store);

    let table = MvarTable::new(&raw).unwrap();
    assert_eq!(table.subset(None).unwrap(), raw);
    assert_eq!(table.subset(Some(&sel2(&[0, 1]))).unwrap(), raw);
    let out = table.subset(Some(&sel2(&[0]))).unwrap();
    assert_eq!(u16_at(&out, 10), Some(20));
    assert_eq!(&out[12..20], &[0u8; 8]);
    let store = ItemVariationStore::parse(&out[20..]).unwrap();
    assert_eq!(store.axis_count, 1);
    assert_eq!(store.regions, vec![vec![[0i16, 16384, 16384]]]);
    assert_eq!(store.item_data[0].delta_rows, vec![vec![12]]);
}

#[test]
fn mvar_simplifies_duplicate_regions() {
    let regions = vec![
        vec![[0i16, 16384, 16384], [0, 0, 0]],
        vec![[0i16, 16384, 16384], [0, 0, 0]],
    ];
    let item = ItemData {
        item_count: 1,
        word_delta_count: 2,
        region_indices: vec![0, 1],
        delta_rows: vec![vec![12, 34]],
    };
    let store = ItemVariationStore::build(&regions, &[item], Some(2));
    let mut raw = Vec::new();
    push_u32(&mut raw, 0x0001_0000);
    push_u16(&mut raw, 0);
    push_u16(&mut raw, 4);
    push_u16(&mut raw, 1);
    push_u16(&mut raw, 16);
    raw.extend_from_slice(&[0u8; 4]);
    raw.extend_from_slice(&store);
    let (out, dropped) = MvarTable::new(&raw).unwrap().simplify_regions(0.0).unwrap();
    assert_eq!(dropped, 1);
    let store = ItemVariationStore::parse(&out[16..]).unwrap();
    assert_eq!(store.regions.len(), 1);
    assert_eq!(store.item_data[0].delta_rows, vec![vec![46]]);
}
