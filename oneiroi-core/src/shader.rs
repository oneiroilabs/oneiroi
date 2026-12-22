//! Generates the shaders GPU backends run.
//!
//! A node only brings the function which computes one element of its
//! output. Everything around it is written here: the declarations of the
//! data types, the functions which read the inputs out of the pages of the
//! store, and the entry point which writes the output.
//!
//! The shaders which draw are in oneiroi-wgpu.

mod compute;
mod distribute;
mod layout;
#[cfg(test)]
mod tests;
pub mod text;

pub use compute::{ComputeShader, GATHER, GATHER_CALL_WORDS, compute, stage_entry};
pub use distribute::{distribute_surface, distribute_tree};
pub use layout::{declare, read_element};

use std::fmt;

use crate::types::Align;

/// How many elements one workgroup of a generated compute shader covers.
pub const WORKGROUP_SIZE: u32 = 64;

/// How many words of calls one dispatch can see.
pub const CALL_WINDOW: u32 = 1 << 14;

/// What a device needs for shaders which reach any page of the store, as
/// `naga` calls it.
pub fn bindless() -> naga::valid::Capabilities {
    naga::valid::Capabilities::BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY_NON_UNIFORM_INDEXING
}

const BINDLESS: &str = include_str!("shader/wgsl/bindless.wgsl");

/// `quat_rotate`, which every shader with the functions of a surface has.
pub const ROTATE_WGSL: &str = include_str!("shader/wgsl/rotate.wgsl");

/// What works on a [`Similarity`](crate::types::Similarity) and its
/// quaternion. Needs [`ROTATE_WGSL`].
pub const SIMILARITY_WGSL: &str = include_str!("shader/wgsl/similarity.wgsl");

/// `aligned_rotation`, how an [`Align`] turns a copy. Needs
/// [`SIMILARITY_WGSL`].
pub const ALIGNED_WGSL: &str = crate::wgsl!(Align::WGSL, include_str!("shader/wgsl/aligned.wgsl"));

/// `SurfacePoint`, what `surface_at` of a surface returns.
pub const SURFACE_POINT: &str = "struct SurfacePoint {
    position: vec3<f32>,
    normal: vec3<f32>,
}
";

/// `pcg`, a hash which scatters neighbouring numbers.
pub const PCG: &str = include_str!("shader/wgsl/pcg.wgsl");

/// `varied_scale` and `varied_rotation`, how the copies of a shape differ
/// from each other. Needs [`ALIGNED_WGSL`] and [`PCG`].
pub const VARIED_WGSL: &str = include_str!("shader/wgsl/varied.wgsl");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderError {
    /// A kernel needs an entry for every output, offsets included.
    Outputs { node: &'static str, found: usize },
    /// The shader does not compile. This is a bug in the kernel of the node.
    Invalid { node: &'static str, message: String },
}

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Outputs { node, found } => {
                write!(
                    f,
                    "the kernel of `{node}` has {found} outputs, not one for each"
                )
            }
            Self::Invalid { node, message } => {
                write!(f, "the shader of `{node}` is invalid:\n{message}")
            }
        }
    }
}

impl std::error::Error for ShaderError {}

/// Checks the WGSL of `node`, which any device can run.
pub fn validate(node: &'static str, wgsl: &str) -> Result<(), ShaderError> {
    validate_with(node, wgsl, naga::valid::Capabilities::empty())
}

/// Checks the WGSL of `node` for a device which has `capabilities`.
pub fn validate_with(
    node: &'static str,
    wgsl: &str,
    capabilities: naga::valid::Capabilities,
) -> Result<(), ShaderError> {
    let invalid = |message| ShaderError::Invalid { node, message };
    let module =
        naga::front::wgsl::parse_str(wgsl).map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .map_err(|error| invalid(error.emit_to_string(wgsl)))?;
    Ok(())
}
