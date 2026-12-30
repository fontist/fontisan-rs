//! Port of `Variation::Instancing::MvarApplier`.

use super::bytes::*;
use super::hvar::ItemVariationStore;
use crate::convert::Tables;

struct Entry {
    table: [u8; 4],
    offset: usize,
    unsigned: bool,
    min_version: u16,
}

fn entry(tag: &[u8; 4]) -> Option<Entry> {
    let os2 = *b"OS/2";
    let hhea = *b"hhea";
    let vhea = *b"vhea";
    let post = *b"post";
    let e = match tag {
        b"hasc" => (os2, 68, false, 0),
        b"hdsc" => (os2, 70, false, 0),
        b"hlgp" => (os2, 72, false, 0),
        b"hcla" => (os2, 74, true, 0),
        b"hcld" => (os2, 76, true, 0),
        b"vasc" => (vhea, 4, false, 0),
        b"vdsc" => (vhea, 6, false, 0),
        b"vlgp" => (vhea, 8, false, 0),
        b"hcrs" => (hhea, 18, false, 0),
        b"hcrn" => (hhea, 20, false, 0),
        b"hcof" => (hhea, 22, false, 0),
        b"vcrs" => (vhea, 18, false, 0),
        b"vcrn" => (vhea, 20, false, 0),
        b"vcof" => (vhea, 22, false, 0),
        b"xhgt" => (os2, 86, false, 2),
        b"cpht" => (os2, 88, false, 2),
        b"sbxs" => (os2, 10, false, 0),
        b"sbys" => (os2, 12, false, 0),
        b"sbxo" => (os2, 14, false, 0),
        b"sbyo" => (os2, 16, false, 0),
        b"spxs" => (os2, 18, false, 0),
        b"spys" => (os2, 20, false, 0),
        b"spxo" => (os2, 22, false, 0),
        b"spyo" => (os2, 24, false, 0),
        b"strs" => (os2, 26, false, 0),
        b"stro" => (os2, 28, false, 0),
        b"unds" => (post, 10, false, 0),
        b"undo" => (post, 8, false, 0),
        _ => return None,
    };
    Some(Entry {
        table: e.0,
        offset: e.1,
        unsigned: e.2,
        min_version: e.3,
    })
}

pub(crate) struct MvarApplier<'a> {
    data: &'a [u8],
}

fn os2_typo(tables: &Tables) -> Option<[u8; 6]> {
    let os2 = tables.iter().find(|(t, _)| t == b"OS/2")?.1.as_slice();
    if os2.len() < 74 {
        return None;
    }
    let mut out = [0u8; 6];
    out.copy_from_slice(&os2[68..74]);
    Some(out)
}

fn vertical_metrics_synced(tables: &Tables) -> bool {
    let (Some(os2), Some(hhea)) = (
        tables
            .iter()
            .find(|(t, _)| t == b"OS/2")
            .map(|(_, v)| v.as_slice()),
        tables
            .iter()
            .find(|(t, _)| t == b"hhea")
            .map(|(_, v)| v.as_slice()),
    ) else {
        return false;
    };
    if os2.len() < 74 || hhea.len() < 10 {
        return false;
    }
    os2[68..74] == hhea[4..10]
}

impl<'a> MvarApplier<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn variation_store(&self) -> Option<ItemVariationStore> {
        if self.data.len() < 12 {
            return None;
        }
        let offset = usize::from(u16_(self.data, 10).ok()?);
        if offset == 0 || offset >= self.data.len() {
            return None;
        }
        ItemVariationStore::read(self.data, offset).ok()
    }

    pub fn apply(&self, tables: &mut Tables, norm: &[f64]) -> R<()> {
        if self.data.len() < 12 {
            return Ok(());
        }
        let Some(store) = self.variation_store() else {
            return Ok(());
        };
        let synced = vertical_metrics_synced(tables);
        let original_typo = os2_typo(tables).is_some();
        self.apply_records(tables, &store, norm)?;
        if original_typo {
            sync_vertical_metrics(tables, synced);
        }
        Ok(())
    }

    fn apply_records(
        &self,
        tables: &mut Tables,
        store: &ItemVariationStore,
        norm: &[f64],
    ) -> R<()> {
        let record_size = usize::from(u16_(self.data, 6)?);
        let record_count = usize::from(u16_(self.data, 8)?);
        let mut pos = 12usize;
        for _ in 0..record_count {
            if pos + 8 > self.data.len() {
                break;
            }
            let tag = [
                self.data[pos],
                self.data[pos + 1],
                self.data[pos + 2],
                self.data[pos + 3],
            ];
            let outer = usize::from(u16_(self.data, pos + 4)?);
            let inner = usize::from(u16_(self.data, pos + 6)?);
            self.apply_record(tables, store, norm, &tag, outer, inner)?;
            if record_size == 0 {
                break;
            }
            pos += record_size;
        }
        Ok(())
    }

    fn apply_record(
        &self,
        tables: &mut Tables,
        store: &ItemVariationStore,
        norm: &[f64],
        tag: &[u8; 4],
        outer: usize,
        inner: usize,
    ) -> R<()> {
        let Some(target) = entry(tag) else {
            return Ok(());
        };
        let Some(table) = tables.iter_mut().find(|(t, _)| *t == target.table) else {
            return Ok(());
        };
        let buf = &mut table.1;
        let offset = target.offset;
        if offset + 2 > buf.len() {
            return Ok(());
        }
        if target.table == *b"OS/2" && target.min_version > 0 {
            let too_old = buf.len() < 4 || u16_(buf, 0)? < target.min_version;
            if too_old {
                return Ok(());
            }
        }
        let delta = ot_round(store.delta(outer, inner, norm)?);
        if delta == 0 {
            return Ok(());
        }
        if target.unsigned {
            let current = i64::from(u16_(buf, offset)?);
            let updated = clamp_u16(current + delta) as u16;
            buf[offset..offset + 2].copy_from_slice(&updated.to_be_bytes());
        } else {
            let current = i64::from(i16_(buf, offset)?);
            let updated = clamp_i16(current + delta) as i16;
            buf[offset..offset + 2].copy_from_slice(&updated.to_be_bytes());
        }
        Ok(())
    }
}

fn sync_vertical_metrics(tables: &mut Tables, synced: bool) {
    if !synced {
        return;
    }
    let Some(os2) = tables
        .iter()
        .find(|(t, _)| t == b"OS/2")
        .map(|(_, v)| v.as_slice())
    else {
        return;
    };
    if os2.len() < 74 {
        return;
    }
    let mut new_metrics = [0u8; 6];
    new_metrics.copy_from_slice(&os2[68..74]);
    let Some(hhea) = tables.iter_mut().find(|(t, _)| t == b"hhea") else {
        return;
    };
    if hhea.1.len() < 10 {
        return;
    }
    hhea.1[4..10].copy_from_slice(&new_metrics);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_variation_store(deltas: &[i16]) -> Vec<u8> {
        let mut region_list = vec![0, 1, 0, 1]; // axisCount 1, regionCount 1
        for v in [0i16, 16_384, 16_384] {
            region_list.extend(v.to_be_bytes());
        }
        let data_offset = 12 + region_list.len();
        let mut header = Vec::new();
        header.extend(1u16.to_be_bytes());
        header.extend(12u32.to_be_bytes());
        header.extend(1u16.to_be_bytes());
        header.extend((data_offset as u32).to_be_bytes());
        header.extend(&region_list);
        let mut data = Vec::new();
        data.extend((deltas.len() as u16).to_be_bytes());
        data.extend(1u16.to_be_bytes());
        data.extend(1u16.to_be_bytes());
        data.extend(0u16.to_be_bytes());
        for d in deltas {
            data.extend(d.to_be_bytes());
        }
        header.extend(data);
        header
    }

    fn mvar(tags: &[&[u8; 4]], deltas: &[i16]) -> Vec<u8> {
        let mut records = Vec::new();
        for (i, tag) in tags.iter().enumerate() {
            records.extend(*tag);
            records.extend(0u16.to_be_bytes());
            records.extend((i as u16).to_be_bytes());
        }
        let store = item_variation_store(deltas);
        let store_offset = 12 + records.len();
        let mut out = Vec::new();
        for v in [1u16, 0, 0, 8, tags.len() as u16, store_offset as u16] {
            out.extend(v.to_be_bytes());
        }
        out.extend(records);
        out.extend(store);
        out
    }

    fn os2(version: u16) -> Vec<u8> {
        let mut d = vec![0u8; 96];
        d[0..2].copy_from_slice(&version.to_be_bytes());
        d[28..30].copy_from_slice(&300i16.to_be_bytes());
        for (i, v) in [800i16, -200, 100].iter().enumerate() {
            d[68 + i * 2..70 + i * 2].copy_from_slice(&v.to_be_bytes());
        }
        d[86..88].copy_from_slice(&500i16.to_be_bytes());
        d
    }

    fn base_tables() -> Tables {
        let mut hhea = vec![0u8; 36];
        for (i, v) in [800i16, -200, 100].iter().enumerate() {
            hhea[4 + i * 2..6 + i * 2].copy_from_slice(&v.to_be_bytes());
        }
        let mut post = vec![0u8; 32];
        post[8..10].copy_from_slice(&(-100i32 as i16).to_be_bytes());
        post[10..12].copy_from_slice(&50i16.to_be_bytes());
        vec![(*b"OS/2", os2(2)), (*b"hhea", hhea), (*b"post", post)]
    }

    #[test]
    fn applies_os2_hhea_and_post_deltas_and_syncs_vertical_metrics() {
        let data = mvar(
            &[b"xhgt", b"stro", b"hasc", b"hcof", b"unds", b"undo"],
            &[20, -10, 50, 5, 3, -4],
        );
        let mut tables = base_tables();
        MvarApplier::new(&data).apply(&mut tables, &[1.0]).unwrap();
        let get = |tag: &[u8; 4]| tables.iter().find(|(t, _)| t == tag).unwrap().1.clone();
        let os2 = get(b"OS/2");
        let hhea = get(b"hhea");
        let post = get(b"post");
        assert_eq!(i16::from_be_bytes([os2[86], os2[87]]), 520);
        assert_eq!(i16::from_be_bytes([os2[28], os2[29]]), 290);
        assert_eq!(i16::from_be_bytes([os2[68], os2[69]]), 850);
        assert_eq!(i16::from_be_bytes([hhea[4], hhea[5]]), 850);
        assert_eq!(i16::from_be_bytes([hhea[22], hhea[23]]), 5);
        assert_eq!(i16::from_be_bytes([post[10], post[11]]), 53);
        assert_eq!(i16::from_be_bytes([post[8], post[9]]), -104);
    }

    #[test]
    fn unsynced_hhea_and_old_os2_are_untouched() {
        let mut tables = base_tables();
        tables[1].1[4..10].copy_from_slice(&[900i16, -200, 100].map(|v| v.to_be_bytes()).concat());
        let data = mvar(&[b"hasc"], &[50]);
        MvarApplier::new(&data).apply(&mut tables, &[1.0]).unwrap();
        assert_eq!(i16::from_be_bytes([tables[0].1[68], tables[0].1[69]]), 850);
        assert_eq!(i16::from_be_bytes([tables[1].1[4], tables[1].1[5]]), 900);

        let mut tables = base_tables();
        let mut old = os2(0);
        old.truncate(78);
        tables[0].1 = old.clone();
        let data = mvar(&[b"xhgt"], &[20]);
        MvarApplier::new(&data).apply(&mut tables, &[1.0]).unwrap();
        assert_eq!(tables[0].1, old);
    }
}
