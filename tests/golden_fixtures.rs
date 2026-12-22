//! Deterministic rebuild and contract validation tests for the synthetic
//! golden fixture in `assets/fixtures/golden/` (FND-04).

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use common::golden_gen::gltf::{self, PARTS};
use common::golden_gen::json::{JsonValue, parse_json};
use common::golden_gen::png::{PngImage, decode_png};
use common::golden_gen::rigged_morph;
use common::golden_gen::sha256::sha256_hex;
use common::golden_gen::textures::{
    MATCAP_COUNT, MIX0_LAYER3_A, MIX0_THRESHOLD_BYTES, SHADING_ID_BYTES, ZONE_BYTES,
};
use common::golden_gen::{GOLDEN_DIR, generate_all, golden_root, list_relative_files};

fn read_file(relative_path: &str) -> Vec<u8> {
    let path = golden_root().join(relative_path);
    fs::read(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

fn read_text(relative_path: &str) -> String {
    String::from_utf8(read_file(relative_path)).expect("fixture text must be UTF-8")
}

fn decode_texture(relative_path: &str) -> PngImage {
    decode_png(&read_file(relative_path))
        .unwrap_or_else(|err| panic!("{relative_path} must decode as PNG: {err}"))
}

fn load_manifest() -> JsonValue {
    parse_json(&read_text("manifest.json")).expect("manifest.json must be valid JSON")
}

fn expected_texture_ids() -> Vec<&'static str> {
    vec![
        "base_color",
        "normal",
        "genshin_ilm",
        "genshin_metal_map",
        "genshin_hair_spec",
        "face_sdf",
        "genshin_ramp_10row",
        "zzz_mix1",
        "zzz_mix0",
        "zzz_ramp_5x5",
        "matcap_layer_00",
        "matcap_layer_01",
        "matcap_layer_02",
        "matcap_layer_03",
    ]
}

fn is_strict_meta_role(role: &str) -> bool {
    role == "face_sdf"
        || role == "genshin_ramp_10row"
        || role == "zzz_ramp_5x5"
        || role.starts_with("matcap_layer")
}

fn has_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[test]
fn regenerates_committed_fixture_byte_for_byte() {
    let root = golden_root();
    assert!(root.is_dir(), "golden fixture directory must exist");
    let generated = generate_all();
    let committed = list_relative_files(&root).expect("golden fixture directory must be listable");

    let generated_paths: Vec<String> = generated.keys().cloned().collect();
    assert_eq!(
        generated_paths, committed,
        "committed fixture file set must match the generator output"
    );

    for (relative_path, expected_bytes) in &generated {
        let actual = read_file(relative_path);
        if actual != *expected_bytes {
            let first_diff = actual
                .iter()
                .zip(expected_bytes.iter())
                .position(|(a, b)| a != b);
            panic!(
                "{relative_path} differs from deterministic regeneration \
                 (committed {} bytes, generated {} bytes, first diff at {:?})",
                actual.len(),
                expected_bytes.len(),
                first_diff
            );
        }
    }

    let total_bytes: usize = generated.values().map(Vec::len).sum();
    let png_bytes: usize = generated
        .iter()
        .filter(|(path, _)| path.ends_with(".png") || path.ends_with(".png.meta"))
        .map(|(_, bytes)| bytes.len())
        .sum();
    let mesh_bytes: usize = generated
        .iter()
        .filter(|(path, _)| path.starts_with("meshes/"))
        .map(|(_, bytes)| bytes.len())
        .sum();
    println!(
        "[golden_fixtures] {} files, total {} bytes, textures(+meta) {} bytes, meshes {} bytes",
        generated.len(),
        total_bytes,
        png_bytes,
        mesh_bytes
    );
    assert!(
        total_bytes < 256 * 1024,
        "golden fixture total size {total_bytes} must stay under 256 KiB"
    );
    assert!(
        png_bytes <= 256 * 1024,
        "textures + meta size {png_bytes} must stay within 256 KiB"
    );
    assert!(
        mesh_bytes <= 256 * 1024,
        "meshes size {mesh_bytes} must stay within 256 KiB"
    );
    for (path, bytes) in &generated {
        if path.ends_with(".png") {
            assert!(
                bytes.len() <= 16 * 1024,
                "{path} is {} bytes and exceeds the 16 KiB per-PNG budget",
                bytes.len()
            );
        }
    }
    assert_eq!(
        golden_root(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(GOLDEN_DIR)
    );
}

#[test]
fn manifest_schema_metadata_and_materials_are_valid() {
    let manifest = load_manifest();
    let entries = manifest
        .as_obj()
        .expect("manifest top level must be an object");
    let key_order: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        key_order,
        vec![
            "schema_version",
            "fixture_id",
            "generator",
            "seed",
            "meshes",
            "textures",
            "matcap_arrays",
            "materials"
        ],
        "manifest top-level keys and order are fixed"
    );
    assert_eq!(manifest.i64("schema_version"), 1);
    assert_eq!(manifest.str("fixture_id"), "golden");
    assert_eq!(manifest.str("generator"), "bevy_hoyo_npr.golden_fixture.v1");
    assert_eq!(manifest.i64("seed"), 1_196_379_204);

    // Mesh entries.
    let meshes = manifest.arr("meshes");
    assert_eq!(meshes.len(), 2);
    let mesh = &meshes[0];
    assert_eq!(mesh.str("id"), "golden_static");
    assert_eq!(mesh.str("path"), "meshes/character.gltf");
    assert!(golden_root().join(mesh.str("path")).is_file());
    let attributes: Vec<&str> = mesh
        .arr("attributes")
        .iter()
        .map(|value| value.as_str().expect("attribute must be a string"))
        .collect();
    assert_eq!(
        attributes,
        vec![
            "POSITION",
            "NORMAL",
            "TANGENT",
            "TEXCOORD_0",
            "COLOR_0",
            "_SMOOTH_NORMAL"
        ]
    );
    let primitives: Vec<&str> = mesh
        .arr("primitives")
        .iter()
        .map(|value| value.as_str().expect("primitive must be a string"))
        .collect();
    assert_eq!(primitives, vec!["body", "face", "hair", "metal"]);
    assert!(mesh.arr("features").is_empty());

    let rigged_mesh = &meshes[1];
    assert_eq!(rigged_mesh.str("id"), "golden_rigged_morph");
    assert_eq!(rigged_mesh.str("path"), "meshes/rigged_morph.gltf");
    assert!(golden_root().join(rigged_mesh.str("path")).is_file());
    assert!(golden_root().join("meshes/rigged_morph.bin").is_file());
    let rigged_attributes: Vec<&str> = rigged_mesh
        .arr("attributes")
        .iter()
        .map(|value| value.as_str().expect("attribute must be a string"))
        .collect();
    assert_eq!(
        rigged_attributes,
        vec![
            "POSITION",
            "NORMAL",
            "TANGENT",
            "TEXCOORD_0",
            "COLOR_0",
            "_SMOOTH_NORMAL",
            "JOINTS_0",
            "WEIGHTS_0"
        ]
    );
    let rigged_primitives: Vec<&str> = rigged_mesh
        .arr("primitives")
        .iter()
        .map(|value| value.as_str().expect("primitive must be a string"))
        .collect();
    assert_eq!(rigged_primitives, vec!["body", "face", "eyes", "hair"]);
    let rigged_features: Vec<&str> = rigged_mesh
        .arr("features")
        .iter()
        .map(|value| value.as_str().expect("feature must be a string"))
        .collect();
    assert_eq!(rigged_features, vec!["skin", "morph"]);

    // Textures.
    let textures = manifest.arr("textures");
    assert_eq!(textures.len(), 14);
    let texture_ids: Vec<&str> = textures.iter().map(|texture| texture.str("id")).collect();
    assert_eq!(texture_ids, expected_texture_ids());

    let mut png_count = 0usize;
    for texture in textures {
        let id = texture.str("id");
        let path = texture.str("path");
        assert!(!path.contains('\\'), "{id}: path must use POSIX separators");
        assert!(!path.starts_with('/'), "{id}: path must be relative");
        assert!(!path.contains(".."), "{id}: path must not contain '..'");
        assert!(path.ends_with(".png"), "{id}: path must end with .png");
        let disk_path = golden_root().join(path);
        assert!(disk_path.is_file(), "{id}: {path} must exist");
        let meta_path = format!("{path}.meta");
        assert!(
            golden_root().join(&meta_path).is_file(),
            "{id}: {meta_path} must exist"
        );

        let expected_size = match id {
            "genshin_ramp_10row" => (256, 10),
            "zzz_ramp_5x5" => (256, 25),
            _ => (64, 64),
        };
        assert_eq!(
            (texture.i64("width"), texture.i64("height")),
            (i64::from(expected_size.0), i64::from(expected_size.1)),
            "{id}: dimensions"
        );
        let png = texture.obj("png");
        let (expected_color_type, expected_bit_depth, expected_channels) = if id == "face_sdf" {
            ("gray16", 16, 1)
        } else {
            ("rgba8", 8, 4)
        };
        assert_eq!(png.str("color_type"), expected_color_type);
        assert_eq!(png.i64("bit_depth"), expected_bit_depth);
        assert_eq!(png.i64("channels"), expected_channels);

        let bytes = read_file(path);
        let decoded = decode_png(&bytes).unwrap_or_else(|err| panic!("{id}: {err}"));
        assert_eq!(
            (
                decoded.width as i64,
                decoded.height as i64,
                decoded.bit_depth as i64,
                decoded.channels() as i64
            ),
            (
                expected_size.0 as i64,
                expected_size.1 as i64,
                expected_bit_depth,
                expected_channels
            ),
            "{id}: decoded PNG header must match manifest"
        );
        assert_eq!(
            decoded.chunks,
            vec![*b"IHDR", *b"IDAT", *b"IEND"],
            "{id}: PNG may only contain IHDR/IDAT/IEND chunks"
        );
        let expected_role = if id.starts_with("matcap_layer_") {
            "matcap_layer"
        } else {
            id
        };
        assert_eq!(texture.str("role"), expected_role);
        assert!(!texture.bool("mipmaps"));
        assert_eq!(texture.str("compression"), "none");

        let expected_color_space = if id == "base_color" { "srgb" } else { "linear" };
        assert_eq!(texture.str("color_space"), expected_color_space);
        let sampler = texture.obj("sampler");
        assert_eq!(sampler.str("address_u"), "clamp_to_edge");
        assert_eq!(sampler.str("address_v"), "clamp_to_edge");
        assert_eq!(sampler.str("mag_filter"), "linear");
        assert_eq!(sampler.str("min_filter"), "linear");
        let expected_mipmap_filter = if is_strict_meta_role(id) {
            "nearest"
        } else {
            "linear"
        };
        assert_eq!(sampler.str("mipmap_filter"), expected_mipmap_filter);

        let meta = read_text(&meta_path);
        assert!(meta.contains(&format!(
            "is_srgb: {}",
            if id == "base_color" { "true" } else { "false" }
        )));
        assert!(meta.contains("address_mode_u: ClampToEdge"));
        assert!(meta.contains("address_mode_v: ClampToEdge"));
        assert!(meta.contains("address_mode_w: ClampToEdge"));
        assert!(meta.contains("mag_filter: Linear"));
        assert!(meta.contains("min_filter: Linear"));
        if is_strict_meta_role(id) {
            assert!(meta.contains("mipmap_filter: Nearest"), "{id}: {meta}");
            assert!(meta.contains("lod_max_clamp: 0.0"), "{id}: {meta}");
        } else {
            assert!(meta.contains("mipmap_filter: Linear"), "{id}: {meta}");
            assert!(meta.contains("lod_max_clamp: 32.0"), "{id}: {meta}");
        }
        let expected_expand_grayscale = id != "face_sdf";
        assert!(meta.contains(&format!(
            "expand_grayscale: {}",
            if expected_expand_grayscale {
                "true"
            } else {
                "false"
            }
        )));
        assert!(
            meta.contains("asset_usage: (\"MAIN_WORLD | RENDER_WORLD\")"),
            "{id}: meta asset_usage"
        );
        let path = if let Some(suffix) = id.strip_prefix("matcap_layer_") {
            format!("textures/matcap/layer_{suffix}.png")
        } else {
            format!("textures/{id}.png")
        };
        let expected_meta = generate_all()[&format!("{path}.meta")].clone();
        assert_eq!(
            meta.as_bytes(),
            expected_meta.as_slice(),
            "{id}: committed .meta must match the template"
        );

        let sha = texture.str("sha256");
        assert!(has_hex_digest(sha), "{id}: sha256 must be 64 lowercase hex");
        assert_eq!(sha, sha256_hex(&bytes), "{id}: sha256 must match PNG bytes");
        png_count += 1;
    }
    assert_eq!(png_count, 14);

    // MatCap array entry.
    let arrays = manifest.arr("matcap_arrays");
    assert_eq!(arrays.len(), 1);
    let array = &arrays[0];
    assert_eq!(array.str("id"), "zzz_matcap");
    let layers: Vec<&str> = array
        .arr("layers")
        .iter()
        .map(|value| value.as_str().expect("layer id"))
        .collect();
    assert_eq!(
        layers,
        vec![
            "matcap_layer_00",
            "matcap_layer_01",
            "matcap_layer_02",
            "matcap_layer_03"
        ]
    );
    assert_eq!((array.i64("width"), array.i64("height")), (64, 64));
    assert_eq!(array.str("color_space"), "linear");
    let array_sampler = array.obj("sampler");
    assert_eq!(array_sampler.str("address_u"), "clamp_to_edge");
    assert_eq!(array_sampler.str("address_v"), "clamp_to_edge");
    assert_eq!(array_sampler.str("mag_filter"), "linear");
    assert_eq!(array_sampler.str("min_filter"), "linear");
    assert_eq!(array_sampler.str("mipmap_filter"), "nearest");
    assert!(!array.bool("mipmaps"));
    assert_eq!(array.str("compression"), "none");

    // Materials.
    let materials = manifest.arr("materials");
    assert_eq!(materials.len(), 8);
    let expected_material_ids = [
        "genshin_body",
        "genshin_face",
        "genshin_hair",
        "genshin_metal",
        "zzz_body",
        "zzz_face",
        "zzz_hair",
        "zzz_metal",
    ];
    let all_texture_ids: HashSet<&str> = texture_ids.iter().copied().collect();
    for (index, material) in materials.iter().enumerate() {
        let expected_id = expected_material_ids[index];
        assert_eq!(material.str("id"), expected_id);
        let material_keys: Vec<&str> = material
            .as_obj()
            .expect("material object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            material_keys,
            vec!["id", "source_material", "preset", "slots", "config"]
        );
        let is_genshin = index < 4;
        let part_index = index % 4;
        let part = &PARTS[part_index];
        assert_eq!(
            material.str("preset"),
            if is_genshin {
                "GenshinClassic"
            } else {
                "ZzzHybridPbr"
            }
        );
        assert_eq!(material.str("source_material"), part.material_name);

        let slots = material.obj("slots");
        let slot_keys: Vec<&str> = slots
            .as_obj()
            .expect("slots object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            slot_keys,
            vec![
                "base_color",
                "normal",
                "packed_map_a",
                "packed_map_b",
                "ramp_lut",
                "matcap_array"
            ]
        );
        assert_eq!(slots.str("base_color"), "base_color");
        assert_eq!(slots.str("normal"), "normal");
        let (expected_packed_a, expected_ramp) = if is_genshin {
            ("genshin_ilm", "genshin_ramp_10row")
        } else {
            ("zzz_mix1", "zzz_ramp_5x5")
        };
        assert_eq!(slots.str("packed_map_a"), expected_packed_a);
        assert_eq!(slots.str("ramp_lut"), expected_ramp);

        let expected_packed_b = match (is_genshin, part.material_kind) {
            (true, "Body") => None,
            (_, "Face") => Some("face_sdf"),
            (true, "Hair") => Some("genshin_hair_spec"),
            (true, "Metal") => Some("genshin_metal_map"),
            (false, "Body" | "Hair" | "Metal") => Some("zzz_mix0"),
            _ => unreachable!(),
        };
        match expected_packed_b {
            Some(expected) => assert_eq!(slots.str("packed_map_b"), expected),
            None => assert_eq!(slots.key("packed_map_b"), &JsonValue::Null),
        }
        if is_genshin || part.material_kind == "Face" {
            assert_eq!(slots.key("matcap_array"), &JsonValue::Null);
        } else {
            assert_eq!(slots.str("matcap_array"), "zzz_matcap");
        }

        for slot_name in [
            "base_color",
            "normal",
            "packed_map_a",
            "packed_map_b",
            "ramp_lut",
            "matcap_array",
        ] {
            let value = slots.key(slot_name);
            if let Some(reference) = value.as_str() {
                if slot_name == "matcap_array" {
                    assert_eq!(reference, "zzz_matcap");
                } else {
                    assert!(
                        all_texture_ids.contains(reference),
                        "{expected_id}.{slot_name} references unknown texture id `{reference}`"
                    );
                }
            } else {
                assert_eq!(value, &JsonValue::Null);
            }
        }

        let config = material.obj("config");
        let config_keys: Vec<&str> = config
            .as_obj()
            .expect("config object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            config_keys,
            vec![
                "swizzle_packed_map_a",
                "swizzle_packed_map_b",
                "packed_map_b_role",
                "material_kind",
                "specular_color",
                "specular_intensity",
                "matcap_tint",
                "matcap_layers",
                "ramp_shadow_range"
            ]
        );
        for swizzle_name in ["swizzle_packed_map_a", "swizzle_packed_map_b"] {
            let swizzle = config.obj(swizzle_name);
            assert_eq!(swizzle.str("r"), "R");
            assert_eq!(swizzle.str("g"), "G");
            assert_eq!(swizzle.str("b"), "B");
            assert_eq!(swizzle.str("a"), "A");
        }
        let expected_role = match (is_genshin, part.material_kind) {
            (true, "Body") => "Unused",
            (true, "Face") | (false, "Face") => "FaceSdf",
            (true, "Hair") => "HairSpec",
            (true, "Metal") => "MetalMap",
            (false, "Body" | "Hair" | "Metal") => "Mix0",
            _ => unreachable!(),
        };
        assert_eq!(config.str("packed_map_b_role"), expected_role);
        assert_eq!(config.str("material_kind"), part.material_kind);
        for vec3_name in ["specular_color", "matcap_tint"] {
            let values = config.arr(vec3_name);
            assert_eq!(values.len(), 3);
            for value in values {
                assert_eq!(value.as_f64(), Some(1.0));
            }
        }
        assert_eq!(config.f64("specular_intensity"), 1.0);
        assert_eq!(config.i64("matcap_layers"), 4);
        assert_eq!(config.f64("ramp_shadow_range"), 0.5);
    }

    let readme = read_text("README.md");
    assert!(readme.contains("MIT OR Apache-2.0"));
    assert!(readme.contains("xorshift32"));
    assert!(readme.contains("(10, 20).B = 50"));
    assert!(readme.contains("(31, 0) = 0"));
}

#[test]
fn png_textures_match_value_domain_contracts() {
    // base_color: sRGB synthetic blocks, opaque alpha, several distinct colors.
    let base_color = decode_texture("textures/base_color.png");
    let mut colors = HashSet::new();
    for y in 0..base_color.height {
        for x in 0..base_color.width {
            let pixel = base_color.rgba8_pixel(x, y);
            assert_eq!(pixel[3], 255, "base_color alpha must be 1.0");
            colors.insert([pixel[0], pixel[1], pixel[2]]);
        }
    }
    assert!(colors.len() >= 8, "base_color must contain varied colors");
    assert!(colors.contains(&[242, 211, 190]));
    assert!(colors.contains(&[72, 136, 224]));
    assert!(colors.contains(&[232, 220, 250]));

    // normal: flat [128,128,255,255].
    let normal = decode_texture("textures/normal.png");
    for y in 0..normal.height {
        for x in 0..normal.width {
            assert_eq!(normal.rgba8_pixel(x, y), [128, 128, 255, 255]);
        }
    }

    // genshin_ilm: 5 discrete A zones and highlight/AO/threshold channels.
    let ilm = decode_texture("textures/genshin_ilm.png");
    let mut ilm_zones = HashSet::new();
    let mut ilm_red = HashSet::new();
    let mut ilm_green = HashSet::new();
    let mut ilm_blue = HashSet::new();
    for y in 0..ilm.height {
        for x in 0..ilm.width {
            let pixel = ilm.rgba8_pixel(x, y);
            let allowed_zone = ZONE_BYTES.contains(&pixel[3]);
            assert!(allowed_zone, "genshin_ilm A must be one of 5 zone bytes");
            let zone = (u32::from(pixel[3]) * 5 / 255) as usize;
            assert_eq!(zone, (x as usize * 5) / 64);
            ilm_zones.insert(zone);
            ilm_red.insert(pixel[0]);
            ilm_green.insert(pixel[1]);
            ilm_blue.insert(pixel[2]);
        }
    }
    assert_eq!(ilm_zones.len(), 5);
    assert_eq!(ilm_zones, (0..5).collect::<HashSet<_>>());
    assert!(ilm_red.len() > 4 && ilm_green.len() > 4 && ilm_blue.len() > 4);
    assert_eq!(ilm.rgba8_pixel(0, 0)[3], ZONE_BYTES[0]);
    assert_eq!(ilm.rgba8_pixel(63, 0)[3], ZONE_BYTES[4]);
    for (x, expected_zone_byte) in [
        (12, 26),
        (13, 77),
        (25, 77),
        (26, 128),
        (38, 128),
        (39, 179),
        (51, 179),
        (52, 230),
    ] {
        assert_eq!(ilm.rgba8_pixel(x, 0)[3], expected_zone_byte);
    }

    // genshin_metal_map: three varied masks + opaque A.
    let metal = decode_texture("textures/genshin_metal_map.png");
    let mut metal_r = HashSet::new();
    let mut metal_g = HashSet::new();
    let mut metal_b = HashSet::new();
    for y in 0..metal.height {
        for x in 0..metal.width {
            let pixel = metal.rgba8_pixel(x, y);
            assert_eq!(pixel[3], 255);
            metal_r.insert(pixel[0]);
            metal_g.insert(pixel[1]);
            metal_b.insert(pixel[2]);
        }
    }
    assert!(metal_r.len() > 4 && metal_g.len() > 4 && metal_b.len() > 4);
    assert_eq!(metal.rgba8_pixel(0, 0)[..3], [32, 64, 32]);
    assert_eq!(metal.rgba8_pixel(63, 63)[..3], [232, 192, 224]);

    // genshin_hair_spec: R includes 0 and 255 regions.
    let hair = decode_texture("textures/genshin_hair_spec.png");
    let mut hair_r = HashSet::new();
    for y in 0..hair.height {
        for x in 0..hair.width {
            let pixel = hair.rgba8_pixel(x, y);
            assert_eq!(pixel[3], 255);
            hair_r.insert(pixel[0]);
        }
    }
    assert_eq!(hair_r, HashSet::from([0u8, 128, 255]));
    assert_eq!(hair.rgba8_pixel(5, 0)[0], 0);
    assert_eq!(hair.rgba8_pixel(5, 21)[0], 128);
    assert_eq!(hair.rgba8_pixel(5, 42)[0], 255);

    // face_sdf: 64x64 gray16, symmetric, includes both extremes, smooth.
    let sdf = decode_texture("textures/face_sdf.png");
    assert_eq!(
        (sdf.width, sdf.height, sdf.bit_depth, sdf.color_type),
        (64, 64, 16, 0)
    );
    assert_eq!(sdf.gray16_pixel(31, 0), 0);
    assert_eq!(sdf.gray16_pixel(32, 0), 0);
    assert_eq!(sdf.gray16_pixel(0, 63), 65535);
    assert_eq!(sdf.gray16_pixel(63, 63), 65535);
    let mut saw_zero = false;
    let mut saw_max = false;
    for y in 0..64 {
        for x in 0..64 {
            let value = sdf.gray16_pixel(x, y);
            assert_eq!(
                value,
                sdf.gray16_pixel(63 - x, y),
                "face_sdf must be horizontally symmetric"
            );
            saw_zero |= value == 0;
            saw_max |= value == 65535;
            if x + 1 < 64 {
                let next = sdf.gray16_pixel(x + 1, y);
                assert!(
                    value.abs_diff(next) <= 1400,
                    "face_sdf horizontal step too large at ({x}, {y})"
                );
            }
            if y + 1 < 64 {
                let next = sdf.gray16_pixel(x, y + 1);
                assert!(
                    value.abs_diff(next) <= 400,
                    "face_sdf vertical step too large at ({x}, {y})"
                );
            }
        }
    }
    assert!(saw_zero && saw_max);

    // genshin_ramp_10row: exactly 10 rows, opaque, monotonic, distinct, day/night bands.
    let genshin_ramp = decode_texture("textures/genshin_ramp_10row.png");
    assert_eq!((genshin_ramp.width, genshin_ramp.height), (256, 10));
    let mut row_pixels = HashSet::new();
    for row in 0..10u32 {
        let first = genshin_ramp.rgba8_pixel(0, row);
        let last = genshin_ramp.rgba8_pixel(255, row);
        assert_eq!(first[3], 255);
        assert_eq!(last[3], 255);
        for channel in 0..3 {
            assert!(
                first[channel] < last[channel],
                "genshin ramp row {row} channel {channel} must increase"
            );
        }
        for x in 0..255u32 {
            let a = genshin_ramp.rgba8_pixel(x, row);
            let b = genshin_ramp.rgba8_pixel(x + 1, row);
            for channel in 0..3 {
                assert!(
                    a[channel] <= b[channel],
                    "genshin ramp row {row} must be monotonic at x={x}"
                );
            }
        }
        let mut row_bytes = Vec::with_capacity(256 * 4);
        for x in 0..256u32 {
            row_bytes.extend_from_slice(&genshin_ramp.rgba8_pixel(x, row));
        }
        assert!(
            row_pixels.insert(row_bytes),
            "genshin ramp row {row} must be unique"
        );
        if row < 5 {
            assert!(last[0] > last[2], "day ramp row {row} must be warm");
        } else {
            assert!(last[2] > last[0], "night ramp row {row} must be cool");
        }
    }

    // zzz_mix1: ShadingID / Metallic / SpecularMask partitioned.
    let mix1 = decode_texture("textures/zzz_mix1.png");
    let mut mix1_r = HashSet::new();
    let mut mix1_g = HashSet::new();
    let mut mix1_b = HashSet::new();
    for y in 0..mix1.height {
        for x in 0..mix1.width {
            let pixel = mix1.rgba8_pixel(x, y);
            assert_eq!(pixel[3], 255);
            assert_eq!(
                pixel[0],
                SHADING_ID_BYTES[(x as usize * 5) / 64],
                "zzz_mix1 ShadingID band"
            );
            mix1_r.insert(pixel[0]);
            mix1_g.insert(pixel[1]);
            mix1_b.insert(pixel[2]);
        }
    }
    assert_eq!(mix1_r, SHADING_ID_BYTES.into_iter().collect());
    assert_eq!(mix1_g, HashSet::from([0u8, 128, 255]));
    assert_eq!(mix1_b, HashSet::from([32u8, 96, 160, 224]));
    assert_eq!(mix1.rgba8_pixel(0, 0), [26, 0, 32, 255]);
    assert_eq!(mix1.rgba8_pixel(63, 0), [230, 0, 96, 255]);
    assert_eq!(mix1.rgba8_pixel(0, 63), [26, 255, 160, 255]);
    assert_eq!(mix1.rgba8_pixel(63, 63), [230, 255, 224, 255]);

    // zzz_mix0: exact 0.2 threshold bytes and layer-3 A region.
    let mix0 = decode_texture("textures/zzz_mix0.png");
    assert_eq!(mix0.rgba8_pixel(10, 5)[2], 0);
    assert_eq!(mix0.rgba8_pixel(10, 20)[2], MIX0_THRESHOLD_BYTES[0]);
    assert_eq!(mix0.rgba8_pixel(10, 35)[2], MIX0_THRESHOLD_BYTES[1]);
    assert_eq!(mix0.rgba8_pixel(10, 44)[2], MIX0_THRESHOLD_BYTES[2]);
    assert_eq!(mix0.rgba8_pixel(10, 60)[2], 255);
    assert_eq!(mix0.rgba8_pixel(50, 10)[3], MIX0_LAYER3_A);
    assert_eq!(mix0.rgba8_pixel(50, 10)[2], 0);
    let mut mix0_b = HashSet::new();
    let mut mix0_a = HashSet::new();
    let mut mix0_g_min = 255u8;
    let mut mix0_g_max = 0u8;
    let mut below_mask = false;
    let mut boundary = false;
    let mut above_mask = false;
    for y in 0..mix0.height {
        for x in 0..mix0.width {
            let pixel = mix0.rgba8_pixel(x, y);
            assert_eq!(pixel[0], 255, "zzz_mix0 AO/R must be 1.0");
            assert!(
                pixel[1] >= 11,
                "zzz_mix0 roughness G must be >= 0.04 (11/255)"
            );
            assert!(pixel[1] <= 250);
            mix0_g_min = mix0_g_min.min(pixel[1]);
            mix0_g_max = mix0_g_max.max(pixel[1]);
            mix0_b.insert(pixel[2]);
            mix0_a.insert(pixel[3]);
            if pixel[2] < 51 {
                below_mask = true;
            } else if pixel[2] == 51 {
                boundary = true;
            } else {
                above_mask = true;
            }
        }
    }
    assert_eq!(mix0_g_min, 11);
    assert_eq!(mix0_g_max, 250);
    assert!(mix0_b.contains(&50) && mix0_b.contains(&51) && mix0_b.contains(&52));
    assert!(below_mask && boundary && above_mask);
    assert_eq!(mix0_a, HashSet::from([0u8, 32, 64, MIX0_LAYER3_A]));
    assert_eq!(
        (u32::from(MIX0_LAYER3_A) * 8 / 255),
        3,
        "A=96/255 must resolve to MatCap layer 3"
    );
    assert_eq!(MIX0_LAYER3_A, 96);

    // zzz_ramp_5x5: exactly 25 rows, all distinct, monotonic in U.
    let zzz_ramp = decode_texture("textures/zzz_ramp_5x5.png");
    assert_eq!((zzz_ramp.width, zzz_ramp.height), (256, 25));
    let mut zzz_rows = HashSet::new();
    for row in 0..25u32 {
        let first = zzz_ramp.rgba8_pixel(0, row);
        let last = zzz_ramp.rgba8_pixel(255, row);
        assert_eq!(first[3], 255);
        assert_eq!(last[3], 255);
        assert!(
            (0..3).any(|channel| first[channel] < last[channel]),
            "zzz ramp row {row} must vary along U"
        );
        for channel in 0..3 {
            assert!(
                first[channel] <= last[channel],
                "zzz ramp row {row} channel {channel} must be nondecreasing"
            );
        }
        for x in 0..255u32 {
            let a = zzz_ramp.rgba8_pixel(x, row);
            let b = zzz_ramp.rgba8_pixel(x + 1, row);
            for channel in 0..3 {
                assert!(
                    a[channel] <= b[channel],
                    "zzz ramp row {row} must be monotonic at x={x}"
                );
            }
        }
        let mut row_bytes = Vec::with_capacity(256 * 4);
        for x in 0..256u32 {
            row_bytes.extend_from_slice(&zzz_ramp.rgba8_pixel(x, row));
        }
        assert!(
            zzz_rows.insert(row_bytes),
            "zzz ramp row {row} must be unique"
        );
    }

    // MatCap layers: 4 distinct, non-blank, opaque gradients.
    let mut matcap_pixels: Vec<Vec<u8>> = Vec::new();
    for layer in 0..MATCAP_COUNT {
        let path = format!("textures/matcap/layer_{layer:02}.png");
        let image = decode_texture(&path);
        assert_eq!((image.width, image.height), (64, 64));
        let mut layer_colors = HashSet::new();
        for y in 0..image.height {
            for x in 0..image.width {
                let pixel = image.rgba8_pixel(x, y);
                assert_eq!(pixel[3], 255, "matcap {layer} alpha must be 1.0");
                layer_colors.insert([pixel[0], pixel[1], pixel[2]]);
            }
        }
        assert!(
            layer_colors.len() > 32,
            "matcap {layer} must contain a non-blank gradient"
        );
        assert_ne!(
            image.rgba8_pixel(0, 0),
            image.rgba8_pixel(63, 63),
            "matcap {layer} must vary spatially"
        );
        matcap_pixels.push(image.pixels);
    }
    for i in 0..matcap_pixels.len() {
        for j in i + 1..matcap_pixels.len() {
            assert_ne!(matcap_pixels[i], matcap_pixels[j]);
        }
    }
}

fn json_number_vec(value: &JsonValue) -> Vec<f64> {
    value
        .as_arr()
        .expect("must be an array")
        .iter()
        .map(|item| item.as_f64().expect("must be a number"))
        .collect()
}

fn accessor_view<'a>(
    root: &'a JsonValue,
    bin: &'a [u8],
    accessor_index: usize,
) -> (&'a JsonValue, &'a [u8]) {
    let accessor = &root.arr("accessors")[accessor_index];
    let view_index = accessor.i64("bufferView") as usize;
    let view = &root.arr("bufferViews")[view_index];
    let offset = view.i64("byteOffset") as usize;
    let length = view.i64("byteLength") as usize;
    let accessor_offset = accessor
        .get("byteOffset")
        .and_then(JsonValue::as_i64)
        .unwrap_or(0) as usize;
    let start = offset + accessor_offset;
    (accessor, &bin[start..start + length - accessor_offset])
}

fn read_f32_accessor(root: &JsonValue, bin: &[u8], accessor_index: usize) -> Vec<f32> {
    let (accessor, data) = accessor_view(root, bin, accessor_index);
    assert_eq!(accessor.i64("componentType"), 5126);
    let components = match accessor.str("type") {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        "MAT4" => 16,
        other => panic!("unexpected accessor type {other}"),
    };
    let count = accessor.i64("count") as usize;
    assert_eq!(data.len(), count * components * 4);
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect()
}

fn read_u16_accessor(root: &JsonValue, bin: &[u8], accessor_index: usize) -> Vec<u16> {
    let (accessor, data) = accessor_view(root, bin, accessor_index);
    assert_eq!(accessor.i64("componentType"), 5123);
    let components = match accessor.str("type") {
        "SCALAR" => 1usize,
        "VEC4" => 4,
        other => panic!("unexpected u16 accessor type {other}"),
    };
    let count = accessor.i64("count") as usize;
    assert_eq!(data.len(), count * components * 2);
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|bytes| u16::from_le_bytes(*bytes))
        .collect()
}

#[test]
fn gltf_structure_and_binary_accessors_are_valid() {
    let gltf_text = read_text("meshes/character.gltf");
    assert!(
        !gltf_text.contains("\\"),
        "glTF must use POSIX-style paths only"
    );
    assert!(gltf_text.ends_with('\n'));
    let root = parse_json(&gltf_text).expect("character.gltf must be valid JSON");
    let bin = read_file("meshes/character.bin");

    assert_eq!(root.obj("asset").str("version"), "2.0");
    assert_eq!(root.i64("scene"), 0);
    let scenes = root.arr("scenes");
    assert_eq!(scenes.len(), 1);
    assert_eq!(
        scenes[0]
            .arr("nodes")
            .iter()
            .map(|node| node.as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![0]
    );

    let buffers = root.arr("buffers");
    assert_eq!(buffers.len(), 1);
    assert_eq!(buffers[0].str("uri"), "character.bin");
    assert_eq!(buffers[0].i64("byteLength") as usize, bin.len());
    assert_eq!(root.arr("buffers").len(), 1);
    assert_eq!(bin.len(), 3072);

    // Nodes.
    let nodes = root.arr("nodes");
    let node_names: Vec<&str> = nodes.iter().map(|node| node.str("name")).collect();
    assert_eq!(
        node_names,
        vec!["GoldenCharacter", "Body", "Face", "Hair", "Metal", "Head"]
    );
    let root_children: Vec<i64> = nodes[0]
        .arr("children")
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(root_children, vec![1, 2, 3, 4, 5]);
    for (node_index, part_index) in [(1usize, 0usize), (2, 1), (3, 2), (4, 3)] {
        assert_eq!(nodes[node_index].i64("mesh"), part_index as i64);
        assert!(nodes[node_index].get("extras").is_some());
    }
    let head_skein = nodes[5].obj("extras").arr("skein");
    assert!(
        head_skein.iter().any(|entry| entry
            .get("bevy_hoyo_npr::components::AnimeHeadBoneTag")
            .is_some()),
        "Head node must carry AnimeHeadBoneTag"
    );
    let hair_skein = nodes[3].obj("extras").arr("skein");
    for component in [
        "bevy_hoyo_npr::components::AnimeOutline",
        "bevy_hoyo_npr::components::AnimeOutlineSettings",
        "bevy_hoyo_npr::components::AnimeHairPart",
    ] {
        assert!(
            hair_skein
                .iter()
                .any(|entry| entry.get(component).is_some()),
            "Hair node missing {component}"
        );
    }
    for node_index in [1usize, 2, 4] {
        let skein = nodes[node_index].obj("extras").arr("skein");
        assert!(skein.iter().any(|entry| {
            entry
                .get("bevy_hoyo_npr::components::AnimeOutline")
                .is_some()
        }));
    }

    // Materials.
    let materials = root.arr("materials");
    let material_names: Vec<&str> = materials
        .iter()
        .map(|material| material.str("name"))
        .collect();
    assert_eq!(material_names, vec!["body", "face", "hair", "metal"]);
    for (index, material) in materials.iter().enumerate() {
        assert!(material.key("pbrMetallicRoughness").as_obj().is_some());
        let hoyo = material.obj("extras").obj("hoyo_npr");
        assert_eq!(hoyo.str("preset"), "GenshinClassic");
        let config = hoyo.obj("config");
        assert_eq!(config.str("material_kind"), PARTS[index].material_kind);
        assert_eq!(
            config.str("packed_map_b_role"),
            PARTS[index].genshin_packed_map_b_role
        );
    }

    // BufferViews and accessors.
    let views = root.arr("bufferViews");
    let accessors = root.arr("accessors");
    assert_eq!(views.len(), 28);
    assert_eq!(accessors.len(), 28);
    let mut previous_end = 0usize;
    for view in views {
        assert_eq!(view.i64("buffer"), 0);
        let offset = view.i64("byteOffset") as usize;
        let length = view.i64("byteLength") as usize;
        assert_eq!(offset % 4, 0, "bufferView offsets must be 4-byte aligned");
        assert!(length > 0);
        assert!(offset >= previous_end, "bufferViews must not overlap");
        assert!(offset + length <= bin.len());
        let target = view.i64("target");
        assert!(target == 34962 || target == 34963);
        previous_end = offset + length;
    }
    assert!(previous_end <= bin.len());

    for (index, accessor) in accessors.iter().enumerate() {
        let view_index = accessor.i64("bufferView") as usize;
        assert!(view_index < views.len());
        let component_type = accessor.i64("componentType");
        let component_size = match component_type {
            5126 => 4usize,
            5123 => 2usize,
            other => panic!("accessor {index}: unexpected componentType {other}"),
        };
        let components = match accessor.str("type") {
            "SCALAR" => 1usize,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            other => panic!("accessor {index}: unexpected type {other}"),
        };
        let count = accessor.i64("count") as usize;
        assert!(count > 0);
        let view = &views[view_index];
        let view_offset = view.i64("byteOffset") as usize;
        let accessor_offset = accessor
            .get("byteOffset")
            .and_then(JsonValue::as_i64)
            .unwrap_or(0) as usize;
        assert_eq!((view_offset + accessor_offset) % component_size, 0);
        let needed = accessor_offset + count * components * component_size;
        assert!(
            needed <= view.i64("byteLength") as usize,
            "accessor {index} exceeds its bufferView"
        );
        if component_type == 5123 {
            assert_eq!(view.i64("target"), 34963);
        } else {
            assert_eq!(view.i64("target"), 34962);
        }
        if accessor.str("type") == "VEC3" && accessor.get("min").is_some() {
            assert_eq!(json_number_vec(accessor.key("min")).len(), 3);
            assert_eq!(json_number_vec(accessor.key("max")).len(), 3);
        }
    }

    // Meshes / primitives and decoded attribute values.
    let meshes = root.arr("meshes");
    assert_eq!(meshes.len(), 4);
    let mesh_names: Vec<&str> = meshes.iter().map(|mesh| mesh.str("name")).collect();
    assert_eq!(mesh_names, vec!["body", "face", "hair", "metal"]);
    for (part_index, mesh) in meshes.iter().enumerate() {
        assert_eq!(mesh.arr("primitives").len(), 1);
        let primitive = &mesh.arr("primitives")[0];
        assert_eq!(primitive.i64("material"), part_index as i64);
        assert_eq!(primitive.i64("mode"), 4);
        let attributes = primitive.obj("attributes");
        let mut attribute_names: Vec<&str> = attributes
            .as_obj()
            .expect("attributes object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        attribute_names.sort_unstable();
        let mut expected_names = gltf::REQUIRED_ATTRIBUTES.to_vec();
        expected_names.sort_unstable();
        assert_eq!(attribute_names, expected_names);
        let position_accessor = attributes.i64("POSITION") as usize;
        let normal_accessor = attributes.i64("NORMAL") as usize;
        let tangent_accessor = attributes.i64("TANGENT") as usize;
        let uv_accessor = attributes.i64("TEXCOORD_0") as usize;
        let color_accessor = attributes.i64("COLOR_0") as usize;
        let smooth_accessor = attributes.i64("_SMOOTH_NORMAL") as usize;
        let index_accessor = primitive.i64("indices") as usize;

        assert_eq!(accessors[position_accessor].str("type"), "VEC3");
        assert_eq!(accessors[normal_accessor].str("type"), "VEC3");
        assert_eq!(accessors[tangent_accessor].str("type"), "VEC4");
        assert_eq!(accessors[uv_accessor].str("type"), "VEC2");
        assert_eq!(accessors[color_accessor].str("type"), "VEC4");
        assert_eq!(accessors[smooth_accessor].str("type"), "VEC4");
        assert_eq!(accessors[index_accessor].str("type"), "SCALAR");

        let positions = read_f32_accessor(&root, &bin, position_accessor);
        let normals = read_f32_accessor(&root, &bin, normal_accessor);
        let tangents = read_f32_accessor(&root, &bin, tangent_accessor);
        let uvs = read_f32_accessor(&root, &bin, uv_accessor);
        let colors = read_f32_accessor(&root, &bin, color_accessor);
        let smooth = read_f32_accessor(&root, &bin, smooth_accessor);
        let indices = read_u16_accessor(&root, &bin, index_accessor);

        let vertex_count = gltf::VERTICES_PER_PRIMITIVE;
        assert_eq!(positions.len(), vertex_count * 3);
        assert_eq!(normals.len(), vertex_count * 3);
        assert_eq!(tangents.len(), vertex_count * 4);
        assert_eq!(uvs.len(), vertex_count * 2);
        assert_eq!(colors.len(), vertex_count * 4);
        assert_eq!(smooth.len(), vertex_count * 4);
        assert_eq!(indices.len(), gltf::INDICES_PER_PRIMITIVE);

        // POSITION min/max must match actual data bounds.
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for vertex in 0..vertex_count {
            let p = [
                positions[vertex * 3],
                positions[vertex * 3 + 1],
                positions[vertex * 3 + 2],
            ];
            for axis in 0..3 {
                assert!(p[axis].is_finite());
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
        let accessor = &accessors[position_accessor];
        let json_min = json_number_vec(accessor.key("min"));
        let json_max = json_number_vec(accessor.key("max"));
        for axis in 0..3 {
            assert!((json_min[axis] as f32 - min[axis]).abs() < 1e-6);
            assert!((json_max[axis] as f32 - max[axis]).abs() < 1e-6);
        }
        let expected_range = [
            PARTS[part_index].x0,
            PARTS[part_index].x0 + PARTS[part_index].width,
        ];
        assert!((min[0] - expected_range[0]).abs() < 1e-6);
        assert!((max[0] - expected_range[1]).abs() < 1e-6);

        let mut color_red_min = f32::INFINITY;
        let mut color_red_max = f32::NEG_INFINITY;
        let mut color_alpha_min = f32::INFINITY;
        let mut color_alpha_max = f32::NEG_INFINITY;
        let mut smooth_variants = HashSet::new();
        for vertex in 0..vertex_count {
            let n = [
                normals[vertex * 3],
                normals[vertex * 3 + 1],
                normals[vertex * 3 + 2],
            ];
            let n_len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((n_len - 1.0).abs() < 1e-4, "normal must be unit length");
            let t = [
                tangents[vertex * 4],
                tangents[vertex * 4 + 1],
                tangents[vertex * 4 + 2],
            ];
            let w = tangents[vertex * 4 + 3];
            let t_len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
            assert!(
                (t_len - 1.0).abs() < 1e-4,
                "tangent xyz must be unit length"
            );
            assert!(w == 1.0 || w == -1.0, "tangent w must be +/-1");
            let dot = n[0] * t[0] + n[1] * t[1] + n[2] * t[2];
            assert!(dot.abs() < 1e-4, "tangent must be perpendicular to normal");

            for axis in 0..2 {
                let uv = uvs[vertex * 2 + axis];
                assert!((0.0..=1.0).contains(&uv), "UV must be in [0,1]");
            }
            for channel in 0..4 {
                let value = colors[vertex * 4 + channel];
                assert!((0.0..=1.0).contains(&value), "COLOR_0 must be in [0,1]");
            }
            color_red_min = color_red_min.min(colors[vertex * 4]);
            color_red_max = color_red_max.max(colors[vertex * 4]);
            color_alpha_min = color_alpha_min.min(colors[vertex * 4 + 3]);
            color_alpha_max = color_alpha_max.max(colors[vertex * 4 + 3]);

            let stored_x = smooth[vertex * 4];
            let stored_y = smooth[vertex * 4 + 1];
            let stored_z = smooth[vertex * 4 + 2];
            let stored_w = smooth[vertex * 4 + 3];
            assert!((0.0..=1.0).contains(&stored_x));
            assert!((0.0..=1.0).contains(&stored_y));
            assert_eq!(stored_z, 0.0);
            assert_eq!(stored_w, 1.0);
            let decoded = gltf::decode_octahedral(stored_x, stored_y);
            let decoded_len =
                (decoded[0] * decoded[0] + decoded[1] * decoded[1] + decoded[2] * decoded[2])
                    .sqrt();
            assert!((decoded_len - 1.0).abs() < 1e-4);
            smooth_variants.insert((stored_x.to_bits(), stored_y.to_bits()));
        }
        assert!(
            smooth_variants.len() >= 4,
            "primitive {part_index}: _SMOOTH_NORMAL must vary over the grid"
        );
        assert!(color_red_min < color_red_max, "COLOR_0.R must vary");
        assert!(
            color_alpha_min < 0.2 && color_alpha_max > 0.9,
            "COLOR_0.A outline weights must cover low/high values"
        );

        // Indices are valid triangle list and produce non-degenerate faces.
        assert_eq!(indices.len() % 3, 0);
        for chunk in indices.as_chunks::<3>().0 {
            for &index in chunk {
                assert!((index as usize) < vertex_count);
            }
            assert!(chunk[0] != chunk[1] && chunk[1] != chunk[2] && chunk[0] != chunk[2]);
            let p = |index: u16| {
                let base = index as usize * 3;
                [positions[base], positions[base + 1], positions[base + 2]]
            };
            let a = p(chunk[0]);
            let b = p(chunk[1]);
            let c = p(chunk[2]);
            let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            let area2 = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
            assert!(area2 > 1e-6, "triangle must be non-degenerate");
        }
    }
}

#[test]
fn rigged_morph_gltf_structure_skin_morph_and_smooth_normals_are_valid() {
    let gltf_text = read_text("meshes/rigged_morph.gltf");
    assert!(
        !gltf_text.contains("\\"),
        "rigged_morph.gltf must use POSIX-style paths only"
    );
    assert!(gltf_text.ends_with('\n'));
    let root = parse_json(&gltf_text).expect("rigged_morph.gltf must be valid JSON");
    let bin = read_file("meshes/rigged_morph.bin");

    assert_eq!(root.obj("asset").str("version"), "2.0");
    assert_eq!(root.obj("asset").str("generator"), gltf::GENERATOR_NAME);
    assert_eq!(root.i64("scene"), 0);
    let scenes = root.arr("scenes");
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0].str("name"), "GoldenRig");
    assert_eq!(
        scenes[0]
            .arr("nodes")
            .iter()
            .map(|node| node.as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![0]
    );

    let buffers = root.arr("buffers");
    assert_eq!(buffers.len(), 1);
    assert_eq!(buffers[0].str("uri"), "rigged_morph.bin");
    assert_eq!(buffers[0].i64("byteLength") as usize, bin.len());
    assert!(!bin.is_empty());

    // Nodes and extras.skein markers.
    let nodes = root.arr("nodes");
    let node_names: Vec<&str> = nodes.iter().map(|node| node.str("name")).collect();
    assert_eq!(
        node_names,
        vec!["GoldenRig", "Body", "Face", "Eyes", "Hair", "Root", "Head"]
    );
    let root_children: Vec<i64> = nodes[0]
        .arr("children")
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(root_children, vec![1, 2, 3, 4, 5]);
    let root_joint_children: Vec<i64> = nodes[5]
        .arr("children")
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(root_joint_children, vec![6]);
    for (node_index, mesh_index) in [(1usize, 0i64), (2, 1), (3, 2), (4, 3)] {
        assert_eq!(nodes[node_index].i64("mesh"), mesh_index);
        assert_eq!(nodes[node_index].i64("skin"), 0);
        assert!(nodes[node_index].get("extras").is_some());
    }
    let has_skein = |node: &JsonValue, component: &str| {
        node.obj("extras")
            .arr("skein")
            .iter()
            .any(|entry| entry.get(component).is_some())
    };
    for node_index in [1usize, 2] {
        assert!(
            has_skein(
                &nodes[node_index],
                "bevy_hoyo_npr::components::AnimeOutline"
            ),
            "{} must carry AnimeOutline",
            node_names[node_index]
        );
    }
    assert!(has_skein(
        &nodes[3],
        "bevy_hoyo_npr::components::AnimeEyebrowOverlay"
    ));
    assert!(has_skein(
        &nodes[4],
        "bevy_hoyo_npr::components::AnimeHairPart"
    ));
    assert!(has_skein(
        &nodes[4],
        "bevy_hoyo_npr::components::AnimeOutline"
    ));
    assert!(has_skein(
        &nodes[6],
        "bevy_hoyo_npr::components::AnimeHeadBoneTag"
    ));
    let head_translation = json_number_vec(nodes[6].key("translation"));
    assert_eq!(head_translation.len(), 3);
    assert!((head_translation[1] - 1.75).abs() < 1e-6);

    // Skin: two joints with valid inverse bind matrices.
    let views = root.arr("bufferViews");
    let accessors = root.arr("accessors");
    let skins = root.arr("skins");
    assert_eq!(skins.len(), 1);
    let skin = &skins[0];
    assert_eq!(
        skin.arr("joints")
            .iter()
            .map(|joint| joint.as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![5, 6]
    );
    assert_eq!(skin.i64("skeleton"), 5);
    let ibm_accessor_index = skin.i64("inverseBindMatrices") as usize;
    let ibm_accessor = &accessors[ibm_accessor_index];
    assert_eq!(ibm_accessor.str("type"), "MAT4");
    assert_eq!(ibm_accessor.i64("componentType"), 5126);
    assert_eq!(ibm_accessor.i64("count"), 2);
    assert!(
        views[ibm_accessor.i64("bufferView") as usize]
            .get("target")
            .is_none(),
        "inverseBindMatrices bufferView must not declare a vertex/index target"
    );
    let ibm = read_f32_accessor(&root, &bin, ibm_accessor_index);
    assert_eq!(ibm.len(), 32);
    let expected_identity: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let expected_head: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.75, 0.0, 1.0,
    ];
    for (slot, expected) in [expected_identity, expected_head].iter().enumerate() {
        for (component, expected_value) in expected.iter().enumerate() {
            let actual = ibm[slot * 16 + component];
            assert!(
                (actual - expected_value).abs() <= 1e-6,
                "inverse bind matrix {slot} component {component}: {actual} vs {expected_value}"
            );
        }
    }

    // Buffer views: 4-byte aligned, non-overlapping, valid targets.
    let mut previous_end = 0usize;
    for view in views {
        assert_eq!(view.i64("buffer"), 0);
        let offset = view.i64("byteOffset") as usize;
        let length = view.i64("byteLength") as usize;
        assert_eq!(offset % 4, 0, "bufferView offsets must be 4-byte aligned");
        assert!(length > 0);
        assert!(offset >= previous_end, "bufferViews must not overlap");
        assert!(offset + length <= bin.len());
        if let Some(target) = view.get("target").and_then(JsonValue::as_i64) {
            assert!(target == 34962 || target == 34963);
        }
        previous_end = offset + length;
    }
    assert!(previous_end <= bin.len());

    // Accessors: component/type consistency, offsets, counts, bounds.
    for (index, accessor) in accessors.iter().enumerate() {
        let view_index = accessor.i64("bufferView") as usize;
        assert!(view_index < views.len());
        let component_type = accessor.i64("componentType");
        let component_size = match component_type {
            5126 => 4usize,
            5123 => 2usize,
            other => panic!("accessor {index}: unexpected componentType {other}"),
        };
        let components = match accessor.str("type") {
            "SCALAR" => 1usize,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            other => panic!("accessor {index}: unexpected type {other}"),
        };
        let count = accessor.i64("count") as usize;
        assert!(count > 0);
        let view = &views[view_index];
        let view_offset = view.i64("byteOffset") as usize;
        let accessor_offset = accessor
            .get("byteOffset")
            .and_then(JsonValue::as_i64)
            .unwrap_or(0) as usize;
        assert_eq!((view_offset + accessor_offset) % component_size, 0);
        let needed = accessor_offset + count * components * component_size;
        assert!(
            needed <= view.i64("byteLength") as usize,
            "accessor {index} exceeds its bufferView"
        );
        if accessor.str("type") == "VEC3" && accessor.get("min").is_some() {
            assert_eq!(json_number_vec(accessor.key("min")).len(), 3);
            assert_eq!(json_number_vec(accessor.key("max")).len(), 3);
        }
    }

    // Meshes, primitives, skinning attributes, morph target.
    let meshes = root.arr("meshes");
    assert_eq!(meshes.len(), 4);
    let mesh_names: Vec<&str> = meshes.iter().map(|mesh| mesh.str("name")).collect();
    assert_eq!(mesh_names, vec!["body", "face", "eyes", "hair"]);
    for (part_index, mesh) in meshes.iter().enumerate() {
        let part_name = rigged_morph::RIGGED_PRIMITIVES[part_index];
        assert_eq!(mesh.arr("primitives").len(), 1);
        let primitive = &mesh.arr("primitives")[0];
        assert_eq!(primitive.i64("material"), part_index as i64);
        assert_eq!(primitive.i64("mode"), 4);
        let attributes = primitive.obj("attributes");
        let mut attribute_names: Vec<&str> = attributes
            .as_obj()
            .expect("attributes object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        attribute_names.sort_unstable();
        let mut expected_attribute_names = rigged_morph::RIGGED_ATTRIBUTES.to_vec();
        expected_attribute_names.sort_unstable();
        assert_eq!(attribute_names, expected_attribute_names);

        let position_accessor = attributes.i64("POSITION") as usize;
        let normal_accessor = attributes.i64("NORMAL") as usize;
        let tangent_accessor = attributes.i64("TANGENT") as usize;
        let uv_accessor = attributes.i64("TEXCOORD_0") as usize;
        let color_accessor = attributes.i64("COLOR_0") as usize;
        let smooth_accessor = attributes.i64("_SMOOTH_NORMAL") as usize;
        let joints_accessor = attributes.i64("JOINTS_0") as usize;
        let weights_accessor = attributes.i64("WEIGHTS_0") as usize;
        let index_accessor = primitive.i64("indices") as usize;

        assert_eq!(accessors[position_accessor].str("type"), "VEC3");
        assert_eq!(accessors[position_accessor].i64("componentType"), 5126);
        assert_eq!(accessors[normal_accessor].str("type"), "VEC3");
        assert_eq!(accessors[tangent_accessor].str("type"), "VEC4");
        assert_eq!(accessors[uv_accessor].str("type"), "VEC2");
        assert_eq!(accessors[color_accessor].str("type"), "VEC4");
        assert_eq!(accessors[smooth_accessor].str("type"), "VEC4");
        assert_eq!(accessors[smooth_accessor].i64("componentType"), 5126);
        assert_eq!(accessors[joints_accessor].str("type"), "VEC4");
        assert_eq!(accessors[joints_accessor].i64("componentType"), 5123);
        assert_eq!(accessors[weights_accessor].str("type"), "VEC4");
        assert_eq!(accessors[weights_accessor].i64("componentType"), 5126);
        assert_eq!(accessors[index_accessor].str("type"), "SCALAR");

        let positions = read_f32_accessor(&root, &bin, position_accessor);
        let normals = read_f32_accessor(&root, &bin, normal_accessor);
        let tangents = read_f32_accessor(&root, &bin, tangent_accessor);
        let uvs = read_f32_accessor(&root, &bin, uv_accessor);
        let colors = read_f32_accessor(&root, &bin, color_accessor);
        let smooth = read_f32_accessor(&root, &bin, smooth_accessor);
        let joints = read_u16_accessor(&root, &bin, joints_accessor);
        let weights = read_f32_accessor(&root, &bin, weights_accessor);
        let indices = read_u16_accessor(&root, &bin, index_accessor);

        let vertex_count = rigged_morph::VERTICES_PER_PRIMITIVE;
        assert_eq!(positions.len(), vertex_count * 3);
        assert_eq!(normals.len(), vertex_count * 3);
        assert_eq!(tangents.len(), vertex_count * 4);
        assert_eq!(uvs.len(), vertex_count * 2);
        assert_eq!(colors.len(), vertex_count * 4);
        assert_eq!(smooth.len(), vertex_count * 4);
        assert_eq!(joints.len(), vertex_count * 4);
        assert_eq!(weights.len(), vertex_count * 4);
        assert_eq!(indices.len(), rigged_morph::INDICES_PER_PRIMITIVE);

        let expected_joints = rigged_morph::expected_joints(part_name);
        let expected_weights = rigged_morph::expected_weights(part_name);
        let expected_smooth = rigged_morph::expected_smooth_normals(part_name);
        let mut weighted_joint_indices = HashSet::new();
        for vertex in 0..vertex_count {
            let n = [
                normals[vertex * 3],
                normals[vertex * 3 + 1],
                normals[vertex * 3 + 2],
            ];
            let n_len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((n_len - 1.0).abs() < 1e-4, "normal must be unit length");
            let t = [
                tangents[vertex * 4],
                tangents[vertex * 4 + 1],
                tangents[vertex * 4 + 2],
            ];
            let w = tangents[vertex * 4 + 3];
            let t_len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
            assert!((t_len - 1.0).abs() < 1e-4);
            assert!(w == 1.0 || w == -1.0);
            let dot = n[0] * t[0] + n[1] * t[1] + n[2] * t[2];
            assert!(dot.abs() < 1e-4);

            for axis in 0..2 {
                let uv = uvs[vertex * 2 + axis];
                assert!((0.0..=1.0).contains(&uv));
            }
            for channel in 0..4 {
                let value = colors[vertex * 4 + channel];
                assert!((0.0..=1.0).contains(&value));
            }

            let stored_x = smooth[vertex * 4];
            let stored_y = smooth[vertex * 4 + 1];
            let stored_z = smooth[vertex * 4 + 2];
            let stored_w = smooth[vertex * 4 + 3];
            assert!((0.0..=1.0).contains(&stored_x));
            assert!((0.0..=1.0).contains(&stored_y));
            assert_eq!(stored_z, 0.0);
            assert_eq!(stored_w, 1.0);
            for component in 0..4 {
                assert!(
                    (smooth[vertex * 4 + component] - expected_smooth[vertex][component]).abs()
                        <= 1e-6
                );
            }
            let decoded = gltf::decode_octahedral(stored_x, stored_y);
            let decoded_len =
                (decoded[0] * decoded[0] + decoded[1] * decoded[1] + decoded[2] * decoded[2])
                    .sqrt();
            assert!((decoded_len - 1.0).abs() < 1e-4);

            let vertex_joints = [
                joints[vertex * 4],
                joints[vertex * 4 + 1],
                joints[vertex * 4 + 2],
                joints[vertex * 4 + 3],
            ];
            let vertex_weights = [
                weights[vertex * 4],
                weights[vertex * 4 + 1],
                weights[vertex * 4 + 2],
                weights[vertex * 4 + 3],
            ];
            assert_eq!(vertex_joints, expected_joints[vertex]);
            for component in 0..4 {
                assert!(
                    (vertex_weights[component] - expected_weights[vertex][component]).abs() <= 1e-6
                );
                assert!((0.0..=1.0).contains(&vertex_weights[component]));
            }
            let weight_sum: f32 = vertex_weights.iter().sum();
            assert!(
                (weight_sum - 1.0).abs() <= 1e-6,
                "vertex weights must sum to 1.0, got {weight_sum}"
            );
            for (joint, weight) in vertex_joints.iter().zip(vertex_weights.iter()) {
                assert!(*joint < 2, "joint index must reference Root/Head");
                if *weight > 0.0 {
                    weighted_joint_indices.insert(*joint);
                }
            }
        }
        match part_name {
            "body" => assert_eq!(weighted_joint_indices, HashSet::from([0u16])),
            "face" | "eyes" | "hair" => {
                assert!(weighted_joint_indices.contains(&1u16));
            }
            _ => unreachable!(),
        }

        assert_eq!(indices.len() % 3, 0);
        for chunk in indices.as_chunks::<3>().0 {
            for &index in chunk {
                assert!((index as usize) < vertex_count);
            }
            assert!(chunk[0] != chunk[1] && chunk[1] != chunk[2] && chunk[0] != chunk[2]);
        }

        if part_name == "face" {
            let targets = primitive.arr("targets");
            assert_eq!(targets.len(), 1);
            let target_accessor_index = targets[0].i64("POSITION") as usize;
            assert_eq!(accessors[target_accessor_index].str("type"), "VEC3");
            let deltas = read_f32_accessor(&root, &bin, target_accessor_index);
            let expected_deltas = rigged_morph::expected_puff_deltas();
            assert_eq!(deltas.len(), expected_deltas.len() * 3);
            let mut max_delta = 0.0_f32;
            for (vertex, expected) in expected_deltas.iter().enumerate() {
                let mut delta = [0.0_f32; 3];
                for axis in 0..3 {
                    let actual = deltas[vertex * 3 + axis];
                    assert!((actual - expected[axis]).abs() <= 1e-6);
                    delta[axis] = actual;
                }
                max_delta = max_delta
                    .max((delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt());
            }
            assert!(
                max_delta > 0.15,
                "puff morph target must produce a clearly assertable displacement"
            );
            let weights_array = mesh.arr("weights");
            assert_eq!(weights_array.len(), 1);
            assert_eq!(weights_array[0].as_f64(), Some(0.0));
            let target_names: Vec<&str> = mesh
                .obj("extras")
                .arr("targetNames")
                .iter()
                .map(|value| value.as_str().expect("target name"))
                .collect();
            assert_eq!(target_names, vec![rigged_morph::MORPH_TARGET_NAME]);
        } else {
            assert!(
                primitive.get("targets").is_none(),
                "{part_name} primitive must not declare morph targets"
            );
            assert!(mesh.get("weights").is_none());
        }
    }

    // Materials are placeholder PBR entries with hoyo_npr extras.
    let materials = root.arr("materials");
    assert_eq!(materials.len(), 4);
    let material_names: Vec<&str> = materials
        .iter()
        .map(|material| material.str("name"))
        .collect();
    assert_eq!(material_names, vec!["body", "face", "eyes", "hair"]);
    for material in materials {
        assert!(material.key("pbrMetallicRoughness").as_obj().is_some());
        let hoyo = material.obj("extras").obj("hoyo_npr");
        assert_eq!(hoyo.str("preset"), "GenshinClassic");
    }
}

#[test]
fn bevy_image_loader_parses_meta_and_yields_expected_texture_settings() {
    use std::time::{Duration, Instant};

    use bevy::app::{App, PluginsState, TaskPoolPlugin};
    use bevy::asset::{AssetApp, AssetPlugin, AssetServer, Assets, LoadState, RenderAssetUsages};
    use bevy::image::CompressedImageFormats;
    use bevy::image::{
        Image, ImageAddressMode, ImageFilterMode, ImageLoader, ImagePlugin, ImageSampler,
    };
    use bevy::prelude::Handle;
    use bevy::render::render_resource::TextureFormat;

    let asset_plugin = AssetPlugin {
        watch_for_changes_override: Some(false),
        use_asset_processor_override: Some(false),
        ..AssetPlugin::default()
    };
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        asset_plugin,
        ImagePlugin::default(),
    ));
    app.register_asset_loader(ImageLoader::new(CompressedImageFormats::NONE));
    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();

    type PendingCase = (String, String, TextureFormat, bool, f32, f32, usize);
    type TextureCase = (String, Handle<Image>, TextureFormat, bool, f32, f32, usize);
    let manifest = load_manifest();
    let mut cases: Vec<PendingCase> = Vec::new();
    for texture in manifest.arr("textures") {
        let id = texture.str("id").to_string();
        let path = format!("fixtures/golden/{}", texture.str("path"));
        let width = texture.i64("width") as usize;
        let height = texture.i64("height") as usize;
        let format = match id.as_str() {
            "base_color" => TextureFormat::Rgba8UnormSrgb,
            "face_sdf" => TextureFormat::R16Unorm,
            _ => TextureFormat::Rgba8Unorm,
        };
        let strict = is_strict_meta_role(&id);
        let mipmap_linear = !strict;
        let lod_max = if strict { 0.0 } else { 32.0 };
        let channels = if id == "face_sdf" { 1 } else { 4 };
        let bytes_per_sample = if id == "face_sdf" { 2 } else { 1 };
        let data_len = width * height * channels * bytes_per_sample;
        cases.push((id, path, format, mipmap_linear, lod_max, 0.0, data_len));
        let _ = height;
    }
    assert_eq!(cases.len(), 14);

    let handles: Vec<TextureCase> = {
        let server = app.world().resource::<AssetServer>();
        cases
            .into_iter()
            .map(
                |(id, path, format, mipmap_linear, lod_max, lod_min, data_len)| {
                    let handle = server.load::<Image>(path);
                    (
                        id,
                        handle,
                        format,
                        mipmap_linear,
                        lod_max,
                        lod_min,
                        data_len,
                    )
                },
            )
            .collect()
    };

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut loaded = false;
    while Instant::now() < deadline {
        app.update();
        let server = app.world().resource::<AssetServer>();
        let mut loaded_count = 0usize;
        for (id, handle, ..) in &handles {
            match server.load_state(handle.id()) {
                LoadState::Loaded => loaded_count += 1,
                LoadState::Failed(err) => panic!("Bevy failed to load {id}: {err}"),
                _ => {}
            }
        }
        if loaded_count == handles.len() {
            loaded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        loaded,
        "timed out waiting for Bevy to load golden textures with .meta; states={:?}",
        handles
            .iter()
            .map(|(id, handle, ..)| {
                (
                    id.clone(),
                    format!(
                        "{:?}",
                        app.world()
                            .resource::<AssetServer>()
                            .load_state(handle.id())
                    ),
                )
            })
            .collect::<Vec<_>>()
    );

    let images = app.world().resource::<Assets<Image>>();
    for (id, handle, expected_format, mipmap_linear, lod_max, lod_min, data_len) in &handles {
        let image = images
            .get(handle)
            .unwrap_or_else(|| panic!("{id}: loaded image missing from Assets<Image>"));
        assert_eq!(
            image.texture_descriptor.format, *expected_format,
            "{id}: .meta is_srgb / expand_grayscale must select the expected texture format"
        );
        assert_eq!(
            image.texture_descriptor.mip_level_count, 1,
            "{id}: golden PNG must stay single-mip"
        );
        assert_eq!(
            image.data.as_ref().map(Vec::len),
            Some(*data_len),
            "{id}: loaded image byte size must match manifest dimensions/format"
        );
        let sampler = match &image.sampler {
            ImageSampler::Descriptor(descriptor) => descriptor.clone(),
            other => panic!("{id}: expected Descriptor sampler, got {other:?}"),
        };
        assert_eq!(sampler.address_mode_u, ImageAddressMode::ClampToEdge);
        assert_eq!(sampler.address_mode_v, ImageAddressMode::ClampToEdge);
        assert_eq!(sampler.address_mode_w, ImageAddressMode::ClampToEdge);
        assert_eq!(sampler.mag_filter, ImageFilterMode::Linear);
        assert_eq!(sampler.min_filter, ImageFilterMode::Linear);
        let expected_mip = if *mipmap_linear {
            ImageFilterMode::Linear
        } else {
            ImageFilterMode::Nearest
        };
        assert_eq!(sampler.mipmap_filter, expected_mip);
        assert_eq!(sampler.lod_min_clamp, *lod_min);
        assert_eq!(sampler.lod_max_clamp, *lod_max);
        assert_eq!(sampler.anisotropy_clamp, 1);
        assert_eq!(sampler.compare, None);
        assert_eq!(sampler.border_color, None);
        assert!(image.asset_usage.contains(RenderAssetUsages::MAIN_WORLD));
        assert!(image.asset_usage.contains(RenderAssetUsages::RENDER_WORLD));
    }
}

#[test]
fn bevy_gltf_plugin_parses_character_gltf_and_custom_attribute_registration() {
    use std::time::{Duration, Instant};

    use bevy::app::{App, PluginsState, TaskPoolPlugin};
    use bevy::asset::{AssetApp, AssetPlugin, AssetServer, Assets, LoadState};
    use bevy::gltf::{Gltf, GltfPlugin};
    use bevy::image::ImagePlugin;
    use bevy::mesh::{MeshVertexAttribute, VertexFormat};
    use bevy::prelude::Handle;

    let smooth_normal_attribute =
        MeshVertexAttribute::new("_SMOOTH_NORMAL", 988_540_410, VertexFormat::Float32x4);
    let gltf_plugin = GltfPlugin::default()
        .add_custom_vertex_attribute("_SMOOTH_NORMAL", smooth_normal_attribute);

    let asset_plugin = AssetPlugin {
        watch_for_changes_override: Some(false),
        use_asset_processor_override: Some(false),
        ..AssetPlugin::default()
    };
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        asset_plugin,
        ImagePlugin::default(),
        gltf_plugin,
    ));
    app.init_asset::<bevy::mesh::Mesh>();
    app.init_asset::<bevy::prelude::StandardMaterial>();
    app.init_asset::<bevy::world_serialization::WorldAsset>();
    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();

    let handle: Handle<Gltf> = app
        .world()
        .resource::<AssetServer>()
        .load("fixtures/golden/meshes/character.gltf");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut loaded = false;
    while Instant::now() < deadline {
        app.update();
        let server = app.world().resource::<AssetServer>();
        match server.load_state(handle.id()) {
            LoadState::Loaded => {
                loaded = true;
                break;
            }
            LoadState::Failed(err) => {
                panic!("Bevy GltfPlugin failed to parse character.gltf: {err}")
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        loaded,
        "timed out waiting for Bevy GltfPlugin to load character.gltf"
    );

    let gltfs = app.world().resource::<Assets<Gltf>>();
    let gltf = gltfs.get(&handle).expect("Gltf asset should be present");
    assert_eq!(gltf.meshes.len(), 4, "GltfPlugin should find 4 meshes");
    assert_eq!(
        gltf.materials.len(),
        4,
        "GltfPlugin should find 4 materials"
    );
    assert_eq!(gltf.nodes.len(), 6, "GltfPlugin should find 6 nodes");
    for name in ["Body", "Face", "Hair", "Metal", "Head", "GoldenCharacter"] {
        assert!(
            gltf.named_nodes.contains_key(name),
            "GltfPlugin should expose named node {name}"
        );
    }
    for name in ["body", "face", "hair", "metal"] {
        assert!(
            gltf.named_meshes.contains_key(name),
            "GltfPlugin should expose named mesh {name}"
        );
        assert!(
            gltf.named_materials.contains_key(name),
            "GltfPlugin should expose named material {name}"
        );
    }
}
