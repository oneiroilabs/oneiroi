//! What an editor of graphs edits: a [`Document`] of graphs which use each other,
//! what can be done to them, how their nodes are shown, and the steps to take
//! back. It knows nothing of the interface, the engine or the device, so every
//! editor has the same rules, whatever it is made with.
//!
//! What runs the graph and shows it is a [`Host`].

mod curve_info;
mod document;
pub mod examples;
mod gizmo_view;
mod host;
mod info;
mod lens;
mod sheet;
mod values;

pub use curve_info::{CurveInfo, remove_point};
pub use document::{Document, Edit, GraphEntry, Link, PaletteEntry};
pub use gizmo_view::{GizmoState, GizmoView, Held, Mark, Moves, Paint, Tint};
pub use host::Host;
pub use info::{NEW_PORT, NodeInfo, PinInfo, PinType, Side};
pub use lens::Lens;
pub use sheet::{Column, Sheet, SheetValues, Table};
pub use values::{
    Component, CurveDrawing, Fields, Target, components, format_value, parse_value, parse_word,
};
