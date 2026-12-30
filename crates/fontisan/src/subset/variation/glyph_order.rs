//! `Variation::Subsetting::GlyphOrder`: new GID -> source GID.

use super::super::Mapping;

#[derive(Clone, Debug)]
pub(crate) struct GlyphOrder {
    /// Old GID for each new GID (`None` = retained-GID hole).
    pub old_gids: Vec<Option<u32>>,
    #[allow(dead_code)]
    pub retained_old_ids: Vec<u32>,
}

impl GlyphOrder {
    pub fn from_mapping(mapping: &Mapping) -> Self {
        Self::new(mapping.old_ids.iter().map(|&g| Some(g)).collect())
    }

    #[allow(dead_code)]
    pub fn identity(glyph_count: usize) -> Self {
        Self::new((0..glyph_count).map(|i| Some(i as u32)).collect())
    }

    pub fn new(old_gids: Vec<Option<u32>>) -> Self {
        let retained_old_ids = old_gids.iter().filter_map(|g| *g).collect();
        Self {
            old_gids,
            retained_old_ids,
        }
    }

    pub fn size(&self) -> usize {
        self.old_gids.len()
    }

    pub fn identity_order(&self) -> bool {
        self.old_gids
            .iter()
            .enumerate()
            .all(|(new_gid, old)| old.is_none_or(|o| o as usize == new_gid))
    }

    pub fn identity_cover(&self, glyph_count: usize) -> bool {
        self.old_gids.len() == glyph_count
            && self
                .old_gids
                .iter()
                .enumerate()
                .all(|(new_gid, old)| *old == Some(new_gid as u32))
    }
}
