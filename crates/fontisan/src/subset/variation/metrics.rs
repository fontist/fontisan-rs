//! `Variation::Subsetting::MetricsTable`: HVAR/VVAR glyph maps + store pruning.

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::delta_map::DeltaSetIndexMap;
use super::glyph_order::GlyphOrder;
use super::store::ItemVariationStore;
use super::{corrupted, push_u16, push_u32, slice, slice_from, u16_at, u32_at, u32_vec};

#[derive(Clone, Copy)]
struct Config {
    map_count: usize,
    header_size: usize,
}

fn config(tag: &str) -> Option<Config> {
    match tag {
        "HVAR" => Some(Config {
            map_count: 3,
            header_size: 20,
        }),
        "VVAR" => Some(Config {
            map_count: 4,
            header_size: 24,
        }),
        _ => None,
    }
}

pub(crate) struct MetricsTable<'a> {
    pub tag: &'a str,
    pub raw: &'a [u8],
    header_size: usize,
    map_count: usize,
    pub major_version: u16,
    pub minor_version: u16,
    pub item_variation_store_offset: u32,
    pub map_offsets: Vec<u32>,
}

type SlotEntries = Option<Vec<(usize, usize)>>;

impl<'a> MetricsTable<'a> {
    pub fn new(tag: &'a str, raw: &'a [u8]) -> Result<Self, SubsetError> {
        let cfg = config(tag).ok_or_else(|| {
            SubsetError::arg(format!("Unsupported metrics variation table: {tag}"))
        })?;
        if raw.len() < cfg.header_size {
            return Err(corrupted(tag, "table shorter than header"));
        }
        Ok(Self {
            tag,
            raw,
            header_size: cfg.header_size,
            map_count: cfg.map_count,
            major_version: u16_at(raw, 0).unwrap(),
            minor_version: u16_at(raw, 2).unwrap(),
            item_variation_store_offset: u32_at(raw, 4).unwrap(),
            map_offsets: u32_vec(slice(raw, 8, cfg.map_count * 4)),
        })
    }

    fn read_store(&self) -> Result<Option<ItemVariationStore>, SubsetError> {
        if self.item_variation_store_offset == 0 {
            return Ok(None);
        }
        let store = ItemVariationStore::parse(slice_from(
            self.raw,
            self.item_variation_store_offset as usize,
        ))?;
        Ok(Some(store))
    }

    fn identity_selection(&self) -> Result<AxisSelection, SubsetError> {
        let count = self.read_store()?.map(|s| s.axis_count).unwrap_or(0);
        Ok(AxisSelection::identity(
            (0..count)
                .map(|i| format!("axis{i}").into_bytes())
                .collect(),
        ))
    }

    pub fn subset(
        &self,
        glyph_order: &GlyphOrder,
        axis_selection: Option<&AxisSelection>,
    ) -> Result<Vec<u8>, SubsetError> {
        let identity = self.identity_selection()?;
        let selection = axis_selection.unwrap_or(&identity);
        let mut store = self.read_store()?;
        if let Some(s) = &store {
            if !selection.identity_axes() {
                let pruned = s.prune_axes(selection)?;
                store = Some(ItemVariationStore::parse(&pruned)?);
            }
        }
        let slot_entries = self.project_slot_entries(glyph_order, store.as_ref())?;
        let (maps, store_bytes) = if let Some(s) = &store {
            self.build_item_pruned_maps(&slot_entries, s)?
        } else {
            let mut maps = Vec::with_capacity(slot_entries.len());
            for slot in &slot_entries {
                maps.push(match slot {
                    Some(entries) => Some(DeltaSetIndexMap::build(entries)?),
                    None => None,
                });
            }
            (maps, None)
        };
        Ok(self.rebuild(&maps, store_bytes.as_deref()))
    }

    fn project_slot_entries(
        &self,
        glyph_order: &GlyphOrder,
        store: Option<&ItemVariationStore>,
    ) -> Result<Vec<SlotEntries>, SubsetError> {
        let mut out = Vec::with_capacity(self.map_offsets.len());
        for (slot, &offset) in self.map_offsets.iter().enumerate() {
            if offset == 0 {
                if slot != 0 {
                    out.push(None);
                    continue;
                }
                if store.is_some() || !glyph_order.identity_order() {
                    let entries = glyph_order
                        .old_gids
                        .iter()
                        .map(|old| match old {
                            None => (0, 0),
                            Some(old) => (0, *old as usize),
                        })
                        .collect();
                    out.push(Some(entries));
                } else {
                    out.push(None);
                }
            } else {
                let source = DeltaSetIndexMap::read(self.raw, offset as usize)?;
                out.push(Some(source.project(glyph_order)));
            }
        }
        Ok(out)
    }

    #[allow(clippy::type_complexity)]
    fn build_item_pruned_maps(
        &self,
        slot_entries: &[SlotEntries],
        store: &ItemVariationStore,
    ) -> Result<(Vec<Option<Vec<u8>>>, Option<Vec<u8>>), SubsetError> {
        let default_pair = store
            .item_data
            .iter()
            .enumerate()
            .find(|(_, data)| data.item_count > 0)
            .map(|(outer, _)| (outer, 0));
        let fallback = default_pair.unwrap_or((0, 0));
        let entries: Vec<SlotEntries> = slot_entries
            .iter()
            .map(|slot| {
                slot.as_ref().map(|pairs| {
                    pairs
                        .iter()
                        .map(|&pair| {
                            if valid_pair(store, pair) {
                                pair
                            } else {
                                fallback
                            }
                        })
                        .collect()
                })
            })
            .collect();
        let mut used: Vec<(usize, usize)> = Vec::new();
        for pairs in entries.iter().flatten() {
            for &pair in pairs {
                if !used.contains(&pair) {
                    used.push(pair);
                }
            }
        }
        if default_pair.is_none() || used.is_empty() {
            let mut maps = Vec::with_capacity(entries.len());
            for slot in &entries {
                maps.push(match slot {
                    Some(pairs) => Some(DeltaSetIndexMap::build(pairs)?),
                    None => None,
                });
            }
            return Ok((maps, Some(store.to_binary())));
        }
        let (bytes, remap) = store.prune_items(&used);
        let mut maps = Vec::with_capacity(entries.len());
        for slot in &entries {
            maps.push(match slot {
                Some(pairs) => {
                    let mapped: Vec<(usize, usize)> = pairs
                        .iter()
                        .map(|pair| remap.get(pair).copied().unwrap_or(*pair))
                        .collect();
                    Some(DeltaSetIndexMap::build(&mapped)?)
                }
                None => None,
            });
        }
        Ok((maps, Some(bytes)))
    }

    pub fn simplify_regions(&self, threshold: f64) -> Result<(Vec<u8>, usize), SubsetError> {
        let Some(store) = self.read_store()? else {
            return Ok((self.raw.to_vec(), 0));
        };
        let (new_store, dropped) = store.simplify_regions(threshold)?;
        if dropped == 0 {
            return Ok((self.raw.to_vec(), 0));
        }
        let mut maps = Vec::with_capacity(self.map_offsets.len());
        for &offset in &self.map_offsets {
            if offset == 0 {
                maps.push(None);
            } else {
                let map = DeltaSetIndexMap::read(self.raw, offset as usize)?;
                maps.push(Some(DeltaSetIndexMap::build(&map.entries)?));
            }
        }
        Ok((self.rebuild(&maps, Some(&new_store)), dropped))
    }

    fn rebuild(&self, maps: &[Option<Vec<u8>>], store_bytes: Option<&[u8]>) -> Vec<u8> {
        let mut new_offsets = Vec::with_capacity(maps.len());
        let mut body = Vec::new();
        let mut pos = self.header_size;
        for bytes in maps {
            match bytes {
                Some(bytes) => {
                    new_offsets.push(pos as u32);
                    body.extend_from_slice(bytes);
                    pos += bytes.len();
                }
                None => new_offsets.push(0),
            }
        }
        let store_offset = if let Some(store_bytes) = store_bytes {
            let offset = pos as u32;
            body.extend_from_slice(store_bytes);
            offset
        } else {
            0
        };
        let mut out = Vec::new();
        push_u16(&mut out, self.major_version);
        push_u16(&mut out, self.minor_version);
        push_u32(&mut out, store_offset);
        for offset in new_offsets {
            push_u32(&mut out, offset);
        }
        out.extend_from_slice(&body);
        out
    }
}

fn valid_pair(store: &ItemVariationStore, pair: (usize, usize)) -> bool {
    let (outer, inner) = pair;
    store
        .item_data
        .get(outer)
        .is_some_and(|data| inner < data.item_count)
}
