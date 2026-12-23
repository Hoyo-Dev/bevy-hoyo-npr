//! Look-Dev smoke example for `feature = "dev"`.
//!
//! Run headless (the default here) with:
//! `cargo run --example lookdev --features dev -- --headless`
//!
//! Without `--features dev` this example compiles to a stub so
//! `cargo check --examples` stays green under the default feature set.

#[cfg(feature = "dev")]
fn main() {
    use bevy::prelude::*;
    use bevy_hoyo_npr::{
        AnimeDayNight, AnimeLookDevPlugin, AnimeLookDevState, LookDevDebugChannel,
    };

    let _headless = std::env::args().any(|arg| arg == "--headless");
    if !_headless {
        println!(
            "lookdev: running headless smoke mode under MinimalPlugins; pass --headless explicitly in CI"
        );
    }

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(AnimeLookDevPlugin);

    let light = app
        .world_mut()
        .spawn((DirectionalLight::default(), Transform::default()))
        .id();
    app.update();

    {
        let mut state = app.world_mut().resource_mut::<AnimeLookDevState>();
        state.sun_azimuth_deg = 120.0;
        state.sun_elevation_deg = 35.0;
        state.day_night_weight = 0.6;
        state.debug_channel = LookDevDebugChannel::DepthRim;
        state.request_shader_reload();
    }
    app.update();

    let rotation = app
        .world()
        .entity(light)
        .get::<Transform>()
        .unwrap()
        .rotation;
    let day_night = app.world().resource::<AnimeDayNight>();
    let state = app.world().resource::<AnimeLookDevState>();
    assert!(rotation.is_finite());
    assert!((day_night.weight - 0.6).abs() < 1e-6);
    assert_eq!(state.reload_count, 1);

    println!(
        "lookdev smoke ok: day_night={:.2}, debug_channel={:?}, reload_status={:?}",
        day_night.weight, state.debug_channel, state.reload_status
    );
}

#[cfg(not(feature = "dev"))]
fn main() {
    eprintln!("lookdev example requires `--features dev`; building a no-op stub.");
}
