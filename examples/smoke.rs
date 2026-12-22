use bevy::prelude::*;
use bevy_hoyo_npr::AnimeCharacterPlugin;

fn main() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeCharacterPlugin));
    app.update();
}
