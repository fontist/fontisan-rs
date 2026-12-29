//! Minimal CFF1 reader for the o2t port: what Ruby's `Tables::Cff` does for
//! `charstring_for_glyph(i)` on font 0 (CharStrings, Private DICT, Subrs).

type R<T> = Result<T, String>;

pub(crate) struct Index<'a> {
    pub items: Vec<&'a [u8]>,
    pub end: usize,
}

fn take(data: &[u8], pos: usize, n: usize) -> R<&[u8]> {
    if n == 0 {
        return Ok(&[]);
    }
    data.get(pos..)
        .and_then(|r| r.get(..n))
        .ok_or_else(|| "Unexpected end of INDEX data".to_string())
}

pub(crate) fn index(data: &[u8], start: usize) -> R<Index<'_>> {
    let count = usize::from(u16::from_be_bytes(
        take(data, start, 2)?.try_into().unwrap(),
    ));
    if count == 0 {
        return Ok(Index {
            items: vec![],
            end: start + 2,
        });
    }
    let off_size = usize::from(take(data, start + 2, 1)?[0]);
    if !(1..=4).contains(&off_size) {
        return Err(format!("Invalid INDEX offSize: {off_size} (must be 1-4)"));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let b = take(data, start + 3 + i * off_size, off_size)?;
        offsets.push(b.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x)));
    }
    if offsets[0] != 1 {
        return Err(format!(
            "Invalid INDEX: first offset must be 1, got {}",
            offsets[0]
        ));
    }
    if offsets.windows(2).any(|w| w[1] < w[0]) {
        return Err("Invalid INDEX: offsets are not in ascending order".into());
    }
    let data_start = start + 3 + (count + 1) * off_size;
    let data_size = offsets[count] - 1;
    take(data, data_start, data_size)?;
    Ok(Index {
        items: offsets
            .windows(2)
            .map(|w| &data[data_start + w[0] - 1..data_start + w[1] - 1])
            .collect(),
        end: data_start + data_size,
    })
}

/// DICT entries `(operator, operands)`; a later duplicate replaces an earlier
/// one (Ruby hash). Real operands are kept as 0 (never used here).
fn dict(d: &[u8]) -> R<Vec<(u32, Vec<i64>)>> {
    let eof = || "Unexpected end of DICT".to_string();
    let mut out: Vec<(u32, Vec<i64>)> = vec![];
    let mut stack: Vec<i64> = vec![];
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        i += 1;
        if b <= 21 {
            let op = if b == 12 {
                let b2 = *d.get(i).ok_or_else(eof)?;
                i += 1;
                1200 + u32::from(b2)
            } else {
                u32::from(b)
            };
            let ops = std::mem::take(&mut stack);
            match out.iter_mut().find(|(o, _)| *o == op) {
                Some(slot) => slot.1 = ops,
                None => out.push((op, ops)),
            }
            continue;
        }
        let v = match b {
            28 => {
                let s = d.get(i..i + 2).ok_or_else(eof)?;
                i += 2;
                i64::from(i16::from_be_bytes([s[0], s[1]]))
            }
            29 => {
                let s = d.get(i..i + 4).ok_or_else(eof)?;
                i += 4;
                i64::from(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
            }
            30 => {
                loop {
                    let n = *d.get(i).ok_or_else(eof)?;
                    i += 1;
                    if n >> 4 == 0xF || n & 0xF == 0xF {
                        break;
                    }
                }
                0
            }
            32..=246 => i64::from(b) - 139,
            247..=250 => {
                let s = *d.get(i).ok_or_else(eof)?;
                i += 1;
                (i64::from(b) - 247) * 256 + i64::from(s) + 108
            }
            251..=254 => {
                let s = *d.get(i).ok_or_else(eof)?;
                i += 1;
                -(i64::from(b) - 251) * 256 - i64::from(s) - 108
            }
            _ => return Err(format!("Invalid DICT operand byte: {b}")),
        };
        stack.push(v);
    }
    Ok(out)
}

/// Ruby stores one operand as a scalar, several as an array.
fn get(d: &[(u32, Vec<i64>)], op: u32) -> Option<&Vec<i64>> {
    d.iter().find(|(o, _)| *o == op).map(|(_, v)| v)
}

/// One Font DICT's Private DICT sources for a CID-keyed CFF.
pub(crate) struct FdPrivate<'a> {
    pub local_subrs: Option<Vec<&'a [u8]>>,
}

pub(crate) struct Cff<'a> {
    pub charstrings: Vec<&'a [u8]>,
    pub global_subrs: Vec<&'a [u8]>,
    /// None when Ruby's `charstring_for_glyph` returns nil (no Private DICT).
    pub local_subrs: Option<Vec<&'a [u8]>>,
    pub has_private: bool,
    /// CID-keyed fonts (top DICT ROS) resolve Private DICT and Local Subrs
    /// per Font DICT through FDArray/FDSelect, as Ruby does since #531.
    pub is_cid: bool,
    pub fd_select: Option<Vec<u16>>,
    pub fd_privates: Vec<Option<FdPrivate<'a>>>,
    /// The Private DICT's own operands (BlueValues 6, StdHW 10, StdVW 11,
    /// defaultWidthX 20, nominalWidthX 21) - the Type 1 reverse conversion
    /// carries them into the PFB's Private dictionary.
    pub private_ops: Vec<(u32, Vec<i64>)>,
    /// The charset's glyph names per glyph (None entries where Ruby's
    /// `Charset#glyph_name` returns nil - a truncated charset or a
    /// predefined one shorter than the glyph count). None when the charset
    /// table is absent or unparseable; the Type 1 conversion names glyphs
    /// from it.
    pub charset_names: Option<Vec<Option<String>>>,
    /// The String INDEX's items (SID 391+ resolve here).
    pub strings: Vec<&'a [u8]>,
}

pub(crate) fn parse(data: &[u8]) -> R<Cff<'_>> {
    let h = data.get(..4).ok_or("Unexpected end of data")?;
    let (major, minor, hdr_size, off_size) = (h[0], h[1], h[2], h[3]);
    if !(major == 1 || major == 2) || minor != 0 || hdr_size < 4 || !(1..=4).contains(&off_size) {
        return Err(format!(
            "Invalid CFF header: version={major}.{minor}, hdr_size={hdr_size}, off_size={off_size}"
        ));
    }
    let names = index(data, usize::from(hdr_size))?;
    let tops = index(data, names.end)?;
    let strings = index(data, tops.end)?;
    let gsubrs = index(data, strings.end)?;
    let top = match tops.items.first() {
        Some(t) => dict(t)?,
        None => vec![],
    };
    let mut cff = Cff {
        charstrings: vec![],
        global_subrs: gsubrs.items,
        local_subrs: None,
        has_private: false,
        is_cid: false,
        fd_select: None,
        fd_privates: vec![],
        private_ops: vec![],
        charset_names: None,
        strings: strings.items,
    };
    let Some(cs) = get(&top, 17) else {
        return Ok(cff);
    };
    let off = *cs.first().ok_or("missing CharStrings offset")?;
    let off = usize::try_from(off).map_err(|_| "negative seek".to_string())?;
    cff.charstrings = index(data, off)?.items;
    // charset (op 15): the Top DICT default is 0 (ISOAdobe). 0/1/2 are the
    // predefined charsets, built like Ruby's Charset; above 2 the charset
    // is an absolute offset whose SIDs resolve through the string tables.
    // Parsed before the Private DICT because CID-keyed fonts have no
    // top-level Private DICT and the private block returns early.
    let coff = get(&top, 15).and_then(|c| c.first().copied()).unwrap_or(0);
    if (0..=2).contains(&coff) {
        let names = predefined_charset(coff, cff.charstrings.len(), &cff.strings);
        cff.charset_names = Some(names);
    } else if (coff as usize) < data.len() {
        let sids = parse_charset(data, coff as usize, cff.charstrings.len());
        let names = sids
            .into_iter()
            .map(|sid| sid.map(|s| sid_to_glyph_name(&cff.strings, s)))
            .collect();
        cff.charset_names = Some(names);
    }
    // CID-keyed fonts (ROS in the Top DICT) keep their Private DICTs and
    // Local Subr INDEXes in the FDArray, selected per glyph by FDSelect.
    if get(&top, 1230).is_some() {
        cff.is_cid = true;
        if let Some(fda) = get(&top, 1236).and_then(|v| v.first().copied()) {
            let off = usize::try_from(fda).map_err(|_| "negative seek".to_string())?;
            let fds = index(data, off)?;
            for fd in fds.items {
                let fd_dict = dict(fd)?;
                cff.fd_privates.push(fd_private(data, &fd_dict)?);
            }
        }
        if let Some(fds) = get(&top, 1237).and_then(|v| v.first().copied()) {
            let off = usize::try_from(fds).map_err(|_| "negative seek".to_string())?;
            cff.fd_select = Some(fd_select(data, off, cff.charstrings.len())?);
        }
        return Ok(cff);
    }
    // private_dict: [size, offset]; size <= 0 / offset past the end -> nil.
    let Some(p) = get(&top, 18) else {
        return Ok(cff);
    };
    if p.len() != 2 {
        return Err("undefined method 'negative?' for nil".into());
    }
    let (size, poff) = (p[0], p[1]);
    if size <= 0 || poff < 0 || poff as usize > data.len() {
        return Ok(cff);
    }
    let poff = poff as usize;
    let pdata = &data[poff..(poff + size as usize).min(data.len())];
    let pd = dict(pdata)?;
    cff.has_private = true;
    cff.private_ops = pd.clone();
    if let Some(s) = get(&pd, 19) {
        if s.len() != 1 {
            return Err("Failed to parse Local Subr INDEX".into());
        }
        let abs = poff as i64 + s[0];
        let abs = usize::try_from(abs).map_err(|_| "negative seek".to_string())?;
        cff.local_subrs = Some(index(data, abs)?.items);
    }
    Ok(cff)
}

/// One FDArray Font DICT's Private DICT and Local Subr INDEX
/// (`Tables::Cff#private_sources`): missing or zero-sized entries yield None.
fn fd_private<'a>(data: &'a [u8], fd_dict: &[(u32, Vec<i64>)]) -> R<Option<FdPrivate<'a>>> {
    let Some(p) = get(fd_dict, 18) else {
        return Ok(None);
    };
    if p.len() != 2 {
        return Err("undefined method 'negative?' for nil".into());
    }
    let (size, poff) = (p[0], p[1]);
    if size <= 0 || poff < 0 || poff as usize > data.len() {
        return Ok(None);
    }
    let poff = poff as usize;
    let pend = (poff + size as usize).min(data.len());
    let pd = dict(&data[poff..pend])?;
    let local_subrs = if let Some(s) = get(&pd, 19) {
        if s.len() != 1 {
            return Err("Failed to parse Local Subr INDEX".into());
        }
        let abs = poff as i64 + s[0];
        let abs = usize::try_from(abs).map_err(|_| "negative seek".to_string())?;
        Some(index(data, abs)?.items)
    } else {
        None
    };
    Ok(Some(FdPrivate { local_subrs }))
}

/// `Tables::Cff::FdSelect.read`: one FD index per glyph (formats 0, 3, 4).
fn fd_select(data: &[u8], offset: usize, num_glyphs: usize) -> R<Vec<u16>> {
    let eof = || "Unexpected end of FDSelect".to_string();
    let read_u8 = |pos: &mut usize| -> R<u8> {
        let b = *data.get(*pos).ok_or_else(eof)?;
        *pos += 1;
        Ok(b)
    };
    let read_u16 = |pos: &mut usize| -> R<u16> {
        let b = data.get(*pos..*pos + 2).ok_or_else(eof)?;
        *pos += 2;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    };
    let read_u32 = |pos: &mut usize| -> R<u32> {
        let b = data.get(*pos..*pos + 4).ok_or_else(eof)?;
        *pos += 4;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut pos = offset;
    let format = read_u8(&mut pos)?;
    let read_ranges = |pos: &mut usize, count: usize, wide: bool| -> R<(Vec<(u32, u16)>, u32)> {
        if wide {
            let mut ranges = Vec::with_capacity(count.min(data.len() / 6 + 1));
            for _ in 0..count {
                let first = read_u32(pos)?;
                let fd = read_u16(pos)?;
                ranges.push((first, fd));
            }
            Ok((ranges, read_u32(pos)?))
        } else {
            let mut ranges = Vec::with_capacity(count.min(data.len() / 3 + 1));
            for _ in 0..count {
                let first = u32::from(read_u16(pos)?);
                let fd = u16::from(read_u8(pos)?);
                ranges.push((first, fd));
            }
            Ok((ranges, u32::from(read_u16(pos)?)))
        }
    };
    let (ranges, sentinel) = match format {
        0 => {
            if num_glyphs == 0 {
                return Ok(Vec::new());
            }
            let bytes = data.get(pos..pos + num_glyphs).ok_or_else(eof)?;
            return Ok(bytes.iter().map(|&b| u16::from(b)).collect());
        }
        3 => {
            let count = usize::from(read_u16(&mut pos)?);
            read_ranges(&mut pos, count, false)?
        }
        4 => {
            let count = read_u32(&mut pos)? as usize;
            read_ranges(&mut pos, count, true)?
        }
        other => return Err(format!("Invalid FDSelect format: {other}")),
    };
    let mut result = vec![0u16; num_glyphs];
    for (index, &(first, fd)) in ranges.iter().enumerate() {
        let first = first as usize;
        if first >= num_glyphs {
            continue;
        }
        let limit = ranges.get(index + 1).map_or(sentinel, |r| r.0) as usize;
        let stop = limit.min(num_glyphs);
        if stop > first {
            result[first..stop].fill(fd);
        }
    }
    Ok(result)
}

/// `Tables::Cff#charstring_for_glyph` sources for one glyph: `None` when Ruby's
/// `charstring_for_glyph` returns nil (no Private DICT for the glyph's Font
/// DICT), `Some(local_subrs)` otherwise. CID-keyed fonts resolve the Private
/// DICT through FDSelect; other fonts use the Top DICT Private entry.
impl<'a> Cff<'a> {
    pub fn local_subrs_for(&self, gid: usize) -> Option<Option<&[&'a [u8]]>> {
        if self.is_cid {
            let fd = self
                .fd_select
                .as_ref()
                .and_then(|s| s.get(gid))
                .copied()
                .unwrap_or(0);
            match self.fd_privates.get(fd as usize).and_then(|p| p.as_ref()) {
                Some(p) => Some(p.local_subrs.as_deref()),
                None => None,
            }
        } else if self.has_private {
            Some(self.local_subrs.as_deref())
        } else {
            None
        }
    }
}

/// Ruby's `string_for_sid` + `sid_to_glyph_name`: the standard string for
/// SID 0-390, the font's String INDEX above, `.notdef` for a dangling SID.
fn sid_to_glyph_name(strings: &[&[u8]], sid: i64) -> String {
    if sid < 0 {
        return ".notdef".to_string();
    }
    let sid = sid as usize;
    if sid <= 390 {
        crate::sfnt::standard_strings::STANDARD[sid].to_string()
    } else {
        strings
            .get(sid - 391)
            .map(|b| String::from_utf8_lossy(b).to_string())
            .unwrap_or_else(|| ".notdef".to_string())
    }
}

/// Ruby's `Charset` for a predefined charset id: ISOAdobe (0) stops at 229
/// names (glyph_name is nil beyond), the expert lists fill the remainder
/// with `gidN`.
fn predefined_charset(id: i64, glyphs: usize, strings: &[&[u8]]) -> Vec<Option<String>> {
    match id {
        1 => filled_names(&EXPERT, glyphs),
        2 => filled_names(&EXPERT_SUBSET, glyphs),
        _ => {
            let mut names = vec![Some(".notdef".to_string())];
            let mut sid = 1;
            while sid <= 228 && names.len() < glyphs {
                names.push(Some(sid_to_glyph_name(strings, sid)));
                sid += 1;
            }
            names
        }
    }
}

fn filled_names(list: &[&str], glyphs: usize) -> Vec<Option<String>> {
    let available = glyphs.min(list.len());
    let mut names: Vec<Option<String>> = list[..available]
        .iter()
        .map(|name| Some((*name).to_string()))
        .collect();
    for i in available..glyphs {
        names.push(Some(format!("gid{i}")));
    }
    names
}

/// The SIDs of a charset (format 0 array, formats 1/2 ranges); gid 0 is
/// always .notdef (SID 0). A truncated charset stops at what it has, and
/// the caller's dangling-SID handling covers the rest.
fn parse_charset(data: &[u8], at: usize, glyphs: usize) -> Vec<Option<i64>> {
    let mut sids = vec![Some(0)];
    let Some(&format) = data.get(at) else {
        return sids;
    };
    let mut i = at + 1;
    match format {
        0 => {
            while sids.len() < glyphs {
                let Some(s) = data.get(i..i + 2) else { break };
                i += 2;
                sids.push(Some(i64::from(u16::from_be_bytes([s[0], s[1]]))));
            }
        }
        1 | 2 => {
            let side = if format == 1 { 1 } else { 2 };
            while sids.len() < glyphs {
                let Some(first) = data.get(i..i + 2) else {
                    break;
                };
                i += 2;
                let Some(n) = data.get(i..i + side) else {
                    break;
                };
                i += side;
                let first = i64::from(u16::from_be_bytes([first[0], first[1]]));
                let count = if side == 1 {
                    usize::from(n[0])
                } else {
                    usize::from(u16::from_be_bytes([n[0], n[1]]))
                };
                for k in 0..=count {
                    if sids.len() >= glyphs {
                        break;
                    }
                    sids.push(Some(first + k as i64));
                }
            }
        }
        _ => {}
    }
    sids.resize(glyphs, None);
    sids
}

/// Ruby's `ExpertCharsets::EXPERT` (Adobe TN 5176 section 19).
const EXPERT: [&str; 167] = [
    ".notdef",
    "space",
    "exclamsmall",
    "Hungarumlautsmall",
    "dollaroldstyle",
    "dollarsuperior",
    "ampersandsmall",
    "Acutesmall",
    "parenleftsuperior",
    "parenrightsuperior",
    "twodotenleader",
    "onedotenleader",
    "comma",
    "hyphen",
    "period",
    "fraction",
    "zerooldstyle",
    "oneoldstyle",
    "twooldstyle",
    "threeoldstyle",
    "fouroldstyle",
    "fiveoldstyle",
    "sixoldstyle",
    "sevenoldstyle",
    "eightoldstyle",
    "nineoldstyle",
    "colon",
    "semicolon",
    "commasuperior",
    "threequartersemdash",
    "periodsuperior",
    "questionsmall",
    "asuperior",
    "bsuperior",
    "centsuperior",
    "dsuperior",
    "esuperior",
    "isuperior",
    "lsuperior",
    "msuperior",
    "nsuperior",
    "osuperior",
    "rsuperior",
    "ssuperior",
    "tsuperior",
    "ff",
    "ffi",
    "ffl",
    "parenleftinferior",
    "parenrightinferior",
    "Circumflexsmall",
    "hyphensuperior",
    "Gravesmall",
    "Asmall",
    "Bsmall",
    "Csmall",
    "Dsmall",
    "Esmall",
    "Fsmall",
    "Gsmall",
    "Hsmall",
    "Ismall",
    "Jsmall",
    "Ksmall",
    "Lsmall",
    "Msmall",
    "Nsmall",
    "Osmall",
    "Psmall",
    "Qsmall",
    "Rsmall",
    "Ssmall",
    "Tsmall",
    "Usmall",
    "Vsmall",
    "Wsmall",
    "Xsmall",
    "Ysmall",
    "Zsmall",
    "colonmonetary",
    "onefitted",
    "rupiah",
    "Tildesmall",
    "exclamdownsmall",
    "centinferior",
    "lirasuperior",
    "Brevesmall",
    "Caronsmall",
    "Dotaccentsmall",
    "Macronsmall",
    "figuredash",
    "hypheninferior",
    "Ogoneksmall",
    "Ringsmall",
    "Cedillasmall",
    "questiondownsmall",
    "oneeighth",
    "threeeighths",
    "fiveeighths",
    "seveneighths",
    "onethird",
    "twothirds",
    "zerosuperior",
    "foursuperior",
    "fivesuperior",
    "sixsuperior",
    "sevensuperior",
    "eightsuperior",
    "ninesuperior",
    "zeroinferior",
    "oneinferior",
    "twoinferior",
    "threeinferior",
    "fourinferior",
    "fiveinferior",
    "sixinferior",
    "seveninferior",
    "eightinferior",
    "nineinferior",
    "centinferior",
    "dollarinferior",
    "periodinferior",
    "commainferior",
    "Agravesmall",
    "Aacutesmall",
    "Acircumflexsmall",
    "Atildesmall",
    "Adieresissmall",
    "Aringsmall",
    "AEsmall",
    "Ccedillasmall",
    "Egravesmall",
    "Eacutesmall",
    "Ecircumflexsmall",
    "Edieresissmall",
    "Igravesmall",
    "Iacutesmall",
    "Icircumflexsmall",
    "Idieresissmall",
    "Ethsmall",
    "Ntildesmall",
    "Ogravesmall",
    "Oacutesmall",
    "Ocircumflexsmall",
    "Otildesmall",
    "Odieresissmall",
    "OEsmall",
    "Oslashsmall",
    "Ugravesmall",
    "Uacutesmall",
    "Ucircumflexsmall",
    "Udieresissmall",
    "Yacutesmall",
    "Thornsmall",
    "Ydieresissmall",
    "001.000",
    "001.001",
    "001.002",
    "001.003",
    "Black",
    "Bold",
    "Book",
    "Light",
    "Medium",
    "Regular",
    "Roman",
    "Semibold",
];
/// Ruby's `ExpertCharsets::EXPERT_SUBSET` (Adobe TN 5176 section 19).
const EXPERT_SUBSET: [&str; 94] = [
    ".notdef",
    "space",
    "dollaroldstyle",
    "dollarsuperior",
    "parenleftsuperior",
    "parenrightsuperior",
    "twodotenleader",
    "onedotenleader",
    "comma",
    "hyphen",
    "period",
    "fraction",
    "zerooldstyle",
    "oneoldstyle",
    "twooldstyle",
    "threeoldstyle",
    "fouroldstyle",
    "fiveoldstyle",
    "sixoldstyle",
    "sevenoldstyle",
    "eightoldstyle",
    "nineoldstyle",
    "colon",
    "semicolon",
    "commasuperior",
    "threequartersemdash",
    "periodsuperior",
    "asuperior",
    "bsuperior",
    "centsuperior",
    "dsuperior",
    "esuperior",
    "isuperior",
    "lsuperior",
    "msuperior",
    "nsuperior",
    "osuperior",
    "rsuperior",
    "ssuperior",
    "tsuperior",
    "ff",
    "ffi",
    "ffl",
    "parenleftinferior",
    "parenrightinferior",
    "hyphensuperior",
    "colonmonetary",
    "onefitted",
    "rupiah",
    "centinferior",
    "lirasuperior",
    "Brevesmall",
    "Caronsmall",
    "figuredash",
    "hypheninferior",
    "oneeighth",
    "threeeighths",
    "fiveeighths",
    "seveneighths",
    "onethird",
    "twothirds",
    "zerosuperior",
    "foursuperior",
    "fivesuperior",
    "sixsuperior",
    "sevensuperior",
    "eightsuperior",
    "ninesuperior",
    "zeroinferior",
    "oneinferior",
    "twoinferior",
    "threeinferior",
    "fourinferior",
    "fiveinferior",
    "sixinferior",
    "seveninferior",
    "eightinferior",
    "nineinferior",
    "centinferior",
    "dollarinferior",
    "periodinferior",
    "commainferior",
    "Agravesmall",
    "Aacutesmall",
    "Acircumflexsmall",
    "Adieresissmall",
    "AEsmall",
    "Ccedillasmall",
    "Egravesmall",
    "Eacutesmall",
    "Ecircumflexsmall",
    "Edieresissmall",
    "Igravesmall",
    "Iacutesmall",
];

#[cfg(test)]
mod cid_tests {
    use super::*;

    #[test]
    fn fd_select_reads_formats_zero_three_and_four() {
        assert_eq!(fd_select(&[0, 1, 0, 1, 0], 0, 4).unwrap(), vec![1, 0, 1, 0]);
        let format3 = [3, 0, 2, 0, 0, 1, 0, 2, 0, 0, 4];
        assert_eq!(fd_select(&format3, 0, 4).unwrap(), vec![1, 1, 0, 0]);
        let mut format4 = vec![4, 0, 0, 0, 1, 0, 0, 0, 1, 0, 7, 0, 0, 0, 3];
        assert_eq!(fd_select(&format4, 0, 4).unwrap(), vec![0, 7, 7, 0]);
        // Ranges starting past the glyph count are ignored.
        format4[5..9].copy_from_slice(&9u32.to_be_bytes());
        assert_eq!(fd_select(&format4, 0, 4).unwrap(), vec![0, 0, 0, 0]);
        assert_eq!(
            fd_select(&[1], 0, 1).unwrap_err(),
            "Invalid FDSelect format: 1"
        );
        assert_eq!(
            fd_select(&[0, 1], 0, 2).unwrap_err(),
            "Unexpected end of FDSelect"
        );
    }

    #[test]
    fn fd_private_reads_private_dict_and_local_subrs() {
        // Private DICT bytes: "6 Subrs" (141 19 at offset 0..2), padding,
        // then a one-entry Local Subr INDEX at relative offset 6.
        let data = [145u8, 19, 0, 0, 0, 0, 0, 1, 1, 1, 2, 14];
        let sources = fd_private(&data, &[(18, vec![2, 0])]).unwrap().unwrap();
        assert_eq!(sources.local_subrs.unwrap(), vec![&[14u8][..]]);
        let no_subrs = fd_private(&[139, 11], &[(18, vec![2, 0])])
            .unwrap()
            .unwrap();
        assert!(no_subrs.local_subrs.is_none());
        assert!(fd_private(&data, &[(18, vec![0, 0])]).unwrap().is_none());
        assert!(fd_private(&data, &[]).unwrap().is_none());
    }
}
