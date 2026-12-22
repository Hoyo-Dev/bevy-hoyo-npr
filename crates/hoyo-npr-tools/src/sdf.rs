//! Deterministic 16-bit facial SDF threshold map synthesis.
//!
//! Input layout convention (frozen by `crates/hoyo-npr-tools/README.md`):
//! - `--inputs <dir>` contains files named `angle_<deg>.png` (degrees) or
//!   `angle_<index>.png` (zero-based sample index), where the suffix is an
//!   unsigned integer. Files are sorted by the numeric suffix in ascending order.
//! - The first sample is the front-lit pose (`s = 0`) and the last sample is
//!   the back-lit pose (`s = 1`); intermediate samples are evenly spaced in
//!   normalized `[0, 1]` threshold space.
//! - Bright pixels (luminance >= 0.5) mark the **shadowed** region, dark pixels
//!   the lit region.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::{ToolError, ToolResult, read_png_rgba8, write_gray16_png};

/// Inputs for [`build_sdf`].
#[derive(Debug, Clone)]
pub struct SdfBuildOptions {
    pub inputs: PathBuf,
    pub count: usize,
    pub out: PathBuf,
    pub blur_sigma: Option<f64>,
}

/// Summary of a completed [`build_sdf`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdfBuildSummary {
    pub input_files: Vec<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub blur_sigma_milli: Option<u32>,
}

/// Discover `angle_<n>.png` inputs, build the signed-distance fields, find the
/// normalized zero-crossing thresholds, optionally blur them, and write a
/// 16-bit single-channel grayscale PNG.
pub fn build_sdf(options: &SdfBuildOptions) -> ToolResult<SdfBuildSummary> {
    if options.count < 2 {
        return Err(ToolError(format!(
            "SDF synthesis requires --count >= 2 (got {})",
            options.count
        ))
        .into());
    }
    if let Some(sigma) = options.blur_sigma
        && (!sigma.is_finite() || sigma < 0.0)
    {
        return Err(ToolError(format!(
            "--blur must be a finite non-negative number (got {sigma})"
        ))
        .into());
    }

    let mut candidates: BTreeMap<u64, PathBuf> = BTreeMap::new();
    let entries = std::fs::read_dir(&options.inputs).map_err(|err| {
        ToolError(format!(
            "failed to read --inputs directory '{}': {err}",
            options.inputs.display()
        ))
    })?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(body) = name
            .strip_prefix("angle_")
            .and_then(|rest| rest.strip_suffix(".png"))
        else {
            continue;
        };
        if body.is_empty() || !body.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let numeric: u64 = body
            .parse()
            .map_err(|_| ToolError(format!("angle suffix overflow in input file '{name}'")))?;
        if let Some(previous) = candidates.insert(numeric, path.clone()) {
            return Err(ToolError(format!(
                "duplicate numeric angle suffix {numeric} in '{}' and '{}'",
                previous.display(),
                path.display()
            ))
            .into());
        }
    }

    if candidates.len() < options.count {
        return Err(ToolError(format!(
            "expected {} angle_<deg|index>.png inputs in '{}', found {}",
            options.count,
            options.inputs.display(),
            candidates.len()
        ))
        .into());
    }

    let input_files: Vec<PathBuf> = candidates
        .into_iter()
        .take(options.count)
        .map(|(_, path)| path)
        .collect();

    let mut masks: Vec<Vec<bool>> = Vec::with_capacity(input_files.len());
    let mut dimensions: Option<(u32, u32)> = None;
    for path in &input_files {
        let image = read_png_rgba8(path).map_err(|err| {
            ToolError(format!(
                "failed to decode shadow mask '{}': {err}",
                path.display()
            ))
        })?;
        match dimensions {
            None => dimensions = Some((image.width, image.height)),
            Some((width, height)) if width != image.width || height != image.height => {
                return Err(ToolError(format!(
                    "shadow mask '{}' is {}x{}, expected {}x{} to match the first input",
                    path.display(),
                    image.width,
                    image.height,
                    width,
                    height
                ))
                .into());
            }
            Some(_) => {}
        }
        let mut mask = Vec::with_capacity((image.width as usize) * (image.height as usize));
        for pixel in image.pixels.as_chunks::<4>().0 {
            // Rec. 709 luminance on the normalized 8-bit channels.
            let luminance = 0.2126 * f64::from(pixel[0])
                + 0.7152 * f64::from(pixel[1])
                + 0.0722 * f64::from(pixel[2]);
            mask.push(luminance >= 127.5);
        }
        masks.push(mask);
    }
    let (width, height) = dimensions.ok_or_else(|| ToolError("no input masks".into()))?;

    let signed_fields: Vec<Vec<f64>> = masks
        .iter()
        .map(|mask| signed_distance_field(mask, width as usize, height as usize))
        .collect();

    let pixel_count = (width as usize) * (height as usize);
    let count = signed_fields.len();
    let mut thresholds = vec![0.0f64; pixel_count];
    for (index, value) in thresholds.iter_mut().enumerate() {
        if signed_fields[0][index] >= 0.0 {
            *value = 0.0;
            continue;
        }
        let mut resolved = 1.0;
        for angle in 0..count - 1 {
            let current = signed_fields[angle][index];
            let next = signed_fields[angle + 1][index];
            if current < 0.0 && next >= 0.0 {
                let denominator = next - current;
                let fraction = if denominator > 0.0 {
                    (-current / denominator).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                resolved = (angle as f64 + fraction) / ((count - 1) as f64);
                break;
            }
        }
        *value = resolved.clamp(0.0, 1.0);
    }

    let sigma = options.blur_sigma.unwrap_or(0.0);
    if sigma > 0.0 {
        thresholds = gaussian_blur(&thresholds, width as usize, height as usize, sigma);
    }
    let mut samples = Vec::with_capacity(pixel_count);
    for value in thresholds {
        let quantized = (value.clamp(0.0, 1.0) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16;
        samples.push(quantized);
    }
    write_gray16_png(&options.out, width, height, &samples)?;

    Ok(SdfBuildSummary {
        input_files,
        width,
        height,
        blur_sigma_milli: options
            .blur_sigma
            .filter(|sigma| *sigma > 0.0)
            .map(|sigma| (sigma * 1000.0).round() as u32),
    })
}

/// Exact separable Euclidean distance transform of a binary mask.
///
/// Returns signed Euclidean distance to the shadow boundary: positive inside
/// the shadowed region (distance to nearest lit pixel), negative in the lit
/// region (distance to nearest shadowed pixel). Degenerate all-lit/all-shadow
/// masks use a constant magnitude of `max(width, height)`.
fn signed_distance_field(mask: &[bool], width: usize, height: usize) -> Vec<f64> {
    let pixel_count = width * height;
    let has_shadow = mask.iter().any(|value| *value);
    let has_lit = mask.iter().any(|value| !*value);
    if !has_shadow || !has_lit {
        let magnitude = width.max(height).max(1) as f64;
        let sign = if has_shadow { 1.0 } else { -1.0 };
        return vec![sign * magnitude; pixel_count];
    }

    let targets_lit: Vec<bool> = mask.iter().map(|value| !*value).collect();
    let dist_to_lit = squared_edt(&targets_lit, width, height);
    let dist_to_shadow = squared_edt(mask, width, height);
    let mut out = vec![0.0f64; pixel_count];
    for index in 0..pixel_count {
        if mask[index] {
            out[index] = dist_to_lit[index].max(0.0).sqrt();
        } else {
            out[index] = -dist_to_shadow[index].max(0.0).sqrt();
        }
    }
    out
}

/// Two-pass separable squared Euclidean distance transform.
fn squared_edt(targets: &[bool], width: usize, height: usize) -> Vec<f64> {
    let inf = 1.0e30f64;
    let mut intermediate = vec![0.0f64; width * height];

    let mut line = vec![0.0f64; width];
    let mut result = vec![0.0f64; width];
    for y in 0..height {
        let row_start = y * width;
        for x in 0..width {
            line[x] = if targets[row_start + x] { 0.0 } else { inf };
        }
        edt_1d(&line, &mut result);
        intermediate[row_start..row_start + width].copy_from_slice(&result);
    }

    let mut column = vec![0.0f64; height];
    let mut column_result = vec![0.0f64; height];
    let mut output = vec![0.0f64; width * height];
    for x in 0..width {
        for y in 0..height {
            column[y] = intermediate[y * width + x];
        }
        edt_1d(&column, &mut column_result);
        for y in 0..height {
            output[y * width + x] = column_result[y];
        }
    }
    output
}

/// Felzenszwalb-Huttenlocher 1D squared distance transform.
fn edt_1d(f: &[f64], d: &mut [f64]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let inf = 1.0e30f64;
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f64; n + 1];
    let mut k: usize = 0;
    v[0] = 0;
    z[0] = -inf;
    z[1] = inf;
    for q in 1..n {
        let qf = q as f64;
        loop {
            let vk = v[k];
            let vkf = vk as f64;
            let s = ((f[q] + qf * qf) - (f[vk] + vkf * vkf)) / (2.0 * (qf - vkf));
            if s <= z[k] {
                if k == 0 {
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = inf;
                break;
            }
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate().take(n) {
        let qf = q as f64;
        while z[k + 1] < qf {
            k += 1;
        }
        let dq = qf - v[k] as f64;
        *out = dq * dq + f[v[k]];
    }
}

/// Separable Gaussian blur with clamp-to-edge sampling and normalized kernels.
fn gaussian_blur(values: &[f64], width: usize, height: usize, sigma: f64) -> Vec<f64> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let radius = (3.0 * sigma).ceil() as isize;
    let radius = radius.max(0);
    let mut kernel = Vec::with_capacity((radius as usize) * 2 + 1);
    let mut sum = 0.0f64;
    let mut weight = -radius;
    while weight <= radius {
        let wf = weight as f64;
        let value = (-(wf * wf) / (2.0 * sigma * sigma)).exp();
        kernel.push(value);
        sum += value;
        weight += 1;
    }
    for value in &mut kernel {
        *value /= sum;
    }

    let mut horizontal = vec![0.0f64; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut acc = 0.0f64;
            for (kernel_index, kernel_weight) in kernel.iter().enumerate() {
                let offset = kernel_index as isize - radius;
                let sample_x = (x as isize + offset).clamp(0, width as isize - 1) as usize;
                acc += values[row + sample_x] * kernel_weight;
            }
            horizontal[row + x] = acc;
        }
    }

    let mut output = vec![0.0f64; width * height];
    for y in 0..height {
        for x in 0..width {
            let mut acc = 0.0f64;
            for (kernel_index, kernel_weight) in kernel.iter().enumerate() {
                let offset = kernel_index as isize - radius;
                let sample_y = (y as isize + offset).clamp(0, height as isize - 1) as usize;
                acc += horizontal[sample_y * width + x] * kernel_weight;
            }
            output[y * width + x] = acc;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::BufReader;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    use png::{BitDepth, ColorType};

    use super::*;
    use crate::read_png_header;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "hoyo-npr-tools-sdf-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn write_mask(path: &Path, width: u32, height: u32, pixels: &[u8]) {
        let mut rgba = Vec::with_capacity(pixels.len() * 4);
        for value in pixels {
            rgba.extend_from_slice(&[*value, *value, *value, 255]);
        }
        crate::write_rgba8_png(path, width, height, &rgba).expect("mask PNG should write");
    }

    fn read_gray16(path: &Path) -> (u32, u32, Vec<u16>) {
        let file = File::open(path).expect("output PNG should open");
        let decoder = png::Decoder::new(BufReader::new(file));
        let mut reader = decoder.read_info().expect("PNG header should decode");
        let info = reader.info();
        assert_eq!(info.color_type, ColorType::Grayscale);
        assert_eq!(info.bit_depth, BitDepth::Sixteen);
        let width = info.width;
        let height = info.height;
        let size = reader.output_buffer_size().expect("buffer size fits");
        let mut buffer = vec![0u8; size];
        let frame = reader.next_frame(&mut buffer).expect("PNG pixels decode");
        let data = &buffer[..frame.buffer_size()];
        let samples = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_be_bytes(*chunk))
            .collect();
        (width, height, samples)
    }

    #[test]
    fn sdf_output_is_deterministic_gray16_with_known_thresholds() {
        let root = temp_dir("known");
        let inputs = root.join("inputs");
        std::fs::create_dir_all(&inputs).unwrap();
        // Sample 0: all lit. Sample 1 (45 deg): left pixel shadowed.
        write_mask(&inputs.join("angle_0.png"), 2, 1, &[0, 0]);
        write_mask(&inputs.join("angle_45.png"), 2, 1, &[255, 0]);

        let out_a = root.join("a.png");
        let out_b = root.join("b.png");
        let options_a = SdfBuildOptions {
            inputs: inputs.clone(),
            count: 2,
            out: out_a.clone(),
            blur_sigma: None,
        };
        let summary = build_sdf(&options_a).expect("SDF build should succeed");
        assert_eq!(summary.width, 2);
        assert_eq!(summary.height, 1);
        assert_eq!(summary.input_files.len(), 2);

        let options_b = SdfBuildOptions {
            out: out_b.clone(),
            ..options_a
        };
        build_sdf(&options_b).expect("repeat SDF build should succeed");

        let bytes_a = std::fs::read(&out_a).unwrap();
        let bytes_b = std::fs::read(&out_b).unwrap();
        assert_eq!(
            bytes_a, bytes_b,
            "repeated generation must be byte-identical"
        );

        let header = read_png_header(&out_a).unwrap();
        assert_eq!(header.color_type, ColorType::Grayscale);
        assert_eq!(header.bit_depth, 16);
        assert_eq!(header.channels, 1);

        let (width, height, samples) = read_gray16(&out_a);
        assert_eq!((width, height), (2, 1));
        // Left pixel: d = -2 (all lit) -> +1 (shadow, distance to lit pixel 1);
        // crossing fraction 2/3 -> threshold 2/3 -> 43690.
        assert_eq!(samples[0], 43_690);
        // Right pixel never reaches shadow -> threshold 1.0 -> 65535.
        assert_eq!(samples[1], 65_535);

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sdf_accepts_index_names_and_blur_changes_boundary_gradient() {
        let root = temp_dir("blur");
        let inputs = root.join("inputs");
        std::fs::create_dir_all(&inputs).unwrap();
        write_mask(&inputs.join("angle_00.png"), 4, 1, &[0, 0, 0, 0]);
        write_mask(&inputs.join("angle_01.png"), 4, 1, &[255, 255, 0, 0]);

        let sharp = root.join("sharp.png");
        build_sdf(&SdfBuildOptions {
            inputs: inputs.clone(),
            count: 2,
            out: sharp.clone(),
            blur_sigma: None,
        })
        .unwrap();
        let blurred = root.join("blurred.png");
        let summary = build_sdf(&SdfBuildOptions {
            inputs,
            count: 2,
            out: blurred.clone(),
            blur_sigma: Some(1.0),
        })
        .unwrap();
        assert_eq!(summary.blur_sigma_milli, Some(1000));

        let (_, _, sharp_samples) = read_gray16(&sharp);
        let (_, _, blurred_samples) = read_gray16(&blurred);
        // Sharp boundary: shadowed pixels get 0.6667/0.8, lit ones 1.0.
        assert_eq!(sharp_samples[0], 43_690);
        assert_eq!(sharp_samples[1], 52_428);
        assert_eq!(sharp_samples[2], 65_535);
        assert_eq!(sharp_samples[3], 65_535);
        // Blur spreads intermediate values into the lit side and softens the step.
        assert_ne!(sharp_samples, blurred_samples);
        assert!(blurred_samples[2] < 65_535);
        assert!(blurred_samples.iter().all(|value| *value > 0));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sdf_rejects_insufficient_inputs_and_dimension_mismatch() {
        let root = temp_dir("errors");
        let inputs = root.join("inputs");
        std::fs::create_dir_all(&inputs).unwrap();
        write_mask(&inputs.join("angle_0.png"), 2, 2, &[0, 0, 255, 0]);

        let err = build_sdf(&SdfBuildOptions {
            inputs: inputs.clone(),
            count: 2,
            out: root.join("too_few.png"),
            blur_sigma: None,
        })
        .expect_err("count larger than available inputs must fail");
        assert!(err.to_string().contains("found 1"));

        write_mask(&inputs.join("angle_1.png"), 3, 2, &[0; 6]);
        let err = build_sdf(&SdfBuildOptions {
            inputs,
            count: 2,
            out: root.join("mismatch.png"),
            blur_sigma: None,
        })
        .expect_err("mismatched mask dimensions must fail");
        assert!(err.to_string().contains("expected 2x2"));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sdf_rejects_invalid_count_and_blur() {
        let root = temp_dir("params");
        let inputs = root.join("inputs");
        std::fs::create_dir_all(&inputs).unwrap();
        write_mask(&inputs.join("angle_0.png"), 1, 1, &[0]);
        write_mask(&inputs.join("angle_1.png"), 1, 1, &[255]);

        let err = build_sdf(&SdfBuildOptions {
            inputs: inputs.clone(),
            count: 1,
            out: root.join("one.png"),
            blur_sigma: None,
        })
        .expect_err("count < 2 must fail");
        assert!(err.to_string().contains("--count >= 2"));

        let err = build_sdf(&SdfBuildOptions {
            inputs,
            count: 2,
            out: root.join("blur.png"),
            blur_sigma: Some(-1.0),
        })
        .expect_err("negative blur must fail");
        assert!(err.to_string().contains("--blur"));

        std::fs::remove_dir_all(&root).ok();
    }
}
