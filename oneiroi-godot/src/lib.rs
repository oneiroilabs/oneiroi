//! Oneiroi in Godot.

#[cfg(feature = "check")]
mod check;
pub mod device;
pub mod draw;

use godot::prelude::*;

struct Oneiroi;

#[gdextension]
unsafe impl ExtensionLibrary for Oneiroi {}
