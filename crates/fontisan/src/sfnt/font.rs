use super::cmap::Cmap;
use super::cursor::Cursor;
use super::error::{Error, ErrorClass};
use super::tables::{Head, Hhea, Maxp, Name, Os2, Post};
use std::borrow::Cow;
use std::collections::HashMap;

const UNKNOWN_FORMAT: &str =
    "Unknown font format. Expected TTF, OTF, TTC, OTC, WOFF, WOFF2, PFB, or PFA file.";

/// Tables the `metadata` loading mode makes available (Ruby `LoadingModes`).
pub const METADATA_TABLES: [&str; 6] = ["name", "head", "hhea", "maxp", "OS/2", "post"];

/// Ruby `FONTISAN_MODE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoadingMode {
    Metadata,
    #[default]
    Full,
}

impl LoadingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Full => "full",
        }
    }
    fn allows(self, tag: &str) -> bool {
        // The 5th edition's uppercase MAXP/HHEA stand in for maxp/hhea, which
        // are metadata tables.
        self == Self::Full || METADATA_TABLES.contains(&tag) || matches!(tag, "MAXP" | "HHEA")
    }
}

/// Ruby `FontLoader.load(path, mode:, lazy:)`. Defaults match Ruby's: full, eager.
///
/// `lazy` changes WHEN Ruby reads table bytes, not what a caller sees, except
/// in two degenerate cases reproduced here: duplicate tags (lazy reads the
/// first entry, eager the last) and the metadata batch read, which only
/// happens eagerly. Collections are always loaded eagerly, as in Ruby.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub mode: LoadingMode,
    pub lazy: bool,
}

/// On-disk format by magic bytes (`FontLoader.detect_format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Ttf,
    Otf,
    Ttc,
    Otc,
    Woff,
    Woff2,
    Woff2Collection,
    Dfont,
    Pfa,
    Pfb,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ttf => "ttf",
            Self::Otf => "otf",
            Self::Ttc => "ttc",
            Self::Otc => "otc",
            Self::Woff => "woff",
            Self::Woff2 => "woff2",
            Self::Woff2Collection => "woff2_collection",
            Self::Dfont => "dfont",
            Self::Pfa => "pfa",
            Self::Pfb => "pfb",
        }
    }
    /// Ruby class a loaded font of this format has (`Fontisan::TrueTypeFont`...).
    pub fn ruby_class(self) -> &'static str {
        match self {
            Self::Ttf | Self::Ttc => "Fontisan::TrueTypeFont",
            Self::Otf | Self::Otc => "Fontisan::OpenTypeFont",
            Self::Woff => "Fontisan::WoffFont",
            Self::Woff2 | Self::Woff2Collection => "Fontisan::Woff2Font",
            Self::Dfont => "Fontisan::TrueTypeFont",
            Self::Pfa | Self::Pfb => "Fontisan::Type1Font",
        }
    }
    fn font_type(self) -> &'static str {
        match self {
            Self::Otf | Self::Otc => "OpenTypeFont",
            _ => "TrueTypeFont",
        }
    }
    pub fn is_collection(self) -> bool {
        matches!(
            self,
            Self::Ttc | Self::Otc | Self::Woff2Collection | Self::Dfont
        )
    }
}

fn sfnt_kind(sig: &[u8]) -> Option<Format> {
    match sig {
        [0, 1, 0, 0] | b"true" => Some(Format::Ttf),
        b"OTTO" => Some(Format::Otf),
        _ => None,
    }
}

/// Offsets of a `ttcf` header's fonts and its flavour (`otc` if any member is
/// CFF); `None` where Ruby's `scan_collection` returns nil (truncated header,
/// offset past EOF, unrecognised member magic).
fn scan_collection(b: &[u8]) -> Option<(Vec<u32>, Format)> {
    let mut c = Cursor::new(b, 4);
    c.u16().ok()?;
    c.u16().ok()?;
    let n = c.u32().ok()?;
    let mut offs = Vec::new();
    for _ in 0..n {
        offs.push(c.u32().ok()?);
    }
    let mut otf = false;
    for &o in &offs {
        let sig = b.get(o as usize..(o as usize).checked_add(4)?)?;
        if sfnt_kind(sig)? == Format::Otf {
            otf = true;
        }
    }
    Some((offs, if otf { Format::Otc } else { Format::Ttc }))
}

/// Content-based format detection, as Ruby's `FontLoader.detect`.
pub fn detect_format(b: &[u8]) -> Option<Format> {
    let head = b.get(..4);
    let found = match head {
        Some(b"ttcf") => scan_collection(b).map(|(_, f)| f),
        Some(b"wOFF") => Some(Format::Woff),
        Some(b"wOF2") => Some(if b.get(4..8) == Some(b"ttcf") {
            Format::Woff2Collection
        } else {
            Format::Woff2
        }),
        // Ruby: the dfont magic plus the structural check (`dfont?`) —
        // a 12-byte file with the magic is NOT a dfont.
        Some([0, 0, 1, 0]) if crate::dfont::is_dfont(b) => Some(Format::Dfont),
        Some(sig) => sfnt_kind(sig),
        None => None,
    };
    if found.is_some() {
        return found;
    }
    if b.len() >= 2 && matches!(u16::from_be_bytes([b[0], b[1]]), 0x8001 | 0x8002) {
        return Some(Format::Pfb);
    }
    // Ruby probes only the first 100 bytes for the Type 1 header.
    let probe = &b[..b.len().min(100)];
    let stripped = probe
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .map_or(&probe[probe.len()..], |i| &probe[i..]);
    (stripped.starts_with(b"%!PS-AdobeFont-1.0")
        || stripped.starts_with(b"%!PS-Adobe-3.0 Resource-Font"))
    .then_some(Format::Pfa)
}

/// Number of faces in a file: the member count of a collection, else 1.
/// `None` when the format is not recognised.
pub fn face_count(b: &[u8]) -> Option<usize> {
    match detect_format(b)? {
        Format::Ttc | Format::Otc => scan_collection(b).map(|(o, _)| o.len()),
        Format::Dfont => crate::dfont::resources(b).map(|r| r.len()).ok(),
        // An out-of-range index makes the view report the member count.
        Format::Woff2Collection => super::woff2_view::collection(b, usize::MAX)
            .ok()
            .and_then(|r| r.err()),
        _ => Some(1),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableEntry {
    pub tag: [u8; 4],
    pub checksum: u32,
    pub offset: u32,
    pub length: u32,
}

impl TableEntry {
    pub fn tag_str(&self) -> String {
        String::from_utf8_lossy(&self.tag).into_owned()
    }

    /// `self.tag_str() == tag` without allocating: ASCII tags (all real ones)
    /// compare bytewise; anything else takes the lossy-decoding path.
    pub fn tag_is(&self, tag: &str) -> bool {
        if self.tag.is_ascii() {
            self.tag == *tag.as_bytes()
        } else {
            self.tag_str() == tag
        }
    }
}

/// One entry of [`Font::table_summaries`]: the facade's table digest row minus
/// the hash (hash `Font::table_data` yourself).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSummary {
    pub tag: String,
    /// Bytes Ruby holds for the table; `None` when absent past EOF or gated out by the mode.
    pub length: Option<usize>,
    /// Parse failure class. Only the 1c tables are parsed here; every other table is `None`.
    pub error: Option<ErrorClass>,
}

type Range = Option<(usize, usize)>;

/// A parsed sfnt face over borrowed bytes (a single font or one member of a
/// collection). `bytes` may be a WOFF decoder's output (card 1e).
pub struct Font<'a> {
    /// Borrowed for sfnt input; owned when WOFF/WOFF2 input was decoded.
    bytes: Cow<'a, [u8]>,
    format: Format,
    /// Face index within the font file (`font_index` as loaded; 0 for plain fonts).
    face_index: usize,
    options: Options,
    pub sfnt_version: u32,
    /// Offset of this face's table directory in `bytes` (0 for a single sfnt,
    /// WOFF/WOFF2 decoded output or dfont face; the member offset for TTC/Otc).
    directory_offset: usize,
    /// numTables, searchRange, entrySelector, rangeShift as the directory stores them.
    directory_fields: [u16; 4],
    entries: Vec<TableEntry>,
    /// Decoded tag -> index of the FIRST entry carrying it (what a linear
    /// `find` returns); keeps per-tag lookups O(1) on directories with
    /// thousands of entries.
    first_by_tag: HashMap<String, usize>,
    /// Eagerly read table bytes by tag (last entry wins). Empty when lazy.
    eager: HashMap<[u8; 4], Range>,
    /// The `Woff2Header` of a single-font WOFF2 (Ruby's `Woff2Font`); `None` for
    /// every other source, including WOFF2 collection members (plain sfnt fonts there).
    woff2_header: Option<super::Woff2Header>,
}

impl<'a> Font<'a> {
    /// The WOFF2 header of a single-font WOFF2 source.
    pub fn woff2_header(&self) -> Option<&super::Woff2Header> {
        self.woff2_header.as_ref()
    }

    /// Face 0, `full` mode, eager: the entry point for already-decoded sfnt bytes.
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, Error> {
        Self::load(bytes, 0, Options::default())
    }

    /// `FontLoader.load(path, font_index:, mode:, lazy:)` over in-memory bytes.
    pub fn load(bytes: &'a [u8], font_index: usize, options: Options) -> Result<Self, Error> {
        let format = detect_format(bytes)
            .ok_or_else(|| Error::new(ErrorClass::InvalidFont, UNKNOWN_FORMAT))?;
        match format {
            Format::Ttf | Format::Otf => {
                let mut f = Self::read_directory(bytes, 0, 0, format, options)
                    .map_err(|e| e.wrap_load(format.font_type()))?;
                f.read_table_data(options.lazy)?;
                Ok(f)
            }
            Format::Ttc | Format::Otc => {
                let (offs, _) = scan_collection(bytes).expect("detected as a collection");
                if font_index >= offs.len() {
                    return Err(Error::new(
                        ErrorClass::InvalidFont,
                        format!(
                            "Font index {font_index} out of range (collection has {} fonts)",
                            offs.len()
                        ),
                    ));
                }
                // Ruby's collection path neither wraps errors nor honours `lazy`.
                let mut f = Self::read_directory(
                    bytes,
                    offs[font_index] as usize,
                    font_index,
                    format,
                    options,
                )?;
                f.read_table_data(false)?;
                Ok(f)
            }
            Format::Dfont => {
                // Ruby's dfont collection path reads the member eagerly and
                // never wraps its errors, like the TTC path. Unlike TTC
                // members, a dfont face's table offsets are relative to the
                // member, so it reads from its own slice.
                let (at, len) = crate::dfont::member(bytes, font_index)?;
                let end = (at + len).min(bytes.len());
                let face = &bytes[at.min(end)..end];
                let mut f = Self::read_directory(face, 0, font_index, format, options)?;
                f.read_table_data(false)?;
                Ok(f)
            }
            Format::Woff | Format::Woff2 | Format::Woff2Collection => {
                Self::load_woff(bytes, format, font_index, options)
            }
            // Type 1 (fontisan#192 gap 4): the loader parses a PFB's segments
            // (or accepts any detected PFA) into a Type 1 object, and the ops
            // map that sentinel to Ruby's measured post-parse surfaces. A
            // segment-walk failure is the parser's own surface.
            Format::Pfb => {
                crate::t1::parse_pfb(bytes)?;
                Err(crate::t1::parsed())
            }
            Format::Pfa => Err(crate::t1::parsed()),
            // Every Format variant is matched above; Type 1 is the sentinel
            // path (fontisan#192 gap 4) and dfont/WOFF pre-date it.
        }
    }

    /// WOFF, WOFF2 and WOFF2 collections: decode with the 1e decoders, then read
    /// the decoded sfnt (or one member of the decoded `ttcf`) like any other.
    fn load_woff(
        bytes: &[u8],
        format: Format,
        font_index: usize,
        options: Options,
    ) -> Result<Self, Error> {
        let decoded = match format {
            Format::Woff => crate::woff::decode_woff(bytes)
                .map_err(|e| Error::new(ErrorClass::InvalidFont, e.to_string()))?,
            Format::Woff2 => super::woff2_view::single(bytes)?,
            _ => match super::woff2_view::collection(bytes, font_index)? {
                Ok(face) => face,
                Err(count) => {
                    return Err(Error::new(
                        ErrorClass::InvalidFont,
                        format!(
                            "Font index {font_index} out of range (collection has {count} fonts)"
                        ),
                    ));
                }
            },
        };
        let mut f = Self::read_directory(Cow::Owned(decoded), 0, font_index, format, options)?;
        if format == Format::Woff2 {
            f.woff2_header = Some(super::Woff2Header::parse(bytes)?);
        }
        f.read_table_data(options.lazy && !format.is_collection())?;
        Ok(f)
    }

    fn read_directory(
        bytes: impl Into<Cow<'a, [u8]>>,
        at: usize,
        face_index: usize,
        format: Format,
        options: Options,
    ) -> Result<Self, Error> {
        let bytes = bytes.into();
        let mut c = Cursor::new(&bytes, at);
        let sfnt_version = c.u32()?;
        let num_tables = c.u16()?;
        let search_range = c.u16()?;
        let entry_selector = c.u16()?;
        let range_shift = c.u16()?;
        let mut entries = Vec::with_capacity((num_tables as usize).min(bytes.len() / 16));
        for _ in 0..num_tables {
            let tag: [u8; 4] = c.bytes(4)?.try_into().unwrap();
            entries.push(TableEntry {
                tag,
                checksum: c.u32()?,
                offset: c.u32()?,
                length: c.u32()?,
            });
        }
        let mut first_by_tag = HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            first_by_tag.entry(e.tag_str()).or_insert(i);
        }
        Ok(Self {
            bytes,
            format,
            face_index,
            options,
            sfnt_version,
            directory_offset: at,
            directory_fields: [num_tables, search_range, entry_selector, range_shift],
            entries,
            first_by_tag,
            eager: HashMap::new(),
            woff2_header: None,
        })
    }

    /// Ruby's `io.seek(off); io.read(len)`.
    fn read_at(&self, off: usize, len: usize) -> Range {
        if len == 0 {
            Some((off.min(self.bytes.len()), 0))
        } else if off >= self.bytes.len() {
            None
        } else {
            Some((off, len.min(self.bytes.len() - off)))
        }
    }

    fn read_table_data(&mut self, lazy: bool) -> Result<(), Error> {
        if lazy {
            return Ok(());
        }
        if self.gating_mode() == LoadingMode::Full {
            for e in &self.entries {
                let r = self.read_at(e.offset as usize, e.length as usize);
                self.eager.insert(e.tag, r);
            }
            return Ok(());
        }
        // metadata: Ruby's page-aware batched read (8 KiB gap threshold).
        let mut ents: Vec<TableEntry> = self
            .entries
            .iter()
            .copied()
            .filter(|e| {
                METADATA_TABLES.iter().any(|t| e.tag_is(t)) || e.tag_is("MAXP") || e.tag_is("HHEA")
            })
            .collect();
        ents.sort_by_key(|e| e.offset);
        let mut i = 0;
        while i < ents.len() {
            let start = ents[i];
            let mut end = start;
            let mut batch = vec![start];
            let mut j = i + 1;
            while j < ents.len() {
                let gap = ents[j].offset as i64 - (end.offset as i64 + end.length as i64);
                if gap > 8192 {
                    break;
                }
                end = ents[j];
                batch.push(ents[j]);
                j += 1;
            }
            if batch.len() == 1 {
                let r = self.read_at(start.offset as usize, start.length as usize);
                self.eager.insert(start.tag, r);
            } else {
                let blen = (end.offset as usize + end.length as usize)
                    .saturating_sub(start.offset as usize);
                let Some((bo, bl)) = self.read_at(start.offset as usize, blen) else {
                    return Err(Error::new(
                        ErrorClass::NoMethod,
                        "undefined method '[]' for nil",
                    ));
                };
                for e in &batch {
                    let rel = (e.offset - start.offset) as usize;
                    let r = if rel > bl {
                        None
                    } else {
                        Some((bo + rel, (e.length as usize).min(bl - rel)))
                    };
                    self.eager.insert(e.tag, r);
                }
            }
            i = j;
        }
        Ok(())
    }

    pub fn format(&self) -> Format {
        self.format
    }
    /// Face index within the font file this face was loaded from (0 for a
    /// single font, the collection member index for TTC/OTC/WOFF2 collections
    /// and dfont).
    pub fn face_index(&self) -> usize {
        self.face_index
    }
    /// The bytes backing this face: the source sfnt, or the decoded sfnt for
    /// WOFF/WOFF2 input. A TTC/Otc face shares the whole collection file.
    pub(crate) fn sfnt_bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Offset of this face's table directory in [`Self::sfnt_bytes`] (`0` for a
    /// single sfnt, decoded WOFF/WOFF2, or dfont face).
    pub(crate) fn directory_offset(&self) -> usize {
        self.directory_offset
    }
    /// The mode that gates tables. Ruby's `WoffFont` accepts `mode:` but never
    /// consults it (measured: every WOFF 1 golden is identical in all four
    /// combinations, with every table readable); WOFF2 honours it.
    fn gating_mode(&self) -> LoadingMode {
        if self.format == Format::Woff {
            LoadingMode::Full
        } else {
            self.options.mode
        }
    }
    pub fn mode(&self) -> LoadingMode {
        self.options.mode
    }
    pub fn lazy(&self) -> bool {
        self.options.lazy
    }
    /// `(numTables, searchRange, entrySelector, rangeShift)` as stored in the
    /// table directory header (the audit's `table_directory` check).
    pub fn directory_fields(&self) -> (u16, u16, u16, u16) {
        let [n, sr, es, rs] = self.directory_fields;
        (n, sr, es, rs)
    }
    pub fn entries(&self) -> &[TableEntry] {
        &self.entries
    }
    /// Tags in directory order (`SfntFont#table_names`).
    pub fn table_names(&self) -> Vec<String> {
        self.entries.iter().map(TableEntry::tag_str).collect()
    }
    pub fn has_table(&self, tag: &str) -> bool {
        self.first_by_tag.contains_key(tag)
    }
    /// First directory entry whose decoded tag is `tag`.
    fn entry(&self, tag: &str) -> Option<&TableEntry> {
        self.first_by_tag.get(tag).map(|&i| &self.entries[i])
    }

    /// The facade's `raw_table` (`font.table_data[tag]`): Ruby's WOFF/WOFF2 fonts
    /// decompress every table up front, so their raw store ignores the loading
    /// mode (measured: source-sans-3-regular-otf-woff2 has CFF outlines in the
    /// metadata goldens); plain sfnt holds only what the mode loaded.
    pub(crate) fn raw_table_data(&self, tag: &str) -> Option<&[u8]> {
        // WOFF2 collection members are rebuilt through the mode-gated sfnt path
        // (woff2-collection-4members has no outlines in its metadata goldens).
        if !matches!(self.format, Format::Woff | Format::Woff2) {
            return self.table_data(tag);
        }
        // WOFF2 rebuilds the transformed glyf/loca only when the mode loads them
        // (fonttools-test-woff2 has no glyf outlines in its metadata goldens);
        // the 5th-edition GLYF/LOCA pair is gated the same way.
        if self.format != Format::Woff
            && (tag == "glyf" || tag == "loca" || tag == "GLYF" || tag == "LOCA")
        {
            return self.table_data(tag);
        }
        // The decoded store holds every table whatever the eager/lazy setting.
        let e = self.entry(tag)?;
        let (o, l) = self.read_at(e.offset as usize, e.length as usize)?;
        Some(&self.bytes[o..o + l])
    }

    /// The table bytes Ruby holds after `font.table(tag)`: short when the table
    /// runs past EOF, `None` when it starts past EOF or the mode gates it out.
    pub fn table_data(&self, tag: &str) -> Option<&[u8]> {
        if !self.gating_mode().allows(tag) {
            return None;
        }
        let range = if self.options.lazy && !self.format.is_collection() {
            let e = self.entry(tag)?;
            let r = self.read_at(e.offset as usize, e.length as usize);
            // OpenTypeFont's lazy loader reads whole pages (`read(PAGE_SIZE) || ""`), so a
            // table starting past EOF is held as an empty string, not nil (round 2, F6).
            if r.is_none() && self.format == Format::Otf {
                Some((self.bytes.len(), 0))
            } else {
                r
            }
        } else {
            let e = self.entry(tag)?;
            *self.eager.get(&e.tag)?
        };
        range.map(|(o, l)| &self.bytes[o..o + l])
    }

    /// Whether the table has readable bytes at all (`font.table_data[tag]`
    /// is not nil).
    pub fn table_readable(&self, tag: &str) -> bool {
        self.table_data(tag).is_some()
    }

    /// Whether the table's readable bytes are non-empty
    /// (`raw = font.table_data[tag]; raw && !raw.empty?`).
    pub fn table_nonempty(&self, tag: &str) -> bool {
        self.table_data(tag).is_some_and(|d| !d.is_empty())
    }

    /// Length of the bytes Ruby holds for `tag` (`font.table_data[tag]`);
    /// `None` when the data is absent.
    pub fn table_payload_len(&self, tag: &str) -> Option<usize> {
        self.table_data(tag).map(<[u8]>::len)
    }

    /// The OpenType table checksum (sum of big-endian u32 words over the
    /// zero-padded data, mod 2^32) of the bytes Ruby holds for `tag`;
    /// `None` when the data is absent.
    pub fn table_checksum(&self, tag: &str) -> Option<u32> {
        self.table_data(tag).map(table_checksum)
    }

    /// The face's tables as a plain sfnt: directory order, a repeated tag's
    /// last data wins (a Ruby hash), zero checksums and 4-byte-free offsets
    /// like the reference round-trip check's `convert_to_temp` input.
    pub fn to_sfnt_bytes(&self) -> Vec<u8> {
        let mut tables: Vec<(String, &[u8])> = Vec::new();
        for e in &self.entries {
            let tag = e.tag_str();
            let data = self.table_data(&tag).unwrap_or(&[]);
            match tables.iter_mut().find(|(t, _)| *t == tag) {
                Some(slot) => slot.1 = data,
                None => tables.push((tag, data)),
            }
        }
        let mut out = Vec::new();
        out.extend(self.sfnt_version.to_be_bytes());
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0u8; 6]);
        let mut off = 12 + 16 * tables.len();
        for (tag, d) in &tables {
            let mut t = [b' '; 4];
            for (i, b) in tag.bytes().take(4).enumerate() {
                t[i] = b;
            }
            out.extend(t);
            out.extend(0u32.to_be_bytes());
            out.extend((off as u32).to_be_bytes());
            out.extend((d.len() as u32).to_be_bytes());
            off += d.len();
        }
        for (_, d) in &tables {
            out.extend(*d);
        }
        out
    }

    /// Ruby's mode check in `SfntFont#table`: `Err(ArgumentError)` for a
    /// present table the mode gates out, `Ok(None)` for an absent one.
    pub(crate) fn available(&self, tag: &str) -> Result<Option<Option<&[u8]>>, Error> {
        if !self.has_table(tag) {
            return Ok(None);
        }
        if !self.gating_mode().allows(tag) {
            return Err(Error::new(
                ErrorClass::Argument,
                format!(
                    "Table '{tag}' is not available in {} mode. Available tables: {:?}",
                    self.options.mode.as_str(),
                    METADATA_TABLES
                ),
            ));
        }
        Ok(Some(self.table_data(tag)))
    }

    pub(crate) fn parsed<T>(
        &self,
        tag: &str,
        parse: fn(&[u8]) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        match self.available(tag)? {
            Some(Some(d)) => parse(d).map(Some),
            _ => Ok(None),
        }
    }

    pub fn head(&self) -> Result<Option<Head>, Error> {
        self.parsed("head", Head::parse)
    }
    pub fn hhea(&self) -> Result<Option<Hhea>, Error> {
        self.parsed("hhea", Hhea::parse)
    }
    pub fn maxp(&self) -> Result<Option<Maxp>, Error> {
        self.parsed("maxp", Maxp::parse)
    }
    pub fn os2(&self) -> Result<Option<Os2>, Error> {
        self.parsed("OS/2", Os2::parse)
    }
    pub fn post(&self) -> Result<Option<Post>, Error> {
        self.parsed("post", Post::parse)
    }
    pub fn name(&self) -> Result<Option<Name>, Error> {
        self.parsed("name", Name::parse)
    }
    pub fn cmap(&self) -> Result<Option<Cmap>, Error> {
        self.parsed("cmap", Cmap::parse)
    }

    /// The facade's per-table digest rows (everything but the sha256).
    /// Ruby's `font.table("CFF ")` parses the header on first access and raises
    /// `CorruptedTableError` when it is invalid; an empty table (one that started past
    /// EOF) is the reachable case. Deeper CFF structure is parsed on demand, not here.
    fn cff_header_error(&self) -> Option<Error> {
        let data = self.table_data("CFF ")?;
        let ok = data.get(..4).is_some_and(|h| {
            (h[0] == 1 || h[0] == 2) && h[1] == 0 && h[2] >= 4 && (1..=4).contains(&h[3])
        });
        if ok {
            return None;
        }
        let h = |i: usize| data.get(i).copied().unwrap_or(0);
        Some(Error::new(
            ErrorClass::CorruptedTable,
            format!(
                "Failed to parse CFF table: Invalid CFF header: version={}.{}, hdr_size={}, off_size={}",
                h(0),
                h(1),
                h(2),
                h(3)
            ),
        ))
    }

    /// Ruby's `font.table("CFF2")` parses the whole CFF2 table on first access
    /// (header, Top DICT, Global Subr INDEX, VarStore, CharStrings INDEX,
    /// FDArray and FDSelect) and raises `CorruptedTableError` when it is
    /// malformed; the facade's table digest row records that class.
    fn cff2_error(&self) -> Option<Error> {
        let data = self.table_data("CFF2")?;
        super::parse_cff2(data).err()
    }

    pub fn table_summaries(&self) -> Vec<TableSummary> {
        self.entries
            .iter()
            .map(|e| {
                let tag = e.tag_str();
                let (length, error) = match self.available(&tag) {
                    Err(_) => (None, None), // gated by the loading mode
                    Ok(_) => {
                        let err = match tag.as_str() {
                            "head" => self.head().err(),
                            "hhea" => self.hhea().err(),
                            "maxp" => self.maxp().err(),
                            "OS/2" => self.os2().err(),
                            "post" => self.post().err(),
                            "name" => self.name().err(),
                            "cmap" => self.cmap().err(),
                            "CFF " => self.cff_header_error(),
                            "CFF2" => self.cff2_error(),
                            "MAXP" => self.maxp_extended().err(),
                            "HHEA" => self.hhea_extended().err(),
                            "VHEA" => self.vhea_extended().err(),
                            "GVAR" => self.gvar_extended().err(),
                            "VARC" => self.varc().err(),
                            "DMAP" => self.dmap().err(),
                            _ => None,
                        };
                        match err {
                            Some(e) => (None, Some(e.class)),
                            None => (self.table_data(&tag).map(<[u8]>::len), None),
                        }
                    }
                };
                TableSummary { tag, length, error }
            })
            .collect()
    }
}

impl Font<'_> {
    /// Glyph id for `c` (0 = .notdef), through the best Unicode cmap subtable
    /// (format 12 preferred over format 4; see [`Cmap::best_mappings`]).
    pub fn glyph_for(&self, c: char) -> u32 {
        let Some(raw) = self.table_data("cmap") else {
            return 0;
        };
        super::cmap::BestCmap::parse(raw).glyph(c as u32)
    }

    /// Number of mapped codepoints (non-.notdef) in the best Unicode cmap
    /// subtable (format 12 preferred over format 4).
    pub fn codepoint_count(&self) -> usize {
        let Some(raw) = self.table_data("cmap") else {
            return 0;
        };
        super::cmap::best_mappings_of(raw).len()
    }

    /// Sorted inclusive codepoint ranges covered by the best Unicode cmap
    /// subtable (format 12 preferred over format 4), adjacent codepoints
    /// merged: `(start, end)` pairs, both inclusive.
    pub fn coverage_ranges(&self) -> Vec<(u32, u32)> {
        let Some(raw) = self.table_data("cmap") else {
            return Vec::new();
        };
        super::cmap::coverage_ranges_of(raw)
    }

    /// Glyph id of the first of `chars` the font has (0 = .notdef).
    pub fn first_glyph(&self, chars: &[char]) -> u32 {
        chars
            .iter()
            .map(|c| self.glyph_for(*c))
            .find(|g| *g != 0)
            .unwrap_or(0)
    }
}

/// Sum of big-endian u32 words over the zero-padded data, mod 2^32.
fn table_checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(w))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Header + directory for `(tag, offset, length)` entries, then `tail` bytes.
    fn font(entries: &[(&[u8; 4], u32, u32)], tail: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 1, 0, 0];
        v.extend((entries.len() as u16).to_be_bytes());
        v.extend([0; 6]);
        for (t, o, l) in entries {
            v.extend(*t);
            v.extend(0u32.to_be_bytes());
            v.extend(o.to_be_bytes());
            v.extend(l.to_be_bytes());
        }
        v.extend(tail);
        v
    }

    #[test]
    fn directory_overrun_is_ruby_runtime_error_with_eof_cause() {
        let mut b = font(&[(b"head", 0, 0)], &[]);
        b[4..6].copy_from_slice(&100u16.to_be_bytes()); // numTables far past EOF
        let e = Font::from_bytes(&b).err().unwrap();
        assert_eq!(e.class, ErrorClass::Runtime);
        assert_eq!(e.message, "Invalid TrueTypeFont file: End of file reached");
        assert_eq!(
            e.cause,
            Some((ErrorClass::Eof, "End of file reached".into()))
        );
    }

    #[test]
    fn partial_field_is_unwrapped_io_error() {
        let e = Font::from_bytes(&[0, 1, 0, 0, 0]).err().unwrap();
        assert_eq!(
            (e.class, e.message.as_str()),
            (ErrorClass::Io, "data truncated")
        );
    }

    #[test]
    fn unknown_magic_is_invalid_font_error() {
        for b in [&b""[..], b"abc", b"garbage!"] {
            assert_eq!(
                Font::from_bytes(b).err().unwrap().class,
                ErrorClass::InvalidFont
            );
        }
    }

    #[test]
    fn table_past_eof_is_short_or_absent_and_empty_table_parses_to_zeros() {
        // head: asks 54 bytes at offset 60 of a 66-byte file, so 6 are available;
        // maxp: starts past EOF; hhea: zero length.
        let b = font(
            &[(b"head", 60, 54), (b"hhea", 99, 0), (b"maxp", 99, 6)],
            &[1, 2, 3, 4, 5, 6],
        );
        let f = Font::from_bytes(&b).unwrap();
        assert_eq!(f.table_data("head").unwrap().len(), 6);
        assert_eq!(f.table_data("maxp"), None);
        assert_eq!(f.table_data("hhea"), Some(&[][..]));
        assert_eq!(f.head().unwrap_err().class, ErrorClass::Io); // 6 bytes: version ok, revision partial
        assert_eq!(f.maxp().unwrap(), None);
        assert_eq!(f.hhea().unwrap().unwrap(), Hhea::default());
    }

    #[test]
    fn metadata_batch_over_a_nil_buffer_is_ruby_no_method_error() {
        // two metadata tables within the gap threshold, both starting past EOF
        let b = font(&[(b"head", 500, 54), (b"hhea", 600, 36)], &[]);
        let opts = Options {
            mode: LoadingMode::Metadata,
            lazy: false,
        };
        assert_eq!(
            Font::load(&b, 0, opts).err().unwrap().class,
            ErrorClass::NoMethod
        );
        // lazy skips the batched read, as Ruby does
        assert!(Font::load(&b, 0, Options { lazy: true, ..opts }).is_ok());
    }

    #[test]
    fn table_summaries_records_a_cff2_parse_error_in_full_mode() {
        // 28-byte header+directory, then a CFF2 table with a bad major version.
        let b = font(&[(b"CFF2", 28, 5)], &[1, 0, 5, 0, 0]);
        let full = Font::from_bytes(&b).unwrap();
        let row = &full.table_summaries()[0];
        assert_eq!(row.tag, "CFF2");
        assert_eq!(row.length, None);
        assert_eq!(row.error, Some(ErrorClass::CorruptedTable));
        // metadata mode gates CFF2 out: no parse, no error.
        let meta = Font::load(
            &b,
            0,
            Options {
                mode: LoadingMode::Metadata,
                lazy: false,
            },
        )
        .unwrap();
        let row = &meta.table_summaries()[0];
        assert_eq!((row.length, row.error), (None, None));
    }

    #[test]
    fn maxp_only_reads_truetype_fields_for_exactly_version_1_0() {
        let mut d = vec![0, 1, 0, 1, 0, 5]; // version 0x00010001: not 1.0
        let m = Maxp::parse(&d).unwrap();
        assert_eq!((m.num_glyphs, m.v1), (5, None));
        d[0..4].copy_from_slice(&0x0001_0000i32.to_be_bytes());
        assert_eq!(Maxp::parse(&d).unwrap_err().class, ErrorClass::Eof);
    }
}
