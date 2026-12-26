//! Which entities are in a view at all: those out of it are not worth the compute
//! passes and draws, which come before the GPU finds that out patch by patch.

use std::{
    any::Any,
    collections::HashMap,
    sync::{Arc, Weak},
};

use oneiroi::{
    glam::{Affine3A, Mat4, Vec2, Vec4},
    types::Bounds,
};

use crate::render::Placement;

/// How many pixels something may reach out of its box, since lines and tiny references
/// are drawn larger than they are.
const MARGIN: f32 = 16.0;

/// What a camera or a light sees.
#[derive(Clone, Copy)]
pub struct Sight {
    clip_from_world: Mat4,
    /// How far out what is seen still is, where the border of the view is 1.
    edge: Vec2,
}

impl Sight {
    pub fn new(clip_from_world: Mat4, (width, height): (f32, f32)) -> Self {
        let size = Vec2::new(width, height).max(Vec2::ONE);
        Self {
            clip_from_world,
            edge: Vec2::ONE + 2.0 * MARGIN / size,
        }
    }

    /// Whether anything in `bounds`, which is at `world`, may be seen. Not whether it is
    /// too close or too far away: a sun also throws the shadows of what is
    /// behind it.
    pub fn sees(&self, bounds: &Bounds, world: &Affine3A) -> bool {
        if bounds.is_empty() {
            return false;
        }
        let clip = self.clip_from_world * Mat4::from(*world);
        let [x, y, w] = [clip.row(0), clip.row(1), clip.row(3)];
        let (center, half) = (bounds.center(), bounds.size() * 0.5);
        let reaches = |plane: Vec4| {
            let most = plane.dot(center.extend(1.0)) + plane.truncate().abs().dot(half);
            // What is no number says nothing.
            !(most < 0.0)
        };
        let Vec2 { x: right, y: top } = self.edge;
        [w, w * right + x, w * right - x, w * top + y, w * top - y]
            .into_iter()
            .all(reaches)
    }
}

/// Who was drawn as it is meant to be, with all its shaders. Only those are left out
/// where they are not seen: the others have to ask for their shaders, or they would
/// be without them when the camera turns to them.
#[derive(Default)]
pub struct Complete(HashMap<usize, Weak<dyn Any + Send + Sync>>);

impl Complete {
    /// What needs the same shaders as `instance` has this too, for as long as anything does.
    fn key(instance: &Placement) -> Arc<dyn Any + Send + Sync> {
        match &instance.drawn.likeness {
            Some(likeness) if instance.baked => likeness.baked.clone(),
            Some(likeness) => likeness.likeness.clone(),
            None => instance.drawn.clone(),
        }
    }

    pub fn has(&self, instance: &Placement) -> bool {
        let key = Self::key(instance);
        self.0.contains_key(&address(&key))
    }

    pub fn add(&mut self, instance: &Placement) {
        let key = Self::key(instance);
        self.0.insert(address(&key), Arc::downgrade(&key));
    }

    /// Forgets what is gone. Its address stays taken until then.
    pub fn drop_unused(&mut self) {
        self.0.retain(|_, of| of.strong_count() > 0);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

fn address(of: &Arc<dyn Any + Send + Sync>) -> usize {
    Arc::as_ptr(of).cast::<()>().addr()
}

#[cfg(test)]
mod tests {
    use oneiroi::glam::{Quat, Vec3};

    use super::*;

    const SIZE: (f32, f32) = (1600.0, 900.0);

    fn camera() -> Mat4 {
        let clip = Mat4::perspective_infinite_reverse_rh(0.8, SIZE.0 / SIZE.1, 0.1);
        clip * Mat4::look_at_rh(Vec3::new(3.0, 2.0, 9.0), Vec3::ZERO, Vec3::Y)
    }

    /// Against points all over the box: where one of them is in the picture, the
    /// box is seen. And it is of use: most of those without any are not.
    #[test]
    fn what_has_a_point_in_the_picture_is_seen() {
        let clip = camera();
        let sight = Sight::new(clip, SIZE);
        let mut random = 1u32;
        let mut next = |low: f32, high: f32| {
            random = random.wrapping_mul(747796405).wrapping_add(2891336453);
            low + (high - low) * ((random >> 8) as f32 / (1 << 24) as f32)
        };
        let (mut seen, mut hidden, mut left_out) = (0, 0, 0);
        for _ in 0..4000 {
            let mut any = |low, high| Vec3::from_array([0; 3].map(|_| next(low, high)));
            let (corner, size) = (any(-2.0, 2.0), any(0.0, 4.0));
            let bounds = Bounds::around([corner, corner + size]);
            let world = Affine3A::from_scale_rotation_translation(
                any(-1.5, 1.5),
                Quat::from_scaled_axis(any(-3.0, 3.0)),
                any(-25.0, 25.0),
            );
            let mut steps = (0..9 * 9 * 9).map(|at| {
                let at = Vec3::new((at % 9) as f32, (at / 9 % 9) as f32, (at / 81) as f32);
                let point = world.transform_point3(corner + size * at / 8.0);
                clip * point.extend(1.0)
            });
            let in_picture = steps.any(|p| p.w > 0.0 && p.x.abs() <= p.w && p.y.abs() <= p.w);
            let sees = sight.sees(&bounds, &world);
            assert!(sees || !in_picture, "{bounds:?} {world:?}");
            match in_picture {
                true => seen += 1,
                false => hidden += 1,
            }
            left_out += usize::from(!sees);
        }
        assert!(seen > 400, "{seen}");
        assert!(left_out * 10 > hidden * 8, "{left_out} of {hidden}");
    }

    #[test]
    fn only_so_many_pixels_next_to_the_picture_are_seen() {
        let sight = Sight::new(Mat4::IDENTITY, SIZE);
        let at = |pixels: f32| Vec3::new(1.0 + pixels / (SIZE.0 / 2.0), 0.0, 0.0);
        let sees = |at| sight.sees(&Bounds::around([at]), &Affine3A::IDENTITY);
        assert!(sees(at(MARGIN - 1.0)) && !sees(at(MARGIN + 1.0)));
        // A sun sees what is behind it.
        assert!(sees(Vec3::new(0.0, 0.0, 7.0)) && sees(Vec3::new(0.0, 0.0, -7.0)));
        assert!(!sight.sees(&Bounds::EMPTY, &Affine3A::IDENTITY));
    }
}
