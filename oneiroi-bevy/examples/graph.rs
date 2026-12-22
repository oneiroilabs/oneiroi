//! A graph out of a file, as the editor saves it.
//!
//! Without arguments it shows the fence next to this example. To show your
//! own, name the file and the graph in it:
//!
//! ```text
//! cargo run --release -p oneiroi-bevy --example graph -- graph.json palace
//! ```
//!
//! The file is watched: save it again in the editor and it changes here too.
//! The arrow keys change the parameter `length` of the graph, if it has one.

use std::path::{Path, PathBuf};

use bevy::{
    camera::Hdr,
    camera_controller::free_camera::{FreeCamera, FreeCameraPlugin},
    prelude::*,
};
use oneiroi_bevy::{Oneiroi, OneiroiGraph, OneiroiInstance, OneiroiPlugin};

/// Which file and which graph of it is shown.
#[derive(Resource, Clone)]
struct Shown {
    file: String,
    graph: String,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = match args.next() {
        Some(path) => PathBuf::from(path),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fence.json"),
    };
    // Bevy only reads files below the folder of the assets, so that is the
    // one the file is in.
    let path = std::path::absolute(&path).expect("there is a current folder");
    let folder = path.parent().expect("a file is in a folder");
    let file = path.file_name().expect("this is the path of a file");
    let shown = Shown {
        file: file.to_string_lossy().into(),
        graph: args.next().unwrap_or_else(|| "fence".into()),
    };

    App::new()
        .add_plugins((
            DefaultPlugins.set(AssetPlugin {
                file_path: folder.to_string_lossy().into(),
                watch_for_changes_override: Some(true),
                ..default()
            }),
            FreeCameraPlugin,
            OneiroiPlugin,
        ))
        .insert_resource(shown)
        .add_systems(Startup, setup)
        .add_systems(Update, change_length)
        .run();
}

fn setup(mut commands: Commands, shown: Res<Shown>, assets: Res<AssetServer>) {
    commands.spawn(OneiroiGraph::new(
        assets.load(shown.file.clone()),
        shown.graph.clone(),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 3000.0,
            ..default()
        },
        Transform::from_xyz(4.0, 10.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Camera3d::default(),
        Hdr,
        FreeCamera::default(),
        Transform::from_xyz(2.0, 2.0, 6.0).looking_at(Vec3::new(2.0, 0.8, 0.0), Vec3::Y),
    ));
}

fn change_length(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut length: Local<Option<f32>>,
    mut oneiroi: ResMut<Oneiroi>,
    mut graphs: Query<&mut OneiroiInstance>,
) {
    let along = keys.pressed(KeyCode::ArrowRight) as i32 - keys.pressed(KeyCode::ArrowLeft) as i32;
    if along == 0 {
        return;
    }
    let length = length.get_or_insert(4.0);
    *length = (*length + along as f32 * 4.0 * time.delta_secs()).clamp(1.0, 40.0);
    for mut graph in &mut graphs {
        // Another graph may have no such parameter.
        let _ = oneiroi.set(&mut graph, "length", &[*length]);
    }
}
