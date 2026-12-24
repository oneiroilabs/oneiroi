use iced::window;

pub mod color;
pub mod curve_edit;
pub mod document;
pub mod environment;
pub mod files;
pub mod gizmo_view;
pub mod key_focus;
pub mod lens;
pub mod look;
pub mod monitor;
pub mod number_field;
pub mod presses;
pub mod preview;
pub mod profile;
pub mod recovery;
pub mod rows;
pub mod session;
pub mod style;
pub mod textures;

pub mod node_test;

#[derive(Debug, Clone)]
pub enum Message {
    OpenWindow,
    WindowOpened(window::Id),
    WindowClosed(window::Id),
    ScaleInputChanged(window::Id, String),
    ScaleChanged(window::Id, String),
    TitleChanged(window::Id, String),
    TabSelected(u32),
    SphereHit(window::Id),
}
