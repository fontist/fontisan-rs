//! IFT encoder: turns a font into an incremental font (the initial subset plus
//! `IFT ` patch map) and a set of Table Keyed patch files forming a patch
//! graph over a code point segmentation (§7).
//!
//! The graph is built over subset definitions: the base definition plus every
//! union of the requested segments (deduplicated by definition). Each edge
//! adds one segment not yet covered and its entry's subset definition is the
//! newly added code points. Nodes are subset through the existing `web`
//! profile (layout-aware), re-assembled with the node's `IFT ` table, and
//! Table Keyed patches are the table-level diffs between parent and child
//! (Brotli with the parent table as the shared LZ77 dictionary). Compatibility
//! IDs are derived deterministically from the font and the node definition.

use super::IftError;
use super::patch::TableKeyedPatch;
use super::patch_map::{
    CompatibilityId, IFT_TAG, PatchFormat, PatchMap, PatchMapEntry, SubsetDefinition,
};
use super::url_template::{EntryId, UrlTemplateBuilder, expand, validate as validate_template};
use crate::convert::{Tables, tables_of_lenient, write_font_alphabetical};
use crate::subset;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Default Brotli quality for the IFT encoder's patch streams. Lower than the
/// WOFF2 default (11) so encoding a large font's patch graph stays fast;
/// callers can request 0..=11.
pub const DEFAULT_IFT_BROTLI_QUALITY: u8 = 5;
/// Default cap on patch graph nodes (2^n for n independent segments).
pub const DEFAULT_IFT_MAX_NODES: usize = 64;

/// Options for [`encode`].
#[derive(Clone, Debug)]
pub struct IftEncodeOptions {
    /// Subset profile passed to the subsetter (default `"web"`, layout-aware).
    pub subset_profile: String,
    /// Brotli quality 0..=11 for the Table Keyed streams.
    pub brotli_quality: u8,
    /// Raw URL template bytes. `None` uses `ift/<id32>.ift_tk`.
    pub url_template: Option<Vec<u8>>,
    /// Maximum patch graph nodes before the encoder gives up.
    pub max_nodes: usize,
    /// Patch format emitted for every entry. Only the Table Keyed formats
    /// (full or partial invalidation) are produced by this encoder.
    pub patch_format: PatchFormat,
    /// Seed for the deterministic compatibility ID derivation; `None` derives
    /// it from the font bytes.
    pub compatibility_seed: Option<[u8; 16]>,
}

impl Default for IftEncodeOptions {
    fn default() -> Self {
        Self {
            subset_profile: "web".to_string(),
            brotli_quality: DEFAULT_IFT_BROTLI_QUALITY,
            url_template: None,
            max_nodes: DEFAULT_IFT_MAX_NODES,
            patch_format: PatchFormat::TableKeyedPartial,
            compatibility_seed: None,
        }
    }
}

/// One patch file produced by [`encode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IftPatchFile {
    /// Expanded patch URL (what the patch map entry lists).
    pub url: String,
    /// Numeric ID used to expand the URL template.
    pub id: EntryId,
    /// Patch format of this file.
    pub format: PatchFormat,
    /// Compatibility ID the patch header carries (the source node's table).
    pub compatibility_id: CompatibilityId,
    /// The encoded Table Keyed patch bytes.
    pub bytes: Vec<u8>,
    /// Code points this entry's subset definition names (the added coverage).
    pub subset_definition: SubsetDefinition,
    /// Full subset definition of the font the patch applies to.
    pub source_definition: SubsetDefinition,
    /// Full subset definition of the font produced by applying the patch.
    pub target_definition: SubsetDefinition,
}

/// Result of [`encode`]: the initial incremental font and every patch file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IftEncoding {
    pub initial_font: Vec<u8>,
    pub initial_definition: SubsetDefinition,
    pub compatibility_id: CompatibilityId,
    pub patches: Vec<IftPatchFile>,
}

struct Edge {
    coverage: BTreeSet<u32>,
    child: usize,
    id: u32,
    url: String,
}

struct Node {
    definition: BTreeSet<u32>,
    edges: Vec<Edge>,
}

fn subset_error(e: subset::SubsetError) -> IftError {
    IftError {
        class: e.class,
        message: e.message,
    }
}

fn derive_compat_id(seed: &[u8; 16], node: usize, definition: &BTreeSet<u32>) -> CompatibilityId {
    let mut h = Sha256::new();
    h.update(seed);
    h.update(b"fontisan-ift-node");
    h.update((node as u64).to_be_bytes());
    for cp in definition {
        h.update(cp.to_be_bytes());
    }
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    CompatibilityId(out)
}

fn glyph_ids_for_definition(sfnt: &[u8], definition: &BTreeSet<u32>) -> Result<Vec<u32>, IftError> {
    if definition.is_empty() {
        return Ok(vec![0]);
    }
    let points: Vec<u32> = definition.iter().copied().collect();
    subset::glyph_ids_for(sfnt, &points, "font").map_err(subset_error)
}

/// Encode `font_bytes` as an incremental font: `base_codepoints` form the
/// initial subset and each entry of `segments` is a patch segment.
pub fn encode(
    font_bytes: &[u8],
    base_codepoints: &[u32],
    segments: &[Vec<u32>],
    options: &IftEncodeOptions,
) -> Result<IftEncoding, IftError> {
    if options.brotli_quality > 11 {
        return Err(IftError::arg(format!(
            "IFT encode: brotli_quality {} is outside 0..=11",
            options.brotli_quality
        )));
    }
    if options.max_nodes == 0 {
        return Err(IftError::arg("IFT encode: max_nodes must be at least 1"));
    }
    if options.patch_format == PatchFormat::GlyphKeyed {
        return Err(IftError::arg(
            "IFT encode: glyph keyed patch encoding is not supported; use a table keyed format",
        ));
    }
    if segments.iter().any(|s| s.is_empty()) {
        return Err(IftError::arg(
            "IFT encode: every segment must contain at least one code point",
        ));
    }
    for cp in base_codepoints
        .iter()
        .chain(segments.iter().flatten())
        .copied()
    {
        if cp > 0x10_FFFF {
            return Err(IftError::arg(format!(
                "IFT encode: {cp:#x} is not a Unicode code point"
            )));
        }
    }

    let font = super::full_font(font_bytes)?;
    let sfnt = font.to_sfnt_bytes();
    let (_version, full_tables) = tables_of_lenient(&sfnt)
        .map_err(|e| IftError::invalid(format!("IFT encode: {}", e.message)))?;
    if full_tables
        .iter()
        .any(|(t, _)| t == b"CFF " || t == b"CFF2")
    {
        return Err(IftError::arg(
            "IFT encode: CFF/CFF2 fonts are not supported yet: §5.2 requires the CharStrings INDEX to be the last table element and the subsetter emits trailing Private DICT blocks",
        ));
    }

    let template = match &options.url_template {
        Some(t) => t.clone(),
        None => UrlTemplateBuilder::new()
            .literal("ift/")
            .map_err(|e| IftError::arg(e.message))?
            .id32()
            .literal(".ift_tk")
            .map_err(|e| IftError::arg(e.message))?
            .build(),
    };
    validate_template(&template).map_err(|e| IftError::arg(e.message))?;

    let base_set: BTreeSet<u32> = base_codepoints.iter().copied().collect();
    let segment_sets: Vec<BTreeSet<u32>> = segments
        .iter()
        .map(|s| s.iter().copied().collect())
        .collect();

    // Build the patch graph over distinct subset definitions.
    let mut nodes: Vec<Node> = vec![Node {
        definition: base_set.clone(),
        edges: Vec::new(),
    }];
    let mut by_definition: BTreeMap<BTreeSet<u32>, usize> = BTreeMap::new();
    by_definition.insert(base_set.clone(), 0);
    let mut queue: VecDeque<usize> = VecDeque::from([0usize]);
    while let Some(ni) = queue.pop_front() {
        let definition = nodes[ni].definition.clone();
        let mut edges: Vec<Edge> = Vec::new();
        let mut seen_children: BTreeSet<usize> = BTreeSet::new();
        for segment in &segment_sets {
            let next: BTreeSet<u32> = definition.union(segment).copied().collect();
            if next.len() == definition.len() {
                continue;
            }
            let coverage: BTreeSet<u32> = segment.difference(&definition).copied().collect();
            if coverage.is_empty() {
                continue;
            }
            let child = match by_definition.get(&next) {
                Some(&child) => child,
                None => {
                    if nodes.len() >= options.max_nodes {
                        return Err(IftError::arg(format!(
                            "IFT encode: the patch graph exceeds max_nodes ({}); use fewer segments or raise max_nodes",
                            options.max_nodes
                        )));
                    }
                    let child = nodes.len();
                    nodes.push(Node {
                        definition: next.clone(),
                        edges: Vec::new(),
                    });
                    by_definition.insert(next, child);
                    queue.push_back(child);
                    child
                }
            };
            if seen_children.insert(child) {
                edges.push(Edge {
                    coverage,
                    child,
                    id: 0,
                    url: String::new(),
                });
            }
        }
        nodes[ni].edges = edges;
    }

    // Deterministic compatibility IDs and patch IDs/URLs.
    let seed = options.compatibility_seed.unwrap_or_else(|| {
        let digest = Sha256::digest(&sfnt);
        let mut out = [0u8; 16];
        out.copy_from_slice(&digest[..16]);
        out
    });
    let mut used_cids: BTreeSet<[u8; 16]> = BTreeSet::new();
    let mut cids: Vec<CompatibilityId> = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let mut salt = 0u64;
        let cid = loop {
            let candidate = derive_compat_id(&seed, i, &node.definition);
            if used_cids.insert(candidate.0) {
                break candidate;
            }
            salt += 1;
            let mut h = Sha256::new();
            h.update(candidate.0);
            h.update(salt.to_be_bytes());
            let d = h.finalize();
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(&d[..16]);
            if used_cids.insert(bytes) {
                break CompatibilityId(bytes);
            }
        };
        cids.push(cid);
    }
    let mut next_patch_id: u32 = 1;
    let mut used_urls: BTreeSet<String> = BTreeSet::new();
    for node in &mut nodes {
        for edge in &mut node.edges {
            let id = next_patch_id;
            next_patch_id = next_patch_id
                .checked_add(1)
                .ok_or_else(|| IftError::arg("IFT encode: patch ID overflow"))?;
            let url =
                expand(&template, &EntryId::Numeric(id)).map_err(|e| IftError::arg(e.message))?;
            if !used_urls.insert(url.clone()) {
                return Err(IftError::arg(format!(
                    "IFT encode: the URL template produces duplicate URLs ({url}); numeric IDs need a template with an ID substitution"
                )));
            }
            edge.id = id;
            edge.url = url;
        }
    }

    // Build every node's subset font in descending definition size, so child
    // fonts exist before their parents' patches are encoded.
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by(|&a, &b| {
        nodes[b]
            .definition
            .len()
            .cmp(&nodes[a].definition.len())
            .then(a.cmp(&b))
    });
    let mut node_fonts: Vec<Vec<u8>> = vec![Vec::new(); nodes.len()];
    let mut node_tables: Vec<Tables> = vec![Vec::new(); nodes.len()];
    for ni in order {
        let node = &nodes[ni];
        let gids = glyph_ids_for_definition(&sfnt, &node.definition)?;
        let subset_bytes = subset::subset_with_layout(&sfnt, &gids, &options.subset_profile, true)
            .map_err(subset_error)?;
        let (version, mut tables) = tables_of_lenient(&subset_bytes)
            .map_err(|e| IftError::invalid(format!("IFT encode: subset output: {}", e.message)))?;
        tables.retain(|(t, _)| t != &IFT_TAG && t != b"IFTX");
        let mut entries = Vec::with_capacity(node.edges.len());
        for edge in &node.edges {
            entries.push(PatchMapEntry::single(
                SubsetDefinition::with_codepoints(edge.coverage.iter().copied()),
                EntryId::Numeric(edge.id),
                options.patch_format,
                &template,
            )?);
        }
        let map = PatchMap {
            tag: IFT_TAG,
            format: 2,
            flags: 0,
            compatibility_id: cids[ni],
            default_patch_format: options.patch_format,
            url_template: template.clone(),
            cff_charstrings_offset: None,
            cff2_charstrings_offset: None,
            entries,
        };
        tables.push((IFT_TAG, map.encode()?));
        let node_font = write_font_alphabetical(&tables, version);
        node_fonts[ni] = node_font;
        node_tables[ni] = tables;
    }

    // Encode the Table Keyed patches for every edge.
    let mut patches = Vec::new();
    for (ni, node) in nodes.iter().enumerate() {
        for edge in &node.edges {
            let patch = TableKeyedPatch::diff(
                cids[ni],
                &node_tables[ni],
                &node_tables[edge.child],
                options.brotli_quality,
            )?;
            patches.push(IftPatchFile {
                url: edge.url.clone(),
                id: EntryId::Numeric(edge.id),
                format: options.patch_format,
                compatibility_id: cids[ni],
                bytes: patch.encode()?,
                subset_definition: SubsetDefinition::with_codepoints(edge.coverage.iter().copied()),
                source_definition: SubsetDefinition::with_codepoints(
                    node.definition.iter().copied(),
                ),
                target_definition: SubsetDefinition::with_codepoints(
                    nodes[edge.child].definition.iter().copied(),
                ),
            });
        }
    }

    Ok(IftEncoding {
        initial_font: node_fonts.remove(0),
        initial_definition: SubsetDefinition::with_codepoints(base_codepoints.iter().copied()),
        compatibility_id: cids[0],
        patches,
    })
}
