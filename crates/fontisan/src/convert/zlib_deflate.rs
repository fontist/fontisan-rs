//! Pure-Rust port of zlib 1.3.1's `deflate` at level 6 (default strategy,
//! windowBits 15, memLevel 8), byte-identical to libz's
//! `Zlib::Deflate.deflate(data, 6)` on the Ruby tier.
//!
//! The engine's WOFF encode must produce the same bytes as
//! `Converters::WoffWriter`, which compresses each table with the libz the
//! Ruby interpreter links. `zlib-rs` (through flate2) is a valid zlib
//! implementation but not bit-identical to zlib's deflate: on `TestTTF` the
//! `cmap` table is 94 bytes instead of 90 and `name` 515 instead of 531, so
//! the tiers' WOFF files differ (#192). The no-C rule
//! (`scripts/check-no-c.sh`) forbids linking libz, so this module ports the
//! paths zlib 1.3.1 takes at this configuration:
//!
//! * `fill_window`, `longest_match` (the generic path; the `UNALIGNED_OK`
//!   variant computes the same match lengths and starts),
//! * `deflate_slow` (the level 4-9 function),
//! * `trees.c`: `build_tree`/`gen_bitlen`/`gen_codes`/`scan_tree`/`send_tree`/
//!   `build_bl_tree`/`compress_block`/`_tr_flush_block`, including the
//!   `static_ltree`/`static_dtree`/`_dist_code`/`_length_code` tables from
//!   `tr_static_init`.
//!
//! Only the one-shot `Z_FINISH` zlib-wrapped call is implemented (header
//! `78 9c`, Adler-32 trailer); that is what `Zlib::Deflate.deflate(data, 6)`
//! does. The port follows zlib's control flow and integer widths closely so
//! the emitted bitstream matches byte for byte (see the tests at the bottom,
//! whose hashes come from Ruby's libz 1.3.1).

use std::sync::LazyLock;

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const MIN_LOOKAHEAD: usize = MAX_MATCH + MIN_MATCH + 1;
const W_BITS: usize = 15;
const W_SIZE: usize = 1 << W_BITS;
const W_MASK: usize = W_SIZE - 1;
const MAX_DIST: usize = W_SIZE - MIN_LOOKAHEAD;
const HASH_BITS: usize = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
const HASH_MASK: usize = HASH_SIZE - 1;
const HASH_SHIFT: usize = (HASH_BITS + MIN_MATCH - 1) / MIN_MATCH;
const WINDOW_SIZE: usize = 2 * W_SIZE;
const LIT_BUFSIZE: usize = 1 << 14;
const SYM_END: usize = (LIT_BUFSIZE - 1) * 3;
const TOO_FAR: usize = 4096;

/// Level 6 entry of zlib's `configuration_table` (deflate_slow).
const GOOD_MATCH: usize = 8;
const MAX_LAZY_MATCH: usize = 16;
const NICE_MATCH: usize = 128;
const MAX_CHAIN_LENGTH: usize = 128;

const LENGTH_CODES: usize = 29;
const LITERALS: usize = 256;
const L_CODES: usize = LITERALS + 1 + LENGTH_CODES;
const D_CODES: usize = 30;
const BL_CODES: usize = 19;
const HEAP_SIZE: usize = 2 * L_CODES + 1;
const MAX_BITS: usize = 15;
const MAX_BL_BITS: usize = 7;
const END_BLOCK: usize = 256;
const REP_3_6: usize = 16;
const REPZ_3_10: usize = 17;
const REPZ_11_138: usize = 18;
const DIST_CODE_LEN: usize = 512;
const STATIC_TREES: u16 = 1;
const DYN_TREES: u16 = 2;

const EXTRA_LBITS: [i32; LENGTH_CODES] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const EXTRA_DBITS: [i32; D_CODES] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const EXTRA_BLBITS: [i32; BL_CODES] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
const BL_ORDER: [usize; BL_CODES] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// zlib's `ct_data`: the two unions (`freq`/`code`, `dad`/`len`) kept as raw
/// halves so the tree code can overwrite them exactly as C does.
#[derive(Clone, Copy, Default)]
struct CtData {
    fc: u16,
    dl: u16,
}

impl CtData {
    fn freq(&self) -> u16 {
        self.fc
    }
    fn set_freq(&mut self, f: u16) {
        self.fc = f;
    }
    fn code(&self) -> u16 {
        self.fc
    }
    fn set_code(&mut self, c: u16) {
        self.fc = c;
    }
    fn dad(&self) -> u16 {
        self.dl
    }
    fn set_dad(&mut self, d: u16) {
        self.dl = d;
    }
    fn len(&self) -> u16 {
        self.dl
    }
    fn set_len(&mut self, l: u16) {
        self.dl = l;
    }
}

/// The tables `tr_static_init` builds once at runtime.
struct StaticTables {
    static_ltree: Vec<CtData>,
    static_dtree: Vec<CtData>,
    dist_code: [u8; DIST_CODE_LEN],
    length_code: [u8; MAX_MATCH - MIN_MATCH + 1],
    base_length: [i32; LENGTH_CODES],
    base_dist: [i32; D_CODES],
}

fn bi_reverse(mut code: u32, mut len: i32) -> u32 {
    let mut res = 0u32;
    loop {
        res |= code & 1;
        code >>= 1;
        res <<= 1;
        len -= 1;
        if len <= 0 {
            break;
        }
    }
    res >> 1
}

fn gen_codes(tree: &mut [CtData], max_code: i32, bl_count: &[u16; MAX_BITS + 1]) {
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut code: u32 = 0;
    for bits in 1..=MAX_BITS {
        code = (code + bl_count[bits - 1] as u32) << 1;
        next_code[bits] = code as u16;
    }
    for n in 0..=max_code as usize {
        let len = tree[n].len() as usize;
        if len == 0 {
            continue;
        }
        let c = next_code[len];
        next_code[len] = next_code[len].wrapping_add(1);
        tree[n].set_code(bi_reverse(c as u32, len as i32) as u16);
    }
}

fn static_tables() -> &'static StaticTables {
    static TABLES: LazyLock<StaticTables> = LazyLock::new(|| {
        let mut static_ltree = vec![CtData::default(); L_CODES + 2];
        let mut static_dtree = vec![CtData::default(); D_CODES];
        let mut dist_code = [0u8; DIST_CODE_LEN];
        let mut length_code = [0u8; MAX_MATCH - MIN_MATCH + 1];
        let mut base_length = [0i32; LENGTH_CODES];
        let mut base_dist = [0i32; D_CODES];

        // length (0..255) -> length code (0..28)
        let mut length = 0usize;
        let mut code = 0usize;
        while code < LENGTH_CODES - 1 {
            base_length[code] = length as i32;
            for _ in 0..(1 << EXTRA_LBITS[code]) {
                length_code[length] = code as u8;
                length += 1;
            }
            code += 1;
        }
        // length 255 (match length 258): use code 28
        length_code[length - 1] = code as u8;

        // dist (0..32K) -> dist code (0..29)
        let mut dist = 0usize;
        let mut code = 0usize;
        while code < 16 {
            base_dist[code] = dist as i32;
            for _ in 0..(1 << EXTRA_DBITS[code]) {
                dist_code[dist] = code as u8;
                dist += 1;
            }
            code += 1;
        }
        dist >>= 7;
        while code < D_CODES {
            base_dist[code] = (dist << 7) as i32;
            for _ in 0..(1 << (EXTRA_DBITS[code] - 7)) {
                dist_code[256 + dist] = code as u8;
                dist += 1;
            }
            code += 1;
        }

        // static literal tree
        let mut bl_count = [0u16; MAX_BITS + 1];
        let mut n = 0usize;
        while n <= 143 {
            static_ltree[n].set_len(8);
            bl_count[8] += 1;
            n += 1;
        }
        while n <= 255 {
            static_ltree[n].set_len(9);
            bl_count[9] += 1;
            n += 1;
        }
        while n <= 279 {
            static_ltree[n].set_len(7);
            bl_count[7] += 1;
            n += 1;
        }
        while n <= 287 {
            static_ltree[n].set_len(8);
            bl_count[8] += 1;
            n += 1;
        }
        gen_codes(&mut static_ltree, (L_CODES + 1) as i32, &bl_count);

        // static distance tree
        for (n, d) in static_dtree.iter_mut().enumerate() {
            d.set_len(5);
            d.set_code(bi_reverse(n as u32, 5) as u16);
        }

        StaticTables {
            static_ltree,
            static_dtree,
            dist_code,
            length_code,
            base_length,
            base_dist,
        }
    });
    &TABLES
}

fn d_code(tables: &StaticTables, dist: usize) -> usize {
    if dist < 256 {
        tables.dist_code[dist] as usize
    } else {
        tables.dist_code[256 + (dist >> 7)] as usize
    }
}

fn smaller(tree: &[CtData], n: i32, m: i32, depth: &[u8]) -> bool {
    tree[n as usize].freq() < tree[m as usize].freq()
        || (tree[n as usize].freq() == tree[m as usize].freq()
            && depth[n as usize] <= depth[m as usize])
}

fn pqdownheap(tree: &[CtData], heap: &mut [i32], heap_len: i32, depth: &[u8], k: i32) {
    let v = heap[k as usize];
    let mut k = k;
    let mut j = k << 1;
    while j <= heap_len {
        if j < heap_len && smaller(tree, heap[(j + 1) as usize], heap[j as usize], depth) {
            j += 1;
        }
        if smaller(tree, v, heap[j as usize], depth) {
            break;
        }
        heap[k as usize] = heap[j as usize];
        k = j;
        j <<= 1;
    }
    heap[k as usize] = v;
}

#[allow(clippy::too_many_arguments)]
fn gen_bitlen(
    tree: &mut [CtData],
    max_code: i32,
    stree: Option<&[CtData]>,
    extra: Option<&[i32]>,
    extra_base: usize,
    max_length: usize,
    heap: &[i32],
    heap_max: i32,
    bl_count: &mut [u16; MAX_BITS + 1],
    opt_len: &mut u64,
    static_len: &mut u64,
) {
    bl_count.fill(0);

    tree[heap[heap_max as usize] as usize].set_len(0);

    let mut overflow: i32 = 0;
    let mut h = heap_max as usize + 1;
    while h < HEAP_SIZE {
        let n = heap[h] as usize;
        let mut bits = tree[tree[n].dad() as usize].len() as usize + 1;
        if bits > max_length {
            bits = max_length;
            overflow += 1;
        }
        tree[n].set_len(bits as u16);

        if n > max_code as usize {
            h += 1;
            continue;
        }

        bl_count[bits] += 1;
        let mut xbits = 0i32;
        if n >= extra_base {
            xbits = extra.unwrap()[n - extra_base];
        }
        let f = tree[n].freq() as u64;
        *opt_len = opt_len.wrapping_add(f.wrapping_mul((bits + xbits as usize) as u64));
        if let Some(st) = stree {
            *static_len =
                static_len.wrapping_add(f.wrapping_mul((st[n].len() as usize + xbits as usize) as u64));
        }
        h += 1;
    }
    if overflow == 0 {
        return;
    }

    loop {
        let mut bits = max_length - 1;
        while bl_count[bits] == 0 {
            bits -= 1;
        }
        bl_count[bits] -= 1;
        bl_count[bits + 1] += 2;
        bl_count[max_length] -= 1;
        overflow -= 2;
        if overflow <= 0 {
            break;
        }
    }

    // h is still HEAP_SIZE; recompute the lengths in increasing frequency.
    let mut h = h;
    for bits in (1..=max_length).rev() {
        let mut n = bl_count[bits];
        while n != 0 {
            h -= 1;
            let m = heap[h] as usize;
            if m > max_code as usize {
                continue;
            }
            if tree[m].len() as usize != bits {
                let delta = (bits as u64).wrapping_sub(tree[m].len() as u64);
                *opt_len = opt_len.wrapping_add(delta.wrapping_mul(tree[m].freq() as u64));
                tree[m].set_len(bits as u16);
            }
            n -= 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_tree(
    tree: &mut [CtData],
    elems: usize,
    stree: Option<&[CtData]>,
    extra: Option<&[i32]>,
    extra_base: usize,
    max_length: usize,
    heap: &mut [i32],
    depth: &mut [u8],
    bl_count: &mut [u16; MAX_BITS + 1],
    opt_len: &mut u64,
    static_len: &mut u64,
) -> i32 {
    let mut heap_len: i32 = 0;
    let mut heap_max: i32 = HEAP_SIZE as i32;
    let mut max_code: i32 = -1;

    for n in 0..elems {
        if tree[n].freq() != 0 {
            heap_len += 1;
            heap[heap_len as usize] = n as i32;
            max_code = n as i32;
            depth[n] = 0;
        } else {
            tree[n].set_len(0);
        }
    }

    // Force at least two codes of non zero frequency.
    while heap_len < 2 {
        let node = if max_code < 2 {
            max_code += 1;
            max_code
        } else {
            0
        };
        heap_len += 1;
        heap[heap_len as usize] = node;
        tree[node as usize].set_freq(1);
        depth[node as usize] = 0;
        *opt_len = opt_len.wrapping_sub(1);
        if let Some(st) = stree {
            *static_len = static_len.wrapping_sub(st[node as usize].len() as u64);
        }
    }

    for n in (1..=heap_len / 2).rev() {
        pqdownheap(tree, heap, heap_len, depth, n);
    }

    let mut node = elems as i32;
    loop {
        // pqremove: n = least, m = next least
        let n = heap[1];
        heap[1] = heap[heap_len as usize];
        heap_len -= 1;
        pqdownheap(tree, heap, heap_len, depth, 1);
        let m = heap[1];

        heap_max -= 1;
        heap[heap_max as usize] = n;
        heap_max -= 1;
        heap[heap_max as usize] = m;

        tree[node as usize].set_freq(tree[n as usize].freq() + tree[m as usize].freq());
        depth[node as usize] = depth[n as usize].max(depth[m as usize]) + 1;
        tree[n as usize].set_dad(node as u16);
        tree[m as usize].set_dad(node as u16);

        heap[1] = node;
        node += 1;
        pqdownheap(tree, heap, heap_len, depth, 1);

        if heap_len < 2 {
            break;
        }
    }
    heap_max -= 1;
    heap[heap_max as usize] = heap[1];

    gen_bitlen(
        tree,
        max_code,
        stree,
        extra,
        extra_base,
        max_length,
        heap,
        heap_max,
        bl_count,
        opt_len,
        static_len,
    );
    gen_codes(tree, max_code, bl_count);
    max_code
}

fn scan_tree(bl_tree: &mut [CtData], tree: &mut [CtData], max_code: i32) {
    let max_code = max_code as usize;
    let mut prevlen: i32 = -1;
    let mut nextlen = tree[0].len() as i32;
    let mut count = 0i32;
    let mut max_count = 7i32;
    let mut min_count = 4i32;
    if nextlen == 0 {
        max_count = 138;
        min_count = 3;
    }
    tree[max_code + 1].set_len(0xffff);

    for n in 0..=max_code {
        let curlen = nextlen;
        nextlen = tree[n + 1].len() as i32;
        count += 1;
        if count < max_count && curlen == nextlen {
            continue;
        } else if count < min_count {
            bl_tree[curlen as usize].fc = bl_tree[curlen as usize].fc.wrapping_add(count as u16);
        } else if curlen != 0 {
            if curlen != prevlen {
                bl_tree[curlen as usize].fc = bl_tree[curlen as usize].fc.wrapping_add(1);
            }
            bl_tree[REP_3_6].fc = bl_tree[REP_3_6].fc.wrapping_add(1);
        } else if count <= 10 {
            bl_tree[REPZ_3_10].fc = bl_tree[REPZ_3_10].fc.wrapping_add(1);
        } else {
            bl_tree[REPZ_11_138].fc = bl_tree[REPZ_11_138].fc.wrapping_add(1);
        }
        count = 0;
        prevlen = curlen;
        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        } else if curlen == nextlen {
            max_count = 6;
            min_count = 3;
        } else {
            max_count = 7;
            min_count = 4;
        }
    }
}

struct Deflater<'a> {
    input: &'a [u8],
    in_pos: usize,
    window: Vec<u8>,
    prev: Vec<u16>,
    head: Vec<u16>,
    ins_h: usize,
    strstart: usize,
    block_start: i64,
    lookahead: usize,
    match_length: usize,
    prev_length: usize,
    prev_match: usize,
    match_start: usize,
    match_available: bool,
    insert: usize,
    high_water: usize,

    dyn_ltree: Vec<CtData>,
    dyn_dtree: Vec<CtData>,
    bl_tree: Vec<CtData>,
    l_max_code: i32,
    d_max_code: i32,
    bl_count: [u16; MAX_BITS + 1],
    heap: [i32; HEAP_SIZE],
    depth: [u8; HEAP_SIZE],
    sym_buf: Vec<u8>,
    sym_next: usize,
    opt_len: u64,
    static_len: u64,

    bi_buf: u16,
    bi_valid: i32,
    out: Vec<u8>,
}

impl<'a> Deflater<'a> {
    fn new(input: &'a [u8]) -> Self {
        let mut d = Self {
            input,
            in_pos: 0,
            window: vec![0u8; WINDOW_SIZE],
            prev: vec![0u16; W_SIZE],
            head: vec![0u16; HASH_SIZE],
            ins_h: 0,
            strstart: 0,
            block_start: 0,
            lookahead: 0,
            match_length: MIN_MATCH - 1,
            prev_length: MIN_MATCH - 1,
            prev_match: 0,
            match_start: 0,
            match_available: false,
            insert: 0,
            high_water: 0,
            dyn_ltree: vec![CtData::default(); HEAP_SIZE],
            dyn_dtree: vec![CtData::default(); 2 * D_CODES + 1],
            bl_tree: vec![CtData::default(); 2 * BL_CODES + 1],
            l_max_code: 0,
            d_max_code: 0,
            bl_count: [0u16; MAX_BITS + 1],
            heap: [0i32; HEAP_SIZE],
            depth: [0u8; HEAP_SIZE],
            sym_buf: vec![0u8; LIT_BUFSIZE * 3],
            sym_next: 0,
            opt_len: 0,
            static_len: 0,
            bi_buf: 0,
            bi_valid: 0,
            out: Vec::new(),
        };
        d.init_block();
        d
    }

    fn init_block(&mut self) {
        for t in self.dyn_ltree.iter_mut() {
            t.set_freq(0);
        }
        for t in self.dyn_dtree.iter_mut() {
            t.set_freq(0);
        }
        for t in self.bl_tree.iter_mut() {
            t.set_freq(0);
        }
        self.dyn_ltree[END_BLOCK].set_freq(1);
        self.opt_len = 0;
        self.static_len = 0;
        self.sym_next = 0;
    }

    fn put_byte(&mut self, c: u8) {
        self.out.push(c);
    }

    fn put_short(&mut self, w: u16) {
        self.put_byte((w & 0xff) as u8);
        self.put_byte((w >> 8) as u8);
    }

    fn send_bits(&mut self, value: u16, length: i32) {
        let len = length;
        if self.bi_valid > 16 - len {
            let val = value as u32;
            self.bi_buf |= (val << self.bi_valid) as u16;
            let buf = self.bi_buf;
            self.put_short(buf);
            self.bi_buf = (val >> (16 - self.bi_valid)) as u16;
            self.bi_valid += len - 16;
        } else {
            self.bi_buf |= value << self.bi_valid;
            self.bi_valid += len;
        }
    }

    fn bi_windup(&mut self) {
        if self.bi_valid > 8 {
            let buf = self.bi_buf;
            self.put_short(buf);
        } else if self.bi_valid > 0 {
            self.put_byte(self.bi_buf as u8);
        }
        self.bi_buf = 0;
        self.bi_valid = 0;
    }

    fn send_code(&mut self, c: usize, tree: &[CtData]) {
        let data = tree[c];
        self.send_bits(data.code(), data.len() as i32);
    }

    fn send_bl_code(&mut self, c: usize) {
        let data = self.bl_tree[c];
        self.send_bits(data.code(), data.len() as i32);
    }

    fn send_tree(&mut self, tree: &mut [CtData], max_code: i32) {
        let max_code = max_code as usize;
        let mut prevlen: i32 = -1;
        let mut nextlen = tree[0].len() as i32;
        let mut count = 0i32;
        let mut max_count = 7i32;
        let mut min_count = 4i32;
        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        }

        for n in 0..=max_code {
            let curlen = nextlen;
            nextlen = tree[n + 1].len() as i32;
            count += 1;
            if count < max_count && curlen == nextlen {
                continue;
            } else if count < min_count {
                loop {
                    self.send_bl_code(curlen as usize);
                    count -= 1;
                    if count == 0 {
                        break;
                    }
                }
            } else if curlen != 0 {
                if curlen != prevlen {
                    self.send_bl_code(curlen as usize);
                    count -= 1;
                }
                self.send_bl_code(REP_3_6);
                self.send_bits((count - 3) as u16, 2);
            } else if count <= 10 {
                self.send_bl_code(REPZ_3_10);
                self.send_bits((count - 3) as u16, 3);
            } else {
                self.send_bl_code(REPZ_11_138);
                self.send_bits((count - 11) as u16, 7);
            }
            count = 0;
            prevlen = curlen;
            if nextlen == 0 {
                max_count = 138;
                min_count = 3;
            } else if curlen == nextlen {
                max_count = 6;
                min_count = 3;
            } else {
                max_count = 7;
                min_count = 4;
            }
        }
    }

    /// `build_bl_tree`: returns `max_blindex`; updates `self.opt_len`.
    fn build_bl_tree(&mut self) -> usize {
        let l_max = self.l_max_code;
        let d_max = self.d_max_code;
        scan_tree(&mut self.bl_tree, &mut self.dyn_ltree, l_max);
        scan_tree(&mut self.bl_tree, &mut self.dyn_dtree, d_max);

        let mut opt_len = self.opt_len;
        let mut static_len = self.static_len;
        let bl_count = &mut self.bl_count;
        let max_code = build_tree(
            &mut self.bl_tree,
            BL_CODES,
            None,
            Some(&EXTRA_BLBITS),
            0,
            MAX_BL_BITS,
            &mut self.heap,
            &mut self.depth,
            bl_count,
            &mut opt_len,
            &mut static_len,
        );
        let _ = max_code;
        self.opt_len = opt_len;

        let mut max_blindex = BL_CODES - 1;
        while max_blindex >= 3 {
            if self.bl_tree[BL_ORDER[max_blindex]].len() != 0 {
                break;
            }
            max_blindex -= 1;
        }
        self.opt_len += 3 * (max_blindex as u64 + 1) + 5 + 5 + 4;
        max_blindex
    }

    fn send_all_trees(&mut self, lcodes: usize, dcodes: usize, blcodes: usize) {
        self.send_bits((lcodes - 257) as u16, 5);
        self.send_bits((dcodes - 1) as u16, 5);
        self.send_bits((blcodes - 4) as u16, 4);
        for rank in 0..blcodes {
            let len = self.bl_tree[BL_ORDER[rank]].len();
            self.send_bits(len, 3);
        }
        let l_max = lcodes as i32 - 1;
        let d_max = dcodes as i32 - 1;
        let mut dyn_ltree = std::mem::take(&mut self.dyn_ltree);
        let mut dyn_dtree = std::mem::take(&mut self.dyn_dtree);
        self.send_tree(&mut dyn_ltree, l_max);
        self.send_tree(&mut dyn_dtree, d_max);
        self.dyn_ltree = dyn_ltree;
        self.dyn_dtree = dyn_dtree;
    }

    fn compress_block(&mut self, ltree: &[CtData], dtree: &[CtData]) {
        let tables = static_tables();
        let mut sx = 0usize;
        let sym_next = self.sym_next;
        while sx < sym_next {
            let dist = self.sym_buf[sx] as usize + ((self.sym_buf[sx + 1] as usize) << 8);
            let lc = self.sym_buf[sx + 2] as usize;
            sx += 3;
            if dist == 0 {
                self.send_code(lc, ltree);
            } else {
                let code = tables.length_code[lc] as usize;
                self.send_code(code + LITERALS + 1, ltree);
                let extra = EXTRA_LBITS[code];
                if extra != 0 {
                    let v = lc - tables.base_length[code] as usize;
                    self.send_bits(v as u16, extra);
                }
                let dist = dist - 1;
                let code = d_code(tables, dist);
                self.send_code(code, dtree);
                let extra = EXTRA_DBITS[code];
                if extra != 0 {
                    let v = dist - tables.base_dist[code] as usize;
                    self.send_bits(v as u16, extra);
                }
            }
        }
        self.send_code(END_BLOCK, ltree);
    }

    fn flush_block(&mut self, buf_start: Option<usize>, stored_len: usize, last: bool) {
        let tables = static_tables();

        let mut opt_len = self.opt_len;
        let mut static_len = self.static_len;

        let l_max = build_tree(
            &mut self.dyn_ltree,
            L_CODES,
            Some(&tables.static_ltree),
            Some(&EXTRA_LBITS),
            LITERALS + 1,
            MAX_BITS,
            &mut self.heap,
            &mut self.depth,
            &mut self.bl_count,
            &mut opt_len,
            &mut static_len,
        );
        self.l_max_code = l_max;

        let d_max = build_tree(
            &mut self.dyn_dtree,
            D_CODES,
            Some(&tables.static_dtree),
            Some(&EXTRA_DBITS),
            0,
            MAX_BITS,
            &mut self.heap,
            &mut self.depth,
            &mut self.bl_count,
            &mut opt_len,
            &mut static_len,
        );
        self.d_max_code = d_max;
        self.opt_len = opt_len;
        self.static_len = static_len;

        let max_blindex = self.build_bl_tree();

        let mut opt_lenb = (self.opt_len + 3 + 7) >> 3;
        let static_lenb = (self.static_len + 3 + 7) >> 3;
        if static_lenb <= opt_lenb {
            opt_lenb = static_lenb;
        }

        if stored_len + 4 <= opt_lenb as usize && buf_start.is_some() {
            // _tr_stored_block
            self.send_bits(last as u16, 3);
            self.bi_windup();
            self.put_short(stored_len as u16);
            self.put_short(!(stored_len as u16));
            let start = buf_start.unwrap();
            let data: Vec<u8> = self.window[start..start + stored_len].to_vec();
            self.out.extend_from_slice(&data);
        } else if static_lenb == opt_lenb {
            self.send_bits((STATIC_TREES << 1) + last as u16, 3);
            let ltree = tables.static_ltree.clone();
            let dtree = tables.static_dtree.clone();
            self.compress_block(&ltree, &dtree);
        } else {
            self.send_bits((DYN_TREES << 1) + last as u16, 3);
            self.send_all_trees(
                (self.l_max_code + 1) as usize,
                (self.d_max_code + 1) as usize,
                max_blindex + 1,
            );
            let ltree = self.dyn_ltree.clone();
            let dtree = self.dyn_dtree.clone();
            self.compress_block(&ltree, &dtree);
        }
        self.init_block();
        if last {
            self.bi_windup();
        }
    }

    fn flush_block_only(&mut self, last: bool) {
        let block_start = self.block_start;
        let buf_start = if block_start >= 0 {
            Some(block_start as usize)
        } else {
            None
        };
        let stored_len = (self.strstart as i64 - block_start) as usize;
        self.flush_block(buf_start, stored_len, last);
        self.block_start = self.strstart as i64;
    }

    fn update_hash(&mut self, c: u8) {
        self.ins_h = ((self.ins_h << HASH_SHIFT) ^ (c as usize)) & HASH_MASK;
    }

    fn insert_string(&mut self, str: usize) -> u16 {
        let c = self.window[str + (MIN_MATCH - 1)];
        self.update_hash(c);
        let head = self.head[self.ins_h];
        self.prev[str & W_MASK] = head;
        self.head[self.ins_h] = str as u16;
        head
    }

    fn slide_hash(&mut self) {
        let wsize = W_SIZE as u16;
        for m in self.head.iter_mut() {
            *m = if *m >= wsize { *m - wsize } else { 0 };
        }
        for m in self.prev.iter_mut() {
            *m = if *m >= wsize { *m - wsize } else { 0 };
        }
    }

    fn fill_window(&mut self) {
        let wsize = W_SIZE;
        loop {
            let mut more = WINDOW_SIZE - self.lookahead - self.strstart;

            if self.strstart >= wsize + MAX_DIST {
                let n = wsize - more;
                self.window.copy_within(wsize..wsize + n, 0);
                self.match_start = self.match_start.wrapping_sub(wsize);
                self.strstart -= wsize;
                self.block_start -= wsize as i64;
                if self.insert > self.strstart {
                    self.insert = self.strstart;
                }
                self.slide_hash();
                more += wsize;
            }
            if self.in_pos >= self.input.len() {
                break;
            }

            let avail = self.input.len() - self.in_pos;
            let n = avail.min(more);
            let start = self.strstart + self.lookahead;
            self.window[start..start + n].copy_from_slice(&self.input[self.in_pos..self.in_pos + n]);
            self.in_pos += n;
            self.lookahead += n;

            if self.lookahead + self.insert >= MIN_MATCH {
                let mut str = self.strstart - self.insert;
                self.ins_h = self.window[str] as usize;
                let b1 = self.window[str + 1];
                self.update_hash(b1);
                while self.insert > 0 {
                    let c = self.window[str + MIN_MATCH - 1];
                    self.update_hash(c);
                    self.prev[str & W_MASK] = self.head[self.ins_h];
                    self.head[self.ins_h] = str as u16;
                    str += 1;
                    self.insert -= 1;
                    if self.lookahead + self.insert < MIN_MATCH {
                        break;
                    }
                }
            }

            if !(self.lookahead < MIN_LOOKAHEAD && self.in_pos < self.input.len()) {
                break;
            }
        }

        if self.high_water < WINDOW_SIZE {
            let curr = self.strstart + self.lookahead;
            if self.high_water < curr {
                let mut init = WINDOW_SIZE - curr;
                if init > MAX_MATCH {
                    init = MAX_MATCH;
                }
                for b in &mut self.window[curr..curr + init] {
                    *b = 0;
                }
                self.high_water = curr + init;
            } else if self.high_water < curr + MAX_MATCH {
                let mut init = curr + MAX_MATCH - self.high_water;
                if init > WINDOW_SIZE - self.high_water {
                    init = WINDOW_SIZE - self.high_water;
                }
                let hw = self.high_water;
                for b in &mut self.window[hw..hw + init] {
                    *b = 0;
                }
                self.high_water += init;
            }
        }
    }

    fn longest_match(&mut self, mut cur_match: usize) -> usize {
        let mut chain_length = MAX_CHAIN_LENGTH;
        let scan = self.strstart;
        let mut best_len = self.prev_length;
        let nice_match = NICE_MATCH.min(self.lookahead);
        let limit = if self.strstart > MAX_DIST {
            self.strstart - MAX_DIST
        } else {
            0
        };
        let mut scan_end1 = self.window[scan + best_len - 1];
        let mut scan_end = self.window[scan + best_len];

        if self.prev_length >= GOOD_MATCH {
            chain_length >>= 2;
        }

        loop {
            let match_pos = cur_match;
            if self.window[match_pos + best_len] == scan_end
                && self.window[match_pos + best_len - 1] == scan_end1
                && self.window[match_pos] == self.window[scan]
                && self.window[match_pos + 1] == self.window[scan + 1]
            {
                let strend = scan + MAX_MATCH;
                let mut scan_p = scan + 2;
                let mut match_p = match_pos + 2;
                loop {
                    let mut equal = true;
                    for _ in 0..8 {
                        scan_p += 1;
                        match_p += 1;
                        if self.window[scan_p] != self.window[match_p] {
                            equal = false;
                            break;
                        }
                    }
                    if !(equal && scan_p < strend) {
                        break;
                    }
                }
                let len = MAX_MATCH - (strend - scan_p);
                if len > best_len {
                    self.match_start = match_pos;
                    best_len = len;
                    if len >= nice_match {
                        break;
                    }
                    scan_end1 = self.window[scan + best_len - 1];
                    scan_end = self.window[scan + best_len];
                }
            }

            cur_match = self.prev[cur_match & W_MASK] as usize;
            if cur_match <= limit {
                break;
            }
            chain_length -= 1;
            if chain_length == 0 {
                break;
            }
        }

        if best_len <= self.lookahead {
            best_len
        } else {
            self.lookahead
        }
    }

    /// `_tr_tally_lit` for a literal byte; returns whether the block is full.
    fn tally_lit(&mut self, lc: u8) -> bool {
        self.sym_buf[self.sym_next] = 0;
        self.sym_buf[self.sym_next + 1] = 0;
        self.sym_buf[self.sym_next + 2] = lc;
        self.sym_next += 3;
        let c = lc as usize;
        let f = self.dyn_ltree[c].freq().wrapping_add(1);
        self.dyn_ltree[c].set_freq(f);
        self.sym_next == SYM_END
    }

    /// `_tr_tally_dist` with `lc` = match length - MIN_MATCH.
    fn tally_dist(&mut self, distance: usize, lc: usize) -> bool {
        let dist = distance as u16;
        self.sym_buf[self.sym_next] = (dist & 0xff) as u8;
        self.sym_buf[self.sym_next + 1] = (dist >> 8) as u8;
        self.sym_buf[self.sym_next + 2] = lc as u8;
        self.sym_next += 3;
        let tables = static_tables();
        let lcode = tables.length_code[lc] as usize + LITERALS + 1;
        let f = self.dyn_ltree[lcode].freq().wrapping_add(1);
        self.dyn_ltree[lcode].set_freq(f);
        let dcode = d_code(tables, distance - 1);
        let f = self.dyn_dtree[dcode].freq().wrapping_add(1);
        self.dyn_dtree[dcode].set_freq(f);
        self.sym_next == SYM_END
    }

    fn deflate_slow(&mut self) {
        loop {
            if self.lookahead < MIN_LOOKAHEAD {
                self.fill_window();
                if self.lookahead == 0 {
                    break;
                }
            }

            let mut hash_head = 0usize;
            if self.lookahead >= MIN_MATCH {
                hash_head = self.insert_string(self.strstart) as usize;
            }

            self.prev_length = self.match_length;
            self.prev_match = self.match_start;
            self.match_length = MIN_MATCH - 1;

            if hash_head != 0
                && self.prev_length < MAX_LAZY_MATCH
                && self.strstart - hash_head <= MAX_DIST
            {
                self.match_length = self.longest_match(hash_head);
                if self.match_length <= 5
                    && self.match_length == MIN_MATCH
                    && self.strstart - self.match_start > TOO_FAR
                {
                    self.match_length = MIN_MATCH - 1;
                }
            }

            if self.prev_length >= MIN_MATCH && self.match_length <= self.prev_length {
                let max_insert = self.strstart + self.lookahead - MIN_MATCH;
                let bflush =
                    self.tally_dist(self.strstart - 1 - self.prev_match, self.prev_length - MIN_MATCH);
                self.lookahead -= self.prev_length - 1;
                self.prev_length -= 2;
                loop {
                    self.strstart += 1;
                    if self.strstart <= max_insert {
                        self.insert_string(self.strstart);
                    }
                    self.prev_length -= 1;
                    if self.prev_length == 0 {
                        break;
                    }
                }
                self.match_available = false;
                self.match_length = MIN_MATCH - 1;
                self.strstart += 1;
                if bflush {
                    self.flush_block_only(false);
                }
            } else if self.match_available {
                let lc = self.window[self.strstart - 1];
                let bflush = self.tally_lit(lc);
                if bflush {
                    self.flush_block_only(false);
                }
                self.strstart += 1;
                self.lookahead -= 1;
            } else {
                self.match_available = true;
                self.strstart += 1;
                self.lookahead -= 1;
            }
        }
        if self.match_available {
            let lc = self.window[self.strstart - 1];
            self.tally_lit(lc);
            self.match_available = false;
        }
        self.insert = if self.strstart < MIN_MATCH - 1 {
            self.strstart
        } else {
            MIN_MATCH - 1
        };
        // FLUSH_BLOCK(s, 1): last block, then windup.
        self.flush_block_only(true);
        self.bi_windup();
    }
}

fn adler32(data: &[u8]) -> u32 {
    const BASE: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % BASE;
        b = (b + a) % BASE;
    }
    (b << 16) | a
}

/// `Zlib::Deflate.deflate(data, 6)`: the zlib wrapper (`78 9c`), the level-6
/// deflate stream and the big-endian Adler-32 trailer, byte for byte.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut d = Deflater::new(data);
    d.out.extend_from_slice(&[0x78, 0x9c]);
    d.deflate_slow();
    let sum = adler32(data);
    d.out.extend_from_slice(&sum.to_be_bytes());
    d.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(data: &[u8]) -> String {
        data.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn empty_input_matches_zlib() {
        // Ruby: Zlib::Deflate.deflate("", 6)
        assert_eq!(hex(&deflate(b"")), "789c030000000001");
    }

    #[test]
    fn repeated_byte_matches_zlib() {
        // Ruby: Zlib::Deflate.deflate("a" * 100, 6)
        assert_eq!(hex(&deflate(&vec![b'a'; 100])), "789c4b4ca43d00007a4725e5");
    }

    #[test]
    fn short_text_matches_zlib() {
        // Ruby: Zlib::Deflate.deflate("hello hello hello hello", 6)
        assert_eq!(
            hex(&deflate(b"hello hello hello hello")),
            "789ccb48cdc9c957c8402701680308b1"
        );
    }
}
