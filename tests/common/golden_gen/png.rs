//! Deterministic PNG encoder / decoder and zlib (deflate) codec implemented
//! with only the Rust standard library.
//!
//! The encoder emits PNG files containing only `IHDR`, a single `IDAT` and
//! `IEND`, with a deterministic row filter heuristic (lowest signed-byte
//! absolute sum, ties resolved toward the lower filter type) and a fixed
//! Huffman deflate stream. The decoder supports stored, fixed and dynamic
//! deflate blocks so committed fixtures can be verified independently.

use std::collections::HashMap;

use super::sha256::{adler32, crc32};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Decoded PNG image plus chunk metadata for structural assertions.
#[derive(Clone, Debug)]
pub struct PngImage {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub color_type: u8,
    /// Chunk type codes in file order (for example `b"IHDR"`).
    pub chunks: Vec<[u8; 4]>,
    /// Row-major raw pixel bytes without filter bytes. For `gray16`, samples
    /// keep PNG's big-endian byte order.
    pub pixels: Vec<u8>,
}

impl PngImage {
    pub fn channels(&self) -> u8 {
        match self.color_type {
            0 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 0,
        }
    }

    pub fn bytes_per_pixel(&self) -> usize {
        self.channels() as usize * usize::from(self.bit_depth / 8)
    }

    pub fn rgba8_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        assert_eq!(
            (self.bit_depth, self.color_type),
            (8, 6),
            "rgba8_pixel requires an 8-bit RGBA PNG"
        );
        assert!(x < self.width && y < self.height, "pixel out of bounds");
        let offset = ((y as usize * self.width as usize) + x as usize) * 4;
        [
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
            self.pixels[offset + 3],
        ]
    }

    pub fn gray16_pixel(&self, x: u32, y: u32) -> u16 {
        assert_eq!(
            (self.bit_depth, self.color_type),
            (16, 0),
            "gray16_pixel requires a 16-bit grayscale PNG"
        );
        assert!(x < self.width && y < self.height, "pixel out of bounds");
        let offset = ((y as usize * self.width as usize) + x as usize) * 2;
        u16::from_be_bytes([self.pixels[offset], self.pixels[offset + 1]])
    }
}

/// Encodes an 8-bit RGBA image into a deterministic PNG byte stream.
pub fn encode_rgba8(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(
        rgba.len(),
        width as usize * height as usize * 4,
        "rgba buffer size must match dimensions"
    );
    let rows: Vec<Vec<u8>> = (0..height as usize)
        .map(|y| rgba[y * width as usize * 4..(y + 1) * width as usize * 4].to_vec())
        .collect();
    encode_png(width, height, 8, 6, &rows)
}

/// Encodes a 16-bit single-channel image into a deterministic PNG byte stream.
pub fn encode_gray16(width: u32, height: u32, samples: &[u16]) -> Vec<u8> {
    assert_eq!(
        samples.len(),
        width as usize * height as usize,
        "gray16 buffer size must match dimensions"
    );
    let mut rows = Vec::with_capacity(height as usize);
    for y in 0..height as usize {
        let mut row = Vec::with_capacity(width as usize * 2);
        for x in 0..width as usize {
            row.extend_from_slice(&samples[y * width as usize + x].to_be_bytes());
        }
        rows.push(row);
    }
    encode_png(width, height, 16, 0, &rows)
}

fn encode_png(width: u32, height: u32, bit_depth: u8, color_type: u8, rows: &[Vec<u8>]) -> Vec<u8> {
    assert_eq!(rows.len(), height as usize);
    let channels = match color_type {
        0 => 1usize,
        6 => 4usize,
        _ => panic!("unsupported color type"),
    };
    let bpp = channels * usize::from(bit_depth / 8);
    let row_bytes = width as usize * bpp;
    for row in rows {
        assert_eq!(row.len(), row_bytes, "row width must match");
    }

    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for (y, row) in rows.iter().enumerate() {
        let prev = if y == 0 {
            None
        } else {
            Some(rows[y - 1].as_slice())
        };
        let (filter_type, filtered) = choose_filter(row, prev, bpp);
        raw.push(filter_type);
        raw.extend_from_slice(&filtered);
    }

    let zlib = zlib_compress(&raw);

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(bit_depth);
    ihdr.push(color_type);
    ihdr.push(0); // compression method
    ihdr.push(0); // filter method
    ihdr.push(0); // interlace method: none
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"IDAT", &zlib);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = Vec::with_capacity(4 + data.len());
    crc.extend_from_slice(chunk_type);
    crc.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc).to_be_bytes());
}

fn choose_filter(row: &[u8], prev: Option<&[u8]>, bpp: usize) -> (u8, Vec<u8>) {
    let mut best_type = 0u8;
    let mut best_row = Vec::new();
    let mut best_score = u64::MAX;
    for filter_type in 0u8..=4 {
        let mut filtered = Vec::with_capacity(row.len());
        let mut score = 0u64;
        for i in 0..row.len() {
            let x = row[i];
            let a = if i >= bpp { row[i - bpp] } else { 0 };
            let b = prev.map_or(0, |p| p[i]);
            let c = if i >= bpp {
                prev.map_or(0, |p| p[i - bpp])
            } else {
                0
            };
            let predictor = match filter_type {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth(a, b, c),
                _ => unreachable!(),
            };
            let value = x.wrapping_sub(predictor);
            filtered.push(value);
            score += u64::from((value as i8).unsigned_abs());
        }
        if score < best_score {
            best_score = score;
            best_type = filter_type;
            best_row = filtered;
        }
    }
    (best_type, best_row)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    let result = if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    };
    result as u8
}

/// Decodes a PNG byte stream, checking signature, chunk CRCs, zlib checksum
/// and row filters. Only non-interlaced 8-bit RGBA and 16-bit grayscale are
/// accepted, which matches the golden fixture contract.
pub fn decode_png(bytes: &[u8]) -> Result<PngImage, String> {
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature".to_string());
    }
    let mut pos = 8usize;
    let mut chunks = Vec::new();
    let mut ihdr: Option<(u32, u32, u8, u8)> = None;
    let mut idat = Vec::new();
    let mut saw_iend = false;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type: [u8; 4] = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| "PNG chunk length overflow".to_string())?;
        if data_end + 4 > bytes.len() {
            return Err("truncated PNG chunk".to_string());
        }
        let data = &bytes[data_start..data_end];
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        let mut crc_input = Vec::with_capacity(4 + len);
        crc_input.extend_from_slice(&chunk_type);
        crc_input.extend_from_slice(data);
        if crc32(&crc_input) != stored_crc {
            return Err(format!("PNG CRC mismatch in chunk {:?}", chunk_type));
        }
        chunks.push(chunk_type);
        match &chunk_type {
            b"IHDR" => {
                if len != 13 {
                    return Err("IHDR length must be 13".to_string());
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                let color_type = data[9];
                if data[10] != 0 || data[11] != 0 || data[12] != 0 {
                    return Err("unsupported PNG compression/filter/interlace".to_string());
                }
                ihdr = Some((width, height, bit_depth, color_type));
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                if len != 0 {
                    return Err("IEND must be empty".to_string());
                }
                saw_iend = true;
                pos = data_end + 4;
                break;
            }
            _ => {}
        }
        pos = data_end + 4;
    }
    if !saw_iend || pos != bytes.len() {
        return Err("PNG must end immediately after IEND".to_string());
    }
    let (width, height, bit_depth, color_type) =
        ihdr.ok_or_else(|| "PNG missing IHDR".to_string())?;
    if width == 0 || height == 0 {
        return Err("PNG dimensions must be non-zero".to_string());
    }
    let bpp = match (color_type, bit_depth) {
        (6, 8) => 4usize,
        (0, 16) => 2usize,
        _ => {
            return Err(format!(
                "unsupported PNG color_type={color_type} bit_depth={bit_depth}"
            ));
        }
    };
    let row_bytes = width as usize * bpp;
    let expected_len = (row_bytes + 1)
        .checked_mul(height as usize)
        .ok_or_else(|| "PNG dimensions overflow".to_string())?;
    let raw = inflate_zlib(&idat)?;
    if raw.len() != expected_len {
        return Err(format!(
            "inflated PNG data length {} does not match expected {}",
            raw.len(),
            expected_len
        ));
    }
    let mut pixels = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        let filter_type = raw[y * (row_bytes + 1)];
        let src = &raw[y * (row_bytes + 1) + 1..(y + 1) * (row_bytes + 1)];
        let dst_start = y * row_bytes;
        for i in 0..row_bytes {
            let a = if i >= bpp {
                pixels[dst_start + i - bpp]
            } else {
                0
            };
            let b = if y > 0 {
                pixels[(y - 1) * row_bytes + i]
            } else {
                0
            };
            let c = if y > 0 && i >= bpp {
                pixels[(y - 1) * row_bytes + i - bpp]
            } else {
                0
            };
            let predictor = match filter_type {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth(a, b, c),
                other => return Err(format!("invalid PNG row filter {other}")),
            };
            pixels[dst_start + i] = src[i].wrapping_add(predictor);
        }
    }
    Ok(PngImage {
        width,
        height,
        bit_depth,
        color_type,
        chunks,
        pixels,
    })
}

// ---------------------------------------------------------------------------
// zlib / deflate
// ---------------------------------------------------------------------------

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let compressed = deflate_fixed(data);
    let mut out = Vec::with_capacity(6 + compressed.len());
    out.push(0x78);
    out.push(0x01);
    out.extend_from_slice(&compressed);
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

struct BitWriter {
    bytes: Vec<u8>,
    bit_buf: u32,
    bit_count: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn write_bits(&mut self, value: u32, count: u8) {
        if count == 0 {
            return;
        }
        let mask = (1u32 << count) - 1;
        self.bit_buf |= (value & mask) << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.bytes.push((self.bit_buf & 0xff) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            self.bytes.push((self.bit_buf & 0xff) as u8);
        }
        self.bytes
    }
}

fn reverse_bits(value: u32, count: u8) -> u32 {
    let mut out = 0u32;
    for i in 0..count {
        out |= ((value >> i) & 1) << (count - 1 - i);
    }
    out
}

fn fixed_lit_code(symbol: u16) -> (u32, u8) {
    match symbol {
        0..=143 => (0x30 + symbol as u32, 8),
        144..=255 => (0x190 + (symbol as u32 - 144), 9),
        256..=279 => (symbol as u32 - 256, 7),
        280..=287 => (0xc0 + (symbol as u32 - 280), 8),
        _ => panic!("invalid literal/length symbol"),
    }
}

fn write_fixed_symbol(writer: &mut BitWriter, symbol: u16) {
    let (code, len) = fixed_lit_code(symbol);
    writer.write_bits(reverse_bits(code, len), len);
}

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

fn write_length_symbol(writer: &mut BitWriter, len: usize) {
    for (index, &base) in LEN_BASE.iter().enumerate() {
        let extra = LEN_EXTRA[index];
        let max = if index == LEN_BASE.len() - 1 {
            258usize
        } else {
            LEN_BASE[index + 1] as usize - 1
        };
        if len >= base as usize && len <= max {
            write_fixed_symbol(writer, 257 + index as u16);
            if extra > 0 {
                writer.write_bits((len - base as usize) as u32, extra);
            }
            return;
        }
    }
    panic!("length {len} out of deflate range");
}

fn write_distance_symbol(writer: &mut BitWriter, distance: usize) {
    for (index, &base) in DIST_BASE.iter().enumerate() {
        let extra = DIST_EXTRA[index];
        let max = base as usize + ((1usize << extra) - 1);
        if distance >= base as usize && distance <= max {
            let code = index as u32;
            writer.write_bits(reverse_bits(code, 5), 5);
            if extra > 0 {
                writer.write_bits((distance - base as usize) as u32, extra);
            }
            return;
        }
    }
    panic!("distance {distance} out of deflate range");
}

fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write_bits(1, 1); // BFINAL = 1
    writer.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)

    let n = data.len();
    let mut head = vec![usize::MAX; 65536];
    let mut prev = vec![usize::MAX; n];
    let mut pos = 0usize;
    while pos < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= n {
            let hash = hash3(data, pos);
            let mut candidate = head[hash];
            let mut chain = 0usize;
            let max_len = (n - pos).min(258);
            while candidate != usize::MAX && chain < 256 {
                let dist = pos - candidate;
                if dist > 32768 {
                    break;
                }
                let mut len = 0usize;
                while len < max_len && data[candidate + len] == data[pos + len] {
                    len += 1;
                }
                if len >= 3 && len > best_len {
                    best_len = len;
                    best_dist = dist;
                    if best_len == max_len {
                        break;
                    }
                }
                candidate = prev[candidate];
                chain += 1;
            }
        }

        if best_len >= 3 {
            write_length_symbol(&mut writer, best_len);
            write_distance_symbol(&mut writer, best_dist);
            for (p, prev_slot) in prev.iter_mut().enumerate().skip(pos).take(best_len) {
                if p + 3 <= n {
                    let hash = hash3(data, p);
                    *prev_slot = head[hash];
                    head[hash] = p;
                }
            }
            pos += best_len;
        } else {
            write_fixed_symbol(&mut writer, data[pos] as u16);
            if pos + 3 <= n {
                let hash = hash3(data, pos);
                prev[pos] = head[hash];
                head[hash] = pos;
            }
            pos += 1;
        }
    }
    write_fixed_symbol(&mut writer, 256);
    writer.finish()
}

fn hash3(data: &[u8], pos: usize) -> usize {
    let key =
        ((data[pos] as usize) << 16) | ((data[pos + 1] as usize) << 8) | data[pos + 2] as usize;
    (key ^ (key >> 9)) & 0xffff
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, String> {
        let mut out = 0u32;
        for i in 0..count {
            if self.byte_pos >= self.data.len() {
                return Err("deflate stream ended unexpectedly".to_string());
            }
            let bit = (self.data[self.byte_pos] >> self.bit_pos) & 1;
            out |= u32::from(bit) << i;
            self.bit_pos += 1;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
        }
        Ok(out)
    }

    fn align_to_byte(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }
}

struct HuffmanDecoder {
    map: HashMap<(u8, u32), u16>,
    max_bits: u8,
}

impl HuffmanDecoder {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let max_bits = lengths.iter().copied().max().unwrap_or(0);
        if max_bits > 15 {
            return Err("Huffman code length exceeds 15".to_string());
        }
        let mut bl_count = vec![0u16; usize::from(max_bits) + 1];
        for &len in lengths {
            if len > 0 {
                bl_count[usize::from(len)] += 1;
            }
        }
        let mut next_code = vec![0u32; usize::from(max_bits) + 1];
        let mut code = 0u32;
        for bits in 1..=usize::from(max_bits) {
            code = (code + u32::from(bl_count[bits - 1])) << 1;
            next_code[bits] = code;
        }
        let mut map = HashMap::new();
        for (symbol, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let code = next_code[usize::from(len)];
                next_code[usize::from(len)] += 1;
                map.insert((len, code), symbol as u16);
            }
        }
        Ok(Self { map, max_bits })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0u32;
        for len in 1..=self.max_bits {
            let bit = reader.read_bits(1)?;
            code = (code << 1) | bit;
            if let Some(&symbol) = self.map.get(&(len, code)) {
                return Ok(symbol);
            }
        }
        Err("invalid Huffman code in deflate stream".to_string())
    }
}

fn fixed_tables() -> (HuffmanDecoder, HuffmanDecoder) {
    let mut lit_lengths = vec![0u8; 288];
    lit_lengths[0..=143].fill(8);
    lit_lengths[144..=255].fill(9);
    lit_lengths[256..=279].fill(7);
    lit_lengths[280..=287].fill(8);
    let dist_lengths = vec![5u8; 32];
    (
        HuffmanDecoder::from_lengths(&lit_lengths).expect("valid fixed lit table"),
        HuffmanDecoder::from_lengths(&dist_lengths).expect("valid fixed dist table"),
    )
}

fn decode_deflate_block(
    reader: &mut BitReader<'_>,
    lit: &HuffmanDecoder,
    dist: &HuffmanDecoder,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    loop {
        let symbol = lit.decode(reader)?;
        if symbol < 256 {
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Ok(());
        } else if (257..=285).contains(&symbol) {
            let index = usize::from(symbol - 257);
            let len = LEN_BASE[index] as usize + reader.read_bits(LEN_EXTRA[index])? as usize;
            let dist_symbol = dist.decode(reader)? as usize;
            if dist_symbol >= DIST_BASE.len() {
                return Err("invalid deflate distance symbol".to_string());
            }
            let distance = DIST_BASE[dist_symbol] as usize
                + reader.read_bits(DIST_EXTRA[dist_symbol])? as usize;
            if distance == 0 || distance > out.len() {
                return Err("deflate distance exceeds output history".to_string());
            }
            for _ in 0..len {
                let byte = out[out.len() - distance];
                out.push(byte);
            }
        } else {
            return Err(format!("invalid literal/length symbol {symbol}"));
        }
    }
}

fn inflate_zlib(zlib: &[u8]) -> Result<Vec<u8>, String> {
    if zlib.len() < 6 {
        return Err("zlib stream too short".to_string());
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    if cmf & 0x0f != 8 {
        return Err("zlib compression method must be deflate".to_string());
    }
    if ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0 {
        return Err("invalid zlib header check bits".to_string());
    }
    if flg & 0x20 != 0 {
        return Err("zlib preset dictionary is not supported".to_string());
    }
    let deflate_data = &zlib[2..zlib.len() - 4];
    let mut reader = BitReader::new(deflate_data);
    let mut out = Vec::new();
    let fixed = fixed_tables();
    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_to_byte();
                let len = reader.read_bits(16)? as usize;
                let nlen = reader.read_bits(16)? as usize;
                if len ^ 0xffff != nlen {
                    return Err("stored deflate block length check failed".to_string());
                }
                for _ in 0..len {
                    out.push(reader.read_bits(8)? as u8);
                }
            }
            1 => {
                decode_deflate_block(&mut reader, &fixed.0, &fixed.1, &mut out)?;
            }
            2 => {
                let hlit = reader.read_bits(5)? as usize + 257;
                let hdist = reader.read_bits(5)? as usize + 1;
                let hclen = reader.read_bits(4)? as usize + 4;
                const CL_ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut cl_lengths = vec![0u8; 19];
                for &index in CL_ORDER.iter().take(hclen) {
                    cl_lengths[index] = reader.read_bits(3)? as u8;
                }
                let cl_decoder = HuffmanDecoder::from_lengths(&cl_lengths)?;
                let total = hlit + hdist;
                let mut lengths = vec![0u8; total];
                let mut i = 0usize;
                while i < total {
                    let symbol = cl_decoder.decode(&mut reader)?;
                    match symbol {
                        0..=15 => {
                            lengths[i] = symbol as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err(
                                    "deflate repeat code without previous length".to_string()
                                );
                            }
                            let previous = lengths[i - 1];
                            let repeat = reader.read_bits(2)? as usize + 3;
                            if i + repeat > total {
                                return Err("deflate code length repeat overflow".to_string());
                            }
                            lengths[i..i + repeat].fill(previous);
                            i += repeat;
                        }
                        17 => {
                            let repeat = reader.read_bits(3)? as usize + 3;
                            if i + repeat > total {
                                return Err("deflate zero repeat overflow".to_string());
                            }
                            i += repeat;
                        }
                        18 => {
                            let repeat = reader.read_bits(7)? as usize + 11;
                            if i + repeat > total {
                                return Err("deflate long zero repeat overflow".to_string());
                            }
                            i += repeat;
                        }
                        other => return Err(format!("invalid code length symbol {other}")),
                    }
                }
                let lit = HuffmanDecoder::from_lengths(&lengths[..hlit])?;
                let dist = HuffmanDecoder::from_lengths(&lengths[hlit..])?;
                decode_deflate_block(&mut reader, &lit, &dist, &mut out)?;
            }
            _ => return Err("invalid deflate block type".to_string()),
        }
        if bfinal == 1 {
            break;
        }
    }
    let expected_adler = u32::from_be_bytes([
        zlib[zlib.len() - 4],
        zlib[zlib.len() - 3],
        zlib[zlib.len() - 2],
        zlib[zlib.len() - 1],
    ]);
    if adler32(&out) != expected_adler {
        return Err("zlib Adler-32 checksum mismatch".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_round_trip_with_gradients() {
        let w = 32u32;
        let h = 16u32;
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend_from_slice(&[
                    (x * 7) as u8,
                    (y * 13) as u8,
                    ((x + y) * 3) as u8,
                    255,
                ]);
            }
        }
        let encoded = encode_rgba8(w, h, &pixels);
        let decoded = decode_png(&encoded).expect("decode");
        assert_eq!((decoded.width, decoded.height), (w, h));
        assert_eq!(decoded.chunks, vec![*b"IHDR", *b"IDAT", *b"IEND"]);
        assert_eq!(decoded.pixels, pixels);
        assert!(encoded.len() < pixels.len() * 2);
    }

    #[test]
    fn gray16_round_trip_preserves_big_endian_samples() {
        let values = [0u16, 1, 255, 256, 32768, 65535];
        let encoded = encode_gray16(3, 2, &values);
        let decoded = decode_png(&encoded).expect("decode");
        assert_eq!(
            (
                decoded.width,
                decoded.height,
                decoded.bit_depth,
                decoded.color_type
            ),
            (3, 2, 16, 0)
        );
        assert_eq!(decoded.chunks, vec![*b"IHDR", *b"IDAT", *b"IEND"]);
        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(decoded.gray16_pixel(x, y), values[(y * 3 + x) as usize]);
            }
        }
    }
}
