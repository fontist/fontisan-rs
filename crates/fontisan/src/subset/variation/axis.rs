//! `Variation::Subsetting::AxisSelection`: which design-space axes survive.

use super::super::SubsetError;
use super::fvar::FvarTable;

#[derive(Clone, Debug)]
pub(crate) struct AxisSelection {
    /// Source axis tags in fvar order (raw 4-byte tags).
    pub axis_tags: Vec<Vec<u8>>,
    pub old_axis_count: usize,
    /// Source axis indices in new-axis order.
    pub keep_indices: Vec<usize>,
    pub dropped_indices: Vec<usize>,
    remap: Vec<Option<usize>>,
}

impl AxisSelection {
    pub fn identity(axis_tags: Vec<Vec<u8>>) -> Self {
        let n = axis_tags.len();
        Self::new(axis_tags, (0..n).collect())
    }

    pub fn from_fvar(fvar_raw: &[u8], keep_tags: &[Vec<u8>]) -> Result<Self, SubsetError> {
        let tags = FvarTable::new(fvar_raw)?.axis_tags();
        let keep: Vec<usize> = tags
            .iter()
            .enumerate()
            .filter(|(_, t)| keep_tags.iter().any(|k| k == *t))
            .map(|(i, _)| i)
            .collect();
        Ok(Self::new(tags, keep))
    }

    pub fn new(axis_tags: Vec<Vec<u8>>, keep_indices: Vec<usize>) -> Self {
        let old_axis_count = axis_tags.len();
        let mut keep: Vec<usize> = keep_indices;
        keep.sort_unstable();
        keep.dedup();
        let mut remap = vec![None; old_axis_count];
        for (idx, &old) in keep.iter().enumerate() {
            if old < old_axis_count {
                remap[old] = Some(idx);
            }
        }
        let dropped_indices = (0..old_axis_count)
            .filter(|i| remap.get(*i).copied().flatten().is_none())
            .collect();
        Self {
            axis_tags,
            old_axis_count,
            keep_indices: keep,
            dropped_indices,
            remap,
        }
    }

    pub fn identity_axes(&self) -> bool {
        self.keep_indices.len() == self.old_axis_count
    }

    pub fn new_axis_count(&self) -> usize {
        self.keep_indices.len()
    }

    #[allow(dead_code)]
    pub fn keep(&self, old_index: usize) -> bool {
        self.remap.get(old_index).is_some_and(|r| r.is_some())
    }

    #[allow(dead_code)]
    pub fn remap_index(&self, old_index: usize) -> Option<usize> {
        self.remap.get(old_index).copied().flatten()
    }

    #[allow(dead_code)]
    pub fn kept_axis_tags(&self) -> Vec<Vec<u8>> {
        self.keep_indices
            .iter()
            .filter_map(|&i| self.axis_tags.get(i).cloned())
            .collect()
    }

    pub fn dropped_axis_tags(&self) -> Vec<Vec<u8>> {
        self.dropped_indices
            .iter()
            .filter_map(|&i| self.axis_tags.get(i).cloned())
            .collect()
    }

    pub fn project_vector(&self, vector: &[i16]) -> Vec<i16> {
        self.keep_indices
            .iter()
            .map(|&i| vector.get(i).copied().unwrap_or(0))
            .collect()
    }

    /// `project_peak`: drop a tuple that varies along a removed axis.
    pub fn project_peak(&self, peak: &[i16]) -> Option<Vec<i16>> {
        if self
            .dropped_indices
            .iter()
            .any(|&i| peak.get(i).copied().unwrap_or(0) != 0)
        {
            return None;
        }
        Some(self.project_vector(peak))
    }

    /// `project_region`: drop a region that varies along a removed axis.
    pub fn project_region(&self, region: &[[i16; 3]]) -> Option<Vec<[i16; 3]>> {
        if self
            .dropped_indices
            .iter()
            .any(|&i| region.get(i).is_some_and(|r| r[1] != 0))
        {
            return None;
        }
        Some(
            self.keep_indices
                .iter()
                .map(|&i| region.get(i).copied().unwrap_or([0, 0, 0]))
                .collect(),
        )
    }
}
