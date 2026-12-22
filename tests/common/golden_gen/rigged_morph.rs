//! Deterministic glTF 2.0 rigged + morph-target fixture generator
//! (`meshes/rigged_morph.gltf` + `meshes/rigged_morph.bin`, FND-05).
//!
//! The asset extends the static golden character contract with:
//! - a two-joint skin (`Root`, `Head`; `Head` carries `AnimeHeadBoneTag`)
//!   with explicit `JOINTS_0` / `WEIGHTS_0` (weights sum to 1) and
//!   `inverseBindMatrices`;
//! - one `puff` morph target on the `face` primitive that expands the face
//!   around its center;
//! - `body`, `face`, `eyes`, `hair` primitives, all with the full attribute
//!   set including the octahedral-encoded `_SMOOTH_NORMAL` (`z = 0`, `w = 1`);
//! - node `extras.skein` markers (`AnimeOutline`, `AnimeEyebrowOverlay`,
//!   `AnimeHairPart`, `AnimeHeadBoneTag`).
//!
//! Every bufferView is 4-byte aligned, the JSON uses fixed key order and
//! 2-space indentation with a trailing LF, and all values are derived from
//! deterministic formulas only.

use super::gltf::{self, GENERATOR_NAME, GltfAsset};
use super::json::Json;

pub const RIGGED_ATTRIBUTES: [&str; 8] = [
    "POSITION",
    "NORMAL",
    "TANGENT",
    "TEXCOORD_0",
    "COLOR_0",
    "_SMOOTH_NORMAL",
    "JOINTS_0",
    "WEIGHTS_0",
];

pub const RIGGED_PRIMITIVES: [&str; 4] = ["body", "face", "eyes", "hair"];
pub const MORPH_TARGET_NAME: &str = "puff";
pub const HEAD_PIVOT_Y: f32 = 1.75;
pub const VERTICES_PER_PRIMITIVE: usize = 9;
pub const INDICES_PER_PRIMITIVE: usize = 24;

#[derive(Clone, Copy)]
enum WeightMode {
    RootOnly,
    BlendByRow,
    HeadOnly,
}

#[derive(Clone, Copy)]
struct RiggedPartDef {
    node_name: &'static str,
    /// Material name, mesh name and manifest primitive name.
    name: &'static str,
    material_kind: &'static str,
    genshin_packed_map_b_role: &'static str,
    x0: f32,
    y0: f32,
    z0: f32,
    width: f32,
    height: f32,
    weights: WeightMode,
    has_puff_morph: bool,
}

const PARTS: [RiggedPartDef; 4] = [
    RiggedPartDef {
        node_name: "Body",
        name: "body",
        material_kind: "Body",
        genshin_packed_map_b_role: "Unused",
        x0: -1.0,
        y0: 0.0,
        z0: 0.0,
        width: 2.0,
        height: 1.0,
        weights: WeightMode::RootOnly,
        has_puff_morph: false,
    },
    RiggedPartDef {
        node_name: "Face",
        name: "face",
        material_kind: "Face",
        genshin_packed_map_b_role: "FaceSdf",
        x0: -0.3125,
        y0: 1.25,
        z0: 0.0625,
        width: 0.625,
        height: 0.5,
        weights: WeightMode::BlendByRow,
        has_puff_morph: true,
    },
    RiggedPartDef {
        node_name: "Eyes",
        name: "eyes",
        material_kind: "Face",
        genshin_packed_map_b_role: "FaceSdf",
        x0: -0.15,
        y0: 1.43,
        z0: 0.25,
        width: 0.3,
        height: 0.12,
        weights: WeightMode::HeadOnly,
        has_puff_morph: false,
    },
    RiggedPartDef {
        node_name: "Hair",
        name: "hair",
        material_kind: "Hair",
        genshin_packed_map_b_role: "HairSpec",
        x0: -0.375,
        y0: 1.75,
        z0: 0.125,
        width: 0.75,
        height: 0.3125,
        weights: WeightMode::HeadOnly,
        has_puff_morph: false,
    },
];

#[derive(Clone, Copy)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    tangent: [f32; 4],
    uv: [f32; 2],
    color: [f32; 4],
    smooth_normal: [f32; 4],
    joints: [u16; 4],
    weights: [f32; 4],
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
    fn joints_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        for joint in self.joints {
            out.extend_from_slice(&joint.to_le_bytes());
        }
        out
    }
    fn weights_bytes(&self) -> Vec<u8> {
        encode_f32s(&self.weights)
    }
}

fn encode_f32s(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn part_index(name: &str) -> usize {
    RIGGED_PRIMITIVES
        .iter()
        .position(|candidate| *candidate == name)
        .unwrap_or_else(|| panic!("unknown rigged morph primitive `{name}`"))
}

fn joints_and_weights(weights: WeightMode, row: usize) -> ([u16; 4], [f32; 4]) {
    match weights {
        WeightMode::RootOnly => ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        WeightMode::HeadOnly => ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        WeightMode::BlendByRow => {
            // Rows 0..2 use head weights 0.5, 0.75, 1.0 (exact binary fractions);
            // the complementary weight goes to Root so every vertex sums to 1.0.
            let head = 0.5 + 0.25 * row as f32;
            let root = 1.0 - head;
            ([1, 0, 0, 0], [head, root, 0.0, 0.0])
        }
    }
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
            // Same tangent-space smooth-normal field as the static fixture,
            // expressed in the T=+X, B=+Y, N=+Z basis.
            let sx = -0.25 + 0.625 * u;
            let sy = -0.375 + 0.75 * v;
            let sz = 1.0 + 0.125 * part_index as f32;
            let (stored_x, stored_y) = gltf::encode_octahedral(sx, sy, sz);
            let smooth_normal = [stored_x, stored_y, 0.0, 1.0];
            let (joints, weights) = joints_and_weights(part.weights, row);
            vertices.push(Vertex {
                position,
                normal,
                tangent,
                uv,
                color,
                smooth_normal,
                joints,
                weights,
            });
        }
    }
    vertices
}

fn puff_deltas_for(part_index: usize) -> Vec<[f32; 3]> {
    let part = &PARTS[part_index];
    if !part.has_puff_morph {
        return Vec::new();
    }
    let center_x = part.x0 + part.width * 0.5;
    let center_y = part.y0 + part.height * 0.5;
    build_vertices(part_index)
        .into_iter()
        .map(|vertex| {
            [
                0.6 * (vertex.position[0] - center_x),
                0.6 * (vertex.position[1] - center_y),
                0.15,
            ]
        })
        .collect()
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

/// Column-major glTF inverse bind matrices for joints `[Root, Head]`.
pub fn inverse_bind_matrices() -> [[f32; 16]; 2] {
    [
        [
            1.0, 0.0, 0.0, 0.0, // column 0
            0.0, 1.0, 0.0, 0.0, // column 1
            0.0, 0.0, 1.0, 0.0, // column 2
            0.0, 0.0, 0.0, 1.0, // column 3
        ],
        [
            1.0,
            0.0,
            0.0,
            0.0, // column 0
            0.0,
            1.0,
            0.0,
            0.0, // column 1
            0.0,
            0.0,
            1.0,
            0.0, // column 2
            0.0,
            -HEAD_PIVOT_Y,
            0.0,
            1.0, // column 3 (translation)
        ],
    ]
}

/// Smooth normal values written into `_SMOOTH_NORMAL` for one primitive.
pub fn expected_smooth_normals(material_name: &str) -> Vec<[f32; 4]> {
    build_vertices(part_index(material_name))
        .into_iter()
        .map(|vertex| vertex.smooth_normal)
        .collect()
}

/// Joint indices written into `JOINTS_0` for one primitive.
pub fn expected_joints(material_name: &str) -> Vec<[u16; 4]> {
    build_vertices(part_index(material_name))
        .into_iter()
        .map(|vertex| vertex.joints)
        .collect()
}

/// Joint weights written into `WEIGHTS_0` for one primitive.
pub fn expected_weights(material_name: &str) -> Vec<[f32; 4]> {
    build_vertices(part_index(material_name))
        .into_iter()
        .map(|vertex| vertex.weights)
        .collect()
}

/// Position deltas written into the `puff` morph target of the `face` primitive.
pub fn expected_puff_deltas() -> Vec<[f32; 3]> {
    puff_deltas_for(part_index("face"))
}

fn skein_extras(components: Vec<Json>) -> Json {
    Json::obj(vec![("skein", Json::Arr(components))])
}

fn skein_component(type_path: &str, fields: Json) -> Json {
    Json::obj(vec![(type_path, fields)])
}

fn format_f32(value: f32) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    format!("{normalized}")
}

pub fn generate_rigged_morph() -> GltfAsset {
    let mut bin: Vec<u8> = Vec::new();
    let mut views: Vec<Json> = Vec::new();
    let mut accessors: Vec<Json> = Vec::new();

    let mut push_view = |bytes: &[u8], target: Option<u32>| -> i64 {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let offset = bin.len();
        bin.extend_from_slice(bytes);
        let mut fields = vec![
            ("buffer", Json::int(0)),
            ("byteOffset", Json::int(offset as i64)),
            ("byteLength", Json::int(bytes.len() as i64)),
        ];
        if let Some(target) = target {
            fields.push(("target", Json::int(i64::from(target))));
        }
        views.push(Json::obj(fields));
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

    let indices = build_indices();
    let mut meshes = Vec::new();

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
        let position_view = push_view(&position_bytes, Some(34962));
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
        let normal_view = push_view(&normal_bytes, Some(34962));
        let normal_accessor = push_accessor(normal_view, 5126, vertices.len(), "VEC3", None);

        let tangent_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.tangent_bytes())
            .collect();
        let tangent_view = push_view(&tangent_bytes, Some(34962));
        let tangent_accessor = push_accessor(tangent_view, 5126, vertices.len(), "VEC4", None);

        let uv_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.uv_bytes())
            .collect();
        let uv_view = push_view(&uv_bytes, Some(34962));
        let uv_accessor = push_accessor(uv_view, 5126, vertices.len(), "VEC2", None);

        let color_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.color_bytes())
            .collect();
        let color_view = push_view(&color_bytes, Some(34962));
        let color_accessor = push_accessor(color_view, 5126, vertices.len(), "VEC4", None);

        let smooth_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.smooth_bytes())
            .collect();
        let smooth_view = push_view(&smooth_bytes, Some(34962));
        let smooth_accessor = push_accessor(smooth_view, 5126, vertices.len(), "VEC4", None);

        let joints_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.joints_bytes())
            .collect();
        let joints_view = push_view(&joints_bytes, Some(34962));
        let joints_accessor = push_accessor(joints_view, 5123, vertices.len(), "VEC4", None);

        let weights_bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.weights_bytes())
            .collect();
        let weights_view = push_view(&weights_bytes, Some(34962));
        let weights_accessor = push_accessor(weights_view, 5126, vertices.len(), "VEC4", None);

        let attributes = Json::obj(vec![
            ("POSITION", Json::int(position_accessor)),
            ("NORMAL", Json::int(normal_accessor)),
            ("TANGENT", Json::int(tangent_accessor)),
            ("TEXCOORD_0", Json::int(uv_accessor)),
            ("COLOR_0", Json::int(color_accessor)),
            ("_SMOOTH_NORMAL", Json::int(smooth_accessor)),
            ("JOINTS_0", Json::int(joints_accessor)),
            ("WEIGHTS_0", Json::int(weights_accessor)),
        ]);

        let index_bytes: Vec<u8> = indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect();
        let index_view = push_view(&index_bytes, Some(34963));
        let index_accessor = push_accessor(index_view, 5123, indices.len(), "SCALAR", None);

        let mut primitive_fields = vec![
            ("attributes", attributes),
            ("indices", Json::int(index_accessor)),
            ("material", Json::int(part_index as i64)),
            ("mode", Json::int(4)),
        ];

        if part.has_puff_morph {
            let deltas = puff_deltas_for(part_index);
            let mut delta_min = [f32::INFINITY; 3];
            let mut delta_max = [f32::NEG_INFINITY; 3];
            let mut delta_bytes = Vec::with_capacity(deltas.len() * 12);
            for delta in &deltas {
                for axis in 0..3 {
                    delta_min[axis] = delta_min[axis].min(delta[axis]);
                    delta_max[axis] = delta_max[axis].max(delta[axis]);
                    delta_bytes.extend_from_slice(&delta[axis].to_le_bytes());
                }
            }
            let delta_view = push_view(&delta_bytes, Some(34962));
            let delta_accessor = push_accessor(
                delta_view,
                5126,
                deltas.len(),
                "VEC3",
                Some((delta_min, delta_max)),
            );
            primitive_fields.push((
                "targets",
                Json::arr(vec![Json::obj(vec![(
                    "POSITION",
                    Json::int(delta_accessor),
                )])]),
            ));
        }

        let mut mesh_fields = vec![
            ("name", Json::str(part.name)),
            ("primitives", Json::arr(vec![Json::obj(primitive_fields)])),
        ];
        if part.has_puff_morph {
            mesh_fields.push(("weights", Json::arr(vec![Json::num("0.0")])));
            mesh_fields.push((
                "extras",
                Json::obj(vec![(
                    "targetNames",
                    Json::arr(vec![Json::str(MORPH_TARGET_NAME)]),
                )]),
            ));
        }
        meshes.push(Json::obj(mesh_fields));
    }

    let inverse_bind_bytes: Vec<u8> = inverse_bind_matrices()
        .iter()
        .flat_map(|matrix| encode_f32s(matrix))
        .collect();
    let inverse_bind_view = push_view(&inverse_bind_bytes, None);
    let inverse_bind_accessor = push_accessor(inverse_bind_view, 5126, 2, "MAT4", None);

    let mut materials = Vec::new();
    for part in &PARTS {
        let hoyo_npr = Json::obj(vec![
            ("preset", Json::str("GenshinClassic")),
            (
                "config",
                gltf::material_config_json(part.material_kind, part.genshin_packed_map_b_role),
            ),
        ]);
        materials.push(Json::obj(vec![
            ("name", Json::str(part.name)),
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
    let eyebrow_extras = || {
        skein_extras(vec![skein_component(
            "bevy_hoyo_npr::components::AnimeEyebrowOverlay",
            Json::obj(vec![]),
        )])
    };
    let hair_extras = || {
        skein_extras(vec![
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
        ])
    };
    let head_extras = || {
        skein_extras(vec![skein_component(
            "bevy_hoyo_npr::components::AnimeHeadBoneTag",
            Json::obj(vec![]),
        )])
    };

    let nodes = vec![
        Json::obj(vec![
            ("name", Json::str("GoldenRig")),
            ("children", Json::arr((1..=5i64).map(Json::int).collect())),
        ]),
        Json::obj(vec![
            ("name", Json::str("Body")),
            ("mesh", Json::int(0)),
            ("skin", Json::int(0)),
            ("extras", outline_only()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Face")),
            ("mesh", Json::int(1)),
            ("skin", Json::int(0)),
            ("extras", outline_only()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Eyes")),
            ("mesh", Json::int(2)),
            ("skin", Json::int(0)),
            ("extras", eyebrow_extras()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Hair")),
            ("mesh", Json::int(3)),
            ("skin", Json::int(0)),
            ("extras", hair_extras()),
        ]),
        Json::obj(vec![
            ("name", Json::str("Root")),
            ("children", Json::arr(vec![Json::int(6)])),
        ]),
        Json::obj(vec![
            ("name", Json::str("Head")),
            (
                "translation",
                Json::arr(vec![
                    Json::num("0.0"),
                    Json::num(format_f32(HEAD_PIVOT_Y)),
                    Json::num("0.0"),
                ]),
            ),
            ("extras", head_extras()),
        ]),
    ];

    let skins = vec![Json::obj(vec![
        ("name", Json::str("GoldenSkin")),
        ("joints", Json::arr(vec![Json::int(5), Json::int(6)])),
        ("inverseBindMatrices", Json::int(inverse_bind_accessor)),
        ("skeleton", Json::int(5)),
    ])];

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
            Json::arr(vec![Json::obj(vec![
                ("name", Json::str("GoldenRig")),
                ("nodes", Json::arr(vec![Json::int(0)])),
            ])]),
        ),
        ("nodes", Json::Arr(nodes)),
        ("meshes", Json::Arr(meshes)),
        ("materials", Json::Arr(materials)),
        ("skins", Json::Arr(skins)),
        ("accessors", Json::Arr(accessors)),
        ("bufferViews", Json::Arr(views)),
        (
            "buffers",
            Json::arr(vec![Json::obj(vec![
                ("uri", Json::str("rigged_morph.bin")),
                ("byteLength", Json::int(bin.len() as i64)),
            ])]),
        ),
    ]);

    let mut gltf = root.to_pretty().into_bytes();
    gltf.push(b'\n');
    GltfAsset { gltf, bin }
}
