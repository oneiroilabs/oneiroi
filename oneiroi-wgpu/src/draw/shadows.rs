//! Keeping the sun's shadow map from frame to frame.

use glam::Mat4;

use super::{DrawStage, view::Prepared};

/// What a shadow map was drawn from: two with the same content look the
/// same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShadowContent {
    /// What the caller says its values are.
    values: u64,
    view_projection: Mat4,
    /// The version of the images, which masks read.
    images: u64,
}

/// What becomes of the shadow map this frame.
#[derive(Debug, Clone, Copy, Default)]
pub(super) enum ShadowPlan {
    /// Drawn, and drawn again in the next frame.
    #[default]
    Redraw,
    /// Drawn, and kept for as long as it is asked for with this content.
    Draw(ShadowContent),
    /// Left as it is, with this content.
    Keep(ShadowContent),
}

impl DrawStage {
    /// Keeps the shadow map for as long as `values` stays the same: a number
    /// for everything the views of the shadow map draw: their elements, which
    /// faces of them are drawn, and the materials which are masks. The stage
    /// itself sees when the sun, the environment or an image changes.
    ///
    /// Returns whether the map is there already. Its views then need not be
    /// prepared, and [`DrawStage::render_all`] leaves them out.
    ///
    /// Only for the frame being prepared: call it after
    /// [`DrawStage::cast_shadows`], without it the map is drawn every frame.
    /// What `render_all` records has to be submitted.
    pub fn keep_shadows(&mut self, values: u64) -> bool {
        let (Some(shadow), Some(environment)) = (self.shadow, &self.environment) else {
            return false;
        };
        let content = ShadowContent {
            values,
            view_projection: shadow.view_projection,
            images: self.images.as_ref().map_or(0, |images| images.version()),
        };
        let kept = *environment.shadow_content() == Some(content);
        self.shadow_plan = match kept {
            true => ShadowPlan::Keep(content),
            false => ShadowPlan::Draw(content),
        };
        kept
    }

    /// Draws the shadow map again in the next frame, whatever
    /// [`DrawStage::keep_shadows`] was asked: something is missing in it.
    pub fn redraw_shadows(&mut self) {
        self.shadow_plan = ShadowPlan::Redraw;
    }

    /// Has the shadow map drawn again if view `index` is one of its views and
    /// may be missing a shader: it is then drawn coarser or not at all.
    pub(super) fn redraw_while_compiling(&mut self, index: usize) {
        if self.is_shadow_view(index) && self.compiling() {
            self.redraw_shadows();
        }
    }

    /// Whether the shadow map stays as it is this frame.
    pub(super) fn keeps_shadows(&self) -> bool {
        match (self.shadow_plan, &self.environment) {
            (ShadowPlan::Keep(content), Some(environment)) => {
                *environment.shadow_content() == Some(content)
            }
            _ => false,
        }
    }

    /// What the shadow map holds once it is drawn this frame, `None` if it
    /// has to be drawn again.
    pub(super) fn drawn_shadows(&self) -> Option<ShadowContent> {
        let ShadowPlan::Draw(content) = self.shadow_plan else {
            return None;
        };
        let whole = |prepared: &Prepared| match &prepared.batches {
            Some(batches) => batches.draws.iter().all(|batch| batch.material.is_some()),
            None => prepared.material.is_some(),
        };
        let mut views = self.views.iter().enumerate();
        views
            .all(|(index, view)| {
                !self.is_shadow_view(index) || view.prepared.as_ref().is_none_or(whole)
            })
            .then_some(content)
    }
}
