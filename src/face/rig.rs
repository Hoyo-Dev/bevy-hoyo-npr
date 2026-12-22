//! Head direction synchronization and the facial lighting uniform (`MAT-06`).
//!
//! [`AnimeRigSyncPlugin`] reads the world transform of the head bone referenced
//! by [`HeadDirectionTracker`] in `PostUpdate` (after transform propagation),
//! extracts the world-space forward/right axes and writes them into the
//! [`AnimeFaceUniform`] resource. The uniform is also mirrored into every
//! [`crate::AnimeCharacterMaterial`] (binding 13) and extracted from the main
//! world into the render world every frame.

use std::num::NonZeroU64;

use bevy::{
    prelude::*,
    render::{
        Extract, ExtractSchedule, RenderApp,
        render_resource::{
            ShaderSize, ShaderType,
            encase::private::{
                BufferMut, BufferRef, CreateFrom, ReadFrom, Reader, WriteInto, Writer,
            },
        },
    },
    transform::TransformSystems,
};

use crate::material::AnimeCharacterMaterial;

/// Default character forward axis (`+Z`, matching glTF/head-bone local axes).
pub const DEFAULT_FACE_FORWARD: [f32; 4] = [0.0, 0.0, 1.0, 0.0];
/// Default character right axis (`+X`).
pub const DEFAULT_FACE_RIGHT: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

/// Marks the head bone entity that [`AnimeRigSyncPlugin`] resolves.
#[derive(Component, Reflect, Default, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct AnimeHeadBoneTag;

/// Points at the head bone entity whose `GlobalTransform` drives head direction.
///
/// Attached to the character root / skeleton entity. `Default` uses the
/// placeholder entity, which safely falls back to the default forward/right
/// axes until resolved.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct HeadDirectionTracker {
    /// Head bone entity carrying `GlobalTransform`.
    pub head_bone: Entity,
}

impl Default for HeadDirectionTracker {
    fn default() -> Self {
        Self {
            head_bone: Entity::PLACEHOLDER,
        }
    }
}

/// Facial lighting uniform frozen by `docs/architecture.md` §3.3.
///
/// - `face_forward`: world-space character forward (`xyz`), `w = 0`.
/// - `face_right`: world-space character right (`xyz`), `w = 0`.
/// - `light_xz_rotation`: radians, default `0.0`.
/// - `reserved`: always zero.
#[derive(Resource, Reflect, Clone, Copy, Debug, PartialEq)]
pub struct AnimeFaceUniform {
    /// World-space character forward (`xyz`), `w = 0`.
    pub face_forward: [f32; 4],
    /// World-space character right (`xyz`), `w = 0`.
    pub face_right: [f32; 4],
    /// Horizontal XZ light rotation offset in radians (default `0.0`).
    pub light_xz_rotation: f32,
    /// Reserved, always zero.
    pub reserved: [f32; 3],
}

impl Default for AnimeFaceUniform {
    fn default() -> Self {
        Self {
            face_forward: DEFAULT_FACE_FORWARD,
            face_right: DEFAULT_FACE_RIGHT,
            light_xz_rotation: 0.0,
            reserved: [0.0; 3],
        }
    }
}

/// GPU wire layout matching the WGSL `AnimeFaceUniform` struct.
///
/// `face_forward`/`face_right` are `vec4<f32>` and `reserved` is a `vec3<f32>`
/// aligned to 16 bytes, so the uniform occupies 64 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
struct AnimeFaceUniformGpu {
    face_forward: Vec4,
    face_right: Vec4,
    light_xz_rotation: f32,
    reserved: Vec3,
}

impl AnimeFaceUniform {
    fn to_gpu(self) -> AnimeFaceUniformGpu {
        AnimeFaceUniformGpu {
            face_forward: Vec4::from_array(self.face_forward),
            face_right: Vec4::from_array(self.face_right),
            light_xz_rotation: self.light_xz_rotation,
            reserved: Vec3::from_array(self.reserved),
        }
    }

    fn from_gpu(gpu: AnimeFaceUniformGpu) -> Self {
        Self {
            face_forward: gpu.face_forward.to_array(),
            face_right: gpu.face_right.to_array(),
            light_xz_rotation: gpu.light_xz_rotation,
            reserved: gpu.reserved.to_array(),
        }
    }
}

impl ShaderType for AnimeFaceUniform {
    type ExtraMetadata = bevy::render::render_resource::encase::private::StructMetadata<4>;
    const METADATA: bevy::render::render_resource::encase::private::Metadata<Self::ExtraMetadata> =
        <AnimeFaceUniformGpu as ShaderType>::METADATA;
    const UNIFORM_COMPAT_ASSERT: fn() = <AnimeFaceUniformGpu as ShaderType>::UNIFORM_COMPAT_ASSERT;

    fn size(&self) -> NonZeroU64 {
        Self::METADATA.min_size().0
    }
}

impl ShaderSize for AnimeFaceUniform {}

impl WriteInto for AnimeFaceUniform {
    fn write_into<B: BufferMut>(&self, writer: &mut Writer<B>) {
        let gpu = self.to_gpu();
        WriteInto::write_into(&gpu, writer);
    }
}

impl ReadFrom for AnimeFaceUniform {
    fn read_from<B: BufferRef>(&mut self, reader: &mut Reader<B>) {
        let mut gpu = AnimeFaceUniformGpu::default();
        ReadFrom::read_from(&mut gpu, reader);
        *self = Self::from_gpu(gpu);
    }
}

impl CreateFrom for AnimeFaceUniform {
    fn create_from<B: BufferRef>(reader: &mut Reader<B>) -> Self {
        let gpu = <AnimeFaceUniformGpu as CreateFrom>::create_from(reader);
        Self::from_gpu(gpu)
    }
}

fn normalize_or(value: Vec3, fallback: Vec3) -> Vec3 {
    let length_sq = value.length_squared();
    if !length_sq.is_finite() || length_sq <= 1e-12 {
        fallback
    } else {
        value / length_sq.sqrt()
    }
}

/// Extract world-space forward (`+Z`) and right (`+X`) axes from a head bone
/// global transform. Degenerate transforms fall back to the default axes.
pub fn face_axes_from_global_transform(global: &GlobalTransform) -> ([f32; 4], [f32; 4]) {
    let rotation = global.rotation();
    let forward = normalize_or(rotation * Vec3::Z, Vec3::Z);
    let right = normalize_or(rotation * Vec3::X, Vec3::X);
    let forward = forward.to_array();
    let right = right.to_array();
    (
        [forward[0], forward[1], forward[2], 0.0],
        [right[0], right[1], right[2], 0.0],
    )
}

/// `PostUpdate` system updating [`AnimeFaceUniform`] from the tracked head bone.
///
/// Missing trackers, placeholder targets or missing `GlobalTransform`s fall
/// back to the default forward/right axes without panicking. The
/// `light_xz_rotation` field is preserved (user-controlled).
pub fn sync_face_uniform_from_head(
    mut uniform: ResMut<AnimeFaceUniform>,
    trackers: Query<&HeadDirectionTracker>,
    bones: Query<&GlobalTransform>,
) {
    let mut forward = DEFAULT_FACE_FORWARD;
    let mut right = DEFAULT_FACE_RIGHT;
    for tracker in &trackers {
        if let Ok(global) = bones.get(tracker.head_bone) {
            (forward, right) = face_axes_from_global_transform(global);
            break;
        }
    }
    let updated = AnimeFaceUniform {
        face_forward: forward,
        face_right: right,
        light_xz_rotation: uniform.light_xz_rotation,
        reserved: [0.0; 3],
    };
    if *uniform != updated {
        *uniform = updated;
    }
}

/// Mirror the [`AnimeFaceUniform`] resource into all existing materials.
///
/// [`AnimeCharacterMaterial`] binds the uniform at binding 13; updating the
/// asset lets Bevy's material extraction upload the new uniform bytes.
pub fn sync_face_uniform_to_materials(
    uniform: Res<AnimeFaceUniform>,
    mut materials: ResMut<Assets<AnimeCharacterMaterial>>,
) {
    let ids: Vec<_> = materials.ids().collect();
    for id in ids {
        if let Some(mut material) = materials.get_mut(id)
            && material.face_uniform != *uniform
        {
            material.face_uniform = *uniform;
        }
    }
}

/// Render-world extract system: copies [`AnimeFaceUniform`] from the main world.
pub fn extract_anime_face_uniform(
    main: Extract<Res<AnimeFaceUniform>>,
    current: Option<ResMut<AnimeFaceUniform>>,
    mut commands: Commands,
) {
    if !main.is_changed() {
        return;
    }
    if let Some(mut target) = current {
        *target = **main;
    } else {
        commands.insert_resource(**main);
    }
}

/// Synchronizes head direction into [`AnimeFaceUniform`] and extracts it into
/// the render world (`MAT-06`).
#[derive(Default)]
pub struct AnimeRigSyncPlugin;

impl Plugin for AnimeRigSyncPlugin {
    fn build(&self, app: &mut App) {
        if app.world().contains_resource::<AnimeFaceUniform>() {
            return;
        }
        app.init_resource::<AnimeFaceUniform>()
            .register_type::<AnimeFaceUniform>()
            .register_type::<HeadDirectionTracker>()
            .register_type::<AnimeHeadBoneTag>();
        app.add_systems(
            PostUpdate,
            (
                sync_face_uniform_from_head,
                sync_face_uniform_to_materials
                    .run_if(resource_exists::<Assets<AnimeCharacterMaterial>>),
            )
                .chain()
                .after(TransformSystems::Propagate),
        );
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.init_resource::<AnimeFaceUniform>();
            render_app.add_systems(ExtractSchedule, extract_anime_face_uniform);
        }
    }

    fn is_unique(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() <= 1e-5, "expected {b}, got {a}");
    }

    #[test]
    fn default_uniform_matches_frozen_layout() {
        let uniform = AnimeFaceUniform::default();
        assert_eq!(uniform.face_forward, [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(uniform.face_right, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(uniform.light_xz_rotation, 0.0);
        assert_eq!(uniform.reserved, [0.0; 3]);
        // vec4 + vec4 + f32 + vec3 (16-byte aligned) padded to 64 bytes.
        assert_eq!(uniform.size().get(), 64);
    }

    #[test]
    fn gpu_layout_round_trips_losslessly() {
        let uniform = AnimeFaceUniform {
            face_forward: [0.25, 0.5, -0.75, 0.0],
            face_right: [-0.5, 0.25, 0.125, 0.0],
            light_xz_rotation: 0.7,
            reserved: [0.0; 3],
        };
        let gpu = uniform.to_gpu();
        assert_eq!(gpu.face_forward, Vec4::from_array(uniform.face_forward));
        assert_eq!(AnimeFaceUniform::from_gpu(gpu), uniform);
    }

    #[test]
    fn axes_from_global_transform_follow_yaw_rotation() {
        let global = GlobalTransform::from(Transform::from_rotation(Quat::from_rotation_y(
            std::f32::consts::FRAC_PI_2,
        )));
        let (forward, right) = face_axes_from_global_transform(&global);
        approx(forward[0], 1.0);
        approx(forward[1], 0.0);
        approx(forward[2], 0.0);
        assert_eq!(forward[3], 0.0);
        approx(right[0], 0.0);
        approx(right[1], 0.0);
        approx(right[2], -1.0);
        assert_eq!(right[3], 0.0);

        // Pitch rotates the forward vector out of the horizontal plane; the
        // full 3D world axis is stored (the shader projects to XZ).
        let pitched = GlobalTransform::from(Transform::from_rotation(Quat::from_rotation_x(
            std::f32::consts::FRAC_PI_2,
        )));
        let (forward, _right) = face_axes_from_global_transform(&pitched);
        approx(forward[1], -1.0);
        approx(forward[2], 0.0);
    }

    #[test]
    fn sync_system_falls_back_without_tracker_or_bone() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, AnimeRigSyncPlugin));
        app.world_mut()
            .resource_mut::<AnimeFaceUniform>()
            .light_xz_rotation = 0.25;
        app.update();
        let uniform = *app.world().resource::<AnimeFaceUniform>();
        assert_eq!(uniform.face_forward, DEFAULT_FACE_FORWARD);
        assert_eq!(uniform.face_right, DEFAULT_FACE_RIGHT);
        assert_eq!(uniform.light_xz_rotation, 0.25);

        // Tracker pointing at a missing/placeholder bone also falls back.
        app.world_mut().spawn(HeadDirectionTracker::default());
        app.update();
        let uniform = *app.world().resource::<AnimeFaceUniform>();
        assert_eq!(uniform.face_forward, DEFAULT_FACE_FORWARD);
        assert_eq!(uniform.face_right, DEFAULT_FACE_RIGHT);
    }

    #[test]
    fn sync_system_reads_head_bone_world_rotation() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, AnimeRigSyncPlugin));
        let bone = app
            .world_mut()
            .spawn((
                Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::PI)),
                GlobalTransform::default(),
            ))
            .id();
        app.world_mut()
            .spawn(HeadDirectionTracker { head_bone: bone });
        app.update();
        let uniform = *app.world().resource::<AnimeFaceUniform>();
        approx(uniform.face_forward[0], 0.0);
        approx(uniform.face_forward[2], -1.0);
        approx(uniform.face_right[0], -1.0);
        approx(uniform.face_right[2], 0.0);
    }

    #[test]
    fn material_sync_mirrors_uniform_into_materials() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<AnimeCharacterMaterial>>();
        app.add_plugins(AnimeRigSyncPlugin);
        let material = AnimeCharacterMaterial::new(
            crate::AnimePreset::GenshinClassic,
            crate::AnimeMaterialConfig::default(),
            Default::default(),
            None,
            None,
            None,
            Default::default(),
            None,
        );
        let handle = app
            .world_mut()
            .resource_mut::<Assets<AnimeCharacterMaterial>>()
            .add(material);
        app.world_mut()
            .resource_mut::<AnimeFaceUniform>()
            .light_xz_rotation = 0.5;
        app.update();
        let materials = app.world().resource::<Assets<AnimeCharacterMaterial>>();
        let stored = materials.get(&handle).expect("material still exists");
        assert_eq!(stored.face_uniform.light_xz_rotation, 0.5);
        assert_eq!(
            stored.face_uniform,
            *app.world().resource::<AnimeFaceUniform>()
        );
    }
}
