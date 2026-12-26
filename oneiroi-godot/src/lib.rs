//! Oneiroi in Godot.

mod budget;
#[cfg(feature = "check")]
mod check;
pub mod device;
pub mod draw;
pub mod editor;
pub mod instance;
pub mod library;
mod param;
mod runtime;
mod screen;

use std::cell::RefCell;

use godot::{init::InitStage, prelude::*};

use self::{library::Formats, runtime::Runtime};

struct Oneiroi;

// Godot loads and unloads on the main thread.
thread_local! {
    static FORMATS: RefCell<Option<Formats>> = const { RefCell::new(None) };
}

#[gdextension]
unsafe impl ExtensionLibrary for Oneiroi {
    fn on_stage_init(stage: InitStage) {
        // Before the main scene is loaded, which can have libraries in it.
        if stage == InitStage::Scene {
            FORMATS.set(Some(Formats::register()));
            budget::register();
        }
    }

    fn on_stage_deinit(stage: InitStage) {
        if stage == InitStage::MainLoop {
            Runtime::stop();
        }
        if stage == InitStage::Scene
            && let Some(formats) = FORMATS.take()
        {
            formats.unregister();
        }
    }
}
