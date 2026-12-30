//! `Variation::Subsetting::Cff2Table`: CFF2 glyph filtering, axis pruning and
//! region simplification (fontisan#534).

mod blend;
mod codec;
#[cfg(test)]
mod tests;

use blend::{BlendRewriter, RegionPlan};
use codec::{
    CffIndex, Dict, DictOp, DictValue, Operand, build_fd_select, build_header, build_index,
    encode_dict_int32, encode_integer, encode_operator, parse_dict, read_fd_select, read_header,
    read_index,
};

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::glyph_order::GlyphOrder;
use super::store::{ItemData, ItemVariationStore};
use super::{corrupted, push_u16, slice, slice_from, subsetting, u16_at};

const OP_CHARSTRINGS: DictOp = DictOp::One(17);
const OP_VSTORE: DictOp = DictOp::One(24);
const OP_FDARRAY: DictOp = DictOp::Two(36);
const OP_FDSELECT: DictOp = DictOp::Two(37);
const OP_PRIVATE: DictOp = DictOp::One(18);
const OP_SUBRS: DictOp = DictOp::One(19);
const MAX_TOPDICT_ITERATIONS: usize = 16;

#[derive(Clone, Debug)]
struct FdEntry {
    parsed: Dict,
    priv_size: Option<i64>,
    priv_bytes: Option<Vec<u8>>,
    subrs_rel: Option<i64>,
    subrs_data: Vec<Vec<u8>>,
    priv_blob: Option<Vec<u8>>,
}

pub(crate) struct Cff2Table<'a> {
    raw: &'a [u8],
    header_size: u8,
    top_dict_length: u16,
    top_dict: Dict,
    charstrings: Option<CffIndex>,
    gsubr: Option<CffIndex>,
    fdarray: Option<CffIndex>,
    fd_select: Option<Vec<u16>>,
    #[allow(dead_code)]
    fdselect_offset: Option<usize>,
    vstore_offset: Option<usize>,
}

type AxesRewrite = (Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<FdEntry>, Option<Vec<u8>>);

struct Filtered<'a> {
    charstrings_bytes: Vec<u8>,
    gsubr_bytes: Vec<u8>,
    fdselect_bytes: Option<Vec<u8>>,
    fdarray_entries: &'a [FdEntry],
    vstore_bytes: Option<Vec<u8>>,
}

struct Layout {
    top_dict_size: usize,
    gsubr_bytes: Vec<u8>,
    vstore_offset: Option<usize>,
    vstore_bytes: Option<Vec<u8>>,
    fdarray_offset: Option<usize>,
    fdarray_bytes: Option<Vec<u8>>,
    private_dict_offsets: Vec<usize>,
    private_dicts: Vec<Vec<u8>>,
    #[allow(dead_code)]
    fdselect_offset: Option<usize>,
    fdselect_bytes: Option<Vec<u8>>,
    charstrings_offset: usize,
    charstrings_bytes: Vec<u8>,
    top_dict_bytes: Vec<u8>,
    header_bytes: Vec<u8>,
}

fn wrap_init_error(e: SubsetError) -> SubsetError {
    if e.class.starts_with("Fontisan::") {
        e
    } else {
        corrupted("CFF2", e.message)
    }
}

fn dict_offset(dict: &Dict, op: DictOp) -> Result<Option<usize>, SubsetError> {
    match dict.get(op) {
        None => Ok(None),
        Some(value) => match value.is_scalar_int() {
            Some(v) => Ok(Some(v as usize)),
            None => {
                let kind = match value {
                    DictValue::Scalar(Operand::Real(_)) => "Float",
                    DictValue::Scalar(Operand::Int(_)) => "Integer",
                    DictValue::Array(_) => "Array",
                };
                Err(corrupted(
                    "CFF2",
                    format!("no implicit conversion of {kind} into Integer"),
                ))
            }
        },
    }
}

impl<'a> Cff2Table<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        let header = read_header(raw)?;
        let header_size = header.header_size;
        let top_dict_length = header.top_dict_length;
        let hsize = usize::from(header_size);
        let top_dict = if hsize > raw.len() || (hsize == raw.len() && top_dict_length > 0) {
            return Err(corrupted(
                "CFF2",
                "no implicit conversion of nil into String",
            ));
        } else {
            let end = (hsize + usize::from(top_dict_length)).min(raw.len());
            parse_dict(&raw[hsize..end]).map_err(wrap_init_error)?
        };

        let charstrings_offset = dict_offset(&top_dict, OP_CHARSTRINGS)?;
        let charstrings = match charstrings_offset {
            None => None,
            Some(offset) => Some(read_index(raw, offset)?),
        };
        let gsubr_offset = hsize + usize::from(top_dict_length);
        let gsubr = Some(read_index(raw, gsubr_offset)?);
        let fdarray_offset = dict_offset(&top_dict, OP_FDARRAY)?;
        let fdarray = match fdarray_offset {
            None => None,
            Some(offset) => Some(read_index(raw, offset)?),
        };
        let fdselect_offset = dict_offset(&top_dict, OP_FDSELECT)?;
        let vstore_offset = dict_offset(&top_dict, OP_VSTORE)?;
        let fd_select = if let (Some(fs_off), Some(cs)) = (fdselect_offset, &charstrings) {
            Some(read_fd_select(raw, fs_off, cs.count()).map_err(wrap_init_error)?)
        } else {
            None
        };
        Ok(Self {
            raw,
            header_size,
            top_dict_length,
            top_dict,
            charstrings,
            gsubr,
            fdarray,
            fd_select,
            fdselect_offset,
            vstore_offset,
        })
    }

    pub fn subset(
        &self,
        glyph_order: Option<&GlyphOrder>,
        axis_selection: Option<&AxisSelection>,
    ) -> Result<Vec<u8>, SubsetError> {
        let Some(charstrings_index) = &self.charstrings else {
            return Ok(self.raw.to_vec());
        };
        let identity_order = match glyph_order {
            None => true,
            Some(order) => order.identity_cover(charstrings_index.count()),
        };
        let identity_axes = match axis_selection {
            None => true,
            Some(selection) => selection.identity_axes(),
        };
        if identity_order && identity_axes {
            return Ok(self.raw.to_vec());
        }

        let mut entries = self.parse_source_fd_entries()?;
        let mut charstrings = charstrings_index.items.clone();
        let mut global_subrs = self
            .gsubr
            .as_ref()
            .map(|i| i.items.clone())
            .unwrap_or_default();
        let mut vstore_bytes = self.source_vstore_bytes()?;

        if !identity_axes {
            let selection = axis_selection.unwrap();
            let (cs, gs, new_entries, vbytes) =
                self.rewrite_for_axes(selection, &entries, &charstrings, &global_subrs)?;
            charstrings = cs;
            global_subrs = gs;
            entries = new_entries;
            vstore_bytes = vbytes;
        }

        let fdselect_bytes = self.build_fdselect(glyph_order)?;
        let charstrings = filter_charstrings(&charstrings, glyph_order);
        self.build_table(
            &charstrings,
            &global_subrs,
            &entries,
            fdselect_bytes.as_deref(),
            vstore_bytes.as_deref(),
        )
    }

    pub fn simplify_regions(&self, threshold: f64) -> Result<(Vec<u8>, usize), SubsetError> {
        if self.vstore_offset.is_none() || self.charstrings.is_none() {
            return Ok((self.raw.to_vec(), 0));
        }
        let vstore = self.source_vstore_bytes()?.unwrap_or_default();
        let length = usize::from(u16_at(&vstore, 0).unwrap_or(0));
        let store = ItemVariationStore::parse(slice(&vstore, 2, length))?;
        let mut representatives: Vec<Vec<[i16; 3]>> = Vec::new();
        let mut region_map: Vec<usize> = Vec::new();
        for region in &store.regions {
            let mut matched = None;
            for (i, rep) in representatives.iter().enumerate() {
                if ItemVariationStore::regions_similar(region, rep, threshold) {
                    matched = Some(i);
                    break;
                }
            }
            match matched {
                Some(i) => region_map.push(i),
                None => {
                    region_map.push(representatives.len());
                    representatives.push(region.clone());
                }
            }
        }
        let dropped = store.regions.len() - representatives.len();
        if dropped == 0 {
            return Ok((self.raw.to_vec(), 0));
        }
        let mut plans: Vec<RegionPlan> = Vec::new();
        let mut new_item_data: Vec<ItemData> = Vec::new();
        for data in &store.item_data {
            let merged = merge_region_data(data, &region_map)?;
            plans.push(RegionPlan {
                old_count: data.region_indices.len(),
                keep: Vec::new(),
                groups: Some(merged.groups),
            });
            new_item_data.push(ItemData {
                item_count: data.item_count,
                word_delta_count: merged.word_delta_count,
                region_indices: merged.order,
                delta_rows: merged.rows,
            });
        }
        let new_store =
            ItemVariationStore::build(&representatives, &new_item_data, Some(store.axis_count));
        if new_store.len() > 0xFFFF {
            return Err(subsetting(
                "CFF2 VarStore exceeds the 16-bit length field after simplification",
            ));
        }
        let entries = self.parse_source_fd_entries()?;
        let charstrings = self
            .charstrings
            .as_ref()
            .map(|c| c.items.clone())
            .unwrap_or_default();
        let global_subrs = self
            .gsubr
            .as_ref()
            .map(|i| i.items.clone())
            .unwrap_or_default();
        let local_subrs: Vec<Vec<Vec<u8>>> = entries.iter().map(|e| e.subrs_data.clone()).collect();
        let private_dicts: Vec<Option<Vec<u8>>> =
            entries.iter().map(|e| e.priv_bytes.clone()).collect();
        let result = BlendRewriter::new(
            &plans,
            &charstrings,
            self.fd_select.as_deref(),
            &global_subrs,
            &local_subrs,
            &private_dicts,
        )
        .rewrite()?;
        let updated_entries = rebuild_entries(entries, &result)?;
        let fdselect_bytes = self.build_fdselect(None)?;
        let mut new_vstore = Vec::new();
        push_u16(&mut new_vstore, new_store.len() as u16);
        new_vstore.extend_from_slice(&new_store);
        let bytes = self.build_table(
            &result.charstrings,
            &result.global_subrs,
            &updated_entries,
            fdselect_bytes.as_deref(),
            Some(&new_vstore),
        )?;
        Ok((bytes, dropped))
    }

    fn rewrite_for_axes(
        &self,
        selection: &AxisSelection,
        entries: &[FdEntry],
        charstrings: &[Vec<u8>],
        global_subrs: &[Vec<u8>],
    ) -> Result<AxesRewrite, SubsetError> {
        let (plans, pruned_vstore) = self.prune_vstore(selection)?;
        let local_subrs: Vec<Vec<Vec<u8>>> = entries.iter().map(|e| e.subrs_data.clone()).collect();
        let private_dicts: Vec<Option<Vec<u8>>> =
            entries.iter().map(|e| e.priv_bytes.clone()).collect();
        let result = BlendRewriter::new(
            &plans,
            charstrings,
            self.fd_select.as_deref(),
            global_subrs,
            &local_subrs,
            &private_dicts,
        )
        .rewrite()?;
        let fd_entries = rebuild_entries(entries.to_vec(), &result)?;
        Ok((
            result.charstrings,
            result.global_subrs,
            fd_entries,
            pruned_vstore,
        ))
    }

    fn prune_vstore(
        &self,
        selection: &AxisSelection,
    ) -> Result<(Vec<RegionPlan>, Option<Vec<u8>>), SubsetError> {
        if self.vstore_offset.is_none() {
            return Ok((Vec::new(), None));
        }
        let vstore = self.source_vstore_bytes()?.unwrap_or_default();
        let length = usize::from(u16_at(&vstore, 0).unwrap_or(0));
        let store = ItemVariationStore::parse(slice(&vstore, 2, length))?;
        let mut region_map: Vec<Option<usize>> = Vec::new();
        let mut new_regions: Vec<Vec<[i16; 3]>> = Vec::new();
        for region in &store.regions {
            match selection.project_region(region) {
                None => region_map.push(None),
                Some(projected) => {
                    region_map.push(Some(new_regions.len()));
                    new_regions.push(projected);
                }
            }
        }
        let plans: Vec<RegionPlan> = store
            .item_data
            .iter()
            .map(|data| {
                let mut keep = Vec::new();
                for (pos, &region_index) in data.region_indices.iter().enumerate() {
                    if region_map.get(region_index).copied().flatten().is_some() {
                        keep.push(pos);
                    }
                }
                RegionPlan {
                    old_count: data.region_indices.len(),
                    keep,
                    groups: None,
                }
            })
            .collect();
        let new_item_data: Vec<ItemData> = store
            .item_data
            .iter()
            .map(|data| data.prune_regions(&region_map))
            .collect();
        let pruned = ItemVariationStore::build(
            &new_regions,
            &new_item_data,
            Some(selection.new_axis_count()),
        );
        if pruned.len() > 0xFFFF {
            return Err(subsetting(
                "CFF2 VarStore exceeds the 16-bit length field after pruning",
            ));
        }
        let mut bytes = Vec::new();
        push_u16(&mut bytes, pruned.len() as u16);
        bytes.extend_from_slice(&pruned);
        Ok((plans, Some(bytes)))
    }

    fn source_vstore_bytes(&self) -> Result<Option<Vec<u8>>, SubsetError> {
        let Some(offset) = self.vstore_offset else {
            return Ok(None);
        };
        let Some(length) = u16_at(self.raw, offset) else {
            return Err(corrupted("CFF2", "VarStore length truncated"));
        };
        let bytes = slice(self.raw, offset, 2 + usize::from(length));
        if bytes.len() < 2 + usize::from(length) {
            return Err(corrupted("CFF2", "VarStore runs past the table"));
        }
        Ok(Some(bytes.to_vec()))
    }

    fn parse_source_fd_entries(&self) -> Result<Vec<FdEntry>, SubsetError> {
        let Some(fdarray) = &self.fdarray else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::with_capacity(fdarray.items.len());
        for fd_bytes in &fdarray.items {
            let parsed = parse_dict(fd_bytes)?;
            let priv_value = parsed.get(OP_PRIVATE).cloned();
            let mut entry = FdEntry {
                parsed,
                priv_size: None,
                priv_bytes: None,
                subrs_rel: None,
                subrs_data: Vec::new(),
                priv_blob: None,
            };
            let private = match &priv_value {
                Some(DictValue::Array(vals)) if vals.len() == 2 => Some((vals[0], vals[1])),
                _ => None,
            };
            if let Some((size_op, offset_op)) = private {
                let size = size_op.to_i();
                let offset = offset_op.to_i();
                let priv_bytes = ruby_priv_slice(self.raw, offset, size);
                entry.priv_size = Some(size);
                entry.priv_bytes = Some(priv_bytes.clone());
                let dict = parse_dict(&priv_bytes)?;
                let subrs_rel = match dict.get(OP_SUBRS) {
                    Some(DictValue::Scalar(Operand::Int(v))) => Some(*v),
                    _ => None,
                };
                if let Some(rel) = subrs_rel {
                    if rel < priv_bytes.len() as i64 {
                        return Err(subsetting(
                            "CFF2 Private DICT Subrs offset overlaps the Private DICT",
                        ));
                    }
                    let subrs_abs_i = offset.saturating_add(rel);
                    if subrs_abs_i < 0 {
                        return Err(SubsetError::new(
                            "Errno::EINVAL",
                            format!("Invalid argument @ io_fpointer - {subrs_abs_i}"),
                        ));
                    }
                    let subrs_abs = subrs_abs_i as usize;
                    let index = read_index(self.raw, subrs_abs)?;
                    entry.subrs_rel = Some(rel);
                    entry.subrs_data = index.items.clone();
                    let mut blob = priv_bytes.clone();
                    blob.resize(rel as usize, 0);
                    blob.extend_from_slice(slice(self.raw, subrs_abs, index.total_size));
                    entry.priv_blob = Some(blob);
                }
                if entry.priv_blob.is_none() {
                    entry.priv_blob = entry.priv_bytes.clone();
                }
            }
            entries.push(entry);
        }
        Ok(entries)
    }

    fn build_fdselect(
        &self,
        glyph_order: Option<&GlyphOrder>,
    ) -> Result<Option<Vec<u8>>, SubsetError> {
        let Some(fd_select) = &self.fd_select else {
            return Ok(None);
        };
        let assignments: Vec<u16> = match glyph_order {
            Some(order) => order
                .old_gids
                .iter()
                .map(|old_gid| match old_gid {
                    None => 0,
                    Some(old) => fd_select.get(*old as usize).copied().unwrap_or(0),
                })
                .collect(),
            None => fd_select.clone(),
        };
        Ok(Some(build_fd_select(&assignments)))
    }

    fn build_table(
        &self,
        charstrings: &[Vec<u8>],
        global_subrs: &[Vec<u8>],
        entries: &[FdEntry],
        fdselect_bytes: Option<&[u8]>,
        vstore_bytes: Option<&[u8]>,
    ) -> Result<Vec<u8>, SubsetError> {
        let filtered = Filtered {
            charstrings_bytes: build_index(charstrings),
            gsubr_bytes: build_index(global_subrs),
            fdselect_bytes: fdselect_bytes.map(|b| b.to_vec()),
            fdarray_entries: entries,
            vstore_bytes: vstore_bytes.map(|b| b.to_vec()),
        };
        let layout = self.converge_layout(&filtered);
        Ok(self.write_table(&layout))
    }

    fn converge_layout(&self, filtered: &Filtered) -> Layout {
        let mut top_dict_size = usize::from(self.top_dict_length);
        let fdarray_placeholder = if !filtered.fdarray_entries.is_empty() {
            Some(self.build_fdarray_bytes(
                filtered.fdarray_entries,
                &vec![0usize; filtered.fdarray_entries.len()],
            ))
        } else {
            None
        };
        let priv_blobs: Vec<Vec<u8>> = filtered
            .fdarray_entries
            .iter()
            .map(|e| e.priv_blob.clone().unwrap_or_default())
            .collect();
        let mut prev_size: Option<usize> = None;
        let mut layout_opt: Option<Layout> = None;
        for _ in 0..MAX_TOPDICT_ITERATIONS {
            let layout = self.layout_offsets(
                filtered,
                top_dict_size,
                fdarray_placeholder.as_deref(),
                &priv_blobs,
            );
            let new_size = self.build_top_dict_bytes(&layout).len();
            top_dict_size = new_size;
            if prev_size == Some(top_dict_size) {
                layout_opt = Some(layout);
                break;
            }
            prev_size = Some(top_dict_size);
            layout_opt = Some(layout);
        }
        let layout = layout_opt.unwrap_or_else(|| {
            self.layout_offsets(
                filtered,
                top_dict_size,
                fdarray_placeholder.as_deref(),
                &priv_blobs,
            )
        });
        self.finalize_layout(layout, top_dict_size, filtered)
    }

    fn layout_offsets(
        &self,
        filtered: &Filtered,
        top_dict_size: usize,
        fdarray_blobs: Option<&[u8]>,
        priv_blobs: &[Vec<u8>],
    ) -> Layout {
        let mut pos = usize::from(self.header_size) + top_dict_size;
        let gsubr_bytes = filtered.gsubr_bytes.clone();
        pos += gsubr_bytes.len();
        let mut vstore_offset = None;
        let mut vstore_bytes = None;
        if let Some(vb) = &filtered.vstore_bytes {
            vstore_offset = Some(pos);
            vstore_bytes = Some(vb.clone());
            pos += vb.len();
        }
        let mut fdarray_offset = None;
        let mut fdarray_bytes = None;
        let mut private_dict_offsets = Vec::new();
        let mut private_dicts = Vec::new();
        if let Some(blob) = fdarray_blobs {
            fdarray_offset = Some(pos);
            fdarray_bytes = Some(blob.to_vec());
            pos += blob.len();
            for priv_blob in priv_blobs {
                private_dict_offsets.push(pos);
                pos += priv_blob.len();
            }
            private_dicts = priv_blobs.to_vec();
        }
        let mut fdselect_offset = None;
        let mut fdselect_bytes = None;
        if let Some(fds) = &filtered.fdselect_bytes {
            fdselect_offset = Some(pos);
            fdselect_bytes = Some(fds.clone());
            pos += fds.len();
        }
        let charstrings_offset = pos;
        let charstrings_bytes = filtered.charstrings_bytes.clone();
        Layout {
            top_dict_size,
            gsubr_bytes,
            vstore_offset,
            vstore_bytes,
            fdarray_offset,
            fdarray_bytes,
            private_dict_offsets,
            private_dicts,
            fdselect_offset,
            fdselect_bytes,
            charstrings_offset,
            charstrings_bytes,
            top_dict_bytes: Vec::new(),
            header_bytes: Vec::new(),
        }
    }

    fn build_top_dict_bytes(&self, layout: &Layout) -> Vec<u8> {
        let mut td = self.top_dict.clone();
        td.set(
            OP_CHARSTRINGS,
            DictValue::Scalar(Operand::Int(layout.charstrings_offset as i64)),
        );
        if let Some(offset) = layout.vstore_offset {
            td.set(OP_VSTORE, DictValue::Scalar(Operand::Int(offset as i64)));
        }
        if let Some(offset) = layout.fdarray_offset {
            td.set(OP_FDARRAY, DictValue::Scalar(Operand::Int(offset as i64)));
        }
        if let Some(offset) = layout.fdselect_offset {
            td.set(OP_FDSELECT, DictValue::Scalar(Operand::Int(offset as i64)));
        }
        encode_dict(&td)
    }

    fn finalize_layout(
        &self,
        mut layout: Layout,
        top_dict_size: usize,
        filtered: &Filtered,
    ) -> Layout {
        layout.top_dict_bytes = self.build_top_dict_bytes(&layout);
        layout.header_bytes = build_header(top_dict_size as u16);
        layout.top_dict_size = top_dict_size;
        if !filtered.fdarray_entries.is_empty() {
            layout.fdarray_bytes = Some(
                self.build_fdarray_bytes(filtered.fdarray_entries, &layout.private_dict_offsets),
            );
        }
        layout
    }

    fn build_fdarray_bytes(&self, entries: &[FdEntry], priv_offsets: &[usize]) -> Vec<u8> {
        let mut items = Vec::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            let mut parsed = entry.parsed.clone();
            if let Some(size) = entry.priv_size {
                parsed.set(
                    OP_PRIVATE,
                    DictValue::Array(vec![
                        Operand::Int(size),
                        Operand::Int(priv_offsets.get(idx).copied().unwrap_or(0) as i64),
                    ]),
                );
            }
            items.push(encode_font_dict(&parsed));
        }
        build_index(&items)
    }

    fn write_table(&self, layout: &Layout) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&layout.header_bytes);
        out.extend_from_slice(&layout.top_dict_bytes);
        out.extend_from_slice(&layout.gsubr_bytes);
        if let Some(vb) = &layout.vstore_bytes {
            out.extend_from_slice(vb);
        }
        if let Some(fb) = &layout.fdarray_bytes {
            out.extend_from_slice(fb);
        }
        for pd in &layout.private_dicts {
            out.extend_from_slice(pd);
        }
        if let Some(fds) = &layout.fdselect_bytes {
            out.extend_from_slice(fds);
        }
        out.extend_from_slice(&layout.charstrings_bytes);
        out
    }
}

fn encode_dict(dict: &Dict) -> Vec<u8> {
    let mut out = Vec::new();
    for (operator, value) in dict.iter() {
        for operand in value.operands() {
            out.extend(encode_integer(operand.to_i()));
        }
        out.extend(encode_operator(*operator));
    }
    out
}

fn encode_font_dict(parsed: &Dict) -> Vec<u8> {
    let mut out = Vec::new();
    for (operator, value) in parsed.iter() {
        let values = value.operands();
        if *operator == OP_PRIVATE && values.len() == 2 {
            out.extend(encode_dict_int32(values[0].to_i()));
            out.extend(encode_dict_int32(values[1].to_i()));
        } else {
            for v in values {
                out.extend(encode_integer(v.to_i()));
            }
        }
        out.extend(encode_operator(*operator));
    }
    out
}

fn filter_charstrings(charstrings: &[Vec<u8>], glyph_order: Option<&GlyphOrder>) -> Vec<Vec<u8>> {
    let Some(order) = glyph_order else {
        return charstrings.to_vec();
    };
    order
        .old_gids
        .iter()
        .map(|old_gid| match old_gid {
            None => Vec::new(),
            Some(old) => charstrings.get(*old as usize).cloned().unwrap_or_default(),
        })
        .collect()
}

fn rebuild_entries(
    entries: Vec<FdEntry>,
    result: &blend::BlendResult,
) -> Result<Vec<FdEntry>, SubsetError> {
    let mut out = Vec::with_capacity(entries.len());
    for (fd_index, mut updated) in entries.into_iter().enumerate() {
        if let Some(Some(rewritten_priv)) = result.private_dicts.get(fd_index) {
            updated.priv_bytes = Some(rewritten_priv.clone());
            updated.priv_size = Some(rewritten_priv.len() as i64);
        }
        let subrs_data = result
            .local_subrs
            .get(fd_index)
            .cloned()
            .unwrap_or_default();
        updated.subrs_data = subrs_data.clone();
        let priv_bytes = updated.priv_bytes.clone().unwrap_or_default();
        let blob = build_private_blob(&mut updated, &priv_bytes, &subrs_data)?;
        updated.priv_blob = Some(blob);
        out.push(updated);
    }
    Ok(out)
}

fn build_private_blob(
    entry: &mut FdEntry,
    priv_bytes: &[u8],
    subrs_data: &[Vec<u8>],
) -> Result<Vec<u8>, SubsetError> {
    let Some(rel) = entry.subrs_rel else {
        return Ok(priv_bytes.to_vec());
    };
    if priv_bytes.len() as i64 > rel {
        return Err(subsetting(
            "Rewritten CFF2 Private DICT exceeds the Subrs offset",
        ));
    }
    let subrs_index = build_index(subrs_data);
    entry.priv_size = Some(priv_bytes.len() as i64);
    let mut out = priv_bytes.to_vec();
    out.resize(rel as usize, 0);
    out.extend_from_slice(&subrs_index);
    Ok(out)
}

struct MergedRegions {
    groups: Vec<Vec<usize>>,
    order: Vec<usize>,
    rows: Vec<Vec<i64>>,
    word_delta_count: u16,
}

fn merge_region_data(data: &ItemData, region_map: &[usize]) -> Result<MergedRegions, SubsetError> {
    let mut order: Vec<usize> = Vec::new();
    let mut positions: Vec<(usize, Vec<usize>)> = Vec::new();
    for (pos, &region_index) in data.region_indices.iter().enumerate() {
        let new_index = region_map.get(region_index).copied().unwrap_or(0);
        if let Some(slot) = positions.iter_mut().find(|p| p.0 == new_index) {
            slot.1.push(pos);
        } else {
            order.push(new_index);
            positions.push((new_index, vec![pos]));
        }
    }
    let groups: Vec<Vec<usize>> = order
        .iter()
        .map(|new_index| {
            positions
                .iter()
                .find(|p| p.0 == *new_index)
                .map(|p| p.1.clone())
                .unwrap_or_default()
        })
        .collect();
    let rows: Vec<Vec<i64>> = data
        .delta_rows
        .iter()
        .map(|row| {
            groups
                .iter()
                .map(|sources| {
                    sources
                        .iter()
                        .map(|&position| row.get(position).copied().unwrap_or(0))
                        .sum()
                })
                .collect()
        })
        .collect();
    let max_abs = rows
        .iter()
        .flat_map(|r| r.iter())
        .map(|v| v.abs())
        .max()
        .unwrap_or(0);
    let long_words = max_abs > 32767;
    if long_words && max_abs > 2_147_483_647 {
        return Err(subsetting("Merged CFF2 delta exceeds int32 range"));
    }
    let word_delta_count = (if long_words { 0x8000 } else { 0 }) | (groups.len() as u16);
    Ok(MergedRegions {
        groups,
        order,
        rows,
        word_delta_count,
    })
}

/// Ruby `byteslice(offset, size)` for the Private DICT operand pair.
fn ruby_priv_slice(raw: &[u8], offset: i64, size: i64) -> Vec<u8> {
    if size < 0 {
        return Vec::new();
    }
    let start = if offset < 0 {
        raw.len() as i64 + offset
    } else {
        offset
    };
    if start < 0 || start as usize >= raw.len() {
        if start == raw.len() as i64 && size == 0 {
            return Vec::new();
        }
        if start >= 0 && start as usize == raw.len() {
            return Vec::new();
        }
        return Vec::new();
    }
    let start = start as usize;
    let end = start.saturating_add(size as usize).min(raw.len());
    raw[start..end].to_vec()
}

#[allow(dead_code)]
fn _unused(d: &[u8], o: usize) -> &[u8] {
    slice_from(d, o)
}
