//! Golden fixture manifest schema v1 parsing and validation (`MAT-02`).
//!
//! The root crate intentionally does not depend on `serde`/`serde_json`, so
//! this module ships a small ordered JSON parser used for both
//! `assets/fixtures/golden/manifest.json` and glTF `extras` parsing in
//! [`super::gltf`].

use std::fs;
use std::path::Path;

use crate::{
    AnimeAlphaMode, AnimeMaterialConfig, AnimeMaterialKind, AnimePreset, AnimeTextureSlot,
    ChannelSwizzle, PackedMapBRole, SwizzleChannel,
};

use super::diagnostics::{
    AssetDiagnostic, AssetDiagnosticCode, MATCAP_LAYERS_RANGE, validate_material_config,
};

/// Frozen manifest schema version (`docs/asset_spec.md` §9.1).
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Frozen fixture id.
pub const MANIFEST_FIXTURE_ID: &str = "golden";
/// Frozen generator id.
pub const MANIFEST_GENERATOR: &str = "bevy_hoyo_npr.golden_fixture.v1";
/// Frozen fixture seed (`0x474F4C44`, ASCII `"GOLD"`).
pub const MANIFEST_SEED: u64 = 1_196_379_204;
/// Required custom vertex attribute in every mesh entry.
pub const SMOOTH_NORMAL_ATTRIBUTE: &str = "_SMOOTH_NORMAL";

/// Frozen material slot keys in manifest order.
pub const MATERIAL_SLOT_KEYS: [&str; 6] = [
    "base_color",
    "normal",
    "packed_map_a",
    "packed_map_b",
    "ramp_lut",
    "matcap_array",
];

/// Config field names in canonical order. The trailing fields are optional
/// backward-compatible extensions: `hair_shininess = 16.0`,
/// `face_shadow_day_tint = None`, `face_shadow_night_tint = None`,
/// `alpha_mode = Opaque`, `alpha_multiplier = 1.0` (plus the manifest-only
/// `alpha_cutoff` convenience input folded into `AnimeAlphaMode::Mask`).
pub const MATERIAL_CONFIG_FIELDS: [&str; 15] = [
    "swizzle_packed_map_a",
    "swizzle_packed_map_b",
    "packed_map_b_role",
    "material_kind",
    "specular_color",
    "specular_intensity",
    "matcap_tint",
    "matcap_layers",
    "ramp_shadow_range",
    "hair_shininess",
    "face_shadow_day_tint",
    "face_shadow_night_tint",
    "alpha_mode",
    "alpha_multiplier",
    "alpha_cutoff",
];

/// Allowed texture `role` strings (`docs/asset_spec.md` §9.2).
pub const TEXTURE_ROLES: [&str; 11] = [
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
    "matcap_layer",
];

// ---------------------------------------------------------------------------
// Minimal JSON parser and value type
// ---------------------------------------------------------------------------

/// Parsed JSON value preserving object key insertion order.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonValue>),
    Obj(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            Self::Obj(entries) => entries
                .iter()
                .find(|(entry_key, _)| entry_key == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn key(&self, key: &str) -> Option<&JsonValue> {
        self.get(key)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Num(value) if value.is_finite() && value.fract() == 0.0 => Some(*value as i64),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        let value = self.as_i64()?;
        u64::try_from(value).ok()
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Arr(values) => Some(values),
            _ => None,
        }
    }

    pub fn as_obj(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            Self::Obj(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

/// Parse a JSON document. Returns a human-readable error on malformed input.
pub fn parse_json(input: &str) -> Result<JsonValue, String> {
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing JSON data at byte {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while let Some(&byte) = self.bytes.get(self.pos)
            && matches!(byte, b' ' | b'\n' | b'\r' | b'\t')
        {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        let byte = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| "unexpected end of JSON input".to_string())?;
        match byte {
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => Ok(JsonValue::Str(self.parse_string()?)),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(format!(
                "unexpected byte {:?} at JSON offset {}",
                other as char, self.pos
            )),
        }
    }

    fn expect_literal(&mut self, literal: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + literal.len()) == Some(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected string at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| "unterminated JSON string".to_string())?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "unterminated JSON escape".to_string())?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| "truncated unicode escape".to_string())?;
                            self.pos += 4;
                            let hex = std::str::from_utf8(hex)
                                .map_err(|_| "invalid unicode escape".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "invalid unicode escape".to_string())?;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| "invalid unicode scalar".to_string())?;
                            out.push(ch);
                        }
                        other => {
                            return Err(format!("unsupported JSON escape \\{}", other as char));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(format!(
                        "control character in JSON string at offset {}",
                        self.pos
                    ));
                }
                c => {
                    let start = self.pos - 1;
                    let width = utf8_width(c);
                    let end = start + width;
                    let slice = self
                        .bytes
                        .get(start..end)
                        .ok_or_else(|| "truncated UTF-8 sequence".to_string())?;
                    let text = std::str::from_utf8(slice)
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    out.push_str(text);
                    self.pos = end;
                }
            }
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let token = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in JSON number".to_string())?;
        let value = token
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number `{token}`"))?;
        Ok(JsonValue::Num(value))
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut values = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonValue::Arr(values));
        }
        loop {
            values.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Arr(values));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonValue::Obj(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Obj(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

// ---------------------------------------------------------------------------
// Diagnostics helper
// ---------------------------------------------------------------------------

struct Collector {
    asset: String,
    material: Option<String>,
    diagnostics: Vec<AssetDiagnostic>,
}

impl Collector {
    fn new(asset: impl Into<String>, material: Option<&str>) -> Self {
        Self {
            asset: asset.into(),
            material: material.map(str::to_owned),
            diagnostics: Vec::new(),
        }
    }

    fn with_material(&self, material: &str) -> Self {
        Self::new(self.asset.clone(), Some(material))
    }

    fn push(
        &mut self,
        code: AssetDiagnosticCode,
        slot: Option<AnimeTextureSlot>,
        message: impl Into<String>,
    ) {
        let diagnostic = AssetDiagnostic::new(
            code,
            self.asset.clone(),
            slot,
            self.material.as_deref(),
            message,
        );
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn push_diag(&mut self, diagnostic: AssetDiagnostic) {
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn extend(&mut self, diagnostics: impl IntoIterator<Item = AssetDiagnostic>) {
        for diagnostic in diagnostics {
            self.push_diag(diagnostic);
        }
    }

    fn finish(self) -> Vec<AssetDiagnostic> {
        self.diagnostics
    }
}

// ---------------------------------------------------------------------------
// Manifest data model
// ---------------------------------------------------------------------------

/// Resolved slot asset description passed to material conversion resolvers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotAssetRef {
    /// Manifest texture or MatCap-array id.
    pub id: String,
    /// Relative POSIX paths (one for a texture, one per MatCap layer for an array).
    pub paths: Vec<String>,
    /// Whether this reference is a MatCap array entry.
    pub is_matcap_array: bool,
}

/// PNG header metadata from `textures[].png`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoldenPngInfo {
    pub color_type: String,
    pub bit_depth: u32,
    pub channels: u32,
}

/// Sampler description from `textures[].sampler` / `matcap_arrays[].sampler`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoldenSampler {
    pub address_u: String,
    pub address_v: String,
    pub mag_filter: String,
    pub min_filter: String,
    pub mipmap_filter: String,
}

/// One entry of `manifest.textures[]`.
#[derive(Clone, Debug, PartialEq)]
pub struct GoldenTextureEntry {
    pub id: String,
    pub path: String,
    pub role: String,
    pub width: u32,
    pub height: u32,
    pub png: GoldenPngInfo,
    pub color_space: String,
    pub sampler: GoldenSampler,
    pub mipmaps: bool,
    pub compression: String,
    pub sha256: String,
}

/// One entry of `manifest.matcap_arrays[]`.
#[derive(Clone, Debug, PartialEq)]
pub struct GoldenMatcapArrayEntry {
    pub id: String,
    pub layers: Vec<String>,
    pub width: u32,
    pub height: u32,
    pub color_space: String,
    pub sampler: GoldenSampler,
    pub mipmaps: bool,
    pub compression: String,
}

/// One entry of `manifest.meshes[]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoldenMeshEntry {
    pub id: String,
    pub path: String,
    pub attributes: Vec<String>,
    pub primitives: Vec<String>,
    pub features: Vec<String>,
}

/// The fixed six material slots with raw manifest ids (`None` for `null`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GoldenMaterialSlots {
    pub base_color: Option<String>,
    pub normal: Option<String>,
    pub packed_map_a: Option<String>,
    pub packed_map_b: Option<String>,
    pub ramp_lut: Option<String>,
    pub matcap_array: Option<String>,
}

impl GoldenMaterialSlots {
    /// Get a slot by its canonical [`AnimeTextureSlot`].
    pub fn get(&self, slot: AnimeTextureSlot) -> Option<&str> {
        match slot {
            AnimeTextureSlot::BaseColor => self.base_color.as_deref(),
            AnimeTextureSlot::Normal => self.normal.as_deref(),
            AnimeTextureSlot::PackedMapA => self.packed_map_a.as_deref(),
            AnimeTextureSlot::PackedMapB => self.packed_map_b.as_deref(),
            AnimeTextureSlot::RampLut => self.ramp_lut.as_deref(),
            AnimeTextureSlot::MatcapArray => self.matcap_array.as_deref(),
        }
    }
}

/// One entry of `manifest.materials[]`.
#[derive(Clone, Debug, PartialEq)]
pub struct GoldenMaterialEntry {
    pub id: String,
    pub source_material: String,
    pub preset: AnimePreset,
    pub slots: GoldenMaterialSlots,
    pub config: AnimeMaterialConfig,
}

/// Parsed and validated Golden manifest schema v1.
#[derive(Clone, Debug, PartialEq)]
pub struct GoldenManifest {
    pub schema_version: u32,
    pub fixture_id: String,
    pub generator: String,
    pub seed: u64,
    pub meshes: Vec<GoldenMeshEntry>,
    pub textures: Vec<GoldenTextureEntry>,
    pub matcap_arrays: Vec<GoldenMatcapArrayEntry>,
    pub materials: Vec<GoldenMaterialEntry>,
}

impl GoldenManifest {
    /// Parse and validate a manifest from JSON text.
    ///
    /// All diagnostics are collected and returned when any are present; the
    /// parser never panics and never silently defaults an invalid preset.
    pub fn parse(json: &str, asset: &str) -> Result<Self, Vec<AssetDiagnostic>> {
        let mut collector = Collector::new(asset, None);
        let root = match parse_json(json) {
            Ok(value) => value,
            Err(error) => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("manifest JSON parse error: {error}"),
                );
                return Err(collector.finish());
            }
        };
        let Some(root_entries) = root.as_obj() else {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "manifest root must be a JSON object",
            );
            return Err(collector.finish());
        };

        check_unknown_keys(
            root_entries,
            &[
                "schema_version",
                "fixture_id",
                "generator",
                "seed",
                "meshes",
                "textures",
                "matcap_arrays",
                "materials",
            ],
            "manifest",
            &mut collector,
        );

        let schema_version =
            require_u32(&root, "schema_version", "manifest", &mut collector).unwrap_or_default();
        if schema_version != MANIFEST_SCHEMA_VERSION {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "unsupported manifest schema_version {schema_version}; expected {MANIFEST_SCHEMA_VERSION}"
                ),
            );
        }

        let fixture_id = optional_str(&root, "fixture_id", "manifest", &mut collector)
            .unwrap_or_else(|| MANIFEST_FIXTURE_ID.to_owned());
        if fixture_id != MANIFEST_FIXTURE_ID {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "manifest fixture_id `{fixture_id}` does not match `{MANIFEST_FIXTURE_ID}`"
                ),
            );
        }
        let generator = optional_str(&root, "generator", "manifest", &mut collector)
            .unwrap_or_else(|| MANIFEST_GENERATOR.to_owned());
        if generator != MANIFEST_GENERATOR {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("manifest generator `{generator}` does not match `{MANIFEST_GENERATOR}`"),
            );
        }
        let seed = root
            .get("seed")
            .and_then(JsonValue::as_u64)
            .unwrap_or(MANIFEST_SEED);
        if root.get("seed").is_some() && root.get("seed").and_then(JsonValue::as_u64).is_none() {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "manifest field `seed` must be a non-negative integer",
            );
        } else if seed != MANIFEST_SEED {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("manifest seed {seed} does not match frozen seed {MANIFEST_SEED}"),
            );
        }

        let textures = parse_textures(&root, &mut collector);
        let matcap_arrays = parse_matcap_arrays(&root, &textures, &mut collector);
        let meshes = parse_meshes(&root, &mut collector);

        let texture_ids: std::collections::HashMap<&str, &GoldenTextureEntry> = textures
            .iter()
            .map(|texture| (texture.id.as_str(), texture))
            .collect();
        let array_ids: std::collections::HashMap<&str, &GoldenMatcapArrayEntry> = matcap_arrays
            .iter()
            .map(|array| (array.id.as_str(), array))
            .collect();

        let mut materials = Vec::new();
        let materials_value = require_array(&root, "materials", "manifest", &mut collector);
        for (index, value) in materials_value.iter().enumerate() {
            if let Some(entry) =
                parse_material(value, index, &texture_ids, &array_ids, &mut collector)
            {
                materials.push(entry);
            }
        }

        // Duplicate ids are ambiguous for slot resolution.
        check_unique_ids(
            textures.iter().map(|entry| entry.id.as_str()),
            "textures",
            &mut collector,
        );
        check_unique_ids(
            matcap_arrays.iter().map(|entry| entry.id.as_str()),
            "matcap_arrays",
            &mut collector,
        );
        check_unique_ids(
            meshes.iter().map(|entry| entry.id.as_str()),
            "meshes",
            &mut collector,
        );
        check_unique_ids(
            materials.iter().map(|entry| entry.id.as_str()),
            "materials",
            &mut collector,
        );

        let diagnostics = collector.finish();
        if diagnostics.is_empty() {
            Ok(Self {
                schema_version,
                fixture_id,
                generator,
                seed,
                meshes,
                textures,
                matcap_arrays,
                materials,
            })
        } else {
            Err(diagnostics)
        }
    }

    /// Load and parse a manifest from a filesystem path.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, Vec<AssetDiagnostic>> {
        let path = path.as_ref();
        let asset = path.to_string_lossy().replace('\\', "/");
        let text = fs::read_to_string(path).map_err(|error| {
            vec![AssetDiagnostic::new(
                AssetDiagnosticCode::InvalidConfig,
                asset.clone(),
                None,
                None,
                format!("failed to read manifest: {error}"),
            )]
        })?;
        Self::parse(&text, &asset)
    }

    /// Find a texture entry by id.
    pub fn texture(&self, id: &str) -> Option<&GoldenTextureEntry> {
        self.textures.iter().find(|entry| entry.id == id)
    }

    /// Find a MatCap array entry by id.
    pub fn matcap_array(&self, id: &str) -> Option<&GoldenMatcapArrayEntry> {
        self.matcap_arrays.iter().find(|entry| entry.id == id)
    }

    /// Find a material entry by id.
    pub fn material(&self, id: &str) -> Option<&GoldenMaterialEntry> {
        self.materials.iter().find(|entry| entry.id == id)
    }

    /// Resolve a slot id (`textures[].id` or `matcap_arrays[].id`) to paths.
    pub fn resolve_slot_asset(&self, slot_id: &str) -> Option<SlotAssetRef> {
        if let Some(texture) = self.texture(slot_id) {
            return Some(SlotAssetRef {
                id: texture.id.clone(),
                paths: vec![texture.path.clone()],
                is_matcap_array: false,
            });
        }
        let array = self.matcap_array(slot_id)?;
        let paths = array
            .layers
            .iter()
            .filter_map(|layer| self.texture(layer).map(|entry| entry.path.clone()))
            .collect();
        Some(SlotAssetRef {
            id: array.id.clone(),
            paths,
            is_matcap_array: true,
        })
    }
}

// ---------------------------------------------------------------------------
// Manifest field parsing
// ---------------------------------------------------------------------------

fn check_unknown_keys(
    entries: &[(String, JsonValue)],
    allowed: &[&str],
    context: &str,
    collector: &mut Collector,
) {
    for (key, _) in entries {
        if !allowed.contains(&key.as_str()) {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: unknown field `{key}`"),
            );
        }
    }
}

fn check_unique_ids<'a>(
    ids: impl Iterator<Item = &'a str>,
    context: &str,
    collector: &mut Collector,
) {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id.to_owned()) {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: duplicate id `{id}`"),
            );
        }
    }
}

fn require_array<'a>(
    root: &'a JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> &'a [JsonValue] {
    match root.get(key) {
        Some(value) => match value.as_arr() {
            Some(values) => values,
            None => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("{context}: `{key}` must be an array"),
                );
                &[]
            }
        },
        None => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: missing required array `{key}`"),
            );
            &[]
        }
    }
}

fn require_obj<'a>(
    value: &'a JsonValue,
    context: &str,
    collector: &mut Collector,
) -> Option<&'a [(String, JsonValue)]> {
    match value.as_obj() {
        Some(entries) => Some(entries),
        None => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: expected a JSON object"),
            );
            None
        }
    }
}

fn require_str(
    value: &JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> Option<String> {
    match value.get(key) {
        Some(JsonValue::Str(text)) => Some(text.clone()),
        Some(_) => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: field `{key}` must be a string"),
            );
            None
        }
        None => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: missing required field `{key}`"),
            );
            None
        }
    }
}

fn optional_str(
    value: &JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> Option<String> {
    match value.get(key) {
        None => None,
        Some(JsonValue::Str(text)) => Some(text.clone()),
        Some(_) => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: field `{key}` must be a string"),
            );
            None
        }
    }
}

fn require_u32(
    value: &JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> Option<u32> {
    let token = value.get(key)?;
    match token.as_u64().and_then(|number| u32::try_from(number).ok()) {
        Some(number) => Some(number),
        None => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: field `{key}` must be a non-negative integer"),
            );
            None
        }
    }
}

fn require_bool(
    value: &JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> Option<bool> {
    match value.get(key) {
        Some(token) => match token.as_bool() {
            Some(flag) => Some(flag),
            None => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("{context}: field `{key}` must be a boolean"),
                );
                None
            }
        },
        None => {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: missing required field `{key}`"),
            );
            None
        }
    }
}

fn require_string_array(
    value: &JsonValue,
    key: &str,
    context: &str,
    collector: &mut Collector,
) -> Vec<String> {
    let Some(token) = value.get(key) else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("{context}: missing required field `{key}`"),
        );
        return Vec::new();
    };
    let Some(values) = token.as_arr() else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("{context}: field `{key}` must be an array"),
        );
        return Vec::new();
    };
    let mut out = Vec::with_capacity(values.len());
    for (index, item) in values.iter().enumerate() {
        match item.as_str() {
            Some(text) => out.push(text.to_owned()),
            None => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: `{key}[{index}]` must be a string"),
            ),
        }
    }
    out
}

fn parse_sampler(
    value: &JsonValue,
    context: &str,
    collector: &mut Collector,
) -> Option<GoldenSampler> {
    let sampler_value = value.get("sampler")?;
    let sampler_context = format!("{context}.sampler");
    let entries = require_obj(sampler_value, &sampler_context, collector)?;
    check_unknown_keys(
        entries,
        &[
            "address_u",
            "address_v",
            "mag_filter",
            "min_filter",
            "mipmap_filter",
        ],
        &sampler_context,
        collector,
    );
    let address_u = require_str(sampler_value, "address_u", &sampler_context, collector)?;
    let address_v = require_str(sampler_value, "address_v", &sampler_context, collector)?;
    let mag_filter = require_str(sampler_value, "mag_filter", &sampler_context, collector)?;
    let min_filter = require_str(sampler_value, "min_filter", &sampler_context, collector)?;
    let mipmap_filter = require_str(sampler_value, "mipmap_filter", &sampler_context, collector)?;

    for (field, text) in [("address_u", &address_u), ("address_v", &address_v)] {
        if !matches!(text.as_str(), "clamp_to_edge" | "repeat") {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "{sampler_context}: `{field}` must be `clamp_to_edge` or `repeat`, got `{text}`"
                ),
            );
        }
    }
    for (field, text) in [("mag_filter", &mag_filter), ("min_filter", &min_filter)] {
        if text != "linear" {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{sampler_context}: `{field}` must be `linear`, got `{text}`"),
            );
        }
    }
    if !matches!(mipmap_filter.as_str(), "nearest" | "linear") {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!(
                "{sampler_context}: `mipmap_filter` must be `nearest` or `linear`, got `{mipmap_filter}`"
            ),
        );
    }
    Some(GoldenSampler {
        address_u,
        address_v,
        mag_filter,
        min_filter,
        mipmap_filter,
    })
}

fn parse_textures(root: &JsonValue, collector: &mut Collector) -> Vec<GoldenTextureEntry> {
    let mut textures = Vec::new();
    let values = require_array(root, "textures", "manifest", collector);
    for (index, value) in values.iter().enumerate() {
        let context = format!("textures[{index}]");
        let Some(entries) = require_obj(value, &context, collector) else {
            continue;
        };
        check_unknown_keys(
            entries,
            &[
                "id",
                "path",
                "role",
                "width",
                "height",
                "png",
                "color_space",
                "sampler",
                "mipmaps",
                "compression",
                "sha256",
            ],
            &context,
            collector,
        );
        let Some(id) = require_str(value, "id", &context, collector) else {
            continue;
        };
        if id.is_empty() {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: `id` must not be empty"),
            );
        }
        let path = require_str(value, "path", &context, collector).unwrap_or_default();
        validate_relative_path(&path, &context, collector);
        let role = require_str(value, "role", &context, collector).unwrap_or_default();
        if !TEXTURE_ROLES.contains(&role.as_str()) {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: invalid texture role `{role}`"),
            );
        }
        let width = require_u32(value, "width", &context, collector).unwrap_or(0);
        let height = require_u32(value, "height", &context, collector).unwrap_or(0);
        if width == 0 || height == 0 {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: width/height must be positive"),
            );
        }

        let png = parse_png_info(value, &context, collector);
        let color_space =
            require_str(value, "color_space", &context, collector).unwrap_or_default();
        if !matches!(color_space.as_str(), "srgb" | "linear") {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: invalid color_space `{color_space}`"),
            );
        }
        let sampler = parse_sampler(value, &context, collector).unwrap_or(GoldenSampler {
            address_u: "clamp_to_edge".to_owned(),
            address_v: "clamp_to_edge".to_owned(),
            mag_filter: "linear".to_owned(),
            min_filter: "linear".to_owned(),
            mipmap_filter: "linear".to_owned(),
        });
        if matches!(
            role.as_str(),
            "face_sdf" | "genshin_ramp_10row" | "zzz_ramp_5x5" | "matcap_layer"
        ) && (sampler.address_u != "clamp_to_edge"
            || sampler.address_v != "clamp_to_edge"
            || sampler.mipmap_filter != "nearest")
        {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "{context}: role `{role}` requires clamp_to_edge addressing and nearest mipmap_filter"
                ),
            );
        }
        let mipmaps = require_bool(value, "mipmaps", &context, collector).unwrap_or(false);
        if mipmaps {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: Golden textures must declare `mipmaps: false`"),
            );
        }
        let compression =
            require_str(value, "compression", &context, collector).unwrap_or_default();
        if compression != "none" {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: Golden textures must declare `compression: \"none\"`"),
            );
        }
        let sha256 = require_str(value, "sha256", &context, collector).unwrap_or_default();
        if !is_lower_hex_sha256(&sha256) {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: `sha256` must be a 64-character lowercase hex string"),
            );
        }

        textures.push(GoldenTextureEntry {
            id,
            path,
            role,
            width,
            height,
            png,
            color_space,
            sampler,
            mipmaps,
            compression,
            sha256,
        });
    }
    textures
}

fn validate_relative_path(path: &str, context: &str, collector: &mut Collector) {
    let invalid = path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains(':')
        || path.split('/').any(|segment| segment == "..");
    if invalid {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("{context}: path `{path}` must be a relative POSIX path without `..`"),
        );
    }
}

fn parse_png_info(value: &JsonValue, context: &str, collector: &mut Collector) -> GoldenPngInfo {
    let fallback = GoldenPngInfo {
        color_type: "rgba8".to_owned(),
        bit_depth: 8,
        channels: 4,
    };
    let Some(png_value) = value.get("png") else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("{context}: missing required field `png`"),
        );
        return fallback;
    };
    let png_context = format!("{context}.png");
    let Some(entries) = require_obj(png_value, &png_context, collector) else {
        return fallback;
    };
    check_unknown_keys(
        entries,
        &["color_type", "bit_depth", "channels"],
        &png_context,
        collector,
    );
    let color_type =
        require_str(png_value, "color_type", &png_context, collector).unwrap_or_default();
    let bit_depth = require_u32(png_value, "bit_depth", &png_context, collector).unwrap_or(0);
    let channels = require_u32(png_value, "channels", &png_context, collector).unwrap_or(0);
    let valid = match color_type.as_str() {
        "rgba8" => bit_depth == 8 && channels == 4,
        "gray16" => bit_depth == 16 && channels == 1,
        _ => false,
    };
    if !valid {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!(
                "{png_context}: invalid png descriptor color_type=`{color_type}`, bit_depth={bit_depth}, channels={channels}"
            ),
        );
    }
    GoldenPngInfo {
        color_type,
        bit_depth,
        channels,
    }
}

fn parse_matcap_arrays(
    root: &JsonValue,
    textures: &[GoldenTextureEntry],
    collector: &mut Collector,
) -> Vec<GoldenMatcapArrayEntry> {
    let mut arrays = Vec::new();
    let values = require_array(root, "matcap_arrays", "manifest", collector);
    let texture_ids: std::collections::HashSet<&str> =
        textures.iter().map(|entry| entry.id.as_str()).collect();
    for (index, value) in values.iter().enumerate() {
        let context = format!("matcap_arrays[{index}]");
        let Some(entries) = require_obj(value, &context, collector) else {
            continue;
        };
        check_unknown_keys(
            entries,
            &[
                "id",
                "layers",
                "width",
                "height",
                "color_space",
                "sampler",
                "mipmaps",
                "compression",
            ],
            &context,
            collector,
        );
        let Some(id) = require_str(value, "id", &context, collector) else {
            continue;
        };
        let layers = require_string_array(value, "layers", &context, collector);
        let width = require_u32(value, "width", &context, collector).unwrap_or(0);
        let height = require_u32(value, "height", &context, collector).unwrap_or(0);
        if width == 0 || height == 0 {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: width/height must be positive"),
            );
        }
        for layer in &layers {
            if !texture_ids.contains(layer.as_str()) {
                collector.push(
                    AssetDiagnosticCode::MissingSlot,
                    Some(AnimeTextureSlot::MatcapArray),
                    format!("{context}: MatCap layer `{layer}` references a missing texture id"),
                );
            }
        }
        if !MATCAP_LAYERS_RANGE.contains(&(layers.len() as u32)) {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "{context}: MatCap array must have 1..=8 layers, got {}",
                    layers.len()
                ),
            );
        }
        let color_space =
            require_str(value, "color_space", &context, collector).unwrap_or_default();
        if color_space != "linear" {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!(
                    "{context}: MatCap array color_space must be `linear`, got `{color_space}`"
                ),
            );
        }
        let sampler = parse_sampler(value, &context, collector).unwrap_or(GoldenSampler {
            address_u: "clamp_to_edge".to_owned(),
            address_v: "clamp_to_edge".to_owned(),
            mag_filter: "linear".to_owned(),
            min_filter: "linear".to_owned(),
            mipmap_filter: "nearest".to_owned(),
        });
        if sampler.address_u != "clamp_to_edge"
            || sampler.address_v != "clamp_to_edge"
            || sampler.mipmap_filter != "nearest"
        {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: MatCap array requires clamp_to_edge addressing and nearest mipmap_filter"),
            );
        }
        let mipmaps = require_bool(value, "mipmaps", &context, collector).unwrap_or(false);
        if mipmaps {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: MatCap array must declare `mipmaps: false`"),
            );
        }
        let compression =
            require_str(value, "compression", &context, collector).unwrap_or_default();
        if compression != "none" {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: MatCap array must declare `compression: \"none\"`"),
            );
        }
        arrays.push(GoldenMatcapArrayEntry {
            id,
            layers,
            width,
            height,
            color_space,
            sampler,
            mipmaps,
            compression,
        });
    }
    arrays
}

fn parse_meshes(root: &JsonValue, collector: &mut Collector) -> Vec<GoldenMeshEntry> {
    let mut meshes = Vec::new();
    let values = require_array(root, "meshes", "manifest", collector);
    for (index, value) in values.iter().enumerate() {
        let context = format!("meshes[{index}]");
        let Some(entries) = require_obj(value, &context, collector) else {
            continue;
        };
        check_unknown_keys(
            entries,
            &["id", "path", "attributes", "primitives", "features"],
            &context,
            collector,
        );
        let Some(id) = require_str(value, "id", &context, collector) else {
            continue;
        };
        let path = require_str(value, "path", &context, collector).unwrap_or_default();
        validate_relative_path(&path, &context, collector);
        let attributes = require_string_array(value, "attributes", &context, collector);
        if !attributes
            .iter()
            .any(|attribute| attribute == SMOOTH_NORMAL_ATTRIBUTE)
        {
            collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("{context}: mesh attributes must include `{SMOOTH_NORMAL_ATTRIBUTE}`"),
            );
        }
        let primitives = require_string_array(value, "primitives", &context, collector);
        let features = require_string_array(value, "features", &context, collector);
        for feature in &features {
            if !matches!(feature.as_str(), "skin" | "morph") {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("{context}: invalid mesh feature `{feature}`"),
                );
            }
        }
        meshes.push(GoldenMeshEntry {
            id,
            path,
            attributes,
            primitives,
            features,
        });
    }
    meshes
}

fn parse_material(
    value: &JsonValue,
    index: usize,
    texture_ids: &std::collections::HashMap<&str, &GoldenTextureEntry>,
    array_ids: &std::collections::HashMap<&str, &GoldenMatcapArrayEntry>,
    collector: &mut Collector,
) -> Option<GoldenMaterialEntry> {
    let context = format!("materials[{index}]");
    let entries = require_obj(value, &context, collector)?;
    check_unknown_keys(
        entries,
        &["id", "source_material", "preset", "slots", "config"],
        &context,
        collector,
    );
    let id = require_str(value, "id", &context, collector)?;
    let source_material = require_str(value, "source_material", &context, collector)?;
    let mut local = collector.with_material(&id);

    let preset = match value.get("preset") {
        Some(JsonValue::Str(text)) => match AnimePreset::parse(text) {
            Some(preset) => preset,
            None => {
                local.push(
                    AssetDiagnosticCode::UnknownPreset,
                    None,
                    format!("unknown preset `{text}`; expected `GenshinClassic` or `ZzzHybridPbr`"),
                );
                AnimePreset::default()
            }
        },
        Some(_) => {
            local.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "material field `preset` must be a string",
            );
            AnimePreset::default()
        }
        None => {
            local.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "material missing required field `preset`",
            );
            AnimePreset::default()
        }
    };

    let slots = parse_material_slots(value, &context, &mut local);

    let config = match value.get("config") {
        Some(config_value) => {
            let (config, diagnostics) = parse_material_config_with_diagnostics(
                config_value,
                preset,
                &local.asset,
                Some(&id),
                true,
            );
            local.extend(diagnostics);
            config
        }
        None => {
            local.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "material missing required field `config`",
            );
            AnimeMaterialConfig::default()
        }
    };

    validate_material_slots(
        &id,
        preset,
        &config,
        &slots,
        texture_ids,
        array_ids,
        &mut local,
    );

    collector.extend(local.finish());
    Some(GoldenMaterialEntry {
        id,
        source_material,
        preset,
        slots,
        config,
    })
}

fn parse_material_slots(
    material_value: &JsonValue,
    context: &str,
    collector: &mut Collector,
) -> GoldenMaterialSlots {
    let slot_context = format!("{context}.slots");
    let Some(slots_value) = material_value.get("slots") else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("{context}: missing required field `slots`"),
        );
        return GoldenMaterialSlots::default();
    };
    let Some(entries) = require_obj(slots_value, &slot_context, collector) else {
        return GoldenMaterialSlots::default();
    };
    check_unknown_keys(entries, &MATERIAL_SLOT_KEYS, &slot_context, collector);

    let read_slot = |key: &str, collector: &mut Collector| -> Option<String> {
        match slots_value.get(key) {
            None => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("{slot_context}: missing required slot key `{key}`"),
                );
                None
            }
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(text)) => Some(text.clone()),
            Some(_) => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("{slot_context}: slot `{key}` must be a string or null"),
                );
                None
            }
        }
    };

    GoldenMaterialSlots {
        base_color: read_slot("base_color", collector),
        normal: read_slot("normal", collector),
        packed_map_a: read_slot("packed_map_a", collector),
        packed_map_b: read_slot("packed_map_b", collector),
        ramp_lut: read_slot("ramp_lut", collector),
        matcap_array: read_slot("matcap_array", collector),
    }
}

fn validate_material_slots(
    material_id: &str,
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    slots: &GoldenMaterialSlots,
    texture_ids: &std::collections::HashMap<&str, &GoldenTextureEntry>,
    array_ids: &std::collections::HashMap<&str, &GoldenMatcapArrayEntry>,
    collector: &mut Collector,
) {
    let mut check_texture_slot = |slot: AnimeTextureSlot, required: bool| match slots.get(slot) {
        Some(id) => {
            if !texture_ids.contains_key(id) {
                collector.push(
                    AssetDiagnosticCode::MissingSlot,
                    Some(slot),
                    format!(
                        "material `{material_id}` slot `{}` references missing texture `{id}`",
                        slot.as_str()
                    ),
                );
            }
        }
        None if required => {
            collector.push(
                AssetDiagnosticCode::MissingSlot,
                Some(slot),
                format!(
                    "material `{material_id}` (`{}` / `{}`) requires slot `{}`",
                    preset.as_str(),
                    config.material_kind.as_str(),
                    slot.as_str()
                ),
            );
        }
        None => {}
    };

    check_texture_slot(AnimeTextureSlot::BaseColor, true);
    check_texture_slot(
        AnimeTextureSlot::Normal,
        preset == AnimePreset::ZzzHybridPbr,
    );
    check_texture_slot(AnimeTextureSlot::PackedMapA, true);

    let role = config.resolved_packed_map_b_role(preset);
    let role_compatible = config.has_compatible_packed_map_b_role(preset);
    // `packed_map_b` is required whenever the resolved role is not Unused.
    let packed_b_required = role_compatible && role != PackedMapBRole::Unused;
    check_texture_slot(AnimeTextureSlot::PackedMapB, packed_b_required);
    check_texture_slot(AnimeTextureSlot::RampLut, true);

    match slots.matcap_array.as_deref() {
        Some(id) => {
            if preset == AnimePreset::GenshinClassic {
                collector.push(
                    AssetDiagnosticCode::UnsupportedSlotRole,
                    Some(AnimeTextureSlot::MatcapArray),
                    format!(
                        "material `{material_id}` uses GenshinClassic but binds `matcap_array` (HAS_MATCAP_ARRAY must be false)"
                    ),
                );
            }
            if !array_ids.contains_key(id) {
                collector.push(
                    AssetDiagnosticCode::MissingSlot,
                    Some(AnimeTextureSlot::MatcapArray),
                    format!(
                        "material `{material_id}` slot `matcap_array` references missing MatCap array `{id}`"
                    ),
                );
            }
        }
        None => {
            let required = preset == AnimePreset::ZzzHybridPbr
                && config.material_kind != AnimeMaterialKind::Face
                && config.matcap_layers > 0;
            if required {
                collector.push(
                    AssetDiagnosticCode::MissingSlot,
                    Some(AnimeTextureSlot::MatcapArray),
                    format!(
                        "material `{material_id}` (`ZzzHybridPbr` / `{}`) requires `matcap_array` while MatCap is enabled",
                        config.material_kind.as_str()
                    ),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Material config parsing (shared with glTF extras)
// ---------------------------------------------------------------------------

/// Parse an `AnimeMaterialConfig` JSON object and report diagnostics.
///
/// When `require_all` is true every field must be present (manifest mode);
/// otherwise omitted fields fall back to [`AnimeMaterialConfig::default`]
/// (glTF `extras.hoyo_npr` mode). Unknown fields and invalid enum strings
/// always produce `InvalidConfig`; preset-dependent constraints go through
/// [`validate_material_config`] (`UnsupportedSlotRole`, `InvalidConfig`).
pub fn parse_material_config_with_diagnostics(
    value: &JsonValue,
    preset: AnimePreset,
    asset: &str,
    material: Option<&str>,
    require_all: bool,
) -> (AnimeMaterialConfig, Vec<AssetDiagnostic>) {
    let mut collector = Collector::new(asset, material);
    let config = parse_material_config_inner(value, preset, require_all, &mut collector);
    collector.extend(validate_material_config(preset, &config, asset, material));
    (config, collector.finish())
}

/// Strict variant of [`parse_material_config_with_diagnostics`] returning
/// `Err` when any diagnostic is produced.
pub fn parse_material_config(
    value: &JsonValue,
    preset: AnimePreset,
    asset: &str,
    material: Option<&str>,
    require_all: bool,
) -> Result<AnimeMaterialConfig, Vec<AssetDiagnostic>> {
    let (config, diagnostics) =
        parse_material_config_with_diagnostics(value, preset, asset, material, require_all);
    if diagnostics.is_empty() {
        Ok(config)
    } else {
        Err(diagnostics)
    }
}

fn parse_material_config_inner(
    value: &JsonValue,
    _preset: AnimePreset,
    require_all: bool,
    collector: &mut Collector,
) -> AnimeMaterialConfig {
    let mut config = AnimeMaterialConfig::default();
    let Some(entries) = value.as_obj() else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            "material `config` must be a JSON object",
        );
        return config;
    };

    check_unknown_keys(entries, &MATERIAL_CONFIG_FIELDS, "config", collector);

    // Swizzles.
    for (field, target) in [
        ("swizzle_packed_map_a", 0usize),
        ("swizzle_packed_map_b", 1usize),
    ] {
        let parsed = match value.get(field) {
            Some(swizzle_value) => parse_swizzle(swizzle_value, field, collector),
            None if require_all => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: missing required field `{field}`"),
                );
                None
            }
            None => None,
        };
        if let Some(swizzle) = parsed {
            if target == 0 {
                config.swizzle_packed_map_a = swizzle;
            } else {
                config.swizzle_packed_map_b = swizzle;
            }
        }
    }

    // Enum strings.
    for (field, kind) in [("packed_map_b_role", 0usize), ("material_kind", 1usize)] {
        match value.get(field) {
            Some(JsonValue::Str(text)) => {
                if kind == 0 {
                    match PackedMapBRole::parse(text) {
                        Some(role) => config.packed_map_b_role = role,
                        None => collector.push(
                            AssetDiagnosticCode::InvalidConfig,
                            None,
                            format!("config: invalid `packed_map_b_role` `{text}`"),
                        ),
                    }
                } else {
                    match AnimeMaterialKind::parse(text) {
                        Some(material_kind) => config.material_kind = material_kind,
                        None => collector.push(
                            AssetDiagnosticCode::InvalidConfig,
                            None,
                            format!("config: invalid `material_kind` `{text}`"),
                        ),
                    }
                }
            }
            Some(_) => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("config: field `{field}` must be a string"),
            ),
            None if require_all => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("config: missing required field `{field}`"),
            ),
            None => {}
        }
    }

    // RGB arrays.
    for (field, target) in [("specular_color", 0usize), ("matcap_tint", 1usize)] {
        let rgb = match value.get(field) {
            Some(rgb_value) => parse_rgb3(rgb_value, field, collector),
            None if require_all => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: missing required field `{field}`"),
                );
                None
            }
            None => None,
        };
        if let Some(rgb) = rgb {
            if target == 0 {
                config.specular_color = rgb;
            } else {
                config.matcap_tint = rgb;
            }
        }
    }

    // Scalar f32 fields.
    for (field, target) in [
        ("specular_intensity", 0usize),
        ("ramp_shadow_range", 1usize),
    ] {
        match value.get(field) {
            Some(token) => match token.as_f64() {
                Some(number) if number.is_finite() && (number as f32).is_finite() => {
                    let parsed = number as f32;
                    if target == 0 {
                        config.specular_intensity = parsed;
                    } else {
                        config.ramp_shadow_range = parsed;
                    }
                }
                _ => collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: field `{field}` must be a finite number"),
                ),
            },
            None if require_all => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("config: missing required field `{field}`"),
            ),
            None => {}
        }
    }

    // matcap_layers.
    match value.get("matcap_layers") {
        Some(token) => match token.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(layers) => config.matcap_layers = layers,
            None => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "config: field `matcap_layers` must be a non-negative integer",
            ),
        },
        None if require_all => collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            "config: missing required field `matcap_layers`",
        ),
        None => {}
    }

    // Optional hair_shininess (default 16.0). Omitted in frozen v1 manifests.
    if let Some(token) = value.get("hair_shininess") {
        match token.as_f64() {
            Some(number) if number.is_finite() && (number as f32).is_finite() => {
                config.hair_shininess = number as f32;
            }
            _ => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "config: field `hair_shininess` must be a finite number",
            ),
        }
    }

    // Optional Face day/night shadow tints (Linear RGB, or null/absent = None).
    for (field, target) in [
        ("face_shadow_day_tint", 0usize),
        ("face_shadow_night_tint", 1usize),
    ] {
        let Some(token) = value.get(field) else {
            continue;
        };
        let parsed = match token {
            JsonValue::Null => None,
            other => parse_rgb3(other, field, collector),
        };
        if let Some(rgb) = parsed {
            if target == 0 {
                config.face_shadow_day_tint = Some(rgb);
            } else {
                config.face_shadow_night_tint = Some(rgb);
            }
        }
    }

    // Optional alpha_mode / alpha_multiplier / alpha_cutoff.
    if let Some(token) = value.get("alpha_multiplier") {
        match token.as_f64() {
            Some(number) if number.is_finite() && (number as f32).is_finite() => {
                config.alpha_multiplier = number as f32;
            }
            _ => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "config: field `alpha_multiplier` must be a finite number",
            ),
        }
    }
    let mut alpha_cutoff = AnimeAlphaMode::DEFAULT_CUTOFF;
    if let Some(token) = value.get("alpha_cutoff") {
        match token.as_f64() {
            Some(number) if number.is_finite() && (number as f32).is_finite() => {
                alpha_cutoff = number as f32;
            }
            _ => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "config: field `alpha_cutoff` must be a finite number",
            ),
        }
    }
    if let Some(token) = value.get("alpha_mode") {
        match token.as_str() {
            Some("Opaque") => config.alpha_mode = AnimeAlphaMode::Opaque,
            Some("Blend") => config.alpha_mode = AnimeAlphaMode::Blend,
            Some("Mask") => config.alpha_mode = AnimeAlphaMode::Mask(alpha_cutoff),
            Some(other) => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                format!("config: invalid `alpha_mode` `{other}`"),
            ),
            None => collector.push(
                AssetDiagnosticCode::InvalidConfig,
                None,
                "config: field `alpha_mode` must be a string",
            ),
        }
    }

    config
}

fn parse_swizzle(
    value: &JsonValue,
    field: &str,
    collector: &mut Collector,
) -> Option<ChannelSwizzle> {
    let Some(entries) = value.as_obj() else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("config: `{field}` must be a JSON object"),
        );
        return None;
    };
    check_unknown_keys(entries, &["r", "g", "b", "a"], field, collector);
    let mut channels = [
        SwizzleChannel::R,
        SwizzleChannel::G,
        SwizzleChannel::B,
        SwizzleChannel::A,
    ];
    let mut valid = true;
    for (index, key) in ["r", "g", "b", "a"].iter().enumerate() {
        match value.get(key) {
            Some(JsonValue::Str(text)) => match SwizzleChannel::parse(text) {
                Some(channel) => channels[index] = channel,
                None => {
                    valid = false;
                    collector.push(
                        AssetDiagnosticCode::InvalidConfig,
                        None,
                        format!("config: `{field}.{key}` has invalid swizzle channel `{text}`"),
                    );
                }
            },
            Some(_) => {
                valid = false;
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: `{field}.{key}` must be a string"),
                );
            }
            None => {
                valid = false;
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: `{field}` missing required channel `{key}`"),
                );
            }
        }
    }
    if valid {
        Some(ChannelSwizzle::new(
            channels[0],
            channels[1],
            channels[2],
            channels[3],
        ))
    } else {
        None
    }
}

fn parse_rgb3(value: &JsonValue, field: &str, collector: &mut Collector) -> Option<[f32; 3]> {
    let Some(items) = value.as_arr() else {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!("config: `{field}` must be an array of 3 numbers"),
        );
        return None;
    };
    if items.len() != 3 {
        collector.push(
            AssetDiagnosticCode::InvalidConfig,
            None,
            format!(
                "config: `{field}` must have exactly 3 components, got {}",
                items.len()
            ),
        );
        return None;
    }
    let mut out = [0.0f32; 3];
    for (index, item) in items.iter().enumerate() {
        match item.as_f64() {
            Some(number) if number.is_finite() && (number as f32).is_finite() => {
                out[index] = number as f32;
            }
            _ => {
                collector.push(
                    AssetDiagnosticCode::InvalidConfig,
                    None,
                    format!("config: `{field}[{index}]` must be a finite number"),
                );
                return None;
            }
        }
    }
    Some(out)
}

fn is_lower_hex_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_parser_round_trips_scalars_and_order() {
        let value = parse_json(r#"{"b":[1,2.5,true,null],"a":"x\n\"y\""}"#).unwrap();
        let entries = value.as_obj().unwrap();
        assert_eq!(entries[0].0, "b");
        assert_eq!(entries[0].1.as_arr().unwrap().len(), 4);
        assert_eq!(entries[1].1.as_str(), Some("x\n\"y\""));
        assert!(parse_json("{").is_err());
    }

    #[test]
    fn config_parser_defaults_and_rejects_unknown_fields() {
        let (config, diagnostics) = parse_material_config_with_diagnostics(
            &parse_json("{}").unwrap(),
            AnimePreset::GenshinClassic,
            "memory",
            Some("body"),
            false,
        );
        assert!(diagnostics.is_empty());
        assert_eq!(config, AnimeMaterialConfig::default());

        let (_, diagnostics) = parse_material_config_with_diagnostics(
            &parse_json(r#"{"bogus": 1}"#).unwrap(),
            AnimePreset::GenshinClassic,
            "memory",
            Some("body"),
            false,
        );
        assert!(
            diagnostics
                .iter()
                .any(|diag| diag.code == AssetDiagnosticCode::InvalidConfig)
        );
    }

    #[test]
    fn config_parser_supports_optional_hair_shininess_and_face_tints() {
        let (config, diagnostics) = parse_material_config_with_diagnostics(
            &parse_json(
                r#"{"hair_shininess":5.4,"face_shadow_day_tint":[0.9765,0.8027,0.8027],"face_shadow_night_tint":[0.9118,0.7844,0.7844]}"#,
            )
            .unwrap(),
            AnimePreset::GenshinClassic,
            "memory",
            Some("face"),
            false,
        );
        assert!(diagnostics.is_empty(), "diagnostics: {diagnostics:?}");
        assert_eq!(config.hair_shininess, 5.4);
        assert_eq!(config.face_shadow_day_tint, Some([0.9765, 0.8027, 0.8027]));
        assert_eq!(
            config.face_shadow_night_tint,
            Some([0.9118, 0.7844, 0.7844])
        );

        let (config, diagnostics) = parse_material_config_with_diagnostics(
            &parse_json(r#"{"face_shadow_day_tint":null}"#).unwrap(),
            AnimePreset::GenshinClassic,
            "memory",
            Some("face"),
            false,
        );
        assert!(diagnostics.is_empty(), "diagnostics: {diagnostics:?}");
        assert_eq!(config.face_shadow_day_tint, None);
        assert_eq!(config.hair_shininess, 16.0);

        let (_, diagnostics) = parse_material_config_with_diagnostics(
            &parse_json(r#"{"hair_shininess":"wide"}"#).unwrap(),
            AnimePreset::GenshinClassic,
            "memory",
            Some("body"),
            false,
        );
        assert!(
            diagnostics
                .iter()
                .any(|diag| diag.code == AssetDiagnosticCode::InvalidConfig)
        );
    }
}
