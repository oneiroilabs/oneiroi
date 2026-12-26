//! Finding what is under a point of the screen.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use oneiroi_core::{
    node::Drawable,
    wgsl::{ShaderError, validate_with},
};

use super::{PIECE_DRAWS, PieceRows, draw_pieces, mirrors};

/// How many words `cs_pick_args` of [`pick_pieces`] writes: the workgroups for each draw.
pub const PICK_WORK_WORDS: u64 = PIECE_DRAWS as u64 * 3;

/// Binding 18 of [`pick_pieces`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct PickArgs {
    clip_from_group: [[f32; 4]; 4],
    first: u32,
    front: u32,
    apart: u32,
    _pad: u32,
}

impl PickArgs {
    /// What is at `ndc` for a camera, with the hits of the places from `first` on.
    /// `front` if only the front is seen, `apart` if every place has a hit of its own.
    pub fn new(clip_from_group: Mat4, ndc: Vec2, first: u32, front: bool, apart: bool) -> Self {
        let to_middle = Mat4::from_cols(
            glam::Vec4::X,
            glam::Vec4::Y,
            glam::Vec4::Z,
            (-ndc).extend(0.0).extend(1.0),
        );
        Self {
            clip_from_group: (to_middle * clip_from_group).to_cols_array_2d(),
            first,
            front: match (front, mirrors(clip_from_group)) {
                (false, _) => 0,
                (true, false) => 1,
                (true, true) => 2,
            },
            apart: apart as u32,
            _pad: 0,
        }
    }
}

/// Where the hit of depth `depth` at `ndc` is.
pub fn picked_at(clip_from_world: Mat4, ndc: Vec2, depth: f32) -> Vec3 {
    clip_from_world.inverse().project_point3(ndc.extend(depth))
}

/// A compute shader which finds how close the pieces of a
/// [`PieceShader`](super::PieceShader) are at one point of the screen. What it reads is
/// bound as for its `vertex`, and:
/// - 18 a uniform of [`PickArgs`],
/// - 19 the hits, a word for each place: the bits of the depth, which is reversed, or 0,
/// - 20 [`PICK_WORK_WORDS`], which `cs_pick_args` writes, a single invocation,
/// - 21 the draws from binding 12 of `hand_over`.
///
/// `cs_pick` runs once for each draw, indirect from binding 20, with its number as
/// the first of four immediate words.
pub fn pick_pieces(drawable: &Drawable, rows: PieceRows) -> Result<String, ShaderError> {
    let mut wgsl = draw_pieces(drawable, rows)?.vertex;
    wgsl.push_str(include_str!("wgsl/pick.wgsl"));
    validate_with(
        drawable.ty.name,
        &wgsl,
        naga::valid::Capabilities::IMMEDIATES,
    )?;
    Ok(wgsl)
}
