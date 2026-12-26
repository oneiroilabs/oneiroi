//! What every shader is made of, whether it runs a node or draws: how values
//! of a type are declared, read and written, functions many of them share,
//! texts put together at compile time, and checking what came out.
//!
//! The shaders which run nodes are in [`compute`](crate::compute), those which
//! draw in oneiroi-shaders.

mod layout;
pub mod text;

pub(crate) use layout::write_element;
pub use layout::{declare, read_element};

use std::fmt;

use crate::types::Align;

/// What a device needs for shaders which reach any page of the store, as
/// `naga` calls it.
pub fn bindless() -> naga::valid::Capabilities {
    naga::valid::Capabilities::BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY
        | naga::valid::Capabilities::STORAGE_BUFFER_BINDING_ARRAY_NON_UNIFORM_INDEXING
}

/// `quat_rotate`, which every shader with the functions of a surface has.
pub const ROTATE_WGSL: &str = include_str!("wgsl/rotate.wgsl");

/// What works on a [`Similarity`](crate::types::Similarity) and its
/// quaternion. Needs [`ROTATE_WGSL`].
pub const SIMILARITY_WGSL: &str = include_str!("wgsl/similarity.wgsl");

/// `aligned_rotation`, how an [`Align`] turns a reference. Needs
/// [`SIMILARITY_WGSL`].
pub const ALIGNED_WGSL: &str = crate::wgsl!(Align::WGSL, include_str!("wgsl/aligned.wgsl"));

/// `SurfacePoint`, what `surface_at` of a surface returns.
pub const SURFACE_POINT: &str = "struct SurfacePoint {
    position: vec3<f32>,
    normal: vec3<f32>,
}
";

/// `pcg`, a hash which scatters neighbouring numbers.
pub const PCG: &str = include_str!("wgsl/pcg.wgsl");

/// `varied_scale` and `varied_rotation`, how the references to a shape differ
/// from each other. Needs [`ALIGNED_WGSL`] and [`PCG`].
pub const VARIED_WGSL: &str = include_str!("wgsl/varied.wgsl");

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
