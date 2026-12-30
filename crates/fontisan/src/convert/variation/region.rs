//! Variation regions in design space (`Variation::Conversion::Region` and
//! `RegionSet`): per-axis start/peak/finish, deduplicated by F2DOT14 identity.

use super::float::ruby_round;
use crate::sfnt::Cff2RegionAxis;
use std::collections::HashMap;

const SCALE: f64 = 16384.0;

pub(crate) type RegionKey = (Vec<i64>, Vec<i64>, Vec<i64>);

#[derive(Clone, Debug)]
pub(crate) struct Region {
    pub start: Vec<f64>,
    pub peak: Vec<f64>,
    pub finish: Vec<f64>,
}

impl Region {
    /// gvar tuple data: an explicit intermediate start/end tuple, or the
    /// implied triangle from the default instance to the peak.
    pub fn from_gvar(peak: &[f64], start: Option<&[f64]>, finish: Option<&[f64]>) -> Self {
        let peak_values: Vec<f64> = peak.to_vec();
        if let (Some(start), Some(finish)) = (start, finish) {
            Self {
                start: start.to_vec(),
                peak: peak_values,
                finish: finish.to_vec(),
            }
        } else {
            let start = peak_values
                .iter()
                .map(|v| if *v < 0.0 { *v } else { 0.0 })
                .collect();
            let finish = peak_values
                .iter()
                .map(|v| if *v > 0.0 { *v } else { 0.0 })
                .collect();
            Self {
                start,
                peak: peak_values,
                finish,
            }
        }
    }

    /// A CFF2 VarStore region (one axis triple per axis in fvar order).
    pub fn from_cff2(axes: &[Cff2RegionAxis]) -> Self {
        Self {
            start: axes.iter().map(|axis| axis.start).collect(),
            peak: axes.iter().map(|axis| axis.peak).collect(),
            finish: axes.iter().map(|axis| axis.end).collect(),
        }
    }

    pub fn axis_count(&self) -> usize {
        self.peak.len()
    }

    fn quantize(values: &[f64]) -> Vec<i64> {
        values
            .iter()
            .map(|value| ruby_round(*value * SCALE))
            .collect()
    }

    /// Quantized identity: coordinates rounded to F2DOT14 units.
    pub fn key(&self) -> RegionKey {
        (
            Self::quantize(&self.start),
            Self::quantize(&self.peak),
            Self::quantize(&self.finish),
        )
    }

    /// Whether the region is exactly the implied default triangle of its
    /// peak tuple (gvar can encode it without an intermediate tuple).
    pub fn implied(&self) -> bool {
        let implied_start: Vec<f64> = self
            .peak
            .iter()
            .map(|v| if *v < 0.0 { *v } else { 0.0 })
            .collect();
        let implied_finish: Vec<f64> = self
            .peak
            .iter()
            .map(|v| if *v > 0.0 { *v } else { 0.0 })
            .collect();
        Self::quantize(&self.start) == Self::quantize(&implied_start)
            && Self::quantize(&self.finish) == Self::quantize(&implied_finish)
    }

    /// Variation scalar (0.0..1.0) of this region at normalized
    /// coordinates (Ruby `Region#scalar`).
    #[allow(dead_code)]
    pub fn scalar(&self, coordinates: &[f64]) -> f64 {
        let mut scalar = 1.0f64;
        for (index, &peak) in self.peak.iter().enumerate() {
            if peak == 0.0 {
                continue;
            }
            let coord = coordinates.get(index).copied().unwrap_or(0.0);
            if coord == peak {
                continue;
            }
            let low = self.start[index];
            let high = self.finish[index];
            if low > peak || peak > high {
                return 0.0;
            }
            if low < 0.0 && high > 0.0 {
                return 0.0;
            }
            if coord < low || coord > high {
                return 0.0;
            }
            scalar *= if coord < peak {
                let denominator = peak - low;
                if denominator == 0.0 {
                    0.0
                } else {
                    (coord - low) / denominator
                }
            } else {
                let denominator = high - peak;
                if denominator == 0.0 {
                    0.0
                } else {
                    (high - coord) / denominator
                }
            };
            if scalar == 0.0 {
                return 0.0;
            }
        }
        scalar
    }

    /// Per-axis `(start, peak, finish)` triples.
    pub fn to_axis_triples(&self) -> Vec<(f64, f64, f64)> {
        (0..self.axis_count())
            .map(|i| (self.start[i], self.peak[i], self.finish[i]))
            .collect()
    }
}

/// Ordered, deduplicated collection of variation regions.
#[derive(Clone, Debug, Default)]
pub(crate) struct RegionSet {
    axis_count: usize,
    regions: Vec<Region>,
    index_by_key: HashMap<RegionKey, usize>,
}

impl RegionSet {
    pub fn new(axis_count: usize) -> Self {
        Self {
            axis_count,
            regions: Vec::new(),
            index_by_key: HashMap::new(),
        }
    }

    /// Build from a CFF2 VarStore region list (deduplicating by identity).
    pub fn from_cff2(cff2_regions: &[Vec<Cff2RegionAxis>]) -> Self {
        let regions: Vec<Region> = cff2_regions.iter().map(|a| Region::from_cff2(a)).collect();
        let axis_count = regions.first().map_or(0, Region::axis_count);
        let mut set = Self::new(axis_count);
        for region in regions {
            set.add(region);
        }
        set
    }

    /// Add a region if absent; returns its index.
    pub fn add(&mut self, region: Region) -> usize {
        let key = region.key();
        if let Some(&index) = self.index_by_key.get(&key) {
            return index;
        }
        let index = self.regions.len();
        self.regions.push(region);
        self.index_by_key.insert(key, index);
        index
    }

    pub fn axis_count(&self) -> usize {
        self.axis_count
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    pub fn get(&self, index: usize) -> Option<&Region> {
        self.regions.get(index)
    }

    pub fn size(&self) -> usize {
        self.regions.len()
    }
}
