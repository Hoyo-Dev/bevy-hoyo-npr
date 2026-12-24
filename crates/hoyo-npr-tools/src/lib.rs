//! Reusable library API for the `hoyo-npr-tools` offline asset utility.
//!
//! The crate exposes deterministic PNG helpers, 16-bit facial SDF map synthesis
//! (`sdf`), and texture validation/packing (`texture`) matching
//! [`docs/asset_spec.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/asset_spec.md)
//! for `bevy_hoyo_npr`.

use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Filter, Transformations};

pub mod sdf;
pub mod texture;

/// Convenience result type shared by the library API and the CLI.
pub type ToolResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Minimal owned error used for validation failures inside the tools crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

/// Raw PNG header information from the `IHDR` chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PngHeader {
    pub width: u32,
    pub height: u32,
    pub color_type: ColorType,
    pub bit_depth: u8,
    pub channels: u8,
}

/// Decoded 8-bit RGBA pixels in row-major order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Read PNG dimensions, color type and bit depth without decoding pixel data.
pub fn read_png_header(path: &Path) -> ToolResult<PngHeader> {
    let file = File::open(path)?;
    let decoder = Decoder::new(BufReader::new(file));
    let reader = decoder.read_info()?;
    let info = reader.info();
    let channels = match info.color_type {
        ColorType::Grayscale => 1,
        ColorType::GrayscaleAlpha => 2,
        ColorType::Rgb => 3,
        ColorType::Indexed => 1,
        ColorType::Rgba => 4,
    };
    Ok(PngHeader {
        width: info.width,
        height: info.height,
        color_type: info.color_type,
        bit_depth: info.bit_depth as u8,
        channels,
    })
}

/// Decode any PNG supported by the `png` crate into RGBA8 pixels.
///
/// Grayscale / palette / 16-bit inputs are normalized by the decoder:
/// 16-bit channels keep their high byte, grayscale is replicated to RGB and
/// missing alpha is filled with `255`.
pub fn read_png_rgba8(path: &Path) -> ToolResult<RgbaImage> {
    let file = File::open(path)?;
    let mut decoder = Decoder::new(BufReader::new(file));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    let width = info.width;
    let height = info.height;
    let (_, bit_depth) = reader.output_color_type();
    if bit_depth != BitDepth::Eight {
        return Err(ToolError("unexpected non-8-bit normalized PNG output".into()).into());
    }
    let buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| ToolError("PNG output buffer size overflow".into()))?;
    let mut buffer = vec![0u8; buffer_size];
    let frame = reader.next_frame(&mut buffer)?;
    let used = frame.buffer_size();
    let data = &buffer[..used];
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ToolError("PNG pixel count overflow".into()))?;
    let mut pixels = vec![0u8; pixel_count * 4];
    match frame.color_type {
        ColorType::Grayscale => {
            if data.len() < pixel_count {
                return Err(ToolError("truncated grayscale PNG data".into()).into());
            }
            for (index, value) in data.iter().take(pixel_count).enumerate() {
                let dst = index * 4;
                pixels[dst] = *value;
                pixels[dst + 1] = *value;
                pixels[dst + 2] = *value;
                pixels[dst + 3] = 255;
            }
        }
        ColorType::GrayscaleAlpha => {
            if data.len() < pixel_count * 2 {
                return Err(ToolError("truncated grayscale-alpha PNG data".into()).into());
            }
            for index in 0..pixel_count {
                let value = data[index * 2];
                let alpha = data[index * 2 + 1];
                let dst = index * 4;
                pixels[dst] = value;
                pixels[dst + 1] = value;
                pixels[dst + 2] = value;
                pixels[dst + 3] = alpha;
            }
        }
        ColorType::Rgb => {
            if data.len() < pixel_count * 3 {
                return Err(ToolError("truncated RGB PNG data".into()).into());
            }
            for index in 0..pixel_count {
                let src = index * 3;
                let dst = index * 4;
                pixels[dst] = data[src];
                pixels[dst + 1] = data[src + 1];
                pixels[dst + 2] = data[src + 2];
                pixels[dst + 3] = 255;
            }
        }
        ColorType::Rgba => {
            if data.len() < pixel_count * 4 {
                return Err(ToolError("truncated RGBA PNG data".into()).into());
            }
            pixels.copy_from_slice(&data[..pixel_count * 4]);
        }
        ColorType::Indexed => {
            return Err(ToolError("PNG palette was not expanded by the decoder".into()).into());
        }
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

/// Encode RGBA8 pixels as a deterministic PNG without auxiliary metadata chunks.
///
/// The output contains only `IHDR`, `IDAT` and `IEND`. Compression level and
/// filter method are fixed so repeated runs are byte-identical.
pub fn write_rgba8_png(path: &Path, width: u32, height: u32, pixels: &[u8]) -> ToolResult<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(4))
        .ok_or_else(|| ToolError("RGBA8 image dimensions overflow".into()))?;
    if pixels.len() != expected {
        return Err(ToolError(format!(
            "RGBA8 pixel buffer has {} bytes, expected {expected}",
            pixels.len()
        ))
        .into());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let mut encoder = Encoder::new(file, width, height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(Compression::Fastest);
    encoder.set_filter(Filter::NoFilter);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(())
}

/// Encode 16-bit grayscale pixels (PNG big-endian sample order) as a
/// deterministic 16-bit single-channel grayscale PNG.
pub fn write_gray16_png(path: &Path, width: u32, height: u32, samples: &[u16]) -> ToolResult<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ToolError("Grayscale16 image dimensions overflow".into()))?;
    if samples.len() != expected {
        return Err(ToolError(format!(
            "grayscale16 sample buffer has {} values, expected {expected}",
            samples.len()
        ))
        .into());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_be_bytes());
    }
    let file = File::create(path)?;
    let mut encoder = Encoder::new(file, width, height);
    encoder.set_color(ColorType::Grayscale);
    encoder.set_depth(BitDepth::Sixteen);
    encoder.set_compression(Compression::Fastest);
    encoder.set_filter(Filter::NoFilter);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&bytes)?;
    writer.finish()?;
    Ok(())
}

/// SHA-256 digest of a byte slice.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = Vec::with_capacity(data.len() + 72);
    message.extend_from_slice(data);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (index, word) in h.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Lowercase hexadecimal SHA-256 digest of a byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Lowercase hexadecimal SHA-256 digest of a file.
pub fn sha256_file_hex(path: &Path) -> ToolResult<String> {
    let bytes = std::fs::read(path)?;
    Ok(sha256_hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
