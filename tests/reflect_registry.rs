//! CPU-only Reflect registry completeness tests (`TOOL-03`).
//!
//! Verifies that every public component/configuration/resource type is
//! registered in `AppTypeRegistry` with the expected `ReflectComponent`,
//! `ReflectResource` and `ReflectDefault` type data, and that all
//! `extras.skein` type paths are instantiable when the `skein` feature is on.

use bevy::ecs::reflect::{ReflectComponent, ReflectResource};
use bevy::prelude::*;
use bevy::reflect::std_traits::ReflectDefault;
use bevy_hoyo_npr::{AnimeAssetPlugin, AnimeCharacterPlugin};

fn build_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeCharacterPlugin));
    app.update();
    app
}

fn type_paths(registry: &bevy::reflect::TypeRegistry) -> Vec<&'static str> {
    registry
        .iter()
        .map(|registration| registration.type_info().type_path())
        .collect()
}

fn find_registration<'a>(
    registry: &'a bevy::reflect::TypeRegistry,
    type_path: &str,
) -> &'a bevy::reflect::TypeRegistration {
    registry
        .iter()
        .find(|registration| registration.type_info().type_path() == type_path)
        .unwrap_or_else(|| {
            let mut available = type_paths(registry);
            available.sort_unstable();
            panic!("type `{type_path}` must be registered; registered types: {available:#?}");
        })
}

struct ExpectedType {
    path: &'static str,
    component: bool,
    resource: bool,
    default: bool,
}

const COMPONENT_TYPES: &[&str] = &[
    "bevy_hoyo_npr::components::AnimeOutline",
    "bevy_hoyo_npr::components::AnimeEyebrowOverlay",
    "bevy_hoyo_npr::components::AnimeHairPart",
    "bevy_hoyo_npr::components::AnimeHairShadowProxy",
    "bevy_hoyo_npr::components::AnimeHeadBoneTag",
    "bevy_hoyo_npr::components::HeadDirectionTracker",
    "bevy_hoyo_npr::components::AnimeOutlineSettings",
    "bevy_hoyo_npr::components::AnimeMaterialPreset",
];

fn expected_types() -> Vec<ExpectedType> {
    let mut types = Vec::new();
    for path in COMPONENT_TYPES {
        types.push(ExpectedType {
            path,
            component: true,
            resource: false,
            default: true,
        });
    }
    for (path, component, resource, default) in [
        ("bevy_hoyo_npr::preset::AnimePreset", false, false, true),
        ("bevy_hoyo_npr::preset::AnimePresetKey", false, false, false),
        (
            "bevy_hoyo_npr::config::AnimeMaterialConfig",
            false,
            false,
            true,
        ),
        ("bevy_hoyo_npr::config::ChannelSwizzle", false, false, true),
        ("bevy_hoyo_npr::config::SwizzleChannel", false, false, false),
        ("bevy_hoyo_npr::config::PackedMapBRole", false, false, true),
        (
            "bevy_hoyo_npr::config::AnimeMaterialKind",
            false,
            false,
            true,
        ),
        (
            "bevy_hoyo_npr::config::AnimeOutlineWeightChannel",
            false,
            false,
            true,
        ),
        (
            "bevy_hoyo_npr::config::AnimeTextureSlot",
            false,
            false,
            false,
        ),
        (
            "bevy_hoyo_npr::config::AnimeCameraPreset",
            true,
            false,
            true,
        ),
        (
            "bevy_hoyo_npr::config::AnimeQualityPreset",
            true,
            true,
            true,
        ),
        ("bevy_hoyo_npr::config::AnimeDayNight", false, true, true),
    ] {
        types.push(ExpectedType {
            path,
            component,
            resource,
            default,
        });
    }
    types
}

#[test]
fn all_public_types_registered_with_expected_reflect_data() {
    let app = build_app();
    let registry = app.world().resource::<AppTypeRegistry>().read();

    for expected in expected_types() {
        let registration = find_registration(&registry, expected.path);
        if expected.component {
            assert!(
                registration.data::<ReflectComponent>().is_some(),
                "{} must have ReflectComponent",
                expected.path
            );
        }
        if expected.resource {
            assert!(
                registration.data::<ReflectResource>().is_some(),
                "{} must have ReflectResource",
                expected.path
            );
        }
        if expected.default {
            let reflect_default = registration
                .data::<ReflectDefault>()
                .unwrap_or_else(|| panic!("{} must have ReflectDefault", expected.path));
            let default = reflect_default.default();
            assert_eq!(
                default.reflect_type_path(),
                expected.path,
                "ReflectDefault for {} must construct the same type",
                expected.path
            );
        }
    }

    // Enums have ReflectDefault registered at runtime by the plugin.
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for path in [
        "bevy_hoyo_npr::config::AnimeDayNight",
        "bevy_hoyo_npr::config::AnimeQualityPreset",
        "bevy_hoyo_npr::config::AnimeCameraPreset",
    ] {
        let registration = find_registration(&registry, path);
        assert!(registration.data::<ReflectDefault>().is_some());
    }
}

#[test]
fn repeated_type_registration_between_plugins_does_not_panic() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeAssetPlugin, AnimeCharacterPlugin));
    app.update();
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for expected in expected_types() {
        let registration = find_registration(&registry, expected.path);
        if expected.default {
            assert!(
                registration.data::<ReflectDefault>().is_some(),
                "{} lost ReflectDefault after duplicate registration",
                expected.path
            );
        }
    }
}

#[cfg(feature = "skein")]
#[test]
fn skein_extras_type_paths_are_instantiable_without_omission() {
    // Frozen glTF extras.skein / BEVY_skein type paths (asset_spec §7.2).
    const SKEIN_PATHS: &[&str] = &[
        "bevy_hoyo_npr::components::AnimeOutline",
        "bevy_hoyo_npr::components::AnimeEyebrowOverlay",
        "bevy_hoyo_npr::components::AnimeHairPart",
        "bevy_hoyo_npr::components::AnimeHairShadowProxy",
        "bevy_hoyo_npr::components::AnimeHeadBoneTag",
        "bevy_hoyo_npr::components::AnimeOutlineSettings",
        "bevy_hoyo_npr::components::AnimeMaterialPreset",
    ];

    let app = build_app();
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for path in SKEIN_PATHS {
        let registration = find_registration(&registry, path);
        assert!(
            registration.data::<ReflectComponent>().is_some(),
            "{path} must be skein-instantiable via ReflectComponent"
        );
        assert!(
            registration.data::<ReflectDefault>().is_some(),
            "{path} must expose ReflectDefault for editor presets"
        );
    }

    // Verify every type path referenced by the Golden glTF fixtures is listed.
    const FIXTURES: &[&str] = &[
        "assets/fixtures/golden/meshes/character.gltf",
        "assets/fixtures/golden/meshes/rigged_morph.gltf",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for fixture in FIXTURES {
        let text = std::fs::read_to_string(fixture)
            .unwrap_or_else(|error| panic!("cannot read {fixture}: {error}"));
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("\"bevy_hoyo_npr::") {
                if let Some(type_path) = rest.split('"').next() {
                    let full = format!("bevy_hoyo_npr::{type_path}");
                    seen.insert(full);
                }
            }
        }
    }
    assert!(
        !seen.is_empty(),
        "golden glTF fixtures must contain skein paths"
    );
    for path in &seen {
        assert!(
            SKEIN_PATHS.contains(&path.as_str()),
            "fixture skein type path `{path}` is missing from the frozen list"
        );
        let registration = find_registration(&registry, path);
        assert!(
            registration.data::<ReflectComponent>().is_some(),
            "fixture skein type `{path}` must have ReflectComponent"
        );
    }
}

#[cfg(feature = "dev")]
#[test]
fn lookdev_types_are_registered_and_headless_plugin_updates() {
    use bevy_hoyo_npr::{AnimeLookDevPlugin, AnimeLookDevState, LookDevDebugChannel};

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeLookDevPlugin));
    app.update();
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for path in [
        "bevy_hoyo_npr::dev::lookdev::AnimeLookDevState",
        "bevy_hoyo_npr::dev::lookdev::LookDevDebugChannel",
        "bevy_hoyo_npr::dev::lookdev::ShaderReloadStatus",
    ] {
        let registration = find_registration(&registry, path);
        assert!(registration.data::<ReflectDefault>().is_some());
    }
    assert!(
        find_registration(&registry, "bevy_hoyo_npr::dev::lookdev::AnimeLookDevState")
            .data::<ReflectResource>()
            .is_some()
    );
    assert_eq!(
        app.world().resource::<AnimeLookDevState>().debug_channel,
        LookDevDebugChannel::None
    );
}
