//! Deterministic glTF 2.0 static character fixture generator (`meshes/character.gltf`
//! + `meshes/character.bin`).
//!
//! Every primitive is a 3x3 planar quad grid (9 vertices, 24 unsigned-short
//! indices) with `POSITION`, `NORMAL`, `TANGENT`, `TEXCOORD_0`, `COLOR_0` and
//! the custom `_SMOOTH_NORMAL` octahedral-encoded tangent-space smooth normal
//! attribute. All attributes/indices are packed in a fixed order with 4-byte
//! aligned bufferViews.

use super::json::Json;

pub const GENERATOR_NAME: &str = "bevy_hoyo_npr.golden_fixture.v1";

#[derive(Clone, Copy, Debug)]
pub struct PartDef {
    /// Node name in glTF.
    pub node_name: &'static str,
    /// Material / primitive semantic name.
    pub material_name: &'static str,
    /// `material_kind` config value.
    pub material_kind: &'static str,
    /// `packed_map_b_role` config value for the Genshin placeholder extras.
    pub genshin_packed_map_b_role: &'static str,
    pub x0: f32,
    pub y0: f32,
    pub z0: f32,
    pub width: f32,
    pub height: f32,
}

pub const PARTS: [PartDef; 4] = [
    PartDef {
        node_name: "Body",
        material_name: "body",
        material_kind: "Body",
        genshin_packed_map_b_role: "Unused",
        x0: -1.0,
        y0: 0.0,
        z0: 0.0,
        width: 2.0,
        height: 1.0,
    },
    PartDef {
        node_name: "Face",
        material_name: "face",
        material_kind: "Face",
        genshin_packed_map_b_role: "FaceSdf",
        x0: -0.3125,
        y0: 1.25,
        z0: 0.0625,
        width: 0.625,
        height: 0.5,
    },
    PartDef {
        node_name: "Hair",
        material_name: "hair",
        material_kind: "Hair",
        genshin_packed_map_b_role: "HairSpec",
        x0: -0.375,
        y0: 1.875,
        z0: 0.125,
        width: 0.75,
        height: 0.3125,
    },
    PartDef {
        node_name: "Metal",
        material_name: "metal",
        material_kind: "Metal",
        genshin_packed_map_b_role: "MetalMap",
        x0: 0.6875,
        y0: 0.125,
        z0: 0.1875,
        width: 0.25,
        height: 0.75,
    },
];

pub const VERTICES_PER_PRIMITIVE: usize = 9;
pub const INDICES_PER_PRIMITIVE: usize = 24;
pub const REQUIRED_ATTRIBUTES: [&str; 6] = [
    "POSITION",
    "NORMAL",
    "TANGENT",
    "TEXCOORD_0",
    "COLOR_0",
    "_SMOOTH_NORMAL",
];

#[derive(Clone, Debug)]
pub struct GltfAsset {
    pub gltf: Vec<u8>,
    pub bin: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    tangent: [f32; 4],
    uv: [f32; 2],
    color: [f32; 4],
    smooth_normal: [f32; 4],
}

impl Vertex {
    fn position_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.position)
    }
    fn normal_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.normal)
    }
    fn tangent_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.tangent)
    }
    fn uv_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.uv)
    }
    fn color_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.color)
    }
    fn smooth_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.smooth_normal)
    }
}

fn encode_f32s(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Encodes a tangent-space direction into the frozen octahedral `store_xy`
/// range `[0, 1]` (scale-invariant: any non-zero vector is accepted).
pub fn encode_octahedral(nx: f32, ny: f32, nz: f32) -> (f32, f32) {
    let l1 = nx.abs() + ny.abs() + nz.abs();
    assert!(l1 > 0.0, "cannot encode a zero smooth normal");
    let mut px = nx / l1;
    let mut py = ny / l1;
    if nz < 0.0 {
        let sign_x = if px >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if py >= 0.0 { 1.0 } else { -1.0 };
        let old_x = px;
        px = (1.0 - py.abs()) * sign_x;
        py = (1.0 - old_x.abs()) * sign_y;
    }
    (
        (px * 0.5 + 0.5).clamp(0.0, 1.0),
        (py * 0.5 + 0.5).clamp(0.0, 1.0),
    )
}

/// Decodes stored octahedral `[0, 1]` XY into a unit tangent-space normal.
pub fn decode_octahedral(stored_x: f32, stored_y: f32) -> [f32; 3] {
    let p = [stored_x * 2.0 - 1.0, stored_y * 2.0 - 1.0];
    let z = 1.0 - p[0].abs() - p[1].abs();
    let (px, py, pz) = if z < 0.0 {
        (
            (1.0 - p[1].abs()) * if p[0] >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - p[0].abs()) * if p[1] >= 0.0 { 1.0 } else { -1.0 },
            z,
        )
    } else {
        (p[0], p[1], z)
    };
    let len = (px * px + py * py + pz * pz).sqrt();
    [px / len, py / len, pz / len]
}

fn build_vertices(part_index: usize) -> Vec<Vertex> {
    let part = &PARTS[part_index];
    let mut vertices = Vec::with_capacity(VERTICES_PER_PRIMITIVE);
    for row in 0..3 {
        let v = row as f32 * 0.5;
        for col in 0..3 {
            let u = col as f32 * 0.5;
            let position = [part.x0 + part.width * u, part.y0 + part.height * v, part.z0];
            let normal = [0.0, 0.0, 1.0];
            let tangent = [1.0, 0.0, 0.0, 1.0];
            let uv = [u, v];
            let color = [
                0.25 + 0.5 * u + 0.0625 * v,
                0.5 + 0.25 * v,
                0.25 + 0.5 * u,
                0.125 + 0.75 * (1.0 - v) + 0.0625 * u,
            ];
            // Smooth object-space direction expressed directly in the
            // standard tangent basis (N=+Z, T=+X, B=+Y). Varying sx/sy across
            // the grid provides both positive and negative encoded octants;
            // the part-dependent sz keeps every primitive's encoding distinct.
            let sx = -0.25 + 0.625 * u;
            let sy = -0.375 + 0.75 * v;
            let sz = 1.0 + 0.125 * part_index as f32;
            let (stored_x, stored_y) = encode_octahedral(sx, sy, sz);
            let smooth_normal = [stored_x, stored_y, 0.0, 1.0];
            vertices.push(Vertex {
                position,
                normal,
                tangent,
                uv,
                color,
                smooth_normal,
            });
        }
    }
    vertices
}

fn build_indices() -> Vec<u16> {
    let mut indices = Vec::with_capacity(INDICES_PER_PRIMITIVE);
    for row in 0..2u16 {
        for col in 0..2u16 {
            let a = row * 3 + col;
            indices.extend_from_slice(&[a, a + 1, a + 3, a + 1, a + 4, a + 3]);
        }
    }
    indices
}

/// Builds the frozen `hoyo_npr` config JSON object used in manifest materials
/// and glTF material extras. Key order is fixed.
pub fn material_config_json(material_kind: &str, packed_map_b_role: &str) -> Json {
    let identity_swizzle = || {
        Json::obj(vec![
            ("r", Json::str("R")),
            ("g", Json::str("G")),
            ("b", Json::str("B")),
            ("a", Json::str("A")),
        ])
    };
    let vec3_one = || Json::arr(vec![Json::num("1.0"), Json::num("1.0"), Json::num("1.0")]);
    Json::obj(vec![
        ("swizzle_packed_map_a", identity_swizzle()),
        ("swizzle_packed_map_b", identity_swizzle()),
        ("packed_map_b_role", Json::str(packed_map_b_role)),
        ("material_kind", Json::str(material_kind)),
        ("specular_color", vec3_one()),
        ("specular_intensity", Json::num("1.0")),
        ("matcap_tint", vec3_one()),
        ("matcap_layers", Json::int(4)),
        ("ramp_shadow_range", Json::num("0.5")),
    ])
}

fn skein_extras(components: Vec<Json>) -> Json {
    Json::obj(vec![("skein", Json::Arr(components))])
}

fn skein_component(type_path: &str, fields: Json) -> Json {
    Json::obj(vec![(type_path, fields)])
}

pub fn generate_gltf() -> GltfAsset {
    let mut bin: Vec<u8> = Vec::new();
    let mut views: Vec<Json> = Vec::new();
    let mut accessors: Vec<Json> = Vec::new();

    let mut push_view = |bytes: &[u8], target: u32| -> i64 {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let offset = bin.len();
        bin.extend_from_slice(bytes);
        views.push(Json::obj(vec![
            ("buffer", Json::int(0)),
            ("byteOffset", Json::int(offset as i64)),
            ("byteLength", Json::int(bytes.len() as i64)),
            ("target", Json::int(i64::from(target))),
        ]));
        (views.len() - 1) as i64
    };

    let mut push_accessor = |view: i64,
                             component_type: u32,
                             count: usize,
                             ty: &str,
                             min_max: Option<([f32; 3], [f32; 3])>|
     -> i64 {
        let mut fields = vec![
            ("bufferView", Json::int(view)),
            ("componentType", Json::int(i64::from(component_type))),
            ("count", Json::int(count as i64)),
            ("type", Json::str(ty)),
        ];
        if let Some((min, max)) = min_max {
            let to_json =
                |v: [f32; 3]| Json::arr(v.iter().map(|c| Json::num(format_f32(*c))).collect());
            fields.push(("min", to_json(min)));
            fields.push(("max", to_json(max)));
        }
        accessors.push(Json::obj(fields));
        (accessors.len() - 1) as i64
    };

    let mut meshes = Vec::new();
    let indices = build_indices();

    for (part_index, part) in PARTS.iter().enumerate() {
        let vertices = build_vertices(part_index);

        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for vertex in &vertices {
            for axis in 0..3 {
                min[axis] = min[axis].min(vertex.position[axis]);
                max[axis] = max[axis].max(vertex.position[axis]);
            }
        }

        let position_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.position_bytes())
            .collect();
        let position_view = push_view(&position_bytes, 34962);
        let position_accessor = push_accessor(
            position_view,
            5126,
            vertices.len(),
            "VEC3",
            Some((min, max)),
        );

        let normal_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.normal_bytes())
            .collect();
        let normal_view = push_view(&normal_bytes, 34962);
        let normal_accessor = push_accessor(normal_view, 5126, vertices.len(), "VEC3", None);

        let tangent_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.tangent_bytes())
            .collect();
        let tangent_view = push_view(&tangent_bytes, 34962);
        let tangent_accessor = push_accessor(tangent_view, 5126, vertices.len(), "VEC4", None);

        let uv_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.uv_bytes())
            .collect();
        let uv_view = push_view(&uv_bytes, 34962);
        let uv_accessor = push_accessor(uv_view, 5126, vertices.len(), "VEC2", None);

        let color_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.color_bytes())
            .collect();
        let color_view = push_view(&color_bytes, 34962);
        let color_accessor = push_accessor(color_view, 5126, vertices.len(), "VEC4", None);

        let smooth_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.smooth_bytes())
            .collect();
        let smooth_view = push_view(&smooth_bytes, 34962);
        let smooth_accessor = push_accessor(smooth_view, 5126, vertices.len(), "VEC4", None);

        let index_bytes: Vec<u8> = indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect();
        let index_view = push_view(&index_bytes, 34963);
        let index_accessor = push_accessor(index_view, 5123, indices.len(), "SCALAR", None);

        let attributes = Json::obj(vec![
            ("POSITION", Json::int(position_accessor)),
            ("NORMAL", Json::int(normal_accessor)),
            ("TANGENT", Json::int(tangent_accessor)),
            ("TEXCOORD_0", Json::int(uv_accessor)),
            ("COLOR_0", Json::int(color_accessor)),
            ("_SMOOTH_NORMAL", Json::int(smooth_accessor)),
        ]);
        let primitive = Json::obj(vec![
            ("attributes", attributes),
            ("indices", Json::int(index_accessor)),
            ("material", Json::int(part_index as i64)),
            ("mode", Json::int(4)),
        ]);
        meshes.push(Json::obj(vec![
            ("name", Json::str(part.material_name)),
            ("primitives", Json::arr(vec![primitive])),
        ]));
    }

    let mut materials = Vec::new();
    for part in &PARTS {
        let hoyo_npr = Json::obj(vec![
            ("preset", Json::str("GenshinClassic")),
            (
                "config",
                material_config_json(part.material_kind, part.genshin_packed_map_b_role),
            ),
        ]);
        materials.push(Json::obj(vec![
            ("name", Json::str(part.material_name)),
            (
                "pbrMetallicRoughness",
                Json::obj(vec![
                    (
                        "baseColorFactor",
                        Json::arr(vec![
                            Json::num("1.0"),
                            Json::num("1.0"),
                            Json::num("1.0"),
                            Json::num("1.0"),
                        ]),
                    ),
                    ("metallicFactor", Json::num("0.0")),
                    ("roughnessFactor", Json::num("0.5")),
                ]),
            ),
            ("extras", Json::obj(vec![("hoyo_npr", hoyo_npr)])),
        ]));
    }

    let outline_only = || {
        skein_extras(vec![skein_component(
            "bevy_hoyo_npr::components::AnimeOutline",
            Json::obj(vec![]),
        )])
    };
    let hair_extras = skein_extras(vec![
        skein_component("bevy_hoyo_npr::components::AnimeOutline", Json::obj(vec![])),
        skein_component(
            "bevy_hoyo_npr::components::AnimeOutlineSettings",
            Json::obj(vec![
                ("enabled", Json::Bool(true)),
                ("width", Json::num("1.0")),
                ("depth_min", Json::num("0.25")),
                ("depth_max", Json::num("40.0")),
                ("vertex_color_weight", Json::str("Auto")),
                ("z_bias", Json::num("0.0005")),
            ]),
        ),
        skein_component(
            "bevy_hoyo_npr::components::AnimeHairPart",
            Json::obj(vec![]),
        ),
    ]);
    let head_extras = skein_extras(vec![skein_component(
        "bevy_hoyo_npr::components::AnimeHeadBoneTag",
        Json::obj(vec![]),
    )]);

    let nodes = vec![
        Json::obj(vec![
            ("name", Json::str("GoldenCharacter")),
            ("children", Json::arr((1..=5i64).map(Json::int).collect())),
        ]),
        Json::obj(vec![
            ("name", Json::str("Body")),
            ("mesh", Json::int(0)),
            ("extras", outline_only()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Face")),
            ("mesh", Json::int(1)),
            ("extras", outline_only()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Hair")),
            ("mesh", Json::int(2)),
            ("extras", hair_extras),
        ]),
        Json::obj(vec![
            ("name", Json::str("Metal")),
            ("mesh", Json::int(3)),
            ("extras", outline_only()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Head")),
            (
                "translation",
                Json::arr(vec![Json::num("0.0"), Json::num("1.75"), Json::num("0.0")]),
            ),
            ("extras", head_extras),
        ]),
    ];

    let root = Json::obj(vec![
        (
            "asset",
            Json::obj(vec![
                ("version", Json::str("2.0")),
                ("generator", Json::str(GENERATOR_NAME)),
            ]),
        ),
        ("scene", Json::int(0)),
        (
            "scenes",
            Json::arr(vec![Json::obj(vec![(
                "nodes",
                Json::arr(vec![Json::int(0)]),
            )])]),
        ),
        ("nodes", Json::Arr(nodes)),
        ("meshes", Json::Arr(meshes)),
        ("materials", Json::Arr(materials)),
        ("accessors", Json::Arr(accessors)),
        ("bufferViews", Json::Arr(views)),
        (
            "buffers",
            Json::arr(vec![Json::obj(vec![
                ("uri", Json::str("character.bin")),
                ("byteLength", Json::int(bin.len() as i64)),
            ])]),
        ),
    ]);

    let mut gltf = root.to_pretty().into_bytes();
    gltf.push(b'\n');
    GltfAsset { gltf, bin }
}

fn format_f32(value: f32) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    format!("{normalized}")
}
