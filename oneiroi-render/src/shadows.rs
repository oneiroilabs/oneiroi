//! Keeping the sun's shadow map from frame to frame.

use glam::Mat4;

use crate::renderer::Renderer;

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
pub(crate) enum ShadowPlan {
    /// Drawn, and drawn again in the next frame.
    #[default]
    Redraw,
    /// Drawn, and kept for as long as it is asked for with this content.
    Draw(ShadowContent),
    /// Left as it is, with this content.
    Keep(ShadowContent),
}

impl Renderer {
    /// Keeps the shadow map for as long as `values` stays the same: a number
    /// for everything the views of the shadow map draw: their elements, which
    /// faces of them are drawn, and the materials which are masks. The
    /// renderer itself sees when the sun, the environment or an image changes,
    /// and when a shader was missing for what is in it.
    ///
    /// Returns whether the map is there already. Its views then need not be
    /// prepared, and [`Renderer::render_all`] leaves them out.
    ///
    /// Only for the frame being prepared: call it after
    /// [`Renderer::look_from`], without it the map is drawn every frame.
    /// What `render_all` records has to be submitted.
    pub fn keep_shadows(&mut self, values: u64) -> bool {
        let (Some(shadow), Some(environment)) = (self.shadow, &self.environment) else {
            return false;
        };
        let content = ShadowContent {
            values,
            view_projection: shadow.view_projection,
            images: self.stage.images_version(),
        };
        let kept = *environment.shadow_content() == Some(content);
        self.shadow_plan = match kept {
            true => ShadowPlan::Keep(content),
            false => ShadowPlan::Draw(content),
        };
        kept
    }

    /// Draws the shadow map again in the next frame, whatever
    /// [`Renderer::keep_shadows`] was asked: something is missing in it.
    pub fn redraw_shadows(&mut self) {
        self.shadow_plan = ShadowPlan::Redraw;
    }

    /// Whether the shadow map stays as it is this frame.
    pub(crate) fn keeps_shadows(&self) -> bool {
        match (self.shadow_plan, &self.environment) {
            (ShadowPlan::Keep(content), Some(environment)) => {
                *environment.shadow_content() == Some(content)
            }
            _ => false,
        }
    }

    /// What the shadow map holds once it is drawn this frame, `None` if it
    /// has to be drawn again: something is missing in it.
    pub(crate) fn drawn_shadows(&self) -> Option<ShadowContent> {
        match self.shadow_plan {
            ShadowPlan::Draw(content) if !self.stage.shadows_lack_shaders() => Some(content),
            ShadowPlan::Draw(_) | ShadowPlan::Redraw | ShadowPlan::Keep(_) => None,
        }
    }
}
