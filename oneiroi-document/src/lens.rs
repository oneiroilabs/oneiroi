//! How a camera sees what is drawn over its picture.

use glam::{Mat4, Vec2, Vec3, Vec4};
use oneiroi_core::types::Similarity;

/// How a camera sees the world, in pixels from the top left of its picture.
#[derive(Debug, Clone, Copy)]
pub struct Lens {
    view_projection: Mat4,
    size: Vec2,
    /// Where it is, or the direction to it with 0 as the last number if it sees
    /// everything from the same side.
    eye: Vec4,
    forward: Vec3,
}

impl Lens {
    /// A camera which sees the world as `view_projection` says, with reversed depth: 1 is
    /// the closest. `view` is where it is and how it is turned.
    pub fn new(view_projection: Mat4, view: Mat4, size: Vec2) -> Self {
        let forward = -view.z_axis.truncate().normalize_or(Vec3::Z);
        // Without perspective, how far away something is does not matter.
        let eye = match view_projection.row(3).truncate() == Vec3::ZERO {
            true => (-forward).extend(0.0),
            false => view.w_axis.truncate().extend(1.0),
        };
        Self {
            view_projection,
            size: size.max(Vec2::ONE),
            eye,
            forward,
        }
    }

    /// How it sees what is put at `place`, in the space of that.
    pub fn placed(&self, place: &Similarity) -> Self {
        self.within(Mat4::from_scale_rotation_translation(
            Vec3::splat(place.scale),
            place.rotation(),
            place.offset,
        ))
    }

    /// [`Lens::placed`] with the transform of a scene, which can stretch it.
    pub fn within(&self, world: Mat4) -> Self {
        let back = world.inverse();
        Self {
            view_projection: self.view_projection * world,
            size: self.size,
            eye: back * self.eye,
            forward: back
                .transform_vector3(self.forward)
                .normalize_or(self.forward),
        }
    }

    /// Where `point` is seen on the canvas, unless it is behind the camera.
    pub fn project(&self, point: Vec3) -> Option<Vec2> {
        let clip = self.view_projection * point.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new(
            (ndc.x * 0.5 + 0.5) * self.size.x,
            (0.5 - ndc.y * 0.5) * self.size.y,
        ))
    }

    /// The ray from the camera through `position` on the canvas, as where it
    /// starts and where it heads.
    pub fn ray(&self, position: Vec2) -> (Vec3, Vec3) {
        let ndc = Vec2::new(
            position.x / self.size.x * 2.0 - 1.0,
            1.0 - position.y / self.size.y * 2.0,
        );
        let inverse = self.view_projection.inverse();
        // The depth is reversed: 1 is the near plane, and less is further.
        let near = inverse.project_point3(ndc.extend(1.0));
        let far = inverse.project_point3(ndc.extend(0.5));
        (near, (far - near).normalize_or(self.forward))
    }

    /// Where the ray through `position` meets the plane through `at` with the
    /// normal `normal`.
    pub fn on_plane(&self, at: Vec3, normal: Vec3, position: Vec2) -> Option<Vec3> {
        let (origin, direction) = self.ray(position);
        let facing = direction.dot(normal);
        if facing.abs() < 1e-6 {
            return None;
        }
        let t = (at - origin).dot(normal) / facing;
        (t > 0.0).then(|| origin + direction * t)
    }

    /// The point closest to the ray through `position` on the line through `at`
    /// along `axis`.
    pub fn on_axis(&self, at: Vec3, axis: Vec3, position: Vec2) -> Option<Vec3> {
        let (origin, direction) = self.ray(position);
        let across = origin - at;
        let (a, b) = (axis.dot(direction), axis.dot(across));
        let (c, d) = (direction.dot(across), 1.0 - a * a);
        if d.abs() < 1e-6 {
            return None;
        }
        Some(at + axis * ((b - a * c) / d))
    }

    /// Where the camera looks.
    pub fn forward(&self) -> Vec3 {
        self.forward
    }

    /// The direction from the camera to `point`.
    pub fn towards(&self, point: Vec3) -> Vec3 {
        (point * self.eye.w - self.eye.truncate()).normalize_or(self.forward)
    }

    /// How large a pixel is at `point`, in the units of the world.
    pub fn pixel(&self, point: Vec3) -> f32 {
        // The rows of a view are as long as 1, so what is left of the second
        // is how much the projection magnifies.
        let magnified = self.view_projection.row(1).truncate().length();
        let depth = (self.view_projection * point.extend(1.0)).w.max(1e-6);
        2.0 * depth / (magnified * self.size.y)
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_4;

    use glam::{EulerRot, Quat};

    use super::*;

    fn view() -> Mat4 {
        let turned = Quat::from_euler(EulerRot::YXZ, 0.4, -0.3, 0.0);
        Mat4::from_rotation_translation(turned, turned * Vec3::Z * 10.0)
    }

    fn lens() -> Lens {
        let view = view();
        let projection = Mat4::perspective_infinite_reverse_rh(FRAC_PI_4, 4.0 / 3.0, 0.1);
        Lens::new(projection * view.inverse(), view, Vec2::new(800.0, 600.0))
    }

    /// One which sees 8 units across, without perspective.
    fn flat() -> Lens {
        let view = view();
        let projection = Mat4::orthographic_rh(-4.0, 4.0, -3.0, 3.0, 100.0, 0.1);
        Lens::new(projection * view.inverse(), view, Vec2::new(800.0, 600.0))
    }

    #[test]
    fn a_ray_goes_through_what_is_seen_there() {
        let lens = lens();
        for point in [
            Vec3::ZERO,
            Vec3::new(0.5, -0.3, 0.2),
            Vec3::new(-1.0, 1.0, 0.5),
        ] {
            let seen = lens.project(point).unwrap();
            let (origin, direction) = lens.ray(seen);
            // The point is on the ray: as far from it as rounding goes.
            let along = (point - origin).dot(direction);
            assert!(
                (origin + direction * along).distance(point) < 1e-3,
                "{point}"
            );
        }
    }

    #[test]
    fn a_pixel_is_as_large_as_what_is_seen_in_it() {
        let lens = lens();
        let across = lens.forward().any_orthonormal_vector();
        for point in [Vec3::ZERO, lens.forward() * 30.0, lens.forward() * -8.0] {
            let moved = point + across * lens.pixel(point) * 50.0;
            let seen = lens.project(point).unwrap();
            let far = lens.project(moved).unwrap().distance(seen);
            assert!((far - 50.0).abs() < 1e-2, "{far} pixels at {point}");
        }
    }

    #[test]
    fn a_camera_without_perspective_sees_everything_from_one_side() {
        let lens = flat();
        let at = Vec3::new(0.7, -0.4, 0.3);
        let seen = lens.project(at).unwrap();
        let (_, direction) = lens.ray(seen);
        assert!(direction.distance(lens.forward()) < 1e-4, "{direction}");
        assert!(lens.towards(at).distance(lens.forward()) < 1e-6);
        let on = lens.on_plane(at, Vec3::Y, seen).unwrap();
        assert!(on.distance(at) < 1e-3, "{on}");
        for point in [at, at + lens.forward() * 5.0] {
            assert!((lens.pixel(point) - 0.01).abs() < 1e-6);
        }
        let place = Similarity::new(Quat::from_rotation_y(1.0), 2.0, Vec3::X);
        let inside = lens.placed(&place);
        let towards = place.direction(inside.towards(Vec3::ZERO));
        assert!(towards.distance(lens.forward()) < 1e-6);
    }

    #[test]
    fn what_is_put_somewhere_is_seen_there() {
        let turn = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.3, -1.2, 0.7);
        let place = Similarity::new(turn, 2.5, Vec3::new(1.0, -0.5, 0.3));
        let (lens, inside) = (lens(), lens().placed(&place));
        let point = Vec3::new(0.2, 0.4, -0.1);
        let seen = lens.project(place.point(point)).unwrap();
        assert!(inside.project(point).unwrap().distance(seen) < 1e-2);
        let on = inside.on_plane(point, Vec3::Y, seen).unwrap();
        assert!(on.distance(point) < 1e-3, "{on}");
        let towards = place.direction(inside.towards(point));
        assert!(towards.distance(lens.towards(place.point(point))) < 1e-4);
        let pixel = inside.pixel(point) * place.scale;
        assert!((pixel / lens.pixel(place.point(point)) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn the_cursor_is_followed_on_planes_and_lines() {
        let lens = lens();
        let at = Vec3::new(0.2, 0.1, 0.0);
        let target = Vec3::new(0.7, -0.4, 0.0);
        let seen = lens.project(target).unwrap();
        let on = lens.on_plane(at, Vec3::Z, seen).unwrap();
        assert!(on.distance(target) < 1e-3, "{on}");
        // Along `x`, only its `x` changes.
        let on = lens.on_axis(at, Vec3::X, seen).unwrap();
        assert!((on.y - at.y).abs() < 1e-5 && (on.z - at.z).abs() < 1e-5);
        assert!(on.x > at.x);
    }
}
