//! The compute shaders which find what of a surface is drawn, and how fine.

use godot::{classes::RenderingDevice, prelude::*};
use oneiroi::{
    node::Drawable,
    shaders::{LodMethod, cull, draw_lod, draw_pieces},
    wgsl::ShaderError,
};

use crate::device::pipelines::{self, Pass};

/// What finds the pieces of a type, in the order they run.
pub(super) struct Passes {
    pub split_args: Pass,
    pub split: Pass,
    pub split_done: Pass,
    pub look: Pass,
    pub buckets: Pass,
    pub sort: Pass,
    pub piece_draws: Pass,
    pub pieces: Pass,
}

impl Passes {
    pub fn new(rd: &mut Gd<RenderingDevice>, drawable: &Drawable) -> Result<Self, ShaderError> {
        let name = drawable.ty.name;
        let prepass = draw_lod(drawable, LodMethod::VertexPulling)?.prepass_alone;
        let hand_over = draw_pieces(drawable)?.hand_over;
        let [split_args, split, split_done, look, buckets, sort] = pipelines::entries(
            rd,
            name,
            &prepass,
            [
                "cs_split_args",
                "cs_split",
                "cs_split_done",
                "cs_look",
                "cs_buckets",
                "cs_sort",
            ],
        )?;
        let [piece_draws, pieces] =
            pipelines::entries(rd, name, &hand_over, ["cs_piece_draws", "cs_pieces"])?;
        Ok(Self {
            split_args,
            split,
            split_done,
            look,
            buckets,
            sort,
            piece_draws,
            pieces,
        })
    }

    /// All of them, in the order of [`Bound::sets`](super::surface::Bound::sets).
    pub fn all(&self) -> [Pass; 8] {
        [
            self.split_args,
            self.split,
            self.split_done,
            self.look,
            self.buckets,
            self.sort,
            self.piece_draws,
            self.pieces,
        ]
    }
}

/// What finds the copies worth drawing, for all types.
pub(super) fn culling(rd: &mut Gd<RenderingDevice>) -> Result<Pass, ShaderError> {
    let [pass] = pipelines::entries(rd, "cull", &cull(false)?, ["cs_cull"])?;
    Ok(pass)
}
