//! glTF scanning, `_SMOOTH_NORMAL` registration, `extras.hoyo_npr` parsing
//! and automatic `AnimeCharacterMaterial` conversion (`MAT-02`).

use bevy::asset::{AssetServer, Handle};
use bevy::gltf::extensions::GltfExtensionHandlers;
use bevy::gltf::{DefaultGltfImageSampler, GltfLoader};
use bevy::image::{
    CompressedImageFormatSupport, CompressedImageFormats, Image, ImageSamplerDescriptor,
};
use bevy::log::warn;
use bevy::mesh::{MeshCompressionArgs, MeshVertexAttribute, VertexFormat};
use bevy::prelude::*;

use crate::{
    AnimeAlphaMode, AnimeCharacterMaterial, AnimeMaterialConfig, AnimeMaterialKind, AnimePreset,
    AnimeTextureSlot, PackedMapBRole, validate_material_config,
};

use super::diagnostics::{
    AnimeAssetDiagnosticsPlugin, AssetDiagnostic, AssetDiagnosticCode, DIAGNOSTIC_LOG_TARGET,
    log_diagnostic,
};
use super::manifest::{
    GoldenManifest, GoldenMaterialEntry, JsonValue, SlotAssetRef, parse_json,
    parse_material_config_with_diagnostics,
};

/// Frozen glTF custom vertex attribute name (`docs/asset_spec.md` §6.1).
pub const SMOOTH_NORMAL_ATTRIBUTE_NAME: &str = "_SMOOTH_NORMAL";

/// Unique Bevy [`MeshVertexAttribute`] id for `_SMOOTH_NORMAL`.
///
/// Matches the id used by the Golden fixture tooling/tests.
pub const SMOOTH_NORMAL_ATTRIBUTE_ID: u64 = 988_540_410;

/// Material extras namespace (`materials[*].extras.hoyo_npr`).
pub const HOYO_NPR_EXTRAS_NAMESPACE: &str = "hoyo_npr";
/// Node extras namespace (`nodes[*].extras.skein`).
pub const SKEIN_EXTRAS_NAMESPACE: &str = "skein";
/// glTF extension used for mesh/material-level skein components.
pub const SKEIN_GLTF_EXTENSION: &str = "BEVY_skein";

/// The frozen `_SMOOTH_NORMAL` vertex attribute (`Float32x4`).
pub const fn smooth_normal_attribute() -> MeshVertexAttribute {
    MeshVertexAttribute::new(
        SMOOTH_NORMAL_ATTRIBUTE_NAME,
        SMOOTH_NORMAL_ATTRIBUTE_ID,
        VertexFormat::Float32x4,
    )
}

/// Parsed `extras.hoyo_npr` material preset/config.
#[derive(Clone, Debug, PartialEq)]
pub struct HoyoNprExtras {
    pub preset: AnimePreset,
    pub config: AnimeMaterialConfig,
}

/// Scanned glTF material record.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfMaterialRecord {
    pub index: usize,
    pub name: String,
    /// Parsed `extras.hoyo_npr`, `None` when absent or invalid.
    pub hoyo_npr: Option<HoyoNprExtras>,
    /// Whether `extras.hoyo_npr` was present in the source JSON.
    pub has_hoyo_npr: bool,
    /// glTF material `doubleSided` flag (`false` when omitted).
    pub double_sided: bool,
    /// Parsed glTF `alphaMode` / `alphaCutoff` (`OPAQUE` when omitted,
    /// `MASK` uses `alphaCutoff` default `0.5`).
    pub alpha_mode: AnimeAlphaMode,
}

/// Scanned glTF document (materials plus collected diagnostics).
#[derive(Clone, Debug, PartialEq)]
pub struct GltfDocument {
    pub asset: String,
    pub materials: Vec<GltfMaterialRecord>,
    pub diagnostics: Vec<AssetDiagnostic>,
}

/// Source that supplied the final material preset/config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialConversionSource {
    Manifest,
    GltfExtras,
}

/// One converted [`AnimeCharacterMaterial`] with source metadata.
#[derive(Clone, Debug)]
pub struct ConvertedMaterial {
    /// Manifest material id, or glTF material name in extras-only mode.
    pub id: String,
    /// glTF `source_material` / material name.
    pub source_material: String,
    pub source: MaterialConversionSource,
    pub material: AnimeCharacterMaterial,
}

/// Result of converting glTF/manifest materials.
#[derive(Clone, Debug, Default)]
pub struct MaterialConversionResult {
    pub materials: Vec<ConvertedMaterial>,
    pub diagnostics: Vec<AssetDiagnostic>,
}

impl MaterialConversionResult {
    /// Whether conversion produced no diagnostics.
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

// ---------------------------------------------------------------------------
// glTF extras parsing
// ---------------------------------------------------------------------------

fn push_unique(diagnostics: &mut Vec<AssetDiagnostic>, diagnostic: AssetDiagnostic) {
    if !diagnostics.contains(&diagnostic) {
        diagnostics.push(diagnostic);
    }
}

fn invalid_config(
    asset: &str,
    material: Option<&str>,
    message: impl Into<String>,
) -> AssetDiagnostic {
    AssetDiagnostic::new(
        AssetDiagnosticCode::InvalidConfig,
        asset,
        None,
        material,
        message,
    )
}

fn parse_hoyo_npr_report(
    hoyo_npr: &JsonValue,
    asset: &str,
    material: Option<&str>,
) -> (Option<HoyoNprExtras>, Vec<AssetDiagnostic>) {
    let mut diagnostics = Vec::new();
    let Some(entries) = hoyo_npr.as_obj() else {
        diagnostics.push(invalid_config(
            asset,
            material,
            "extras.hoyo_npr must be a JSON object",
        ));
        return (None, diagnostics);
    };
    for (key, _) in entries {
        if !matches!(key.as_str(), "preset" | "config") {
            diagnostics.push(invalid_config(
                asset,
                material,
                format!("extras.hoyo_npr: unknown field `{key}`"),
            ));
        }
    }

    let preset = match hoyo_npr.get("preset") {
        Some(JsonValue::Str(text)) => match AnimePreset::parse(text) {
            Some(preset) => preset,
            None => {
                diagnostics.push(AssetDiagnostic::new(
                    AssetDiagnosticCode::UnknownPreset,
                    asset,
                    None,
                    material,
                    format!("unknown preset `{text}`; expected `GenshinClassic` or `ZzzHybridPbr`"),
                ));
                AnimePreset::default()
            }
        },
        Some(_) => {
            diagnostics.push(invalid_config(
                asset,
                material,
                "extras.hoyo_npr.preset must be a string",
            ));
            AnimePreset::default()
        }
        None => {
            diagnostics.push(invalid_config(
                asset,
                material,
                "extras.hoyo_npr missing required field `preset`",
            ));
            AnimePreset::default()
        }
    };

    let config = match hoyo_npr.get("config") {
        Some(config_value) => {
            let (config, config_diagnostics) = parse_material_config_with_diagnostics(
                config_value,
                preset,
                asset,
                material,
                false,
            );
            for diagnostic in config_diagnostics {
                push_unique(&mut diagnostics, diagnostic);
            }
            config
        }
        None => AnimeMaterialConfig::default(),
    };

    if diagnostics.is_empty() {
        (Some(HoyoNprExtras { preset, config }), diagnostics)
    } else {
        (None, diagnostics)
    }
}

/// Parse the inner `hoyo_npr` object of a glTF material's `extras`.
pub fn parse_hoyo_npr_extras(
    hoyo_npr: &JsonValue,
    asset: &str,
    material: Option<&str>,
) -> Result<HoyoNprExtras, Vec<AssetDiagnostic>> {
    let (parsed, diagnostics) = parse_hoyo_npr_report(hoyo_npr, asset, material);
    match parsed {
        Some(parsed) if diagnostics.is_empty() => Ok(parsed),
        _ => Err(diagnostics),
    }
}

/// Parse a glTF material `extras` object, returning `None` when `hoyo_npr` is
/// absent (non-NPR materials) and diagnostics when it is present but invalid.
pub fn parse_gltf_material_extras(
    extras: &JsonValue,
    asset: &str,
    material: Option<&str>,
) -> (Option<HoyoNprExtras>, Vec<AssetDiagnostic>) {
    match extras.get(HOYO_NPR_EXTRAS_NAMESPACE) {
        None => (None, Vec::new()),
        Some(hoyo_npr) => parse_hoyo_npr_report(hoyo_npr, asset, material),
    }
}

/// Scan a glTF JSON document for material records and `extras.hoyo_npr`.
///
/// JSON syntax/shape errors at the document level return `Err`; per-material
/// extras errors are collected in [`GltfDocument::diagnostics`] and the
/// material's `hoyo_npr` is left `None` (never silently defaulted).
pub fn parse_gltf_document(json: &str, asset: &str) -> Result<GltfDocument, Vec<AssetDiagnostic>> {
    let root = match parse_json(json) {
        Ok(value) => value,
        Err(error) => {
            return Err(vec![invalid_config(
                asset,
                None,
                format!("glTF JSON parse error: {error}"),
            )]);
        }
    };
    if root.as_obj().is_none() {
        return Err(vec![invalid_config(
            asset,
            None,
            "glTF root must be a JSON object",
        )]);
    }

    let mut diagnostics = Vec::new();
    let mut materials = Vec::new();
    match root.get("materials") {
        None => {}
        Some(value) => match value.as_arr() {
            None => diagnostics.push(invalid_config(
                asset,
                None,
                "glTF field `materials` must be an array",
            )),
            Some(values) => {
                for (index, material_value) in values.iter().enumerate() {
                    let name = material_value
                        .get("name")
                        .and_then(JsonValue::as_str)
                        .map(str::to_owned);
                    let material_label =
                        name.clone().unwrap_or_else(|| format!("material_{index}"));
                    if material_value.as_obj().is_none() {
                        diagnostics.push(invalid_config(
                            asset,
                            Some(&material_label),
                            format!("materials[{index}] must be a JSON object"),
                        ));
                        continue;
                    }
                    let (hoyo_npr, has_hoyo_npr) = match material_value.get("extras") {
                        Some(extras) => {
                            if extras.as_obj().is_some() {
                                let has = extras.get(HOYO_NPR_EXTRAS_NAMESPACE).is_some();
                                let (parsed, extras_diagnostics) = parse_gltf_material_extras(
                                    extras,
                                    asset,
                                    Some(&material_label),
                                );
                                for diagnostic in extras_diagnostics {
                                    push_unique(&mut diagnostics, diagnostic);
                                }
                                (parsed, has)
                            } else {
                                diagnostics.push(invalid_config(
                                    asset,
                                    Some(&material_label),
                                    format!("materials[{index}].extras must be a JSON object"),
                                ));
                                (None, false)
                            }
                        }
                        None => (None, false),
                    };
                    let double_sided = match material_value.get("doubleSided") {
                        None => false,
                        Some(value) => match value.as_bool() {
                            Some(flag) => flag,
                            None => {
                                diagnostics.push(invalid_config(
                                    asset,
                                    Some(&material_label),
                                    format!("materials[{index}].doubleSided must be a boolean"),
                                ));
                                false
                            }
                        },
                    };
                    let alpha_cutoff = match material_value.get("alphaCutoff") {
                        None => AnimeAlphaMode::DEFAULT_CUTOFF,
                        Some(value) => match value.as_f64() {
                            Some(number) if number.is_finite() && (number as f32).is_finite() => {
                                number as f32
                            }
                            _ => {
                                diagnostics.push(invalid_config(
                                    asset,
                                    Some(&material_label),
                                    format!(
                                        "materials[{index}].alphaCutoff must be a finite number"
                                    ),
                                ));
                                AnimeAlphaMode::DEFAULT_CUTOFF
                            }
                        },
                    };
                    let alpha_mode = match material_value.get("alphaMode") {
                        None => AnimeAlphaMode::Opaque,
                        Some(JsonValue::Str(mode)) => match mode.as_str() {
                            "OPAQUE" => AnimeAlphaMode::Opaque,
                            "MASK" => AnimeAlphaMode::Mask(alpha_cutoff),
                            "BLEND" => AnimeAlphaMode::Blend,
                            other => {
                                diagnostics.push(invalid_config(
                                    asset,
                                    Some(&material_label),
                                    format!(
                                        "materials[{index}].alphaMode has unknown value `{other}`; expected OPAQUE, MASK or BLEND"
                                    ),
                                ));
                                AnimeAlphaMode::Opaque
                            }
                        },
                        Some(_) => {
                            diagnostics.push(invalid_config(
                                asset,
                                Some(&material_label),
                                format!("materials[{index}].alphaMode must be a string"),
                            ));
                            AnimeAlphaMode::Opaque
                        }
                    };
                    materials.push(GltfMaterialRecord {
                        index,
                        name: name.unwrap_or(material_label),
                        hoyo_npr,
                        has_hoyo_npr,
                        double_sided,
                        alpha_mode,
                    });
                }
            }
        },
    }

    Ok(GltfDocument {
        asset: asset.to_owned(),
        materials,
        diagnostics,
    })
}

// ---------------------------------------------------------------------------
// Material conversion
// ---------------------------------------------------------------------------

fn missing_slot(
    asset: &str,
    material: &str,
    slot: AnimeTextureSlot,
    detail: String,
) -> AssetDiagnostic {
    AssetDiagnostic::new(
        AssetDiagnosticCode::MissingSlot,
        asset,
        Some(slot),
        Some(material),
        detail,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_manifest_slot<F>(
    manifest: &GoldenManifest,
    slot_id: Option<&str>,
    slot: AnimeTextureSlot,
    required: bool,
    asset: &str,
    material: &str,
    diagnostics: &mut Vec<AssetDiagnostic>,
    resolve: &mut F,
) -> Option<Handle<Image>>
where
    F: FnMut(&SlotAssetRef) -> Handle<Image>,
{
    match slot_id {
        Some(id) => match manifest.resolve_slot_asset(id) {
            Some(asset_ref) => Some(resolve(&asset_ref)),
            None => {
                push_unique(
                    diagnostics,
                    missing_slot(
                        asset,
                        material,
                        slot,
                        format!("slot `{}` references missing asset `{id}`", slot.as_str()),
                    ),
                );
                None
            }
        },
        None => {
            if required {
                push_unique(
                    diagnostics,
                    missing_slot(
                        asset,
                        material,
                        slot,
                        format!("required slot `{}` is missing", slot.as_str()),
                    ),
                );
            }
            None
        }
    }
}

fn missing_slot_diagnostics_for_empty_material(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    asset: &str,
    material: &str,
    diagnostics: &mut Vec<AssetDiagnostic>,
) {
    for slot in [
        AnimeTextureSlot::BaseColor,
        AnimeTextureSlot::PackedMapA,
        AnimeTextureSlot::RampLut,
    ] {
        push_unique(
            diagnostics,
            missing_slot(
                asset,
                material,
                slot,
                format!(
                    "required slot `{}` is missing (no manifest/conversion slot source)",
                    slot.as_str()
                ),
            ),
        );
    }
    if preset == AnimePreset::ZzzHybridPbr {
        push_unique(
            diagnostics,
            missing_slot(
                asset,
                material,
                AnimeTextureSlot::Normal,
                "ZzzHybridPbr requires slot `normal`".to_owned(),
            ),
        );
    }
    let role = config.resolved_packed_map_b_role(preset);
    if config.has_compatible_packed_map_b_role(preset) && role != PackedMapBRole::Unused {
        push_unique(
            diagnostics,
            missing_slot(
                asset,
                material,
                AnimeTextureSlot::PackedMapB,
                format!(
                    "resolved packed_map_b role `{}` requires a texture",
                    role.as_str()
                ),
            ),
        );
    }
    if preset == AnimePreset::ZzzHybridPbr
        && config.material_kind != AnimeMaterialKind::Face
        && config.matcap_layers > 0
    {
        push_unique(
            diagnostics,
            missing_slot(
                asset,
                material,
                AnimeTextureSlot::MatcapArray,
                "ZzzHybridPbr Body/Hair/Metal requires `matcap_array` while MatCap is enabled"
                    .to_owned(),
            ),
        );
    }
}

fn build_manifest_material<F>(
    manifest: &GoldenManifest,
    manifest_asset: &str,
    entry: &GoldenMaterialEntry,
    double_sided: bool,
    gltf_alpha_mode: AnimeAlphaMode,
    diagnostics: &mut Vec<AssetDiagnostic>,
    resolve: &mut F,
) -> AnimeCharacterMaterial
where
    F: FnMut(&SlotAssetRef) -> Handle<Image>,
{
    let material_id = entry.id.as_str();
    let mut local = Vec::new();
    for diagnostic in validate_material_config(
        entry.preset,
        &entry.config,
        manifest_asset,
        Some(material_id),
    ) {
        push_unique(&mut local, diagnostic);
    }

    let role = entry.config.resolved_packed_map_b_role(entry.preset);
    let normal_required = entry.preset == AnimePreset::ZzzHybridPbr;
    let packed_b_required = entry.config.has_compatible_packed_map_b_role(entry.preset)
        && role != PackedMapBRole::Unused;

    let base_color = resolve_manifest_slot(
        manifest,
        entry.slots.base_color.as_deref(),
        AnimeTextureSlot::BaseColor,
        true,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    )
    .unwrap_or_default();
    let normal = resolve_manifest_slot(
        manifest,
        entry.slots.normal.as_deref(),
        AnimeTextureSlot::Normal,
        normal_required,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    );
    let packed_map_a = resolve_manifest_slot(
        manifest,
        entry.slots.packed_map_a.as_deref(),
        AnimeTextureSlot::PackedMapA,
        true,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    );
    let packed_map_b = resolve_manifest_slot(
        manifest,
        entry.slots.packed_map_b.as_deref(),
        AnimeTextureSlot::PackedMapB,
        packed_b_required,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    );
    let ramp_lut = resolve_manifest_slot(
        manifest,
        entry.slots.ramp_lut.as_deref(),
        AnimeTextureSlot::RampLut,
        true,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    )
    .unwrap_or_default();
    let matcap_array = resolve_manifest_slot(
        manifest,
        entry.slots.matcap_array.as_deref(),
        AnimeTextureSlot::MatcapArray,
        false,
        manifest_asset,
        material_id,
        &mut local,
        resolve,
    );
    if entry.preset == AnimePreset::GenshinClassic && matcap_array.is_some() {
        push_unique(
            &mut local,
            AssetDiagnostic::new(
                AssetDiagnosticCode::UnsupportedSlotRole,
                manifest_asset,
                Some(AnimeTextureSlot::MatcapArray),
                Some(material_id),
                "GenshinClassic materials must not bind a valid matcap_array",
            ),
        );
    }

    for diagnostic in local {
        push_unique(diagnostics, diagnostic);
    }

    let mut config = entry.config.clone();
    if gltf_alpha_mode != AnimeAlphaMode::Opaque {
        config.alpha_mode = gltf_alpha_mode;
    }
    AnimeCharacterMaterial::new(
        entry.preset,
        config,
        base_color,
        normal,
        packed_map_a,
        packed_map_b,
        ramp_lut,
        matcap_array,
    )
    .with_double_sided(double_sided)
}

fn build_extras_only_material(
    gltf_asset: &str,
    record: &GltfMaterialRecord,
    extras: &HoyoNprExtras,
    diagnostics: &mut Vec<AssetDiagnostic>,
) -> AnimeCharacterMaterial {
    let material_id = record.name.as_str();
    for diagnostic in
        validate_material_config(extras.preset, &extras.config, gltf_asset, Some(material_id))
    {
        push_unique(diagnostics, diagnostic);
    }
    missing_slot_diagnostics_for_empty_material(
        extras.preset,
        &extras.config,
        gltf_asset,
        material_id,
        diagnostics,
    );
    let mut config = extras.config.clone();
    if record.alpha_mode != AnimeAlphaMode::Opaque {
        config.alpha_mode = record.alpha_mode;
    }
    AnimeCharacterMaterial::new(
        extras.preset,
        config,
        Handle::default(),
        None,
        None,
        None,
        Handle::default(),
        None,
    )
    .with_double_sided(record.double_sided)
}

/// Convert glTF materials into [`AnimeCharacterMaterial`] values.
///
/// Resolution priority is **manifest > `extras.hoyo_npr`**:
/// - Each manifest material entry produces one `AnimeCharacterMaterial` using
///   the manifest's preset/config and six slot references. Conflicts with a
///   valid `extras.hoyo_npr` on the matching glTF `source_material` are logged
///   as warnings while the manifest wins.
/// - glTF materials without a manifest entry fall back to `extras.hoyo_npr`
///   when present; without a manifest there is no slot source, so required
///   slots are reported as `MissingSlot`.
///
/// `resolve` maps a [`SlotAssetRef`] to a texture handle (load it through an
/// [`AssetServer`] or assemble a MatCap array texture in the caller).
pub fn convert_gltf_materials<F>(
    gltf: &GltfDocument,
    manifest: Option<&GoldenManifest>,
    manifest_asset: &str,
    mut resolve: F,
) -> MaterialConversionResult
where
    F: FnMut(&SlotAssetRef) -> Handle<Image>,
{
    let mut result = MaterialConversionResult::default();
    for diagnostic in &gltf.diagnostics {
        push_unique(&mut result.diagnostics, diagnostic.clone());
    }

    if let Some(manifest) = manifest {
        for entry in &manifest.materials {
            if let Some(record) = gltf
                .materials
                .iter()
                .find(|record| record.name == entry.source_material)
                && let Some(extras) = &record.hoyo_npr
                && (extras.preset != entry.preset || extras.config != entry.config)
            {
                warn!(
                    target: DIAGNOSTIC_LOG_TARGET,
                    asset = manifest_asset,
                    material = entry.id.as_str(),
                    "glTF extras.hoyo_npr conflicts with manifest material; manifest takes priority"
                );
            }
            let gltf_record = gltf
                .materials
                .iter()
                .find(|record| record.name == entry.source_material);
            let double_sided = gltf_record.is_some_and(|record| record.double_sided);
            let gltf_alpha_mode = gltf_record
                .map(|record| record.alpha_mode)
                .unwrap_or(AnimeAlphaMode::Opaque);
            let material = build_manifest_material(
                manifest,
                manifest_asset,
                entry,
                double_sided,
                gltf_alpha_mode,
                &mut result.diagnostics,
                &mut resolve,
            );
            result.materials.push(ConvertedMaterial {
                id: entry.id.clone(),
                source_material: entry.source_material.clone(),
                source: MaterialConversionSource::Manifest,
                material,
            });
        }
    }

    for record in &gltf.materials {
        if let Some(manifest) = manifest
            && manifest
                .materials
                .iter()
                .any(|entry| entry.source_material == record.name)
        {
            continue;
        }
        let Some(extras) = &record.hoyo_npr else {
            continue;
        };
        let material =
            build_extras_only_material(&gltf.asset, record, extras, &mut result.diagnostics);
        result.materials.push(ConvertedMaterial {
            id: record.name.clone(),
            source_material: record.name.clone(),
            source: MaterialConversionSource::GltfExtras,
            material,
        });
    }

    for diagnostic in &result.diagnostics {
        log_diagnostic(diagnostic);
    }
    result
}

// ---------------------------------------------------------------------------
// `_SMOOTH_NORMAL` registration and `AnimeAssetPlugin`
// ---------------------------------------------------------------------------

fn register_smooth_normal_attribute(app: &mut App) {
    let world = app.world();
    if !world.contains_resource::<GltfExtensionHandlers>()
        || !world.contains_resource::<AssetServer>()
    {
        return;
    }
    let compressed = world
        .get_resource::<CompressedImageFormatSupport>()
        .map(|support| support.0)
        .unwrap_or(CompressedImageFormats::NONE);
    let default_sampler = world
        .get_resource::<DefaultGltfImageSampler>()
        .map(DefaultGltfImageSampler::get_internal)
        .unwrap_or_else(|| {
            DefaultGltfImageSampler::new(&ImageSamplerDescriptor::linear()).get_internal()
        });
    let extensions = world.resource::<GltfExtensionHandlers>().0.clone();

    let attribute = smooth_normal_attribute();
    // gltf-json strips one leading underscore from custom attribute semantics
    // (`_SMOOTH_NORMAL` -> `Extras("SMOOTH_NORMAL")`), so register both spellings.
    let mut custom_vertex_attributes: bevy::platform::collections::HashMap<
        Box<str>,
        MeshVertexAttribute,
    > = Default::default();
    custom_vertex_attributes.insert(SMOOTH_NORMAL_ATTRIBUTE_NAME.into(), attribute);
    custom_vertex_attributes.insert("SMOOTH_NORMAL".into(), attribute);

    let loader = GltfLoader {
        supported_compressed_formats: compressed,
        custom_vertex_attributes,
        default_sampler,
        default_convert_coordinates: Default::default(),
        extensions,
        default_skinned_mesh_bounds_policy: Default::default(),
        default_mesh_compression: MeshCompressionArgs::none(),
    };
    // Bevy 0.20 API note: `GltfPlugin` owns its `GltfLoader` inside `finish()`
    // and holds the plugin value only until then (`bevy_gltf-0.20.1/src/lib.rs`
    // `GltfPlugin::finish` calls `app.register_asset_loader(GltfLoader { ... })`).
    // `AssetServer` exposes no API to mutate or replace an already-registered
    // loader, and `ErasedAssetLoader` has no downcast/Any hook, so a plugin
    // added after `GltfPlugin` can only re-register a loader with the frozen
    // `_SMOOTH_NORMAL` custom attributes. Bevy logs the duplicate-loader warning
    // in `bevy_asset::server::loaders::AssetLoaders::push`; the new loader
    // becomes the active glTF loader and `_SMOOTH_NORMAL` loading remains
    // intact. Users who want zero warnings can configure
    // `GltfPlugin::default().add_custom_vertex_attribute(...)` before adding it.
    app.world()
        .resource::<AssetServer>()
        .register_loader(loader);
}

/// Asset pipeline plugin (`MAT-02`/`MAT-07`/`OUT-01`).
///
/// Registers the diagnostic message, Reflect component/config types, the
/// `_SMOOTH_NORMAL` glTF vertex attribute when Bevy's `GltfPlugin` is present
/// (registered in `finish` so it is the active glTF loader), and under
/// `feature = "skein"` installs `bevy_skein::SkeinPlugin` with BRP disabled.
/// Safe to build under `MinimalPlugins` without any asset plugins.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimeAssetPlugin;

impl Plugin for AnimeAssetPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(AnimeAssetDiagnosticsPlugin);
        crate::plugin::register_anime_types(app);
        #[cfg(feature = "skein")]
        {
            if app.world().contains_resource::<GltfExtensionHandlers>()
                && !app.is_plugin_added::<bevy_skein::SkeinPlugin>()
            {
                app.add_plugins(bevy_skein::SkeinPlugin { handle_brp: false });
            }
        }
    }

    fn finish(&self, app: &mut App) {
        register_smooth_normal_attribute(app);
    }
}
