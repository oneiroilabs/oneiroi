//! The engine- and backend-agnostic core of oneiroi.
//!
//! - [`types`]: what can flow between nodes.
//! - [`key`]: what values are known by, so that equal values are shared.
//! - [`store`]: the content-addressed, paged storage shared by all backends.
//! - [`material`]: how surfaces look, worked out per pixel by shaders
//!   generated from material nodes.
//! - [`node`]: how a node describes itself and its kernels.
//! - [`program`]: the static, compiled form of a graph.
//! - [`engine`]: instances, planning, the [`engine::Executor`] interface and
//!   the CPU backend.
//! - [`cost`]: which of several ways to do the same work is the cheapest.
//! - [`device`]: planning the work of a GPU backend.
//! - [`budget`]: drawing coarser while a frame takes longer than a host wants.
//! - [`tasks`]: where the CPU kernels of nodes run.
//! - [`background`]: building pipelines and the like on another thread.
//! - [`compute`]: the shaders GPU backends run, generated around the kernels.
//! - [`mod@wgsl`]: what every shader is made of.

pub mod background;
pub mod budget;
pub mod compute;
pub mod cost;
pub mod device;
pub mod engine;
pub mod key;
pub mod material;
pub mod node;
pub mod program;
pub mod store;
pub mod tasks;
pub mod types;
pub mod wgsl;
