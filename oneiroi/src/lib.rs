//! Everything a host needs of oneiroi, under one name.
//!
//! The parts of the engine are crates of their own, to build side by side.
//! This crate has no code: it only says what of them is for hosts.

/// The math library of the values which flow between nodes. A host with
/// another version of it converts through arrays.
pub use glam;
#[doc(inline)]
pub use oneiroi_core::{
    engine, key, material, node, program, shader, store, tasks, types, wgsl, wgsl_words,
};
#[cfg(feature = "graph")]
#[doc(inline)]
pub use oneiroi_graph as graph;
#[doc(inline)]
pub use oneiroi_nodes as nodes;
#[cfg(feature = "gpu")]
#[doc(inline)]
pub use oneiroi_wgpu as gpu;
