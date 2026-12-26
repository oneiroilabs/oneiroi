use std::time::Duration;

use oneiroi_core::{
    node::NodeRegistry,
    program::{Program, ProgramId, ProgramSet},
};
use oneiroi_graph::EnvironmentImage;

/// What runs the graph which is edited and shows it, like an engine and the
/// preview on top of it.
pub trait Host {
    /// Calls `read` with the programs of the engine.
    fn programs<R>(&self, read: impl FnOnce(&ProgramSet) -> R) -> R;

    /// Calls `write` with the programs of the engine. The document puts the graphs
    /// there which the open one uses as nodes.
    fn programs_mut<R>(&mut self, write: impl FnOnce(&mut ProgramSet) -> R) -> R;

    /// The open graph was edited, and `program` is what it shows now, nothing if
    /// it is `None`. No program is used anymore but this one and `keep`. This is
    /// called for every frame of a drag, also if the program is the same.
    fn show(
        &mut self,
        program: Option<Program>,
        keep: impl Iterator<Item = ProgramId>,
        registry: &NodeRegistry,
    );

    /// Whether it can draw references which are kept as places of a block, see
    /// [`NodeRegistry::with_places`].
    fn draws_places(&self) -> bool {
        false
    }

    /// Something else lights what is shown, a sky if it is `None`.
    fn light(&mut self, _image: Option<&EnvironmentImage>) {}

    /// Lowering, or something else worth to measure, took this long.
    fn took(&self, _what: &'static str, _time: Duration) {}
}
