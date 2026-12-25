//! How large what is drawn is for whoever looks at the screen.

use godot::{
    classes::{DisplayServer, Viewport},
    prelude::*,
};

/// How many frames the scale of the screen is kept: some systems read it from a file.
const KEPT: u32 = 64;

/// The scale of the screen the window of the project is on.
#[derive(Default)]
pub struct Screen {
    scale: f32,
    /// How many frames it is still kept.
    kept: u32,
}

impl Screen {
    /// The size of what `viewport` draws, in pixels of a usual screen at arm's length.
    pub fn area(&mut self, viewport: &Gd<Viewport>) -> Vector2 {
        if self.kept == 0 {
            self.kept = KEPT;
            self.scale = DisplayServer::singleton().screen_get_scale();
        }
        self.kept -= 1;
        // The picture itself: what a stretched window calls its size is what the project
        // was made for, however many pixels it has.
        let shown = match viewport.get_texture() {
            Some(picture) => picture.get_size(),
            None => viewport.get_visible_rect().size,
        };
        area(shown, viewport.get_scaling_3d_scale(), self.scale)
    }
}

/// Of a picture of `shown` pixels, which is `drawn` times as large before it is enlarged,
/// on a screen whose windows have this `scale`.
fn area(shown: Vector2, drawn: f32, scale: f32) -> Vector2 {
    // Nothing smaller than a pixel is drawn, on any screen.
    shown * drawn / (scale * drawn).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_count_as_much_as_they_are_seen() {
        let shown = Vector2::new(3840.0, 2160.0);
        // A usual screen, and one with small pixels.
        assert_eq!(area(shown, 1.0, 1.0), shown);
        assert_eq!(area(shown, 1.0, 1.5), Vector2::new(2560.0, 1440.0));
        // Enlarged pixels are as large as usual ones then, or larger than those.
        assert_eq!(area(shown, 0.5, 2.0), shown * 0.5);
        assert_eq!(area(shown, 0.5, 1.5), shown * 0.5);
        // Drawing more pixels than there are shows nothing smaller.
        assert_eq!(area(shown, 2.0, 1.0), shown);
    }
}
