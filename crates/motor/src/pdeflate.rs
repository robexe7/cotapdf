//! Parallel speculative RFC 1951 (DEFLATE / zlib) decompressor.
//!
//! Splits large Flate streams into independent compressed chunks by locating
//! strictly verified dynamic Huffman block boundaries in parallel. Each worker
//! decodes its chunk using a high-speed 64-bit bit-buffer + 10-bit Huffman
//! marker decoder, automatically handing off to `flate2::Decompress` (`zlib-rs`
//! SIMD) whenever the trailing 32 KiB sliding window becomes concrete, or
//! finishing the chunk directly in marker mode when LZ77 back-references persist.
//!
//! Every chunk boundary is strictly verified at the exact bit offset; if any
//! boundary ever fails verification, decompression falls back cleanly with zero
//! data loss.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use flate2::{Decompress, FlushDecompress, Status};

pub const WINDOW_SIZE: usize = 32_768;
pub const MARKER_FLAG: u16 = 0x8000;
pub const MARKER_MASK: u16 = 0x7FFF;

/// RFC 1951 code-length alphabet permutation order.
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Validates a standard zlib header (no preset dictionary) and returns the raw
/// DEFLATE payload slice (excluding the 2-byte header and 4-byte Adler-32 trailer).
pub fn zlib_deflate_slice(raw: &[u8]) -> Option<&[u8]> {
    if raw.len() < 10 {
        return None;
    }
    let cmf = raw[0];
    let flg = raw[1];
    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 {
        return None;
    }
    if (flg & 0x20) != 0 {
        return None;
    }
    if (((cmf as u16) << 8) | (flg as u16)) % 31 != 0 {
        return None;
    }
    Some(&raw[2..raw.len() - 4])
}

/// Fast 64-bit buffered bit reader over a raw DEFLATE byte slice.
#[derive(Clone, Copy)]
struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    buf: u64,
    nbits: u32,
}

impl<'a> BitReader<'a> {
    #[inline(always)]
    fn new(data: &'a [u8], bit_pos: u64) -> Self {
        let byte_pos = (bit_pos >> 3) as usize;
        let rem = (bit_pos & 7) as u32;
        let mut r = Self {
            data,
            byte_pos,
            buf: 0,
            nbits: 0,
        };
        r.refill();
        if rem > 0 {
            if r.nbits >= rem {
                r.buf >>= rem;
                r.nbits -= rem;
            } else {
                r.buf = 0;
                r.nbits = 0;
            }
        }
        r
    }

    #[inline(always)]
    fn bit_pos(&self) -> u64 {
        (self.byte_pos as u64) * 8 - (self.nbits as u64)
    }

    #[inline(always)]
    fn refill(&mut self) {
        if self.nbits <= 32 {
            if self.byte_pos + 4 <= self.data.len() {
                let v = u32::from_le_bytes([
                    self.data[self.byte_pos],
                    self.data[self.byte_pos + 1],
                    self.data[self.byte_pos + 2],
                    self.data[self.byte_pos + 3],
                ]);
                self.buf |= (v as u64) << self.nbits;
                self.nbits += 32;
                self.byte_pos += 4;
            } else {
                while self.nbits <= 56 && self.byte_pos < self.data.len() {
                    self.buf |= (self.data[self.byte_pos] as u64) << self.nbits;
                    self.nbits += 8;
                    self.byte_pos += 1;
                }
            }
        }
    }

    #[inline(always)]
    fn read_bits(&mut self, n: u32) -> Option<u32> {
        if self.nbits < n {
            self.refill();
            if self.nbits < n {
                return None;
            }
        }
        let v = (self.buf as u32) & ((1u32 << n) - 1);
        self.buf >>= n;
        self.nbits -= n;
        Some(v)
    }

    #[inline(always)]
    fn align_byte(&mut self) {
        let drop = self.nbits & 7;
        self.buf >>= drop;
        self.nbits -= drop;
    }
}

/// Fast canonical Huffman decoder with 10-bit primary table (2 KiB, L1-resident)
/// and 5-bit secondary tables for 11..=15-bit codes.
const FAST_BITS: usize = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;
const FAST_MASK: usize = FAST_SIZE - 1;
const SLOW_BITS: usize = 15 - FAST_BITS;
const SLOW_SIZE: usize = 1 << SLOW_BITS;
const SLOW_MASK: usize = SLOW_SIZE - 1;

struct HuffTable {
    /// Entry format: `(symbol << 4) | bit_len` (0 means invalid).
    /// High bit `0x8000` means secondary table at `slow[entry & 0x7FFF..]`.
    fast: [u16; FAST_SIZE],
    slow: Vec<u16>,
    max_bits: u8,
}

impl HuffTable {
    fn build(lengths: &[u8], allow_single_code: bool) -> Option<Self> {
        let mut counts = [0u16; 16];
        let mut max_bits = 0usize;
        let mut non_zero = 0usize;
        for &l in lengths {
            if l > 15 {
                return None;
            }
            if l > 0 {
                counts[l as usize] += 1;
                max_bits = max_bits.max(l as usize);
                non_zero += 1;
            }
        }
        if non_zero == 0 {
            return if allow_single_code {
                Some(Self {
                    fast: [0; FAST_SIZE],
                    slow: Vec::new(),
                    max_bits: 0,
                })
            } else {
                None
            };
        }
        let mut left: i32 = 1;
        for bits in 1..=max_bits {
            left <<= 1;
            left -= counts[bits] as i32;
            if left < 0 {
                return None;
            }
        }
        if left != 0 && !(allow_single_code && non_zero == 1 && max_bits == 1) {
            return None;
        }

        let mut next_code = [0u16; 16];
        let mut code = 0u16;
        for bits in 1..=15 {
            code = (code + counts[bits - 1]) << 1;
            next_code[bits] = code;
        }

        let mut fast = [0u16; FAST_SIZE];
        let mut slow: Vec<u16> = Vec::new();
        let mut sub_index = [0xFFFFu16; FAST_SIZE];

        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let len_u = len as usize;
            let c = next_code[len_u];
            next_code[len_u] += 1;
            let rev = (c.reverse_bits() >> (16 - len_u)) as usize;
            let entry = ((sym as u16) << 4) | (len as u16);
            if len_u <= FAST_BITS {
                let step = 1usize << len_u;
                let mut idx = rev;
                while idx < FAST_SIZE {
                    fast[idx] = entry;
                    idx += step;
                }
            } else {
                let prefix = rev & FAST_MASK;
                let base = if sub_index[prefix] == 0xFFFF {
                    let off = slow.len();
                    if off >= 0x7FFF {
                        return None;
                    }
                    slow.resize(off + SLOW_SIZE, 0);
                    sub_index[prefix] = off as u16;
                    fast[prefix] = 0x8000 | (off as u16);
                    off
                } else {
                    sub_index[prefix] as usize
                };
                let rem_len = len_u - FAST_BITS;
                let step = 1usize << rem_len;
                let mut idx = rev >> FAST_BITS;
                while idx < SLOW_SIZE {
                    slow[base + idx] = entry;
                    idx += step;
                }
            }
        }

        Some(Self {
            fast,
            slow,
            max_bits: max_bits as u8,
        })
    }

    #[inline(always)]
    fn decode(&self, br: &mut BitReader<'_>) -> Option<u16> {
        if br.nbits < 15 {
            br.refill();
        }
        let bits = br.buf as usize;
        let e = self.fast[bits & FAST_MASK];
        let entry = if (e & 0x8000) == 0 {
            e
        } else {
            let off = (e & 0x7FFF) as usize;
            self.slow[off + ((bits >> FAST_BITS) & SLOW_MASK)]
        };
        let len = (entry & 0x0F) as u32;
        if len == 0 || len > br.nbits {
            return None;
        }
        br.buf >>= len;
        br.nbits -= len;
        Some(entry >> 4)
    }
}

fn build_fixed_tables() -> (HuffTable, HuffTable) {
    let mut lit = [0u8; 288];
    lit[0..=143].fill(8);
    lit[144..=255].fill(9);
    lit[256..=279].fill(7);
    lit[280..=287].fill(8);
    let dist = [5u8; 32];
    (
        HuffTable::build(&lit, false).unwrap(),
        HuffTable::build(&dist, false).unwrap(),
    )
}

fn read_dynamic_tables(br: &mut BitReader<'_>) -> Option<(HuffTable, HuffTable)> {
    let hdr = br.read_bits(14)?;
    let hlit = (hdr & 31) as usize + 257;
    let hdist = ((hdr >> 5) & 31) as usize + 1;
    let hclen = ((hdr >> 10) & 15) as usize + 4;
    if hlit > 286 || hdist > 30 {
        return None;
    }

    let mut cl_lens = [0u8; 19];
    for i in 0..hclen {
        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
    }
    let cl_table = HuffTable::build(&cl_lens, true)?;

    let total = hlit + hdist;
    let mut lens = [0u8; 316];
    let mut idx = 0usize;
    while idx < total {
        let sym = cl_table.decode(br)?;
        match sym {
            0..=15 => {
                lens[idx] = sym as u8;
                idx += 1;
            }
            16 => {
                if idx == 0 {
                    return None;
                }
                let rep = br.read_bits(2)? as usize + 3;
                if idx + rep > total {
                    return None;
                }
                let prev = lens[idx - 1];
                lens[idx..idx + rep].fill(prev);
                idx += rep;
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                if idx + rep > total {
                    return None;
                }
                lens[idx..idx + rep].fill(0);
                idx += rep;
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                if idx + rep > total {
                    return None;
                }
                lens[idx..idx + rep].fill(0);
                idx += rep;
            }
            _ => return None,
        }
    }
    if lens[256] == 0 {
        return None;
    }
    let lit_table = HuffTable::build(&lens[..hlit], false)?;
    let dist_table = HuffTable::build(&lens[hlit..total], true)?;
    Some((lit_table, dist_table))
}

/// Verifies that `br` decodes at least `min_syms` valid Huffman/LZ77 symbols
/// across one or more consecutive valid DEFLATE blocks.
fn verify_deflate_run(mut br: BitReader<'_>, min_syms: usize) -> bool {
    let total_bits = (br.data.len() as u64) * 8;
    let mut fixed: Option<(HuffTable, HuffTable)> = None;
    let mut total_syms = 0usize;
    let mut blocks = 0usize;

    while total_syms < min_syms && blocks < 16 {
        let Some(hdr) = br.read_bits(3) else {
            return false;
        };
        let bfinal = (hdr & 1) != 0;
        let btype = hdr >> 1;
        blocks += 1;
        match btype {
            0 => {
                br.align_byte();
                let Some(len) = br.read_bits(16) else {
                    return false;
                };
                let Some(nlen) = br.read_bits(16) else {
                    return false;
                };
                if (len ^ nlen) != 0xFFFF {
                    return false;
                }
                let next_pos = br.bit_pos() + (len as u64) * 8;
                if next_pos > total_bits {
                    return false;
                }
                br = BitReader::new(br.data, next_pos);
                total_syms += (len as usize).min(min_syms);
            }
            1 | 2 => {
                let dyn_tables;
                let (lit, dist) = if btype == 1 {
                    let f = fixed.get_or_insert_with(build_fixed_tables);
                    (&f.0, &f.1)
                } else {
                    let Some(t) = read_dynamic_tables(&mut br) else {
                        return false;
                    };
                    dyn_tables = t;
                    (&dyn_tables.0, &dyn_tables.1)
                };
                while total_syms < min_syms {
                    let Some(s) = lit.decode(&mut br) else {
                        return false;
                    };
                    if s < 256 {
                        total_syms += 1;
                    } else if s == 256 {
                        break;
                    } else if s <= 285 {
                        let li = (s - 257) as usize;
                        if LEN_EXTRA[li] > 0 && br.read_bits(LEN_EXTRA[li] as u32).is_none() {
                            return false;
                        }
                        if dist.max_bits == 0 {
                            return false;
                        }
                        let Some(ds) = dist.decode(&mut br) else {
                            return false;
                        };
                        if ds >= 30 {
                            return false;
                        }
                        let di = ds as usize;
                        if DIST_EXTRA[di] > 0 && br.read_bits(DIST_EXTRA[di] as u32).is_none() {
                            return false;
                        }
                        total_syms += 1;
                    } else {
                        return false;
                    }
                }
            }
            _ => return false,
        }
        if bfinal {
            return br.bit_pos() + 16 >= total_bits && total_syms >= 64;
        }
    }
    total_syms >= min_syms
}

/// Scans `deflate` starting at `start_byte` (up to `max_scan_bytes`) for a
/// strictly verified dynamic Huffman (`BFINAL=0, BTYPE=10`) block start bit.
fn find_dynamic_block_start(deflate: &[u8], start_byte: usize, max_scan_bytes: usize) -> Option<u64> {
    let end_byte = (start_byte + max_scan_bytes).min(deflate.len().saturating_sub(32));
    if start_byte >= end_byte {
        return None;
    }
    for byte_idx in start_byte..end_byte {
        let word = u32::from_le_bytes([
            deflate[byte_idx],
            deflate[byte_idx + 1],
            deflate[byte_idx + 2],
            deflate[byte_idx + 3],
        ]);
        for rem in 0..8u32 {
            let p = word >> rem;
            // Fast 17-bit filter: BFINAL=0, BTYPE=10, HLIT<=29, HDIST<=29.
            if (p & 0x7) == 0b100 && ((p >> 3) & 31) <= 29 && ((p >> 8) & 31) <= 29 {
                let bit = ((byte_idx as u64) << 3) | (rem as u64);
                let mut br = BitReader::new(deflate, bit + 3);
                if read_dynamic_tables(&mut br).is_some() {
                    if verify_deflate_run(BitReader::new(deflate, bit), 4_096) {
                        return Some(bit);
                    }
                }
            }
        }
    }
    None
}

/// Decodes ONE DEFLATE block from `br` into `out` (`u16` markers for unresolved
/// back-references before `out[0]`), using fast 64-bit bit-buffering and
/// `extend_from_within` for non-overlapping LZ77 matches.
fn decode_one_block_markers(
    br: &mut BitReader<'_>,
    out: &mut Vec<u16>,
    fixed: &mut Option<(HuffTable, HuffTable)>,
) -> Option<bool> {
    let hdr = br.read_bits(3)?;
    let bfinal = (hdr & 1) != 0;
    let btype = hdr >> 1;
    match btype {
        0 => {
            br.align_byte();
            let len = br.read_bits(16)? as usize;
            let nlen = br.read_bits(16)? as usize;
            if (len ^ nlen) != 0xFFFF {
                return None;
            }
            let pos = (br.bit_pos() >> 3) as usize;
            if pos + len > br.data.len() {
                return None;
            }
            out.reserve(len);
            for &b in &br.data[pos..pos + len] {
                out.push(b as u16);
            }
            *br = BitReader::new(br.data, ((pos + len) as u64) * 8);
            Some(bfinal)
        }
        1 | 2 => {
            let dyn_tables;
            let (lit, dist) = if btype == 1 {
                let f = fixed.get_or_insert_with(build_fixed_tables);
                (&f.0, &f.1)
            } else {
                dyn_tables = read_dynamic_tables(br)?;
                (&dyn_tables.0, &dyn_tables.1)
            };
            let fast_lit = &lit.fast;
            let slow_lit = &lit.slow;
            let fast_dist = &dist.fast;
            let slow_dist = &dist.slow;
            let dist_ok = dist.max_bits > 0;
            let data = br.data;
            let data_len = data.len();
            let safe_in_end = data_len.saturating_sub(16);
            let mut bbuf = br.buf;
            let mut nbits = br.nbits;
            let mut bpos = br.byte_pos;

            // Hot fast-path loop: 64-bit unaligned refill + pre-reserved output buffer
            // eliminates per-symbol capacity checks and EOF checks for 99.9% of symbols.
            out.reserve(65_536);
            let mut out_len = out.len();
            let mut out_cap = out.capacity();
            let mut out_ptr = out.as_mut_ptr();

            macro_rules! sync_state {
                () => {{
                    br.buf = bbuf;
                    br.nbits = nbits;
                    br.byte_pos = bpos;
                    // SAFETY: `out_len` elements have been initialized within `out.capacity()`.
                    unsafe { out.set_len(out_len); }
                }};
            }

            loop {
                // Fast bulk refill: load 8 bytes at once whenever `nbits <= 56` and not near EOF.
                if bpos <= safe_in_end {
                    if out_len + 300 > out_cap {
                        // SAFETY: `out_len` elements initialized.
                        unsafe { out.set_len(out_len); }
                        out.reserve(65_536);
                        out_cap = out.capacity();
                        out_ptr = out.as_mut_ptr();
                    }
                    // Fast branch-predicted 32-bit refill: preserves exact zero upper bits above `nbits`.
                    if nbits <= 32 {
                        // SAFETY: `bpos + 4 <= data_len` since `bpos <= data_len - 16`.
                        let raw32 = unsafe {
                            u32::from_le_bytes(*(data.as_ptr().add(bpos) as *const [u8; 4]))
                        };
                        bbuf |= (raw32 as u64) << nbits;
                        bpos += 4;
                        nbits += 32;
                    }

                    // Decode symbol 1 (and if it's a fast literal with enough bits, decode symbol 2!).
                    let e = unsafe { *fast_lit.get_unchecked((bbuf as usize) & FAST_MASK) };
                    let entry = if (e & 0x8000) == 0 {
                        e
                    } else {
                        let sub = ((e & 0x7FFF) as usize) + (((bbuf as usize) >> FAST_BITS) & SLOW_MASK);
                        unsafe { *slow_lit.get_unchecked(sub) }
                    };
                    let clen = (entry & 0x0F) as u32;
                    if clen == 0 || clen > nbits {
                        sync_state!();
                        return None;
                    }
                    bbuf >>= clen;
                    nbits -= clen;
                    let s = entry >> 4;

                    if s < 256 {
                        unsafe {
                            *out_ptr.add(out_len) = s;
                        }
                        out_len += 1;
                        // Second back-to-back literal without refilling when >= 15 bits remain.
                        if nbits >= 15 {
                            let e2 = unsafe { *fast_lit.get_unchecked((bbuf as usize) & FAST_MASK) };
                            if (e2 & 0x8000) == 0 {
                                let cl2 = (e2 & 0x0F) as u32;
                                let s2 = e2 >> 4;
                                if cl2 != 0 && s2 < 256 {
                                    bbuf >>= cl2;
                                    nbits -= cl2;
                                    unsafe {
                                        *out_ptr.add(out_len) = s2;
                                    }
                                    out_len += 1;
                                }
                            }
                        }
                        continue;
                    }
                    if s == 256 {
                        sync_state!();
                        return Some(bfinal);
                    }
                    if s > 285 || !dist_ok {
                        sync_state!();
                        return None;
                    }
                    let li = (s - 257) as usize;
                    let lextra = unsafe { *LEN_EXTRA.get_unchecked(li) } as u32;
                    let length = unsafe { *LEN_BASE.get_unchecked(li) } as usize
                        + if lextra > 0 {
                            let ex = (bbuf as usize) & ((1usize << lextra) - 1);
                            bbuf >>= lextra;
                            nbits -= lextra;
                            ex
                        } else {
                            0
                        };
                    if nbits <= 32 {
                        // SAFETY: `bpos + 4 <= data_len` since `bpos <= data_len - 16`.
                        let raw32 = unsafe {
                            u32::from_le_bytes(*(data.as_ptr().add(bpos) as *const [u8; 4]))
                        };
                        bbuf |= (raw32 as u64) << nbits;
                        bpos += 4;
                        nbits += 32;
                    }
                    let de = unsafe { *fast_dist.get_unchecked((bbuf as usize) & FAST_MASK) };
                    let dentry = if (de & 0x8000) == 0 {
                        de
                    } else {
                        let sub = ((de & 0x7FFF) as usize) + (((bbuf as usize) >> FAST_BITS) & SLOW_MASK);
                        unsafe { *slow_dist.get_unchecked(sub) }
                    };
                    let dclen = (dentry & 0x0F) as u32;
                    if dclen == 0 || dclen > nbits {
                        sync_state!();
                        return None;
                    }
                    bbuf >>= dclen;
                    nbits -= dclen;
                    let ds = (dentry >> 4) as usize;
                    if ds >= 30 {
                        sync_state!();
                        return None;
                    }
                    let dextra = unsafe { *DIST_EXTRA.get_unchecked(ds) } as u32;
                    let distance = unsafe { *DIST_BASE.get_unchecked(ds) } as usize
                        + if dextra > 0 {
                            let ex = (bbuf as usize) & ((1usize << dextra) - 1);
                            bbuf >>= dextra;
                            nbits -= dextra;
                            ex
                        } else {
                            0
                        };
                    if distance == 0 || distance > WINDOW_SIZE {
                        sync_state!();
                        return None;
                    }
                    if distance <= out_len {
                        // SAFETY: `out_len + length <= out_cap` (reserved 300 > max length 258).
                        unsafe {
                            if distance >= length {
                                std::ptr::copy_nonoverlapping(
                                    out_ptr.add(out_len - distance),
                                    out_ptr.add(out_len),
                                    length,
                                );
                            } else if distance == 1 {
                                let v = *out_ptr.add(out_len - 1);
                                for k in 0..length {
                                    *out_ptr.add(out_len + k) = v;
                                }
                            } else {
                                for k in 0..length {
                                    *out_ptr.add(out_len + k) = *out_ptr.add(out_len - distance + k);
                                }
                            }
                        }
                        out_len += length;
                    } else {
                        for _ in 0..length {
                            let sym = if distance <= out_len {
                                unsafe { *out_ptr.add(out_len - distance) }
                            } else {
                                let back_off = distance - out_len;
                                MARKER_FLAG | ((back_off - 1) as u16)
                            };
                            unsafe { *out_ptr.add(out_len) = sym; }
                            out_len += 1;
                        }
                    }
                    continue;
                }

                // Safe tail path near EOF (last 16 bytes of stream).
                sync_state!();
                let s = lit.decode(br)?;
                if s < 256 {
                    out.push(s);
                } else if s == 256 {
                    return Some(bfinal);
                } else if s <= 285 {
                    let li = (s - 257) as usize;
                    let length = LEN_BASE[li] as usize
                        + if LEN_EXTRA[li] > 0 {
                            br.read_bits(LEN_EXTRA[li] as u32)? as usize
                        } else {
                            0
                        };
                    if !dist_ok {
                        return None;
                    }
                    let ds = dist.decode(br)? as usize;
                    if ds >= 30 {
                        return None;
                    }
                    let distance = DIST_BASE[ds] as usize
                        + if DIST_EXTRA[ds] > 0 {
                            br.read_bits(DIST_EXTRA[ds] as u32)? as usize
                        } else {
                            0
                        };
                    if distance == 0 || distance > WINDOW_SIZE {
                        return None;
                    }
                    out.reserve(length);
                    for _ in 0..length {
                        let cur = out.len();
                        let sym = if distance <= cur {
                            out[cur - distance]
                        } else {
                            MARKER_FLAG | ((distance - cur - 1) as u16)
                        };
                        out.push(sym);
                    }
                } else {
                    return None;
                }
                bbuf = br.buf;
                nbits = br.nbits;
                bpos = br.byte_pos;
                out_len = out.len();
                out_cap = out.capacity();
                out_ptr = out.as_mut_ptr();
            }
        }
        _ => None,
    }
}

/// Builds a tiny zero-output valid raw DEFLATE prefix whose total bit length is
/// congruent to `rem (mod 8)`, spliced directly onto the upper `(8 - rem)` bits
/// of `first_byte`.
fn build_align_prefix(rem: u32, first_byte: u8) -> (usize, [u8; 20]) {
    let mut buf = [0u8; 20];
    if rem == 0 {
        buf[0] = first_byte;
        return (1, buf);
    }
    let mut bit_pos = 0usize;
    let mut push_bits = |val: u32, nbits: usize| {
        for k in 0..nbits {
            if ((val >> k) & 1) != 0 {
                buf[bit_pos >> 3] |= 1u8 << (bit_pos & 7);
            }
            bit_pos += 1;
        }
    };

    let need_dyn = (rem & 1) != 0;
    let fixed_count = if need_dyn {
        (((rem + 8 - 3) % 8) / 2) as usize
    } else {
        (rem / 2) as usize
    };

    if need_dyn {
        push_bits(0, 1);
        push_bits(2, 2);
        push_bits(0, 5);
        push_bits(0, 5);
        push_bits(14, 4);
        for i in 0..18 {
            push_bits(if i == 2 || i == 17 { 1 } else { 0 }, 3);
        }
        push_bits(0, 1);
        push_bits(1, 1);
        push_bits(127, 7);
        push_bits(1, 1);
        push_bits(106, 7);
        push_bits(0, 1);
        push_bits(0, 1);
        push_bits(1, 1);
    }

    for _ in 0..fixed_count {
        push_bits(0b0000000_01_0, 10);
    }

    debug_assert_eq!((bit_pos & 7) as u32, rem);
    let byte_idx = bit_pos >> 3;
    let mask = !((1u8 << rem) - 1);
    buf[byte_idx] |= first_byte & mask;
    (byte_idx + 1, buf)
}

#[inline(always)]
fn build_bit_terminator(end_rem: u32, end_byte_val: u8) -> [u8; 3] {
    let keep = if end_rem == 0 {
        0u32
    } else {
        (end_byte_val & ((1u8 << end_rem) - 1)) as u32
    };
    let term = keep | (0b0000_0000_11u32 << end_rem);
    [term as u8, (term >> 8) as u8, (term >> 16) as u8]
}

struct DecodedChunk {
    idx: usize,
    /// Unresolved prefix (empty for chunk 0). Entries `< 256` are literal bytes;
    /// `MARKER_FLAG | k` refers to `prev_window[WINDOW_SIZE - 1 - k]`.
    prefix_u16: Vec<u16>,
    /// 100% concrete bytes decoded via `zlib-rs` SIMD after the window cleared.
    tail_u8: Vec<u8>,
    /// True if this chunk terminated cleanly at its expected `end_bit` (or stream EOF).
    verified: bool,
}

fn inflate_slice(dec: &mut Decompress, mut input: &[u8], out: &mut Vec<u8>) -> Option<Status> {
    loop {
        if out.capacity() - out.len() < (64 << 10) {
            let grow = (out.len() / 2).clamp(256 << 10, 4 << 20);
            out.reserve(grow);
        }
        let start_len = out.len();
        let before_in = dec.total_in();
        let status = dec
            .decompress_vec(input, out, FlushDecompress::None)
            .ok()?;
        let ci = (dec.total_in() - before_in) as usize;
        input = &input[ci..];
        match status {
            Status::StreamEnd => return Some(Status::StreamEnd),
            Status::Ok => {
                if input.is_empty() && out.len() == start_len {
                    return Some(Status::Ok);
                }
                if ci == 0 && out.len() == start_len {
                    return Some(Status::Ok);
                }
            }
            Status::BufError => {
                if input.is_empty() {
                    return Some(Status::Ok);
                }
                if out.capacity() == out.len() {
                    out.reserve(256 << 10);
                } else {
                    return Some(Status::BufError);
                }
            }
        }
    }
}

/// Decodes one chunk `[start_bit .. end_bit)` (or until stream EOF when `end_bit` is `None`).
/// If `abort_budget` is provided, checks and updates the global decoded-byte counter
/// periodically so oversized streams (e.g. > 512 MB) abort immediately across all threads.
fn decode_chunk(
    idx: usize,
    deflate: &[u8],
    start_bit: u64,
    end_bit: Option<u64>,
    abort_budget: Option<(&AtomicUsize, &AtomicBool, usize)>,
    mut prefix_u16: Vec<u16>,
) -> DecodedChunk {
    prefix_u16.clear();
    let est_comp = match end_bit {
        Some(eb) => ((eb - start_bit) / 8) as usize,
        None => deflate.len().saturating_sub((start_bit / 8) as usize),
    };
    let est_out = est_comp.saturating_mul(3).min(32 << 20);

    // Chunk 0 (start_bit == 0): 100% concrete from byte 0, straight to zlib-rs!
    if start_bit == 0 {
        let mut dec = Decompress::new(false);
        let mut tail_u8 = Vec::with_capacity(est_out);
        let verified = match end_bit {
            Some(eb) => {
                let end_byte = (eb >> 3) as usize;
                let end_rem = (eb & 7) as u32;
                let st1 = inflate_slice(&mut dec, &deflate[..end_byte], &mut tail_u8);
                if st1 == Some(Status::Ok) {
                    let term = build_bit_terminator(end_rem, deflate[end_byte]);
                    inflate_slice(&mut dec, &term, &mut tail_u8) == Some(Status::StreamEnd)
                } else {
                    false
                }
            }
            None => inflate_slice(&mut dec, deflate, &mut tail_u8) == Some(Status::StreamEnd),
        };
        if let Some((accum, overflow, max_out)) = abort_budget {
            if verified && accum.fetch_add(tail_u8.len(), Ordering::Relaxed) + tail_u8.len() > max_out {
                overflow.store(true, Ordering::Relaxed);
            }
        }
        return DecodedChunk {
            idx,
            prefix_u16,
            tail_u8,
            verified,
        };
    }

    // Speculative chunk (k >= 1): decode in fast marker mode. Check for a concrete 32 KiB
    // window during the first 1 MiB so streams whose window clears hand off to zlib-rs SIMD;
    // streams with persistent back-references finish the entire chunk directly in marker mode!
    let mut br = BitReader::new(deflate, start_bit);
    if prefix_u16.capacity() < est_out.min(8 << 20) {
        prefix_u16.reserve(est_out.min(8 << 20) - prefix_u16.capacity());
    }
    let mut fixed = None;
    let mut reached_end = false;
    let mut handoff_ok = false;
    let mut reported_bytes = 0usize;

    loop {
        let cur_bit = br.bit_pos();
        if let Some(eb) = end_bit {
            if cur_bit == eb {
                reached_end = true;
                break;
            }
            if cur_bit > eb {
                return DecodedChunk {
                    idx,
                    prefix_u16: Vec::new(),
                    tail_u8: Vec::new(),
                    verified: false,
                };
            }
        }
        if let Some((accum, overflow, max_out)) = abort_budget {
            if overflow.load(Ordering::Relaxed) {
                return DecodedChunk {
                    idx,
                    prefix_u16: Vec::new(),
                    tail_u8: Vec::new(),
                    verified: false,
                };
            }
            let delta = prefix_u16.len() - reported_bytes;
            if delta >= (256 << 10) {
                reported_bytes = prefix_u16.len();
                if accum.fetch_add(delta, Ordering::Relaxed) + delta > max_out {
                    overflow.store(true, Ordering::Relaxed);
                    return DecodedChunk {
                        idx,
                        prefix_u16: Vec::new(),
                        tail_u8: Vec::new(),
                        verified: false,
                    };
                }
            }
        }

        let Some(bfinal) = decode_one_block_markers(&mut br, &mut prefix_u16, &mut fixed) else {
            return DecodedChunk {
                idx,
                prefix_u16: Vec::new(),
                tail_u8: Vec::new(),
                verified: false,
            };
        };
        if bfinal {
            reached_end = end_bit.is_none();
            break;
        }
        // Check if the trailing 32 KiB window is completely concrete (within first 1 MiB).
        if prefix_u16.len() >= WINDOW_SIZE && prefix_u16.len() <= (1 << 20) {
            let win = &prefix_u16[prefix_u16.len() - WINDOW_SIZE..];
            if win.iter().all(|&v| (v & MARKER_FLAG) == 0) {
                handoff_ok = true;
                break;
            }
        }
    }

    if let Some((accum, overflow, max_out)) = abort_budget {
        let delta = prefix_u16.len().saturating_sub(reported_bytes);
        if delta > 0 && accum.fetch_add(delta, Ordering::Relaxed) + delta > max_out {
            overflow.store(true, Ordering::Relaxed);
            return DecodedChunk {
                idx,
                prefix_u16: Vec::new(),
                tail_u8: Vec::new(),
                verified: false,
            };
        }
    }

    if reached_end {
        return DecodedChunk {
            idx,
            prefix_u16,
            tail_u8: Vec::new(),
            verified: true,
        };
    }
    if !handoff_ok {
        return DecodedChunk {
            idx,
            prefix_u16: Vec::new(),
            tail_u8: Vec::new(),
            verified: false,
        };
    }

    // Concrete 32 KiB window reached: hand off the rest of the chunk to zlib-rs SIMD!
    let mut dict = [0u8; WINDOW_SIZE];
    let win_start = prefix_u16.len() - WINDOW_SIZE;
    for (d, &s) in dict.iter_mut().zip(&prefix_u16[win_start..]) {
        *d = s as u8;
    }

    let mut dec = Decompress::new(false);
    if dec.set_dictionary(&dict).is_err() {
        return DecodedChunk {
            idx,
            prefix_u16: Vec::new(),
            tail_u8: Vec::new(),
            verified: false,
        };
    }

    let handoff_bit = br.bit_pos();
    let cur_byte = (handoff_bit >> 3) as usize;
    let cur_rem = (handoff_bit & 7) as u32;
    let mut tail_u8 = Vec::with_capacity(est_out.saturating_sub(prefix_u16.len()));

    let verified = match end_bit {
        Some(eb) => {
            let end_byte = (eb >> 3) as usize;
            let end_rem = (eb & 7) as u32;
            if cur_byte == end_byte {
                while br.bit_pos() < eb {
                    if decode_one_block_markers(&mut br, &mut prefix_u16, &mut fixed).is_none() {
                        return DecodedChunk {
                            idx,
                            prefix_u16: Vec::new(),
                            tail_u8: Vec::new(),
                            verified: false,
                        };
                    }
                }
                br.bit_pos() == eb
            } else if cur_byte < end_byte {
                let (plen, pbuf) = build_align_prefix(cur_rem, deflate[cur_byte]);
                let ok1 = inflate_slice(&mut dec, &pbuf[..plen], &mut tail_u8) == Some(Status::Ok);
                let ok2 = ok1
                    && inflate_slice(&mut dec, &deflate[cur_byte + 1..end_byte], &mut tail_u8)
                        == Some(Status::Ok);
                if ok2 {
                    let term = build_bit_terminator(end_rem, deflate[end_byte]);
                    inflate_slice(&mut dec, &term, &mut tail_u8) == Some(Status::StreamEnd)
                } else {
                    false
                }
            } else {
                false
            }
        }
        None => {
            if cur_byte < deflate.len() {
                let (plen, pbuf) = build_align_prefix(cur_rem, deflate[cur_byte]);
                let ok1 = inflate_slice(&mut dec, &pbuf[..plen], &mut tail_u8);
                if ok1 == Some(Status::StreamEnd) {
                    true
                } else if ok1 == Some(Status::Ok) {
                    inflate_slice(&mut dec, &deflate[cur_byte + 1..], &mut tail_u8)
                        == Some(Status::StreamEnd)
                } else {
                    false
                }
            } else {
                false
            }
        }
    };

    if let Some((accum, overflow, max_out)) = abort_budget {
        if verified && accum.fetch_add(tail_u8.len(), Ordering::Relaxed) + tail_u8.len() > max_out {
            overflow.store(true, Ordering::Relaxed);
        }
    }

    DecodedChunk {
        idx,
        prefix_u16,
        tail_u8,
        verified,
    }
}

#[inline]
fn update_window_u8(win: &mut [u8; WINDOW_SIZE], bytes: &[u8]) {
    if bytes.len() >= WINDOW_SIZE {
        win.copy_from_slice(&bytes[bytes.len() - WINDOW_SIZE..]);
    } else if !bytes.is_empty() {
        let keep = WINDOW_SIZE - bytes.len();
        win.copy_within(bytes.len()..WINDOW_SIZE, 0);
        win[keep..].copy_from_slice(bytes);
    }
}

/// Updates `win` using ONLY the trailing `<= 32 KiB` of `prefix_u16` (and `tail_u8`),
/// resolving against `old_win` in O(32 KiB) (~5 microseconds) so full marker resolution
/// can happen completely in parallel on worker threads!
fn advance_window_fast(
    old_win: &[u8; WINDOW_SIZE],
    prefix_u16: &[u16],
    tail_u8: &[u8],
) -> [u8; WINDOW_SIZE] {
    if tail_u8.len() >= WINDOW_SIZE {
        let mut next = [0u8; WINDOW_SIZE];
        next.copy_from_slice(&tail_u8[tail_u8.len() - WINDOW_SIZE..]);
        return next;
    }
    let mut next = *old_win;
    let take_pref = prefix_u16.len().min(WINDOW_SIZE - tail_u8.len());
    if take_pref > 0 {
        let slice = &prefix_u16[prefix_u16.len() - take_pref..];
        let keep = WINDOW_SIZE - take_pref;
        next.copy_within(take_pref..WINDOW_SIZE, 0);
        for (d, &v) in next[keep..].iter_mut().zip(slice) {
            *d = if (v & MARKER_FLAG) == 0 {
                v as u8
            } else {
                old_win[WINDOW_SIZE - 1 - (v & MARKER_MASK) as usize]
            };
        }
    }
    update_window_u8(&mut next, tail_u8);
    next
}

/// Locates verified dynamic DEFLATE block boundaries across `deflate` in parallel.
fn find_chunk_boundaries(deflate: &[u8], chunk_bytes: usize, n_threads: usize) -> Vec<u64> {
    let n_targets = deflate.len() / chunk_bytes;
    if n_targets <= 1 {
        return vec![0];
    }
    let scan_window = (chunk_bytes / 4).clamp(64 << 10, 512 << 10);
    let targets: Vec<usize> = (1..n_targets).map(|k| k * chunk_bytes).collect();
    let mut found = vec![None::<u64>; targets.len()];

    let workers = n_threads.min(targets.len()).max(1);
    let per = targets.len().div_ceil(workers);
    std::thread::scope(|sc| {
        for (ti, slot) in found.chunks_mut(per).enumerate() {
            let start_idx = ti * per;
            let targets_ref = &targets[start_idx..start_idx + slot.len()];
            sc.spawn(move || {
                for (out, &byte_off) in slot.iter_mut().zip(targets_ref) {
                    *out = find_dynamic_block_start(deflate, byte_off, scan_window);
                }
            });
        }
    });

    let mut bounds = Vec::with_capacity(targets.len() + 1);
    bounds.push(0u64);
    for b in found.into_iter().flatten() {
        if b > *bounds.last().unwrap() {
            bounds.push(b);
        }
    }
    bounds
}

/// One ordered chunk delivered by [`stream_parallel_zlib_raw`].
/// `prefix_u16` may contain unresolved markers against `prev_window`, allowing
/// downstream parallel workers to resolve markers and process bytes in a single
/// fused pass with zero sequential bottleneck. Dropping `StreamSlab` automatically
/// recycles its `prefix_u16` buffer back to the worker pool (zero OS page faults!).
pub struct StreamSlab {
    pub global_offset: u64,
    pub prev_window: Arc<[u8; WINDOW_SIZE]>,
    pub prefix_u16: Vec<u16>,
    pub tail_u8: Vec<u8>,
    recycler: Option<mpsc::SyncSender<Vec<u16>>>,
}

impl Drop for StreamSlab {
    fn drop(&mut self) {
        if let Some(tx) = self.recycler.take() {
            let mut buf = std::mem::take(&mut self.prefix_u16);
            if buf.capacity() > 0 {
                buf.clear();
                let _ = tx.try_send(buf);
            }
        }
    }
}

impl StreamSlab {
    #[inline]
    pub fn len(&self) -> usize {
        self.prefix_u16.len() + self.tail_u8.len()
    }

    #[inline]
    pub fn byte_at(&self, i: usize) -> u8 {
        if i < self.prefix_u16.len() {
            let v = self.prefix_u16[i];
            if (v & MARKER_FLAG) == 0 {
                v as u8
            } else {
                self.prev_window[WINDOW_SIZE - 1 - (v & MARKER_MASK) as usize]
            }
        } else {
            self.tail_u8[i - self.prefix_u16.len()]
        }
    }

    /// Resolves `self[start..start + dst.len()]` into `dst`.
    pub fn resolve_range(&self, start: usize, dst: &mut [u8]) {
        let p_len = self.prefix_u16.len();
        if start >= p_len {
            let t0 = start - p_len;
            dst.copy_from_slice(&self.tail_u8[t0..t0 + dst.len()]);
            return;
        }
        let end = start + dst.len();
        let pref_end = end.min(p_len);
        let pref_n = pref_end - start;
        let win = &*self.prev_window;
        for (d, &v) in dst[..pref_n].iter_mut().zip(&self.prefix_u16[start..pref_end]) {
            *d = if (v & MARKER_FLAG) == 0 {
                v as u8
            } else {
                win[WINDOW_SIZE - 1 - (v & MARKER_MASK) as usize]
            };
        }
        if pref_n < dst.len() {
            let rem = dst.len() - pref_n;
            dst[pref_n..].copy_from_slice(&self.tail_u8[..rem]);
        }
    }
}

/// Streams a large zlib stream in parallel with bounded memory (~`T` chunks in flight),
/// delivering [`StreamSlab`]s in strictly increasing offset order with O(32 KiB)
/// coordinator overhead per chunk.
pub fn stream_parallel_zlib_raw<F>(
    raw: &[u8],
    chunk_compressed_bytes: usize,
    mut on_slab: F,
) -> Option<u64>
where
    F: FnMut(StreamSlab) -> bool,
{
    let deflate = zlib_deflate_slice(raw)?;
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 16);
    if deflate.len() < chunk_compressed_bytes * 2 {
        return None;
    }

    let bounds = find_chunk_boundaries(deflate, chunk_compressed_bytes, n_threads);
    if bounds.len() < 2 {
        return None;
    }
    let n_chunks = bounds.len();
    let bounds_ref = &bounds;

    let (tx_job, rx_job) = mpsc::sync_channel::<usize>(n_threads * 2);
    let (tx_res, rx_res) = mpsc::sync_channel::<DecodedChunk>(n_threads + 2);
    let (tx_pool, rx_pool) = mpsc::sync_channel::<Vec<u16>>(n_threads + 16);
    let rx_job = std::sync::Mutex::new(rx_job);
    let rx_job_ref = &rx_job;
    let rx_pool = std::sync::Mutex::new(rx_pool);
    let rx_pool_ref = &rx_pool;

    let mut total_out = 0u64;
    let mut ok_all = true;

    std::thread::scope(|sc| {
        for _ in 0..n_threads {
            let tx_res = tx_res.clone();
            sc.spawn(move || loop {
                let idx = {
                    let Ok(guard) = rx_job_ref.lock() else { break };
                    match guard.recv() {
                        Ok(i) => i,
                        Err(_) => break,
                    }
                };
                let recycled = rx_pool_ref
                    .lock()
                    .ok()
                    .and_then(|g| g.try_recv().ok())
                    .unwrap_or_default();
                let start_bit = bounds_ref[idx];
                let end_bit = bounds_ref.get(idx + 1).copied();
                let res = decode_chunk(idx, deflate, start_bit, end_bit, None, recycled);
                if tx_res.send(res).is_err() {
                    break;
                }
            });
        }
        drop(tx_res);

        let mut next_submit = 0usize;
        let max_in_flight = n_threads + 2;
        while next_submit < n_chunks && next_submit < max_in_flight {
            if tx_job.send(next_submit).is_err() {
                break;
            }
            next_submit += 1;
        }

        let mut pending: Vec<Option<DecodedChunk>> = (0..n_chunks).map(|_| None).collect();
        let mut next_consume = 0usize;
        let mut prev_window = Arc::new([0u8; WINDOW_SIZE]);
        let mut stop_early = false;

        while next_consume < n_chunks && !stop_early {
            while pending[next_consume].is_none() {
                let Ok(ch) = rx_res.recv() else {
                    ok_all = false;
                    stop_early = true;
                    break;
                };
                let cidx = ch.idx;
                pending[cidx] = Some(ch);
            }
            if stop_early {
                break;
            }
            while next_consume < n_chunks {
                let Some(ch) = pending[next_consume].take() else {
                    break;
                };
                if next_submit < n_chunks {
                    let _ = tx_job.send(next_submit);
                    next_submit += 1;
                }
                if !ch.verified {
                    ok_all = false;
                    stop_early = true;
                    break;
                }
                let next_win = Arc::new(advance_window_fast(
                    &prev_window,
                    &ch.prefix_u16,
                    &ch.tail_u8,
                ));
                let slab_len = (ch.prefix_u16.len() + ch.tail_u8.len()) as u64;
                let slab = StreamSlab {
                    global_offset: total_out,
                    prev_window: Arc::clone(&prev_window),
                    prefix_u16: ch.prefix_u16,
                    tail_u8: ch.tail_u8,
                    recycler: Some(tx_pool.clone()),
                };
                prev_window = next_win;
                total_out += slab_len;
                next_consume += 1;
                if !on_slab(slab) {
                    stop_early = true;
                    break;
                }
            }
        }
        drop(tx_job);
        drop(rx_res);
    });

    if ok_all {
        Some(total_out)
    } else {
        None
    }
}

/// Outcome of `decompress_parallel_zlib`.
pub enum ParallelResult {
    Ok(Vec<u8>),
    /// The verified uncompressed output exceeds `max_out`.
    TooBig,
    /// The stream was too small, not standard zlib, or not splittable; caller should fall back.
    Fallback,
}

/// Decompresses a large zlib stream into a single contiguous `Vec<u8>` in parallel.
/// Aborts early across all workers if total decoded output exceeds `max_out`.
pub fn decompress_parallel_zlib(raw: &[u8], max_out: usize) -> ParallelResult {
    let Some(deflate) = zlib_deflate_slice(raw) else {
        return ParallelResult::Fallback;
    };
    if deflate.len() < (4 << 20) {
        return ParallelResult::Fallback;
    }
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 16);
    let chunk_bytes = (deflate.len() / (n_threads * 2)).clamp(1 << 20, 4 << 20);
    let bounds = find_chunk_boundaries(deflate, chunk_bytes, n_threads);
    if bounds.len() < 2 {
        return ParallelResult::Fallback;
    }

    let n_chunks = bounds.len();
    let mut chunks: Vec<Option<DecodedChunk>> = (0..n_chunks).map(|_| None).collect();
    let next_idx = AtomicUsize::new(0);
    let accum_bytes = AtomicUsize::new(0);
    let overflowed = AtomicBool::new(false);
    let failed = AtomicBool::new(false);
    let bounds_ref = &bounds;
    let next_ref = &next_idx;
    let accum_ref = &accum_bytes;
    let overflow_ref = &overflowed;
    let failed_ref = &failed;

    let results: Option<Vec<DecodedChunk>> = std::thread::scope(|sc| {
        let mut handles = Vec::with_capacity(n_threads);
        for _ in 0..n_threads {
            handles.push(sc.spawn(move || {
                let mut local = Vec::new();
                loop {
                    if overflow_ref.load(Ordering::Relaxed) || failed_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= n_chunks {
                        break;
                    }
                    let sb = bounds_ref[idx];
                    let eb = bounds_ref.get(idx + 1).copied();
                    let ch = decode_chunk(
                        idx,
                        deflate,
                        sb,
                        eb,
                        Some((accum_ref, overflow_ref, max_out)),
                        Vec::new(),
                    );
                    if overflow_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    if !ch.verified {
                        failed_ref.store(true, Ordering::Relaxed);
                        break;
                    }
                    local.push(ch);
                }
                local
            }));
        }
        let mut all = Vec::with_capacity(n_chunks);
        for h in handles {
            all.extend(h.join().ok()?);
        }
        Some(all)
    });

    if overflowed.load(Ordering::Relaxed) {
        return ParallelResult::TooBig;
    }
    if failed.load(Ordering::Relaxed) {
        return ParallelResult::Fallback;
    }
    let Some(results) = results else {
        return ParallelResult::Fallback;
    };
    if results.len() != n_chunks {
        return ParallelResult::Fallback;
    }

    for ch in results {
        let i = ch.idx;
        chunks[i] = Some(ch);
    }

    let total_len: usize = chunks
        .iter()
        .map(|c| {
            let c = c.as_ref().unwrap();
            c.prefix_u16.len() + c.tail_u8.len()
        })
        .sum();
    if total_len > max_out {
        return ParallelResult::TooBig;
    }

    // Compute per-chunk output offsets and 32 KiB input windows in O(n_chunks * 32 KiB) (~0.1 ms),
    // then resolve and copy all chunks into `out` in parallel!
    let mut chunk_meta: Vec<(usize, [u8; WINDOW_SIZE])> = Vec::with_capacity(n_chunks);
    let mut prev_window = [0u8; WINDOW_SIZE];
    let mut off = 0usize;
    for slot in &chunks {
        let ch = slot.as_ref().unwrap();
        chunk_meta.push((off, prev_window));
        prev_window = advance_window_fast(&prev_window, &ch.prefix_u16, &ch.tail_u8);
        off += ch.prefix_u16.len() + ch.tail_u8.len();
    }

    let mut out = vec![0u8; total_len];
    let mut rem_slice = out.as_mut_slice();
    let mut out_slices: Vec<&mut [u8]> = Vec::with_capacity(n_chunks);
    for slot in &chunks {
        let ch = slot.as_ref().unwrap();
        let len = ch.prefix_u16.len() + ch.tail_u8.len();
        let (head, rest) = rem_slice.split_at_mut(len);
        out_slices.push(head);
        rem_slice = rest;
    }

    let chunks_ref = &chunks;
    let meta_ref = &chunk_meta;
    let per = n_chunks.div_ceil(n_threads).max(1);
    std::thread::scope(|sc| {
        for (ti, dst_group) in out_slices.chunks_mut(per).enumerate() {
            let base = ti * per;
            sc.spawn(move || {
                for (k, dst) in dst_group.iter_mut().enumerate() {
                    let i = base + k;
                    let ch = chunks_ref[i].as_ref().unwrap();
                    let win = &meta_ref[i].1;
                    let p_len = ch.prefix_u16.len();
                    for (d, &v) in dst[..p_len].iter_mut().zip(&ch.prefix_u16) {
                        *d = if (v & MARKER_FLAG) == 0 {
                            v as u8
                        } else {
                            win[WINDOW_SIZE - 1 - (v & MARKER_MASK) as usize]
                        };
                    }
                    if !ch.tail_u8.is_empty() {
                        dst[p_len..].copy_from_slice(&ch.tail_u8);
                    }
                }
            });
        }
    });

    ParallelResult::Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn align_prefix_all_8_bit_offsets() {
        let mut dict = [0u8; WINDOW_SIZE];
        for (i, b) in dict.iter_mut().enumerate() {
            *b = ((i * 31 + 7) & 0xFF) as u8;
        }
        let mut payload = Vec::with_capacity(64 << 10);
        for i in 0..(64 << 10) {
            payload.push(((i * 13 + (i >> 7) * 5) & 0xFF) as u8);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&payload).unwrap();
        let z = enc.finish().unwrap();
        let def = zlib_deflate_slice(&z).unwrap();

        for rem in 0..8u32 {
            let mut shifted = vec![0u8; def.len() + 2];
            for i in 0..def.len() {
                let v = (def[i] as u16) << rem;
                shifted[i] |= v as u8;
                shifted[i + 1] |= (v >> 8) as u8;
            }
            let (plen, pbuf) = build_align_prefix(rem, shifted[0]);
            let mut dec = Decompress::new(false);
            dec.set_dictionary(&dict).unwrap();
            let mut out = Vec::new();
            let st1 = inflate_slice(&mut dec, &pbuf[..plen], &mut out);
            assert!(st1.is_some(), "rem={rem} prefix failed");
            if st1 != Some(Status::StreamEnd) {
                let st2 = inflate_slice(&mut dec, &shifted[1..], &mut out);
                assert_eq!(st2, Some(Status::StreamEnd), "rem={rem} tail failed");
            }
            assert_eq!(out, payload, "rem={rem} output mismatch");
        }
    }

    #[test]
    fn parallel_zlib_matches_sequential_byte_for_byte() {
        let mut raw_img = vec![0u8; 16 << 20];
        let mut state: u32 = 0x1234_5678;
        for (i, b) in raw_img.iter_mut().enumerate() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let row = i / 4096;
            let col = i % 4096;
            let base = ((row.wrapping_mul(3) + col / 8) & 0xFF) as u8;
            let noise = if (i & 3) == 0 { ((state >> 29) as u8) & 3 } else { 0 };
            *b = base.wrapping_add(noise);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw_img).unwrap();
        let compressed = enc.finish().unwrap();

        let ParallelResult::Ok(par) = decompress_parallel_zlib(&compressed, 32 << 20) else {
            panic!("parallel zlib should succeed");
        };
        assert_eq!(par.len(), raw_img.len());
        assert_eq!(par, raw_img);

        let mut streamed = Vec::with_capacity(raw_img.len());
        let total = stream_parallel_zlib_raw(&compressed, 512 << 10, |slab| {
            assert_eq!(slab.global_offset as usize, streamed.len());
            let mut tmp = vec![0u8; slab.len()];
            slab.resolve_range(0, &mut tmp);
            streamed.extend_from_slice(&tmp);
            true
        })
        .expect("stream parallel zlib should succeed");
        assert_eq!(total as usize, raw_img.len());
        assert_eq!(streamed, raw_img);
    }
}
