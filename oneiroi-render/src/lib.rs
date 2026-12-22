//! The look of oneiroi where no engine brings one, like in the editor: what
//! `oneiroi-wgpu` draws, lit by a sun and a sky, in the shadows of that sun, and
//! brought to the screen by a tonemapper.
//!
//! A host with a renderer of its own, like Bevy, does without this crate and
//! brings its own light to a [`DrawStage`](oneiroi_wgpu::DrawStage).

pub mod budget;
pub mod light;
pub mod mesh;
pub mod orbit;
pub mod renderer;
mod shadows;

pub use budget::DetailBudget;
pub use light::{Environment, HDR_FORMAT, Sky, Tonemapper};
pub use mesh::{MeshData, MeshPreview};
pub use renderer::Renderer;
