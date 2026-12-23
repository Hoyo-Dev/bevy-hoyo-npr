//! Look-Dev debugging panel and headless control state (`feature = "dev"`).
//!
//! The plugin is split into two layers so it works both in windowed apps with
//! `bevy_egui` and in headless/smoke runs under `MinimalPlugins`:
//!
//! * Always-on resources/systems: [`AnimeLookDevState`], sun
//!   azimuth/elevation -> main `DirectionalLight` `Transform`, day/night Ramp
//!   weight -> [`AnimeDayNight::weight`], single-channel debug isolation state
//!   and WESL reload requests.
//! * Optional egui window: installed only when `bevy_egui::EguiPlugin` has
//!   already been added to the app (the panel uses `bevy-inspector-egui` for
//!   the Reflect world inspector and the Look-Dev controls).

use bevy::prelude::*;
use bevy::reflect::std_traits::ReflectDefault;

use crate::AnimeDayNight;

/// Log target used by Look-Dev diagnostics and hot-reload status messages.
pub const LOOKDEV_LOG_TARGET: &str = "bevy_hoyo_npr::dev::lookdev";

/// Logical `embedded://` paths of all embedded WESL shader assets owned by this
/// crate, reloaded by the Look-Dev panel's reload button.
pub const LOOKDEV_SHADER_PATHS: &[&str] = &[
    "embedded://bevy_hoyo_npr/shaders/anime_material.wesl",
    "embedded://bevy_hoyo_npr/shaders/anime_outline.wesl",
    "embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl",
    "embedded://bevy_hoyo_npr/shaders/hair_mask.wesl",
    "embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl",
    "embedded://bevy_hoyo_npr/shaders/logc_lut.wesl",
    "embedded://bevy_hoyo_npr/shaders/multiphase_probe.wesl",
    "embedded://bevy_hoyo_npr/shaders/common/math.wesl",
    "embedded://bevy_hoyo_npr/shaders/common/lighting.wesl",
    "embedded://bevy_hoyo_npr/shaders/common/ramp.wesl",
    "embedded://bevy_hoyo_npr/shaders/common/sdf.wesl",
];

/// Single-channel isolation debug view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone, Default)]
pub enum LookDevDebugChannel {
    /// Normal shaded output (no isolation).
    #[default]
    None,
    /// Isolate Genshin `LightMap.g` (packed_map_a green channel).
    LightMapG,
    /// Isolate ZZZ `Mix0.b` composite MatCap/Emissive mask.
    Mix0B,
    /// Visualize `_SMOOTH_NORMAL` smooth normals.
    SmoothNormal,
    /// Visualize screen-space depth edge light.
    DepthRim,
    /// Visualize sampled FaceSDF threshold.
    FaceSdf,
}

impl LookDevDebugChannel {
    /// All selectable channels in panel order.
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::LightMapG,
        Self::Mix0B,
        Self::SmoothNormal,
        Self::DepthRim,
        Self::FaceSdf,
    ];

    /// Human-readable panel label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::LightMapG => "LightMap.g",
            Self::Mix0B => "Mix0.b",
            Self::SmoothNormal => "_SMOOTH_NORMAL",
            Self::DepthRim => "Depth Rim",
            Self::FaceSdf => "FaceSDF",
        }
    }

    /// Whether a single channel is isolated.
    pub const fn is_isolated(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Status of the most recent WESL hot-reload request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone, Default)]
pub enum ShaderReloadStatus {
    /// No reload has been requested yet.
    #[default]
    Idle,
    /// Reload was forwarded to the `AssetServer` for the embedded shaders.
    Triggered,
    /// No `AssetServer` is present (headless app); reload the shaders manually.
    ManualReloadRequired,
}

/// Look-Dev panel state shared by the egui UI and the headless control systems.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Clone, Default)]
pub struct AnimeLookDevState {
    /// Virtual sun azimuth in degrees (`0` = `+Z`, `90` = `+X`).
    pub sun_azimuth_deg: f32,
    /// Virtual sun elevation in degrees (`0` = horizon, `90` = zenith).
    pub sun_elevation_deg: f32,
    /// Day/night Ramp blend weight (`0` = day, `1` = night).
    pub day_night_weight: f32,
    /// Active single-channel isolation view.
    pub debug_channel: LookDevDebugChannel,
    /// One-shot reload request consumed by [`apply_shader_reload_requests_system`].
    pub reload_requested: bool,
    /// Number of processed reload requests.
    pub reload_count: u32,
    /// Result of the most recent reload request.
    pub reload_status: ShaderReloadStatus,
}

impl Default for AnimeLookDevState {
    fn default() -> Self {
        Self {
            sun_azimuth_deg: 35.0,
            sun_elevation_deg: 45.0,
            day_night_weight: 0.0,
            debug_channel: LookDevDebugChannel::None,
            reload_requested: false,
            reload_count: 0,
            reload_status: ShaderReloadStatus::Idle,
        }
    }
}

impl AnimeLookDevState {
    /// Request a WESL reload on the next update.
    pub fn request_shader_reload(&mut self) {
        self.reload_requested = true;
    }

    /// Day/night weight clamped to `[0, 1]` for [`AnimeDayNight`].
    pub fn clamped_day_night_weight(&self) -> f32 {
        if self.day_night_weight.is_finite() {
            self.day_night_weight.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// Compute the `DirectionalLight` rotation for a virtual sun azimuth/elevation.
///
/// Bevy directional lights shine along local `-Z`, so the rotation points `-Z`
/// from the sun toward the origin. Non-finite inputs fall back to the defaults
/// (`35°` azimuth, `45°` elevation) and elevation is clamped to `[-89°, 89°]`
/// to avoid a degenerate up vector at the poles.
pub fn sun_rotation(azimuth_deg: f32, elevation_deg: f32) -> Quat {
    let azimuth = if azimuth_deg.is_finite() {
        azimuth_deg
    } else {
        AnimeLookDevState::default().sun_azimuth_deg
    };
    let elevation = if elevation_deg.is_finite() {
        elevation_deg
    } else {
        AnimeLookDevState::default().sun_elevation_deg
    };
    let az = azimuth.to_radians();
    let el = elevation.clamp(-89.0, 89.0).to_radians();
    // Vector from the origin toward the sun.
    let to_sun = Vec3::new(el.cos() * az.sin(), el.sin(), el.cos() * az.cos());
    let travel = -to_sun;
    Transform::IDENTITY.looking_to(travel, Vec3::Y).rotation
}

/// Synchronize the virtual sun with the main `DirectionalLight` transform and
/// copy the day/night weight into the [`AnimeDayNight`] resource.
///
/// The sync is edge-triggered: the plugin only takes control of scene lights
/// and [`AnimeDayNight`] when the Look-Dev sun/day-night controls are
/// explicitly changed from their defaults. This keeps `#[cfg(feature = "dev")]`
/// builds from overwriting application/test light rigs every frame when no
/// interactive Look-Dev edit has happened.
pub fn apply_lookdev_controls_system(
    state: Res<AnimeLookDevState>,
    mut day_night: ResMut<AnimeDayNight>,
    mut lights: Query<&mut Transform, With<DirectionalLight>>,
    mut last_sun: Local<Option<(u32, u32)>>,
    mut last_day_night: Local<Option<u32>>,
) {
    let defaults = AnimeLookDevState::default();
    let previous_sun = last_sun.get_or_insert((
        defaults.sun_azimuth_deg.to_bits(),
        defaults.sun_elevation_deg.to_bits(),
    ));
    let current_sun = (
        state.sun_azimuth_deg.to_bits(),
        state.sun_elevation_deg.to_bits(),
    );
    if *previous_sun != current_sun {
        *previous_sun = current_sun;
        let rotation = sun_rotation(state.sun_azimuth_deg, state.sun_elevation_deg);
        for mut transform in &mut lights {
            transform.rotation = rotation;
        }
    }

    let weight = state.clamped_day_night_weight();
    let previous_weight = last_day_night.get_or_insert(defaults.day_night_weight.to_bits());
    let current_weight = weight.to_bits();
    if *previous_weight != current_weight {
        *previous_weight = current_weight;
        if day_night.weight != weight {
            day_night.weight = weight;
        }
    }
}

/// Consume [`AnimeLookDevState::reload_requested`] and reload the embedded WESL
/// shader assets when an `AssetServer` is available.
///
/// Note: the library's default feature set does not enable Bevy's
/// `embedded_watcher` feature, so source files on disk are not watched
/// automatically. Reloading re-runs asset loading for the embedded shader
/// list; without `embedded_watcher` the embedded bytes remain unchanged, so
/// after editing `.wesl` files a rebuild/restart (or enabling Bevy's
/// `embedded_watcher` in the application) is still required to observe edits.
pub fn apply_shader_reload_requests_system(
    mut state: ResMut<AnimeLookDevState>,
    asset_server: Option<Res<AssetServer>>,
) {
    if !state.reload_requested {
        return;
    }
    state.reload_requested = false;
    state.reload_count = state.reload_count.wrapping_add(1);

    if let Some(asset_server) = asset_server {
        for path in LOOKDEV_SHADER_PATHS {
            asset_server.reload(*path);
        }
        state.reload_status = ShaderReloadStatus::Triggered;
        info!(
            target: LOOKDEV_LOG_TARGET,
            count = state.reload_count,
            "requested WESL shader reload (enable bevy `embedded_watcher` for on-disk hot reload)"
        );
    } else {
        state.reload_status = ShaderReloadStatus::ManualReloadRequired;
        warn!(
            target: LOOKDEV_LOG_TARGET,
            count = state.reload_count,
            "no AssetServer available; rebuild/restart or add AssetPlugin to reload WESL shaders"
        );
    }
}

/// Look-Dev debug plugin (`feature = "dev"`).
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimeLookDevPlugin;

impl Plugin for AnimeLookDevPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<AnimeLookDevState>()
            .register_type::<LookDevDebugChannel>()
            .register_type::<ShaderReloadStatus>()
            .register_type_data::<AnimeLookDevState, ReflectDefault>()
            .register_type_data::<LookDevDebugChannel, ReflectDefault>()
            .register_type_data::<ShaderReloadStatus, ReflectDefault>();

        app.init_resource::<AnimeLookDevState>();
        app.init_resource::<AnimeDayNight>();

        app.add_systems(
            Update,
            (
                apply_lookdev_controls_system,
                apply_shader_reload_requests_system,
            ),
        );

        if !app.is_plugin_added::<bevy_inspector_egui::DefaultInspectorConfigPlugin>() {
            app.add_plugins(bevy_inspector_egui::DefaultInspectorConfigPlugin);
        }

        // The egui panel is optional: only install it when bevy_egui has
        // already been added, keeping MinimalPlugins/headless runs panic-free.
        if app.is_plugin_added::<bevy_inspector_egui::bevy_egui::EguiPlugin>() {
            app.add_systems(
                bevy_inspector_egui::bevy_egui::EguiPrimaryContextPass,
                lookdev_ui_system,
            );
        }
    }
}

fn lookdev_ui_system(world: &mut World) {
    use bevy_inspector_egui::bevy_egui::{EguiContext, PrimaryEguiContext};
    use bevy_inspector_egui::{bevy_inspector, egui};

    let egui_context = world
        .query_filtered::<&mut EguiContext, With<PrimaryEguiContext>>()
        .single(world);
    let Ok(egui_context) = egui_context else {
        return;
    };
    let mut egui_context = egui_context.clone();

    let mut state = world.resource::<AnimeLookDevState>().clone();
    let mut changed = false;
    let mut request_reload = false;

    egui::Window::new("Anime Look-Dev")
        .default_size((360.0, 420.0))
        .show(egui_context.get_mut(), |ui| {
            ui.heading("Anime Look-Dev");
            changed |= ui
                .add(
                    egui::Slider::new(&mut state.sun_azimuth_deg, -180.0..=180.0)
                        .text("Sun azimuth (deg)"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::Slider::new(&mut state.sun_elevation_deg, -89.0..=89.0)
                        .text("Sun elevation (deg)"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::Slider::new(&mut state.day_night_weight, 0.0..=1.0)
                        .text("Day/Night Ramp weight"),
                )
                .changed();

            ui.separator();
            egui::ComboBox::from_label("Debug channel")
                .selected_text(state.debug_channel.label())
                .show_ui(ui, |ui| {
                    for channel in LookDevDebugChannel::ALL {
                        if ui
                            .selectable_label(state.debug_channel == channel, channel.label())
                            .clicked()
                            && state.debug_channel != channel
                        {
                            state.debug_channel = channel;
                            changed = true;
                        }
                    }
                });
            if state.debug_channel.is_isolated() {
                ui.label(format!(
                    "Isolated channel active: {}",
                    state.debug_channel.label()
                ));
            }

            ui.separator();
            if ui.button("Reload WESL shaders").clicked() {
                request_reload = true;
                changed = true;
            }
            ui.label(format!("Reload count: {}", state.reload_count));
            ui.label(format!("Reload status: {:?}", state.reload_status));
            ui.small("Without bevy `embedded_watcher`, rebuild/restart after editing .wesl files.");

            ui.separator();
            egui::CollapsingHeader::new("Reflect world inspector")
                .default_open(false)
                .show(ui, |ui| {
                    bevy_inspector::ui_for_world(world, ui);
                });
        });

    if changed && let Some(mut resource) = world.get_resource_mut::<AnimeLookDevState>() {
        if request_reload {
            state.request_shader_reload();
        }
        *resource = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AnimeLookDevPlugin));
        app
    }

    #[test]
    fn sun_rotation_points_light_from_sun() {
        let rotation = sun_rotation(0.0, 0.0);
        let travel = rotation * Vec3::NEG_Z;
        assert!(travel.z < -0.99, "travel={travel:?}");

        let high = sun_rotation(0.0, 89.0);
        let down = high * Vec3::NEG_Z;
        assert!(down.y < -0.99, "down={down:?}");

        // Non-finite inputs fall back without producing NaNs.
        let fallback = sun_rotation(f32::NAN, f32::INFINITY);
        assert!(fallback.is_finite());
    }

    #[test]
    fn controls_update_light_and_day_night_without_panicking() {
        let mut app = test_app();
        let light = app
            .world_mut()
            .spawn((DirectionalLight::default(), Transform::default()))
            .id();
        app.update();

        {
            let mut state = app.world_mut().resource_mut::<AnimeLookDevState>();
            state.sun_azimuth_deg = 90.0;
            state.sun_elevation_deg = 30.0;
            state.day_night_weight = 0.75;
            state.debug_channel = LookDevDebugChannel::Mix0B;
        }
        app.update();

        let expected = sun_rotation(90.0, 30.0);
        let transform = app.world().entity(light).get::<Transform>().unwrap();
        assert!(
            (transform.rotation * Vec3::NEG_Z).dot(expected * Vec3::NEG_Z) > 0.9999,
            "rotation mismatch: actual={:?} expected={:?}",
            transform.rotation,
            expected
        );
        let day_night = app.world().resource::<AnimeDayNight>();
        assert!((day_night.weight - 0.75).abs() < 1e-6);
    }

    #[test]
    fn default_controls_do_not_override_scene_light_or_day_night() {
        let mut app = test_app();
        app.insert_resource(AnimeDayNight { weight: 0.4 });
        let light = app
            .world_mut()
            .spawn((DirectionalLight::default(), Transform::default()))
            .id();
        app.update();
        app.update();

        let transform = app.world().entity(light).get::<Transform>().unwrap();
        assert_eq!(
            transform.rotation,
            Quat::IDENTITY,
            "default Look-Dev state must not overwrite existing scene light transforms"
        );
        assert!(
            (app.world().resource::<AnimeDayNight>().weight - 0.4).abs() < 1e-6,
            "default Look-Dev state must not overwrite an existing AnimeDayNight weight"
        );
    }

    #[test]
    fn reload_request_updates_status_headless() {
        let mut app = test_app();
        app.world_mut()
            .resource_mut::<AnimeLookDevState>()
            .request_shader_reload();
        app.update();
        let state = app.world().resource::<AnimeLookDevState>();
        assert_eq!(state.reload_count, 1);
        assert!(!state.reload_requested);
        assert_eq!(
            state.reload_status,
            ShaderReloadStatus::ManualReloadRequired
        );
    }
}
