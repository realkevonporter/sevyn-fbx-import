//! Minimal DEFLATE (RFC 1951) + zlib (RFC 1950) decoder.
//! FBX binary arrays are zlib-compressed; this avoids any dependency.
//! Written from the RFCs. Handles stored, fixed-Huffman and
//! dynamic-Huffman blocks. Returns Err on any malformed input — a bad
//! FBX must never crash the cook.

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // byte position
    bit: u32,   // bit position within byte
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            bit: 0,
        }
    }
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            if self.pos >= self.data.len() {
                return Err("inflate: unexpected end of input".into());
            }
            let b = (self.data[self.pos] >> self.bit) & 1;
            v |= (b as u32) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(v)
    }
    fn align_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

/// Canonical Huffman decoder built from code lengths.
struct Huffman {
    // (code, len) -> symbol, via sorted lookup tables per length.
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Huffman, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err("inflate: code length > 15".into());
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        // Check over-subscription.
        let mut left: i32 = 1;
        for len in 1..16 {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return Err("inflate: over-subscribed Huffman code".into());
            }
        }
        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offsets[l as usize] as usize] = sym as u16;
                offsets[l as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= br.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("inflate: invalid Huffman code".into())
    }
}

const LENGTH_BASE: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate_block(
    br: &mut BitReader,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(br)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            257..=285 => {
                let i = (sym - 257) as usize;
                let len = LENGTH_BASE[i] + br.bits(LENGTH_EXTRA[i])? as usize;
                let dsym = dist.decode(br)? as usize;
                if dsym >= 30 {
                    return Err("inflate: invalid distance symbol".into());
                }
                let d = DIST_BASE[dsym] + br.bits(DIST_EXTRA[dsym])? as usize;
                if d > out.len() {
                    return Err("inflate: distance too far back".into());
                }
                let start = out.len() - d;
                for k in 0..len {
                    let b = out[start + k];
                    out.push(b);
                }
            }
            _ => return Err("inflate: invalid literal/length symbol".into()),
        }
    }
}

/// Decompress a raw DEFLATE stream.
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut br = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let bfinal = br.bits(1)?;
        let btype = br.bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                if br.pos + 4 > data.len() {
                    return Err("inflate: truncated stored block".into());
                }
                let len = u16::from_le_bytes([data[br.pos], data[br.pos + 1]]) as usize;
                let nlen = u16::from_le_bytes([data[br.pos + 2], data[br.pos + 3]]) as usize;
                if len != (!nlen & 0xffff) {
                    return Err("inflate: stored block LEN/NLEN mismatch".into());
                }
                br.pos += 4;
                if br.pos + len > data.len() {
                    return Err("inflate: truncated stored data".into());
                }
                out.extend_from_slice(&data[br.pos..br.pos + len]);
                br.pos += len;
            }
            1 => {
                let mut lit_lengths = [0u8; 288];
                for (i, l) in lit_lengths.iter_mut().enumerate() {
                    *l = match i {
                        0..=143 => 8,
                        144..=255 => 9,
                        256..=279 => 7,
                        _ => 8,
                    };
                }
                let lit = Huffman::new(&lit_lengths)?;
                let dist = Huffman::new(&[5u8; 30])?;
                inflate_block(&mut br, &lit, &dist, &mut out)?;
            }
            2 => {
                let hlit = br.bits(5)? as usize + 257;
                let hdist = br.bits(5)? as usize + 1;
                let hclen = br.bits(4)? as usize + 4;
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut code_lengths = [0u8; 19];
                for i in 0..hclen {
                    code_lengths[ORDER[i]] = br.bits(3)? as u8;
                }
                let code_huff = Huffman::new(&code_lengths)?;
                let total = hlit + hdist;
                let mut lengths = vec![0u8; total];
                let mut i = 0;
                while i < total {
                    let sym = code_huff.decode(&mut br)?;
                    match sym {
                        0..=15 => {
                            lengths[i] = sym as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err("inflate: repeat with no previous".into());
                            }
                            let prev = lengths[i - 1];
                            let repeat = 3 + br.bits(2)? as usize;
                            for _ in 0..repeat {
                                if i >= total {
                                    return Err("inflate: repeat overflow".into());
                                }
                                lengths[i] = prev;
                                i += 1;
                            }
                        }
                        17 => {
                            let repeat = 3 + br.bits(3)? as usize;
                            i += repeat;
                            if i > total {
                                return Err("inflate: zero-repeat overflow".into());
                            }
                        }
                        18 => {
                            let repeat = 11 + br.bits(7)? as usize;
                            i += repeat;
                            if i > total {
                                return Err("inflate: zero-repeat overflow".into());
                            }
                        }
                        _ => return Err("inflate: bad code-length symbol".into()),
                    }
                }
                if lengths[256] == 0 {
                    return Err("inflate: missing end-of-block code".into());
                }
                let lit = Huffman::new(&lengths[..hlit])?;
                let dist = Huffman::new(&lengths[hlit..])?;
                inflate_block(&mut br, &lit, &dist, &mut out)?;
            }
            _ => return Err("inflate: reserved block type".into()),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

/// Decompress a zlib stream (2-byte header + DEFLATE + Adler-32).
/// The Adler-32 is verified.
pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("zlib: too short".into());
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf as u16 * 256 + flg as u16) % 31 != 0 {
        return Err("zlib: bad header check".into());
    }
    if cmf & 0x0f != 8 {
        return Err("zlib: unknown compression method".into());
    }
    if flg & 0x20 != 0 {
        return Err("zlib: preset dictionary unsupported".into());
    }
    let out = inflate(&data[2..])?;
    // Adler-32 trailer: last 4 bytes of the stream. The DEFLATE stream may
    // end mid-byte; FBX stores exact compressed length, so trailer is at end.
    let n = data.len();
    let expected = u32::from_be_bytes([data[n - 4], data[n - 3], data[n - 2], data[n - 1]]);
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in &out {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    if ((b << 16) | a) != expected {
        return Err("zlib: Adler-32 mismatch".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zlib_stored_block() {
        // Hand-built: zlib header 0x78 0x01, stored block "hello", Adler.
        let mut stream = vec![0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff];
        stream.extend_from_slice(b"hello");
        // Adler-32 of "hello" = 0x062c0215
        stream.extend_from_slice(&[0x06, 0x2c, 0x02, 0x15]);
        assert_eq!(zlib_decompress(&stream).unwrap(), b"hello");
    }

    #[test]
    fn inflate_matches_real_zlib_dynamic_huffman() {
        // Produced by Python zlib.compress(level 9) over 300 f64 values
        // (i * 0.5) little-endian — an independent compressor, dynamic
        // Huffman blocks. Our decoder must reproduce the exact bytes.
        let comp: &[u8] = &[
            120, 218, 77, 205, 57, 142, 21, 70, 20, 5, 208, 23, 16, 16, 56, 104, 33, 132, 16, 66,
            232, 51, 24, 176, 153, 62, 163, 109, 48, 80, 54, 243, 252, 1, 99, 38, 99, 23, 189, 130,
            94, 194, 91, 66, 47, 161, 150, 208, 75, 120, 75, 232, 37, 212, 18, 58, 116, 72, 240,
            79, 64, 37, 71, 183, 174, 174, 94, 196, 247, 111, 222, 93, 187, 199, 255, 25, 109, 205,
            62, 238, 231, 15, 220, 224, 1, 30, 228, 33, 30, 230, 17, 30, 229, 49, 46, 120, 156, 39,
            120, 146, 167, 248, 35, 79, 243, 12, 207, 242, 39, 254, 204, 115, 60, 207, 11, 188,
            200, 75, 92, 174, 77, 198, 101, 153, 113, 69, 102, 92, 149, 25, 215, 100, 198, 117,
            153, 113, 67, 102, 252, 34, 51, 126, 149, 25, 191, 201, 140, 155, 50, 227, 150, 204,
            248, 93, 102, 220, 150, 25, 119, 100, 198, 93, 153, 209, 26, 252, 179, 24, 127, 232,
            153, 44, 198, 159, 122, 38, 139, 113, 79, 207, 100, 49, 238, 235, 153, 44, 198, 3, 61,
            147, 197, 120, 168, 103, 178, 24, 143, 244, 76, 22, 227, 177, 158, 201, 98, 60, 209,
            51, 89, 140, 167, 122, 38, 139, 241, 76, 207, 100, 49, 158, 235, 153, 44, 198, 11, 61,
            147, 197, 120, 169, 103, 178, 24, 175, 244, 76, 22, 99, 181, 118, 193, 198, 206, 228,
            96, 113, 50, 94, 219, 179, 177, 51, 57, 88, 156, 140, 55, 246, 108, 236, 76, 14, 22,
            39, 227, 173, 61, 27, 59, 147, 131, 197, 201, 248, 203, 158, 141, 157, 201, 193, 226,
            100, 188, 179, 103, 99, 103, 114, 176, 56, 25, 127, 219, 179, 177, 51, 57, 88, 156,
            140, 247, 246, 108, 236, 76, 14, 22, 39, 227, 131, 61, 27, 59, 147, 131, 197, 201, 248,
            104, 207, 198, 206, 228, 96, 113, 50, 62, 217, 179, 177, 51, 57, 88, 156, 140, 207,
            246, 108, 236, 76, 14, 22, 39, 227, 31, 123, 54, 118, 38, 7, 139, 147, 241, 197, 158,
            141, 157, 201, 193, 226, 100, 252, 107, 207, 198, 206, 228, 96, 113, 50, 254, 179, 103,
            99, 103, 114, 176, 56, 25, 125, 237, 6, 23, 92, 178, 113, 197, 206, 45, 38, 183, 57,
            184, 195, 226, 46, 39, 247, 24, 95, 221, 231, 130, 75, 54, 174, 216, 185, 197, 228, 54,
            7, 119, 88, 220, 229, 228, 30, 99, 211, 125, 46, 184, 100, 227, 138, 157, 91, 76, 110,
            115, 112, 103, 179, 125, 3, 230, 18, 17, 53,
        ];
        let out = zlib_decompress(comp).unwrap();
        assert_eq!(out.len(), 2400);
        for i in 0..300usize {
            let v = f64::from_le_bytes(out[i * 8..i * 8 + 8].try_into().unwrap());
            assert_eq!(v, i as f64 * 0.5);
        }
    }

    #[test]
    fn malformed_inputs_error_not_panic() {
        for junk in [
            &[][..],
            &[0x78][..],
            &[0x78, 0x9c, 0xff, 0xff][..],
            &[0u8; 64][..],
        ] {
            let _ = zlib_decompress(junk); // must return, not panic
        }
        assert!(zlib_decompress(&[0x78, 0x9c, 0xff, 0xff, 0xff, 0xff]).is_err());
    }
}
