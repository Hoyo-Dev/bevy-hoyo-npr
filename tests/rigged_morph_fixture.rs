//! FND-05 rigged + morph-target golden fixture validation.
//!
//! The CPU test loads `assets/fixtures/golden/meshes/rigged_morph.gltf` through
//! Bevy's `GltfPlugin` with `_SMOOTH_NORMAL` registered as a custom vertex
//! attribute and verifies values, skin data, morph targets and scene-side
//! components. The GPU test renders the fixture offscreen in a bind pose, a
//! posed `Head` bone and a `puff` morph-weight pose, saving all three PNGs to
//! the git-ignored `tests/output/` directory.

mod common;

use std::time::{Duration, Instant};

use bevy::app::{App, PluginsState, TaskPoolPlugin};
use bevy::asset::{AssetApp, AssetPlugin, AssetServer, Assets, LoadState};
use bevy::camera::visibility::NoFrustumCulling;
use bevy::gltf::{Gltf, GltfMesh, GltfNode, GltfPlugin, GltfSkin};
use bevy::image::ImagePlugin;
use bevy::math::{Mat4, Quat, Vec3};
use bevy::mesh::morph::{MeshMorphWeights, MorphWeights};
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Mesh, Mesh3d, MeshVertexAttribute, VertexAttributeValues, VertexFormat};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::{Camera3d, ChildOf, Color, Entity, Handle, Name, Transform, Visibility, With};
use bevy::world_serialization::WorldAsset;

use common::golden_gen::gltf;
use common::golden_gen::rigged_morph;
use common::offscreen::{
    CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png, offscreen_output_path,
};

const SMOOTH_NORMAL_ATTRIBUTE_ID: u64 = 988_540_410;
const SMOOTH_NORMAL_TOLERANCE: f32 = 1e-5;
const OCTAHEDRAL_UNIT_TOLERANCE: f32 = 1e-4;

fn smooth_normal_attribute() -> MeshVertexAttribute {
    MeshVertexAttribute::new(
        "_SMOOTH_NORMAL",
        SMOOTH_NORMAL_ATTRIBUTE_ID,
        VertexFormat::Float32x4,
    )
}

fn mean_abs_diff(a: &CapturedImage, b: &CapturedImage, region: PixelRegion) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let x_end = region.x as usize + region.width as usize;
    let y_end = region.y as usize + region.height as usize;
    assert!(x_end <= a.width as usize && y_end <= a.height as usize);
    let mut total = 0u64;
    for y in region.y as usize..y_end {
        for x in region.x as usize..x_end {
            let offset = (y * a.width as usize + x) * 4;
            for channel in 0..3 {
                total += u64::from(
                    (i32::from(a.pixels[offset + channel]) - i32::from(b.pixels[offset + channel]))
                        .unsigned_abs(),
                );
            }
        }
    }
    let count = u64::from(region.width) * u64::from(region.height) * 3;
    total as f32 / count as f32
}

#[test]
fn gltf_plugin_loads_rigged_morph_skin_morph_and_custom_smooth_normal() {
    let smooth_attribute = smooth_normal_attribute();
    // gltf-json strips one leading underscore from glTF custom attributes
    // (`_SMOOTH_NORMAL` becomes `Extras("SMOOTH_NORMAL")`), so Bevy looks up
    // the stripped spelling; registering both keeps the glTF-facing name too.
    let gltf_plugin = GltfPlugin::default()
        .add_custom_vertex_attribute("SMOOTH_NORMAL", smooth_attribute)
        .add_custom_vertex_attribute("_SMOOTH_NORMAL", smooth_attribute);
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
    app.init_asset::<Mesh>();
    app.init_asset::<SkinnedMeshInverseBindposes>();
    app.init_asset::<StandardMaterial>();
    app.init_asset::<WorldAsset>();
    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();

    let handle: Handle<Gltf> = app
        .world()
        .resource::<AssetServer>()
        .load("fixtures/golden/meshes/rigged_morph.gltf");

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
                panic!("Bevy GltfPlugin failed to parse rigged_morph.gltf: {err}")
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        loaded,
        "timed out waiting for Bevy GltfPlugin to load rigged_morph.gltf"
    );

    let part_names = rigged_morph::RIGGED_PRIMITIVES;
    let (
        named_node_handles,
        named_mesh_handles,
        skin_handle,
        inverse_bindposes_handle,
        scene_handle,
    ) = {
        let gltfs = app.world().resource::<Assets<Gltf>>();
        let gltf = gltfs.get(&handle).expect("Gltf asset should be present");
        assert_eq!(gltf.meshes.len(), 4, "GltfPlugin should find 4 meshes");
        assert_eq!(
            gltf.materials.len(),
            4,
            "GltfPlugin should find 4 materials"
        );
        assert_eq!(gltf.skins.len(), 1, "GltfPlugin should find 1 skin");
        assert_eq!(gltf.nodes.len(), 7, "GltfPlugin should find 7 nodes");
        for name in ["GoldenRig", "Body", "Face", "Eyes", "Hair", "Root", "Head"] {
            assert!(
                gltf.named_nodes.contains_key(name),
                "GltfPlugin should expose named node {name}"
            );
        }
        for name in part_names {
            assert!(
                gltf.named_meshes.contains_key(name),
                "GltfPlugin should expose named mesh {name}"
            );
            assert!(
                gltf.named_materials.contains_key(name),
                "GltfPlugin should expose named material {name}"
            );
        }
        let mut nodes = std::collections::HashMap::new();
        for name in ["Body", "Face", "Eyes", "Hair", "Root", "Head"] {
            nodes.insert(name.to_string(), gltf.named_nodes[name].clone());
        }
        let mut meshes = std::collections::HashMap::new();
        for name in part_names {
            meshes.insert(name.to_string(), gltf.named_meshes[name].clone());
        }
        let skin_handle = gltf.skins[0].clone();
        let inverse_bindposes_handle = {
            let gltf_skins = app.world().resource::<Assets<GltfSkin>>();
            let skin = gltf_skins
                .get(&skin_handle)
                .expect("GltfSkin asset should be loaded");
            assert_eq!(skin.joints.len(), 2, "rigged fixture has a 2-bone skin");
            skin.inverse_bind_matrices.clone()
        };
        let scene_handle = gltf
            .default_scene
            .clone()
            .expect("rigged_morph.gltf must define a default scene");
        (
            nodes,
            meshes,
            skin_handle,
            inverse_bindposes_handle,
            scene_handle,
        )
    };

    // Node extras.skein markers survive glTF loading.
    {
        let gltf_nodes = app.world().resource::<Assets<GltfNode>>();
        let extras_contains = |name: &str, needle: &str| {
            let node = gltf_nodes
                .get(&named_node_handles[name])
                .unwrap_or_else(|| panic!("missing GltfNode asset for {name}"));
            node.extras
                .as_ref()
                .is_some_and(|extras| extras.value.contains(needle))
        };
        assert!(extras_contains(
            "Body",
            "bevy_hoyo_npr::components::AnimeOutline"
        ));
        assert!(extras_contains(
            "Face",
            "bevy_hoyo_npr::components::AnimeOutline"
        ));
        assert!(extras_contains(
            "Eyes",
            "bevy_hoyo_npr::components::AnimeEyebrowOverlay"
        ));
        assert!(extras_contains(
            "Hair",
            "bevy_hoyo_npr::components::AnimeHairPart"
        ));
        assert!(extras_contains(
            "Head",
            "bevy_hoyo_npr::components::AnimeHeadBoneTag"
        ));
        let head_node = gltf_nodes
            .get(&named_node_handles["Head"])
            .expect("Head node asset");
        assert!(
            (head_node.transform.translation.y - rigged_morph::HEAD_PIVOT_Y).abs() <= 1e-5,
            "Head bone must sit at the frozen pivot height"
        );
    }

    // Skin joints and inverse bind matrices are present and match the fixture.
    {
        let gltf_nodes = app.world().resource::<Assets<GltfNode>>();
        let gltf_skins = app.world().resource::<Assets<GltfSkin>>();
        let skin = gltf_skins
            .get(&skin_handle)
            .expect("GltfSkin asset should be loaded");
        let joint_names: Vec<&str> = skin
            .joints
            .iter()
            .map(|joint| {
                gltf_nodes
                    .get(joint)
                    .expect("joint GltfNode asset")
                    .name
                    .as_str()
            })
            .collect();
        assert_eq!(joint_names, vec!["Root", "Head"]);
    }
    let ibm_asset = {
        let inverse_bindposes = app
            .world()
            .resource::<Assets<SkinnedMeshInverseBindposes>>();
        inverse_bindposes
            .get(&inverse_bindposes_handle)
            .expect("SkinnedMeshInverseBindposes asset should be loaded")
    };
    assert_eq!(ibm_asset.len(), 2);
    let identity_columns = Mat4::IDENTITY.to_cols_array();
    let expected_head_inverse = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.75, 0.0, 1.0,
    ];
    let root_columns = ibm_asset[0].to_cols_array();
    let head_columns = ibm_asset[1].to_cols_array();
    for (index, expected) in identity_columns.iter().enumerate() {
        assert!((root_columns[index] - expected).abs() <= 1e-5);
    }
    for (index, expected) in expected_head_inverse.iter().enumerate() {
        assert!((head_columns[index] - expected).abs() <= 1e-5);
    }

    // Mesh attributes, custom `_SMOOTH_NORMAL`, skin weights and morph data.
    {
        let gltf_meshes = app.world().resource::<Assets<GltfMesh>>();
        let meshes = app.world().resource::<Assets<Mesh>>();
        for part_name in part_names {
            let gltf_mesh = gltf_meshes
                .get(&named_mesh_handles[part_name])
                .unwrap_or_else(|| panic!("missing GltfMesh asset for {part_name}"));
            assert_eq!(gltf_mesh.primitives.len(), 1);
            let mesh = meshes
                .get(&gltf_mesh.primitives[0].mesh)
                .unwrap_or_else(|| panic!("missing Mesh asset for {part_name}"));

            for attribute in [
                Mesh::ATTRIBUTE_POSITION,
                Mesh::ATTRIBUTE_NORMAL,
                Mesh::ATTRIBUTE_TANGENT,
                Mesh::ATTRIBUTE_UV_0,
                Mesh::ATTRIBUTE_COLOR,
                Mesh::ATTRIBUTE_JOINT_INDEX,
                Mesh::ATTRIBUTE_JOINT_WEIGHT,
                smooth_attribute,
            ] {
                assert!(
                    mesh.contains_attribute(attribute),
                    "{part_name}: loaded mesh is missing {}",
                    attribute.name
                );
            }

            let loaded_smooth = mesh
                .attribute(smooth_attribute)
                .unwrap_or_else(|| panic!("{part_name}: _SMOOTH_NORMAL attribute missing"));
            let VertexAttributeValues::Float32x4(smooth_values) = loaded_smooth else {
                panic!("{part_name}: _SMOOTH_NORMAL must load as Float32x4");
            };
            let expected_smooth = rigged_morph::expected_smooth_normals(part_name);
            assert_eq!(
                smooth_values.len(),
                expected_smooth.len(),
                "{part_name}: _SMOOTH_NORMAL vertex count"
            );
            for (vertex, expected) in expected_smooth.iter().enumerate() {
                let actual = smooth_values[vertex];
                for (component, expected_value) in expected.iter().enumerate() {
                    assert!(
                        (actual[component] - expected_value).abs() <= SMOOTH_NORMAL_TOLERANCE,
                        "{part_name} vertex {vertex}: _SMOOTH_NORMAL[{component}] = {}, expected {expected_value}",
                        actual[component]
                    );
                }
                assert!(
                    (actual[2] - 0.0).abs() <= SMOOTH_NORMAL_TOLERANCE,
                    "{part_name}: _SMOOTH_NORMAL.z must be 0.0"
                );
                assert!(
                    (actual[3] - 1.0).abs() <= SMOOTH_NORMAL_TOLERANCE,
                    "{part_name}: _SMOOTH_NORMAL.w must be 1.0"
                );
                assert!((0.0..=1.0).contains(&actual[0]));
                assert!((0.0..=1.0).contains(&actual[1]));
                let decoded = gltf::decode_octahedral(actual[0], actual[1]);
                let decoded_len =
                    (decoded[0] * decoded[0] + decoded[1] * decoded[1] + decoded[2] * decoded[2])
                        .sqrt();
                assert!(
                    (decoded_len - 1.0).abs() <= OCTAHEDRAL_UNIT_TOLERANCE,
                    "{part_name} vertex {vertex}: decoded smooth normal length {decoded_len} must be 1"
                );
            }

            let loaded_joints = mesh
                .attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
                .unwrap_or_else(|| panic!("{part_name}: JOINTS_0 attribute missing"));
            let VertexAttributeValues::Uint16x4(joint_values) = loaded_joints else {
                panic!("{part_name}: JOINTS_0 must load as Uint16x4");
            };
            let loaded_weights = mesh
                .attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
                .unwrap_or_else(|| panic!("{part_name}: WEIGHTS_0 attribute missing"));
            let VertexAttributeValues::Float32x4(weight_values) = loaded_weights else {
                panic!("{part_name}: WEIGHTS_0 must load as Float32x4");
            };
            let expected_joints = rigged_morph::expected_joints(part_name);
            let expected_weights = rigged_morph::expected_weights(part_name);
            assert_eq!(joint_values.len(), expected_joints.len());
            assert_eq!(weight_values.len(), expected_weights.len());
            for (vertex, expected) in expected_joints.iter().enumerate() {
                assert_eq!(
                    joint_values[vertex], *expected,
                    "{part_name}: JOINTS_0 mismatch at vertex {vertex}"
                );
            }
            for (vertex, expected) in expected_weights.iter().enumerate() {
                for (component, expected_value) in expected.iter().enumerate() {
                    assert!(
                        (weight_values[vertex][component] - expected_value).abs() <= 1e-5,
                        "{part_name}: WEIGHTS_0 mismatch at vertex {vertex} component {component}"
                    );
                }
                let sum: f32 = weight_values[vertex].iter().sum();
                assert!(
                    (sum - 1.0).abs() <= 1e-5,
                    "{part_name}: skin weights must sum to 1.0, got {sum}"
                );
            }

            if part_name == "face" {
                let targets = mesh
                    .morph_targets()
                    .expect("face mesh should carry its puff morph target");
                let expected_deltas = rigged_morph::expected_puff_deltas();
                assert_eq!(
                    targets.len(),
                    expected_deltas.len(),
                    "Bevy flattens one MorphAttributes entry per vertex per target"
                );
                let names = mesh
                    .morph_target_names()
                    .expect("face mesh morph target names should be loaded");
                assert_eq!(names, &[rigged_morph::MORPH_TARGET_NAME.to_string()][..]);
                for (vertex, expected) in expected_deltas.iter().enumerate() {
                    let actual = targets[vertex].position.to_array();
                    for (axis, expected_value) in expected.iter().enumerate() {
                        assert!(
                            (actual[axis] - expected_value).abs() <= 1e-5,
                            "puff morph delta vertex {vertex} axis {axis}: {} vs {expected_value}",
                            actual[axis]
                        );
                    }
                }
                let max_delta = targets
                    .iter()
                    .map(|target| target.position.length())
                    .fold(0.0_f32, f32::max);
                assert!(
                    max_delta > 0.15,
                    "puff morph target must produce a clearly assertable displacement"
                );
            } else {
                assert!(
                    mesh.morph_targets().is_none(),
                    "{part_name}: only the face primitive should have morph targets"
                );
            }
        }
    }

    // Scene-side components created by the glTF loader: SkinnedMesh on each
    // primitive plus MorphWeights / MeshMorphWeights for the face primitive.
    {
        let mut world_assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
        let mut scene_asset = world_assets
            .get_mut(&scene_handle)
            .expect("WorldAsset for the default gltf scene should be loaded");
        let scene_world = &mut scene_asset.world;

        let skinned_meshes: Vec<usize> = {
            let mut query = scene_world.query::<&SkinnedMesh>();
            query
                .iter(scene_world)
                .map(|skinned_mesh| skinned_mesh.joints.len())
                .collect()
        };
        assert_eq!(skinned_meshes.len(), 4, "four primitives must be skinned");
        assert!(skinned_meshes.iter().all(|joint_count| *joint_count == 2));

        let morph_weights: Vec<Vec<f32>> = {
            let mut query = scene_world.query::<&MorphWeights>();
            query
                .iter(scene_world)
                .map(|weights| weights.weights().to_vec())
                .collect()
        };
        assert!(
            morph_weights
                .iter()
                .any(|weights| { weights.len() == 1 && (weights[0] - 0.0).abs() <= f32::EPSILON }),
            "face node must carry default MorphWeights [0.0], got {morph_weights:?}"
        );

        let morph_references = {
            let mut query = scene_world.query::<&MeshMorphWeights>();
            query
                .iter(scene_world)
                .filter(|weights| matches!(weights, MeshMorphWeights::Reference(_)))
                .count()
        };
        assert!(
            morph_references >= 1,
            "face mesh entity must reference the node MorphWeights"
        );
    }
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_renders_rigged_morph_base_head_pose_and_puff() {
    let background = [16u8, 32, 72];
    let clear_color = Color::srgb_u8(background[0], background[1], background[2]);
    let mut offscreen = OffscreenApp::new(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color,
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    });
    // The glTF loader produces a scene WorldAsset; register it on the headless
    // app before loading (OffscreenApp deliberately omits ScenePlugin).
    offscreen.app.init_asset::<WorldAsset>();

    let camera = {
        let world = offscreen.app.world_mut();
        let mut query = world.query_filtered::<Entity, With<Camera3d>>();
        query.iter(world).next().expect("offscreen camera missing")
    };
    offscreen
        .app
        .world_mut()
        .entity_mut(camera)
        .insert(Transform::from_xyz(0.0, 1.1, 3.0).looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y));

    let gltf_handle: Handle<Gltf> = offscreen
        .app
        .world()
        .resource::<AssetServer>()
        .load("fixtures/golden/meshes/rigged_morph.gltf");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut loaded = false;
    while Instant::now() < deadline {
        offscreen.app.update();
        let server = offscreen.app.world().resource::<AssetServer>();
        match server.load_state(gltf_handle.id()) {
            LoadState::Loaded => {
                loaded = true;
                break;
            }
            LoadState::Failed(err) => {
                panic!("OffscreenApp failed to load rigged_morph.gltf: {err}")
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        loaded,
        "timed out waiting for OffscreenApp to load rigged_morph.gltf"
    );

    let part_names = rigged_morph::RIGGED_PRIMITIVES;
    let (mesh_handles, inverse_bindposes_handle) = {
        let world = offscreen.app.world();
        let gltfs = world.resource::<Assets<Gltf>>();
        let gltf = gltfs
            .get(&gltf_handle)
            .expect("loaded Gltf asset should be present");
        let gltf_meshes = world.resource::<Assets<GltfMesh>>();
        let gltf_skins = world.resource::<Assets<GltfSkin>>();
        assert_eq!(gltf.skins.len(), 1);
        let skin = gltf_skins
            .get(&gltf.skins[0])
            .expect("loaded GltfSkin asset should be present");
        let inverse_bindposes_handle = skin.inverse_bind_matrices.clone();
        let mut mesh_handles = Vec::with_capacity(part_names.len());
        for part_name in part_names {
            let gltf_mesh_handle = gltf
                .named_meshes
                .get(part_name)
                .unwrap_or_else(|| panic!("missing named gltf mesh {part_name}"));
            let gltf_mesh = gltf_meshes
                .get(gltf_mesh_handle)
                .unwrap_or_else(|| panic!("missing GltfMesh asset for {part_name}"));
            mesh_handles.push((part_name, gltf_mesh.primitives[0].mesh.clone()));
        }
        (mesh_handles, inverse_bindposes_handle)
    };

    let colors = [
        Color::srgb_u8(60, 180, 80),
        Color::srgb_u8(255, 200, 190),
        Color::srgb_u8(20, 20, 20),
        Color::srgb_u8(200, 60, 40),
    ];
    let (head_joint, face_entity) = {
        let world = offscreen.app.world_mut();
        let materials: Vec<Handle<StandardMaterial>> = {
            let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
            colors
                .into_iter()
                .map(|color| {
                    materials.add(StandardMaterial {
                        base_color: color,
                        unlit: true,
                        ..StandardMaterial::default()
                    })
                })
                .collect()
        };
        let root_joint = world.spawn((Transform::IDENTITY, Name::new("Root"))).id();
        let head_joint = world
            .spawn((
                Transform::from_xyz(0.0, rigged_morph::HEAD_PIVOT_Y, 0.0),
                Name::new("Head"),
                ChildOf(root_joint),
            ))
            .id();
        let mut face_entity: Option<Entity> = None;
        let mut spawned = 0usize;
        for (index, (part_name, mesh_handle)) in mesh_handles.into_iter().enumerate() {
            let mut entity = world.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(materials[index].clone()),
                SkinnedMesh {
                    inverse_bindposes: inverse_bindposes_handle.clone(),
                    joints: vec![root_joint, head_joint],
                },
                Transform::IDENTITY,
                Visibility::Visible,
                NoFrustumCulling,
                Name::new(format!("Rigged{part_name}")),
            ));
            if part_name == "face" {
                entity.insert(MeshMorphWeights::Value { weights: vec![0.0] });
                face_entity = Some(entity.id());
            }
            spawned += 1;
        }
        assert_eq!(spawned, 4);
        (
            head_joint,
            face_entity.expect("face primitive must have been spawned"),
        )
    };

    let body_region = PixelRegion::new(100, 165, 40, 40);
    let background_region = PixelRegion::new(4, 4, 20, 20);
    let left_cheek_region = PixelRegion::new(76, 80, 10, 25);
    let head_region = PixelRegion::new(24, 8, 208, 130);

    // 1. Bind-pose baseline.
    let (base_image, base_path) = offscreen
        .capture_and_save("rigged_morph_base.png")
        .expect("baseline rigged_morph render should succeed");
    assert_eq!(base_path, offscreen_output_path("rigged_morph_base.png"));
    assert!(base_path.is_file());
    assert_eq!((base_image.width, base_image.height), (256, 256));
    base_image.assert_region_color(background_region, background, 12.0);
    let body_mean = base_image
        .region_mean_rgb(body_region)
        .expect("body region mean");
    println!("[rigged_morph_fixture] baseline body region mean RGB = {body_mean:?}");
    assert!(
        body_mean[1] > f32::from(background[1]) + 50.0,
        "body region must be clearly covered by the body mesh, got {body_mean:?}"
    );
    assert!(
        body_mean[1] > body_mean[0] + 30.0 && body_mean[1] > body_mean[2] + 30.0,
        "body material is green-tinted, got {body_mean:?}"
    );
    base_image.assert_region_color(left_cheek_region, background, 12.0);
    let reloaded_base = load_png(&base_path).expect("baseline PNG should reload");
    let reloaded_body_mean = reloaded_base
        .region_mean_rgb(body_region)
        .expect("reloaded body region mean");
    assert!(
        (reloaded_body_mean[1] - body_mean[1]).abs() <= 2.0,
        "reloaded baseline PNG body mean {reloaded_body_mean:?} should match readback {body_mean:?}"
    );

    // 2. Rotate the Head joint (only Head-weighted vertices should move).
    {
        let world = offscreen.app.world_mut();
        let mut head_mut = world.entity_mut(head_joint);
        head_mut
            .get_mut::<Transform>()
            .expect("Head joint Transform")
            .rotation = Quat::from_rotation_z(0.6);
    }
    let (pose_image, pose_path) = offscreen
        .capture_and_save("rigged_morph_head_pose.png")
        .expect("Head-pose rigged_morph render should succeed");
    assert_eq!(
        pose_path,
        offscreen_output_path("rigged_morph_head_pose.png")
    );
    assert!(pose_path.is_file());
    let pose_head_diff = mean_abs_diff(&base_image, &pose_image, head_region);
    let pose_body_diff = mean_abs_diff(&base_image, &pose_image, body_region);
    println!(
        "[rigged_morph_fixture] head pose mean abs diff: head region {pose_head_diff:.2}, body region {pose_body_diff:.2}"
    );
    assert!(
        pose_head_diff > 3.0,
        "rotating the Head bone must visibly change the head region (mean abs diff {pose_head_diff:.2})"
    );
    assert!(
        pose_body_diff <= 2.0,
        "Root-weighted body must not move when only the Head bone rotates (mean abs diff {pose_body_diff:.2})"
    );
    let reloaded_pose = load_png(&pose_path).expect("Head-pose PNG should reload");
    assert_eq!((reloaded_pose.width, reloaded_pose.height), (256, 256));

    // 3. Reset the Head bone and set the puff morph weight to 1.0.
    {
        let world = offscreen.app.world_mut();
        {
            let mut head_mut = world.entity_mut(head_joint);
            head_mut
                .get_mut::<Transform>()
                .expect("Head joint Transform")
                .rotation = Quat::IDENTITY;
        }
        {
            let mut face_mut = world.entity_mut(face_entity);
            let mut morph_weights = face_mut
                .get_mut::<MeshMorphWeights>()
                .expect("face MeshMorphWeights");
            *morph_weights = MeshMorphWeights::Value { weights: vec![1.0] };
        }
    }
    let (puff_image, puff_path) = offscreen
        .capture_and_save("rigged_morph_puff.png")
        .expect("puff morph rigged_morph render should succeed");
    assert_eq!(puff_path, offscreen_output_path("rigged_morph_puff.png"));
    assert!(puff_path.is_file());
    let puff_head_diff = mean_abs_diff(&base_image, &puff_image, head_region);
    let puff_body_diff = mean_abs_diff(&base_image, &puff_image, body_region);
    println!(
        "[rigged_morph_fixture] puff morph mean abs diff: head region {puff_head_diff:.2}, body region {puff_body_diff:.2}"
    );
    assert!(
        puff_head_diff > 3.0,
        "puff morph weight 1.0 must visibly puff the face (mean abs diff {puff_head_diff:.2})"
    );
    assert!(
        puff_body_diff <= 2.0,
        "body region must not change when only the face morph weight changes (mean abs diff {puff_body_diff:.2})"
    );
    // The expanded face covers the left-cheek sample region that was pure
    // background in the bind pose.
    let cheek_diff = mean_abs_diff(&base_image, &puff_image, left_cheek_region);
    let cheek_mean = puff_image
        .region_mean_rgb(left_cheek_region)
        .expect("puff left-cheek region mean");
    println!(
        "[rigged_morph_fixture] puff left-cheek mean RGB = {cheek_mean:?}, mean abs diff {cheek_diff:.2}"
    );
    assert!(
        cheek_diff > 10.0,
        "puff morph must move face geometry into the left-cheek target region (mean abs diff {cheek_diff:.2})"
    );
    assert!(
        cheek_mean[0] > f32::from(background[0]) + 15.0
            && cheek_mean[1] > f32::from(background[1]) + 15.0,
        "left-cheek region should show the pink face after puffing, got {cheek_mean:?}"
    );
    let reloaded_puff = load_png(&puff_path).expect("puff PNG should reload");
    assert_eq!((reloaded_puff.width, reloaded_puff.height), (256, 256));

    // Successful readback across all three poses also implies no wgpu
    // validation error: Bevy's default RenderErrorHandler stops rendering and
    // emits AppExit::error on any uncaptured wgpu error.
}
