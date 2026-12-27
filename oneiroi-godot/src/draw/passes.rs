//! The compute shaders which find what of a surface is drawn, and how fine.

use godot::{classes::RenderingDevice, prelude::*};
use oneiroi::{
    node::Drawable,
    shaders::{Culled, LodMethod, PieceRows, cull, cull_around, draw_lod, draw_pieces},
    wgsl::ShaderError,
};

use crate::device::pipelines::{self, Pass};

/// What finds the pieces of a type, for what the camera sees and for the shadows.
pub(super) struct Passes {
    pub camera: Steps,
    /// Shares all it can with the other.
    pub shadows: Steps,
}

/// What finds the pieces of a surface, in the order they run.
#[derive(Clone, Copy)]
pub(super) struct Steps {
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
        let shader = draw_lod(drawable, LodMethod::VertexPulling)?;
        let around = shader.prepass_around()?;
        let hand_over = draw_pieces(drawable, PieceRows::Values)?.hand_over;
        let [split_args, split, split_done, look, buckets, sort] = pipelines::entries(
            rd,
            name,
            &shader.prepass_alone,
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
        let around = pipelines::entries(rd, name, &around, ["cs_split", "cs_look"])?;
        let camera = Steps {
            split_args,
            split,
            split_done,
            look,
            buckets,
            sort,
            piece_draws,
            pieces,
        };
        let [split, look] = around;
        let shadows = Steps {
            split,
            look,
            ..camera
        };
        Ok(Self { camera, shadows })
    }

    /// Each of them once.
    pub fn each(&self) -> impl Iterator<Item = Pass> {
        let own = [self.shadows.split, self.shadows.look];
        self.camera.all().into_iter().chain(own)
    }
}

impl Steps {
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

/// What finds the references worth drawing, for all types: first of what the camera sees,
/// then of the shadows.
pub(super) fn culling(rd: &mut Gd<RenderingDevice>) -> Result<[Pass; 2], ShaderError> {
    let [camera] = pipelines::entries(rd, "cull", &cull(Culled::Placed, false)?, ["cs_cull"])?;
    let [shadows] = pipelines::entries(rd, "cull", &cull_around()?, ["cs_cull"])?;
    Ok([camera, shadows])
}
