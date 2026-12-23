//! CPU tests for `MAT-02`: Golden manifest parsing, glTF `extras.hoyo_npr`
//! scanning, dual-preset material conversion, diagnostics and optional
//! `bevy_skein` integration.

use std::collections::HashMap;
use std::fs;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bevy::asset::uuid::Uuid;
use bevy::asset::{AssetPlugin, AssetServer, Assets, Handle, LoadState};
use bevy::gltf::{Gltf, GltfPlugin};
use bevy::image::Image;
use bevy::prelude::*;
use bevy_hoyo_npr::{
    AnimeAlphaMode, AnimeAssetPlugin, AnimeMaterialConfig, AnimePreset, AnimeTextureSlot,
    AssetDiagnostic, AssetDiagnosticCode, GoldenManifest, MaterialConversionSource, PackedMapBRole,
    SMOOTH_NORMAL_ATTRIBUTE_ID, SlotAssetRef, convert_gltf_materials, parse_gltf_document,
    parse_hoyo_npr_extras, smooth_normal_attribute,
};
use bevy_hoyo_npr::{parse_json, parse_material_config};

fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn golden_manifest_json() -> String {
    fs::read_to_string(repo_path("assets/fixtures/golden/manifest.json"))
        .expect("golden manifest.json must exist")
}

fn golden_gltf_json(name: &str) -> String {
    fs::read_to_string(repo_path(&format!("assets/fixtures/golden/meshes/{name}")))
        .unwrap_or_else(|error| panic!("golden {name} must exist: {error}"))
}

fn parse_golden_manifest() -> GoldenManifest {
    GoldenManifest::parse(
        &golden_manifest_json(),
        "assets/fixtures/golden/manifest.json",
    )
    .expect("golden manifest.json must parse cleanly")
}

fn has_code(diagnostics: &[AssetDiagnostic], code: AssetDiagnosticCode) -> bool {
    diagnostics.iter().any(|diag| diag.code == code)
}

fn require_code(diagnostics: &[AssetDiagnostic], code: AssetDiagnosticCode) -> &AssetDiagnostic {
    diagnostics
        .iter()
        .find(|diag| diag.code == code)
        .unwrap_or_else(|| panic!("expected diagnostic {code:?}, got {diagnostics:#?}"))
}

fn replace_once(text: &str, from: &str, to: &str) -> String {
    let Some(index) = text.find(from) else {
        panic!("pattern `{from}` not found in fixture");
    };
    let mut out = String::with_capacity(text.len() - from.len() + to.len());
    out.push_str(&text[..index]);
    out.push_str(to);
    out.push_str(&text[index + from.len()..]);
    out
}

fn deterministic_handle(key: &str) -> Handle<Image> {
    let mut hash: u128 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let uuid = Uuid::from_u128(if hash == 0 { 1 } else { hash });
    Handle::Uuid(uuid, PhantomData)
}

// ---------------------------------------------------------------------------
// Manifest parsing and validation
// ---------------------------------------------------------------------------

#[test]
fn golden_manifest_parses_all_entries() {
    let manifest = parse_golden_manifest();
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.fixture_id, "golden");
    assert_eq!(manifest.generator, "bevy_hoyo_npr.golden_fixture.v1");
    assert_eq!(manifest.seed, 1_196_379_204);
    assert_eq!(manifest.textures.len(), 14);
    assert_eq!(manifest.matcap_arrays.len(), 1);
    assert_eq!(manifest.meshes.len(), 2);
    assert_eq!(manifest.materials.len(), 8);

    let genshin = manifest
        .materials
        .iter()
        .filter(|entry| entry.preset == AnimePreset::GenshinClassic)
        .count();
    let zzz = manifest
        .materials
        .iter()
        .filter(|entry| entry.preset == AnimePreset::ZzzHybridPbr)
        .count();
    assert_eq!(genshin, 4);
    assert_eq!(zzz, 4);

    for id in [
        "genshin_body",
        "genshin_face",
        "genshin_hair",
        "genshin_metal",
        "zzz_body",
        "zzz_face",
        "zzz_hair",
        "zzz_metal",
    ] {
        assert!(manifest.material(id).is_some(), "missing material `{id}`");
    }

    let zzz_face = manifest.material("zzz_face").unwrap();
    assert_eq!(zzz_face.config.packed_map_b_role, PackedMapBRole::FaceSdf);
    assert!(zzz_face.slots.matcap_array.is_none());
    let genshin_body = manifest.material("genshin_body").unwrap();
    assert_eq!(
        genshin_body.config.packed_map_b_role,
        PackedMapBRole::Unused
    );
    assert!(genshin_body.slots.packed_map_b.is_none());
}

#[test]
fn manifest_rejects_unknown_preset() {
    let mutated = replace_once(
        &golden_manifest_json(),
        "\"preset\": \"GenshinClassic\"",
        "\"preset\": \"GenshinClasssic\"",
    );
    let diagnostics = GoldenManifest::parse(&mutated, "manifest.json")
        .expect_err("unknown preset must fail parsing");
    require_code(&diagnostics, AssetDiagnosticCode::UnknownPreset);
}

#[test]
fn manifest_rejects_invalid_config_values() {
    let bad_enum = replace_once(&golden_manifest_json(), "\"r\": \"R\"", "\"r\": \"Red\"");
    let diagnostics = GoldenManifest::parse(&bad_enum, "manifest.json").unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_layers = replace_once(
        &golden_manifest_json(),
        "\"matcap_layers\": 4",
        "\"matcap_layers\": 0",
    );
    let diagnostics = GoldenManifest::parse(&bad_layers, "manifest.json").unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_range = replace_once(
        &golden_manifest_json(),
        "\"ramp_shadow_range\": 0.5",
        "\"ramp_shadow_range\": 0.001",
    );
    let diagnostics = GoldenManifest::parse(&bad_range, "manifest.json").unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_role_enum = replace_once(
        &golden_manifest_json(),
        "\"packed_map_b_role\": \"Unused\"",
        "\"packed_map_b_role\": \"AutoMagic\"",
    );
    let diagnostics = GoldenManifest::parse(&bad_role_enum, "manifest.json").unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let unknown_field = replace_once(
        &golden_manifest_json(),
        "\"specular_intensity\": 1.0,",
        "\"specular_intensity\": 1.0, \"mystery\": true,",
    );
    let diagnostics = GoldenManifest::parse(&unknown_field, "manifest.json").unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);
}

#[test]
fn manifest_rejects_incompatible_role_and_missing_slots() {
    let incompatible_role = replace_once(
        &golden_manifest_json(),
        "\"packed_map_b_role\": \"Unused\"",
        "\"packed_map_b_role\": \"Mix0\"",
    );
    let diagnostics = GoldenManifest::parse(&incompatible_role, "manifest.json").unwrap_err();
    let diag = require_code(&diagnostics, AssetDiagnosticCode::UnsupportedSlotRole);
    assert_eq!(diag.slot, Some(AnimeTextureSlot::PackedMapB));

    let missing_reference = replace_once(
        &golden_manifest_json(),
        "\"packed_map_a\": \"genshin_ilm\"",
        "\"packed_map_a\": \"missing_texture_id\"",
    );
    let diagnostics = GoldenManifest::parse(&missing_reference, "manifest.json").unwrap_err();
    let diag = require_code(&diagnostics, AssetDiagnosticCode::MissingSlot);
    assert_eq!(diag.slot, Some(AnimeTextureSlot::PackedMapA));

    let missing_required_slot = replace_once(
        &golden_manifest_json(),
        "\"packed_map_b\": \"face_sdf\"",
        "\"packed_map_b\": null",
    );
    let diagnostics = GoldenManifest::parse(&missing_required_slot, "manifest.json").unwrap_err();
    let diag = require_code(&diagnostics, AssetDiagnosticCode::MissingSlot);
    assert_eq!(diag.slot, Some(AnimeTextureSlot::PackedMapB));
}

#[test]
fn manifest_rejects_missing_matcap_layer_reference_and_genshin_matcap() {
    let missing_layer = replace_once(
        &golden_manifest_json(),
        "\"layers\": [\"matcap_layer_00\", \"matcap_layer_01\", \"matcap_layer_02\", \"matcap_layer_03\"]",
        "\"layers\": [\"matcap_layer_00\", \"matcap_layer_01\", \"matcap_layer_02\", \"missing_layer\"]",
    );
    let diagnostics = GoldenManifest::parse(&missing_layer, "manifest.json").unwrap_err();
    let diag = require_code(&diagnostics, AssetDiagnosticCode::MissingSlot);
    assert_eq!(diag.slot, Some(AnimeTextureSlot::MatcapArray));

    // Bind a valid MatCap array on a Genshin material: forbidden role.
    let genshin_matcap = replace_once(
        &golden_manifest_json(),
        "\"ramp_lut\": \"genshin_ramp_10row\",\n        \"matcap_array\": null",
        "\"ramp_lut\": \"genshin_ramp_10row\",\n        \"matcap_array\": \"zzz_matcap\"",
    );
    let diagnostics = GoldenManifest::parse(&genshin_matcap, "manifest.json").unwrap_err();
    let diag = require_code(&diagnostics, AssetDiagnosticCode::UnsupportedSlotRole);
    assert_eq!(diag.slot, Some(AnimeTextureSlot::MatcapArray));
}

// ---------------------------------------------------------------------------
// Material conversion
// ---------------------------------------------------------------------------

#[test]
fn converts_all_eight_materials_with_matching_slots_and_config() {
    let manifest = parse_golden_manifest();
    let gltf = parse_gltf_document(
        &golden_gltf_json("character.gltf"),
        "assets/fixtures/golden/meshes/character.gltf",
    )
    .expect("character.gltf must scan cleanly");
    assert!(
        gltf.diagnostics.is_empty(),
        "golden character.gltf extras must be clean: {:#?}",
        gltf.diagnostics
    );
    assert_eq!(gltf.materials.len(), 4);
    for record in &gltf.materials {
        assert!(
            record.hoyo_npr.is_some(),
            "material `{}` missing extras",
            record.name
        );
    }

    let result = convert_gltf_materials(
        &gltf,
        Some(&manifest),
        "assets/fixtures/golden/manifest.json",
        |asset: &SlotAssetRef| deterministic_handle(&asset.id),
    );
    assert!(
        result.diagnostics.is_empty(),
        "golden conversion must be diagnostic-free: {:#?}",
        result.diagnostics
    );
    assert_eq!(result.materials.len(), 8);

    let genshin_count = result
        .materials
        .iter()
        .filter(|entry| entry.material.preset == AnimePreset::GenshinClassic)
        .count();
    let zzz_count = result
        .materials
        .iter()
        .filter(|entry| entry.material.preset == AnimePreset::ZzzHybridPbr)
        .count();
    assert_eq!((genshin_count, zzz_count), (4, 4));

    let mut by_id = HashMap::new();
    for converted in &result.materials {
        assert_eq!(converted.source, MaterialConversionSource::Manifest);
        assert!(by_id.insert(converted.id.clone(), converted).is_none());
    }

    let slot_handle = |slot_id: Option<&str>| slot_id.map(deterministic_handle);

    for entry in &manifest.materials {
        let converted = by_id
            .get(&entry.id)
            .unwrap_or_else(|| panic!("missing converted material `{}`", entry.id));
        let material = &converted.material;
        assert_eq!(converted.source_material, entry.source_material);
        assert_eq!(
            material.preset, entry.preset,
            "preset mismatch for {}",
            entry.id
        );
        assert_eq!(
            material.config, entry.config,
            "config mismatch for {}",
            entry.id
        );

        let expected_base = slot_handle(entry.slots.base_color.as_deref()).unwrap();
        assert_eq!(
            material.base_color.id(),
            expected_base.id(),
            "base_color mismatch for {}",
            entry.id
        );
        assert_eq!(
            material.normal.as_ref().map(Handle::id),
            slot_handle(entry.slots.normal.as_deref()).map(|handle| handle.id()),
            "normal mismatch for {}",
            entry.id
        );
        assert_eq!(
            material.packed_map_a.as_ref().map(Handle::id),
            slot_handle(entry.slots.packed_map_a.as_deref()).map(|handle| handle.id()),
            "packed_map_a mismatch for {}",
            entry.id
        );
        assert_eq!(
            material.packed_map_b.as_ref().map(Handle::id),
            slot_handle(entry.slots.packed_map_b.as_deref()).map(|handle| handle.id()),
            "packed_map_b mismatch for {}",
            entry.id
        );
        let expected_ramp = slot_handle(entry.slots.ramp_lut.as_deref()).unwrap();
        assert_eq!(
            material.ramp_lut.id(),
            expected_ramp.id(),
            "ramp_lut mismatch for {}",
            entry.id
        );
        assert_eq!(
            material.matcap_array.as_ref().map(Handle::id),
            slot_handle(entry.slots.matcap_array.as_deref()).map(|handle| handle.id()),
            "matcap_array mismatch for {}",
            entry.id
        );
    }
}

#[test]
fn manifest_takes_priority_over_conflicting_gltf_extras() {
    let manifest = parse_golden_manifest();
    let mutated = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"specular_intensity\": 1.0",
        "\"specular_intensity\": 2.0",
    );
    let gltf = parse_gltf_document(&mutated, "character.gltf").unwrap();
    assert!(gltf.diagnostics.is_empty());
    assert_eq!(
        gltf.materials[0]
            .hoyo_npr
            .as_ref()
            .unwrap()
            .config
            .specular_intensity,
        2.0
    );

    let result = convert_gltf_materials(
        &gltf,
        Some(&manifest),
        "manifest.json",
        |asset: &SlotAssetRef| deterministic_handle(&asset.id),
    );
    assert!(result.diagnostics.is_empty());
    let genshin_body = result
        .materials
        .iter()
        .find(|entry| entry.id == "genshin_body")
        .unwrap();
    assert_eq!(genshin_body.material.preset, AnimePreset::GenshinClassic);
    assert_eq!(genshin_body.material.config.specular_intensity, 1.0);
    assert_eq!(genshin_body.material.config.specular_color, [1.0; 3]);
}

// ---------------------------------------------------------------------------
// glTF extras parsing and diagnostics
// ---------------------------------------------------------------------------

#[test]
fn gltf_extras_report_unknown_preset_and_invalid_config() {
    let bad_preset = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"preset\": \"GenshinClassic\"",
        "\"preset\": \"NotAPreset\"",
    );
    let gltf = parse_gltf_document(&bad_preset, "character.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::UnknownPreset);
    assert!(gltf.materials[0].hoyo_npr.is_none());

    let bad_role = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"packed_map_b_role\": \"Unused\"",
        "\"packed_map_b_role\": \"Mix0\"",
    );
    let gltf = parse_gltf_document(&bad_role, "character.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::UnsupportedSlotRole);

    let bad_swizzle = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"r\": \"R\"",
        "\"r\": \"Q\"",
    );
    let gltf = parse_gltf_document(&bad_swizzle, "character.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_layers = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"matcap_layers\": 4",
        "\"matcap_layers\": 99",
    );
    let gltf = parse_gltf_document(&bad_layers, "character.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_range = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"ramp_shadow_range\": 0.5",
        "\"ramp_shadow_range\": 0.0",
    );
    let gltf = parse_gltf_document(&bad_range, "character.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);
}

#[test]
fn parse_hoyo_npr_extras_validates_fields() {
    let valid = parse_json(
        r#"{
            "preset": "ZzzHybridPbr",
            "config": {
                "packed_map_b_role": "Mix0",
                "material_kind": "Metal"
            }
        }"#,
    )
    .unwrap();
    let extras = parse_hoyo_npr_extras(&valid, "mesh.gltf", Some("metal")).unwrap();
    assert_eq!(extras.preset, AnimePreset::ZzzHybridPbr);
    assert_eq!(extras.config.packed_map_b_role, PackedMapBRole::Mix0);
    assert_eq!(
        extras.config.material_kind,
        bevy_hoyo_npr::AnimeMaterialKind::Metal
    );
    assert_eq!(
        extras.config,
        AnimeMaterialConfig {
            packed_map_b_role: PackedMapBRole::Mix0,
            material_kind: bevy_hoyo_npr::AnimeMaterialKind::Metal,
            ..Default::default()
        }
    );

    let unknown =
        parse_json(r#"{"preset": "GenshinClassic", "config": {"mystery_field": 1}}"#).unwrap();
    let diagnostics = parse_hoyo_npr_extras(&unknown, "mesh.gltf", Some("body")).unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let bad_swizzle = parse_json(
        r#"{"preset": "GenshinClassic", "config": {
            "swizzle_packed_map_a": {"r": "R", "g": "G", "b": "B"}
        }}"#,
    )
    .unwrap();
    let diagnostics = parse_hoyo_npr_extras(&bad_swizzle, "mesh.gltf", Some("body")).unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let missing_preset = parse_json(r#"{"config": {}}"#).unwrap();
    let diagnostics =
        parse_hoyo_npr_extras(&missing_preset, "mesh.gltf", Some("body")).unwrap_err();
    require_code(&diagnostics, AssetDiagnosticCode::InvalidConfig);

    let config = parse_material_config(
        &parse_json(r#"{"matcap_layers": 8, "ramp_shadow_range": 0.25}"#).unwrap(),
        AnimePreset::GenshinClassic,
        "mesh.gltf",
        Some("body"),
        false,
    )
    .unwrap();
    assert_eq!(config.matcap_layers, 8);
    assert_eq!(config.ramp_shadow_range, 0.25);
}

#[test]
fn gltf_double_sided_flags_propagate_to_converted_materials() {
    let json = r#"{
        "materials": [
            {
                "name": "body",
                "doubleSided": true,
                "extras": {
                    "hoyo_npr": {
                        "preset": "GenshinClassic",
                        "config": { "material_kind": "Body" }
                    }
                }
            },
            {
                "name": "face",
                "extras": {
                    "hoyo_npr": {
                        "preset": "GenshinClassic",
                        "config": { "material_kind": "Face" }
                    }
                }
            }
        ]
    }"#;
    let gltf = parse_gltf_document(json, "double_sided.gltf").unwrap();
    assert!(gltf.diagnostics.is_empty());
    assert!(gltf.materials[0].double_sided);
    assert!(!gltf.materials[1].double_sided);
    let result = convert_gltf_materials(&gltf, None, "manifest.json", |asset: &SlotAssetRef| {
        deterministic_handle(&asset.id)
    });
    let body = result
        .materials
        .iter()
        .find(|entry| entry.id == "body")
        .unwrap();
    let face = result
        .materials
        .iter()
        .find(|entry| entry.id == "face")
        .unwrap();
    assert!(body.material.double_sided);
    assert!(
        body.material
            .key()
            .contains(bevy_hoyo_npr::AnimeMaterialKey::DOUBLE_SIDED)
    );
    assert!(!face.material.double_sided);
    assert!(
        !face
            .material
            .key()
            .contains(bevy_hoyo_npr::AnimeMaterialKey::DOUBLE_SIDED)
    );

    // Non-boolean doubleSided is reported as InvalidConfig.
    let invalid = json.replace("\"doubleSided\": true", "\"doubleSided\": 1");
    let gltf = parse_gltf_document(&invalid, "invalid_double_sided.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);
}

#[test]
fn gltf_alpha_mode_and_cutoff_propagate_to_converted_materials() {
    let json = r#"{
        "materials": [
            {
                "name": "opaque",
                "alphaMode": "OPAQUE",
                "extras": { "hoyo_npr": { "preset": "ZzzHybridPbr", "config": { "material_kind": "Body" } } }
            },
            {
                "name": "masked",
                "alphaMode": "MASK",
                "alphaCutoff": 0.35,
                "extras": { "hoyo_npr": { "preset": "ZzzHybridPbr", "config": { "material_kind": "Body" } } }
            },
            {
                "name": "masked_default",
                "alphaMode": "MASK",
                "extras": { "hoyo_npr": { "preset": "GenshinClassic", "config": { "material_kind": "Body" } } }
            },
            {
                "name": "blended",
                "alphaMode": "BLEND",
                "extras": { "hoyo_npr": { "preset": "ZzzHybridPbr", "config": { "material_kind": "Body" } } }
            }
        ]
    }"#;
    let gltf = parse_gltf_document(json, "alpha.gltf").unwrap();
    assert!(gltf.diagnostics.is_empty(), "{:?}", gltf.diagnostics);
    assert_eq!(gltf.materials[0].alpha_mode, AnimeAlphaMode::Opaque);
    assert_eq!(gltf.materials[1].alpha_mode, AnimeAlphaMode::Mask(0.35));
    assert_eq!(
        gltf.materials[2].alpha_mode,
        AnimeAlphaMode::Mask(AnimeAlphaMode::DEFAULT_CUTOFF)
    );
    assert_eq!(gltf.materials[3].alpha_mode, AnimeAlphaMode::Blend);

    let result = convert_gltf_materials(&gltf, None, "manifest.json", |asset: &SlotAssetRef| {
        deterministic_handle(&asset.id)
    });
    let by_id: HashMap<_, _> = result
        .materials
        .iter()
        .map(|entry| (entry.id.as_str(), &entry.material))
        .collect();
    assert_eq!(by_id["opaque"].config.alpha_mode, AnimeAlphaMode::Opaque);
    assert_eq!(
        by_id["masked"].config.alpha_mode,
        AnimeAlphaMode::Mask(0.35)
    );
    assert_eq!(
        by_id["masked_default"].config.alpha_mode,
        AnimeAlphaMode::Mask(AnimeAlphaMode::DEFAULT_CUTOFF)
    );
    assert_eq!(by_id["blended"].config.alpha_mode, AnimeAlphaMode::Blend);
    assert!(
        by_id["masked"]
            .key()
            .contains(bevy_hoyo_npr::AnimeMaterialKey::MAY_DISCARD)
    );
    assert!(
        !by_id["opaque"]
            .key()
            .contains(bevy_hoyo_npr::AnimeMaterialKey::MAY_DISCARD)
    );
    assert!(
        !by_id["blended"]
            .key()
            .contains(bevy_hoyo_npr::AnimeMaterialKey::MAY_DISCARD)
    );
    assert_eq!(
        by_id["masked"].alpha_mode(),
        bevy::prelude::AlphaMode::Mask(0.35)
    );
    assert_eq!(
        by_id["blended"].alpha_mode(),
        bevy::prelude::AlphaMode::Blend
    );

    // Invalid alphaMode / alphaCutoff values produce InvalidConfig diagnostics.
    let bad_mode = json.replace("\"OPAQUE\"", "\"CUTOUT\"");
    let gltf = parse_gltf_document(&bad_mode, "bad_alpha.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);
    let bad_cutoff = json.replace("\"alphaCutoff\": 0.35", "\"alphaCutoff\": \"half\"");
    let gltf = parse_gltf_document(&bad_cutoff, "bad_cutoff.gltf").unwrap();
    require_code(&gltf.diagnostics, AssetDiagnosticCode::InvalidConfig);
}

#[test]
fn manifest_conversion_copies_gltf_double_sided_flag() {
    let manifest = parse_golden_manifest();
    let mutated = replace_once(
        &golden_gltf_json("character.gltf"),
        "\"name\": \"body\",\n      \"pbrMetallicRoughness\": {",
        "\"name\": \"body\",\n      \"doubleSided\": true,\n      \"pbrMetallicRoughness\": {",
    );
    let gltf = parse_gltf_document(&mutated, "character.gltf").unwrap();
    let result = convert_gltf_materials(
        &gltf,
        Some(&manifest),
        "manifest.json",
        |asset: &SlotAssetRef| deterministic_handle(&asset.id),
    );
    assert!(result.diagnostics.is_empty());
    for converted in &result.materials {
        let expected = converted.source_material == "body";
        assert_eq!(
            converted.material.double_sided, expected,
            "double_sided mismatch for {}",
            converted.id
        );
    }
}

#[test]
fn extras_only_conversion_reports_missing_slots() {
    let json = r#"{
        "materials": [
            {
                "name": "body",
                "extras": {
                    "hoyo_npr": {
                        "preset": "ZzzHybridPbr",
                        "config": {
                            "packed_map_b_role": "Mix0",
                            "material_kind": "Body"
                        }
                    }
                }
            }
        ]
    }"#;
    let gltf = parse_gltf_document(json, "procedural.gltf").unwrap();
    assert!(gltf.diagnostics.is_empty());
    let result = convert_gltf_materials(&gltf, None, "manifest.json", |asset: &SlotAssetRef| {
        deterministic_handle(&asset.id)
    });
    assert_eq!(result.materials.len(), 1);
    let converted = &result.materials[0];
    assert_eq!(converted.source, MaterialConversionSource::GltfExtras);
    assert_eq!(converted.material.preset, AnimePreset::ZzzHybridPbr);
    assert!(has_code(
        &result.diagnostics,
        AssetDiagnosticCode::MissingSlot
    ));
    for slot in [
        AnimeTextureSlot::BaseColor,
        AnimeTextureSlot::Normal,
        AnimeTextureSlot::PackedMapA,
        AnimeTextureSlot::PackedMapB,
        AnimeTextureSlot::RampLut,
        AnimeTextureSlot::MatcapArray,
    ] {
        assert!(
            result.diagnostics.iter().any(
                |diag| diag.code == AssetDiagnosticCode::MissingSlot && diag.slot == Some(slot)
            ),
            "expected MissingSlot for {slot:?}, got {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn smooth_normal_vertex_attribute_is_frozen() {
    let attribute = smooth_normal_attribute();
    assert_eq!(attribute.name, "_SMOOTH_NORMAL");
    assert_eq!(
        attribute.id,
        bevy::mesh::MeshVertexAttribute::new(
            "_SMOOTH_NORMAL",
            SMOOTH_NORMAL_ATTRIBUTE_ID,
            bevy::mesh::VertexFormat::Float32x4
        )
        .id
    );
    assert_eq!(attribute.format, bevy::mesh::VertexFormat::Float32x4);
}

// ---------------------------------------------------------------------------
// Plugin wiring and skein extras
// ---------------------------------------------------------------------------

#[test]
fn anime_asset_plugin_builds_under_minimal_plugins() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeAssetPlugin));
    app.update();
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for type_path in [
        "bevy_hoyo_npr::components::AnimeOutline",
        "bevy_hoyo_npr::components::AnimeEyebrowOverlay",
        "bevy_hoyo_npr::components::AnimeHairPart",
        "bevy_hoyo_npr::components::AnimeHairShadowProxy",
        "bevy_hoyo_npr::components::AnimeHeadBoneTag",
        "bevy_hoyo_npr::components::AnimeOutlineSettings",
        "bevy_hoyo_npr::components::AnimeMaterialPreset",
    ] {
        let mut found = false;
        for registration in registry.iter() {
            if registration.type_info().type_path() == type_path {
                found = true;
                assert!(
                    registration
                        .data::<bevy::ecs::reflect::ReflectComponent>()
                        .is_some(),
                    "{type_path} must be registered with #[reflect(Component)]"
                );
                break;
            }
        }
        assert!(found, "type `{type_path}` must be registered in Reflect");
    }
}

#[cfg(not(feature = "skein"))]
#[test]
fn default_feature_ignores_gltf_skein_extras() {
    let mut app = skein_test_app();
    let world = load_gltf_scene(&mut app, "character.gltf");
    let mut query = world.query::<&bevy_hoyo_npr::AnimeOutline>();
    assert_eq!(
        query.iter(&*world).count(),
        0,
        "default feature must not instantiate components from extras.skein"
    );
}

#[cfg(feature = "skein")]
#[test]
fn skein_instantiates_character_and_rigged_morph_node_components() {
    use bevy_hoyo_npr::{
        AnimeEyebrowOverlay, AnimeHairPart, AnimeHeadBoneTag, AnimeOutline, AnimeOutlineSettings,
        AnimeOutlineWeightChannel,
    };

    let mut app = skein_test_app();
    let world = load_gltf_scene(&mut app, "character.gltf");

    let bodies = entities_named(world, "Body");
    let faces = entities_named(world, "Face");
    let hairs = entities_named(world, "Hair");
    let metals = entities_named(world, "Metal");
    let heads = entities_named(world, "Head");
    assert!(!bodies.is_empty() && !faces.is_empty() && !hairs.is_empty());
    assert!(!metals.is_empty() && !heads.is_empty());

    assert!(
        bodies
            .iter()
            .any(|entity| world.entity(*entity).contains::<AnimeOutline>())
    );
    assert!(
        faces
            .iter()
            .any(|entity| world.entity(*entity).contains::<AnimeOutline>())
    );
    assert!(
        metals
            .iter()
            .any(|entity| world.entity(*entity).contains::<AnimeOutline>())
    );
    assert!(
        heads
            .iter()
            .any(|entity| world.entity(*entity).contains::<AnimeHeadBoneTag>())
    );

    let hair_entity = hairs
        .into_iter()
        .find(|entity| {
            let entity_ref = world.entity(*entity);
            entity_ref.contains::<AnimeHairPart>()
                && entity_ref.contains::<AnimeOutline>()
                && entity_ref.contains::<AnimeOutlineSettings>()
        })
        .expect("character.gltf Hair node must receive skein components");
    let settings = world
        .entity(hair_entity)
        .get::<AnimeOutlineSettings>()
        .unwrap();
    assert_eq!(
        settings,
        &AnimeOutlineSettings {
            enabled: true,
            width: 1.0,
            depth_min: 0.25,
            depth_max: 40.0,
            vertex_color_weight: AnimeOutlineWeightChannel::Auto,
            z_bias: 0.0005,
        }
    );

    let mut rigged_app = skein_test_app();
    let rigged_world = load_gltf_scene(&mut rigged_app, "rigged_morph.gltf");
    assert!(
        entities_named(rigged_world, "Body")
            .iter()
            .any(|entity| rigged_world.entity(*entity).contains::<AnimeOutline>())
    );
    assert!(
        entities_named(rigged_world, "Face")
            .iter()
            .any(|entity| rigged_world.entity(*entity).contains::<AnimeOutline>())
    );
    assert!(entities_named(rigged_world, "Eyes").iter().any(|entity| {
        rigged_world
            .entity(*entity)
            .contains::<AnimeEyebrowOverlay>()
    }));
    assert!(
        entities_named(rigged_world, "Head")
            .iter()
            .any(|entity| rigged_world.entity(*entity).contains::<AnimeHeadBoneTag>())
    );
    let rigged_hair = entities_named(rigged_world, "Hair")
        .into_iter()
        .find(|entity| {
            let entity_ref = rigged_world.entity(*entity);
            entity_ref.contains::<AnimeHairPart>()
                && entity_ref.contains::<AnimeOutline>()
                && entity_ref.contains::<AnimeOutlineSettings>()
        })
        .expect("rigged_morph.gltf Hair node must receive skein components");
    assert!(
        rigged_world
            .entity(rigged_hair)
            .contains::<AnimeOutlineSettings>()
    );
}

// ---------------------------------------------------------------------------
// Minimal headless glTF scene loading for skein/default-feature tests
// ---------------------------------------------------------------------------

fn skein_test_app() -> App {
    let asset_plugin = AssetPlugin {
        watch_for_changes_override: Some(false),
        use_asset_processor_override: Some(false),
        ..AssetPlugin::default()
    };
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        asset_plugin,
        bevy::image::ImagePlugin::default(),
        GltfPlugin::default(),
        bevy::world_serialization::WorldSerializationPlugin,
        AnimeAssetPlugin,
    ));
    app.init_asset::<Mesh>();
    app.init_asset::<StandardMaterial>();
    app.init_asset::<bevy::image::Image>();
    app.init_asset::<bevy::world_serialization::WorldAsset>();
    app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();

    // Register the component/field types needed to spawn glTF WorldAssets
    // into the headless app world without the render plugins.
    app.register_type::<Name>()
        .register_type::<Transform>()
        .register_type::<GlobalTransform>()
        .register_type::<Visibility>()
        .register_type::<InheritedVisibility>()
        .register_type::<ViewVisibility>()
        .register_type::<ChildOf>()
        .register_type::<Children>()
        .register_type::<Mesh3d>()
        .register_type::<MeshMaterial3d<StandardMaterial>>()
        .register_type::<bevy::mesh::skinning::SkinnedMesh>()
        .register_type::<bevy::mesh::morph::MorphWeights>()
        .register_type::<bevy::mesh::morph::MeshMorphWeights>()
        .register_type::<bevy::gltf::GltfExtras>()
        .register_type::<bevy::gltf::GltfMaterialExtras>()
        .register_type::<bevy::gltf::GltfMeshExtras>()
        .register_type::<bevy::gltf::GltfSceneExtras>()
        .register_type::<bevy::gltf::GltfMaterialName>()
        .register_type::<bevy::gltf::GltfMeshName>()
        .register_type::<Handle<Mesh>>()
        .register_type::<Handle<StandardMaterial>>()
        .register_type::<Handle<Image>>();
    while app.plugins_state() == bevy::app::PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();
    app
}

fn load_gltf_scene<'a>(app: &'a mut App, gltf_name: &str) -> &'a mut World {
    let asset_path = format!("fixtures/golden/meshes/{gltf_name}");
    let handle: Handle<Gltf> = app.world().resource::<AssetServer>().load(asset_path);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut loaded = false;
    while Instant::now() < deadline {
        app.update();
        let server = app.world().resource::<AssetServer>();
        match server.load_state(handle.id()) {
            LoadState::Loaded => {
                loaded = true;
                break;
            }
            LoadState::Failed(error) => panic!("failed to load {gltf_name}: {error}"),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(loaded, "timed out loading {gltf_name}");

    let scene_handle = {
        let gltfs = app.world().resource::<Assets<Gltf>>();
        let gltf = gltfs.get(&handle).expect("Gltf asset must be loaded");
        gltf.default_scene
            .clone()
            .expect("golden gltf must define a default scene")
    };

    let root_entity = app
        .world_mut()
        .spawn(bevy::world_serialization::WorldAssetRoot(scene_handle))
        .id();
    for _ in 0..8 {
        app.update();
    }
    let world = app.world_mut();
    let mut query = world.query::<&Name>();
    let names: Vec<String> = query.iter(world).map(|name| name.to_string()).collect();
    assert!(
        names
            .iter()
            .any(|name| name == "GoldenCharacter" || name == "GoldenRig"),
        "spawned scene root not found; available names: {names:?}"
    );
    let _ = root_entity;
    world
}

#[cfg(feature = "skein")]
fn entities_named(world: &mut World, target: &str) -> Vec<Entity> {
    let mut query = world.query::<(Entity, &Name)>();
    query
        .iter(world)
        .filter(|(_, name)| name.as_str() == target)
        .map(|(entity, _)| entity)
        .collect()
}
