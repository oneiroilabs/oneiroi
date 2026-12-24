//! How the camera of the preview sees a canvas on top of it.

use glam::{Mat4, Vec2, Vec3};
use iced::Size;
use oneiroi_core::types::Similarity;
use oneiroi_render::orbit::OrbitCamera;

/// How the camera sees the canvas it is drawn on.
#[derive(Debug, Clone, Copy)]
pub struct Lens {
    view_projection: Mat4,
    size: Vec2,
    eye: Vec3,
    forward: Vec3,
}

impl Lens {
    pub fn new(camera: &OrbitCamera, size: Size) -> Self {
        let size = Vec2::new(size.width.max(1.0), size.height.max(1.0));
        Self {
            view_projection: camera.view_projection(size.x / size.y),
            size,
            eye: camera.position(),
            forward: (camera.target() - camera.position()).normalize_or(Vec3::Z),
        }
    }

    /// How it sees what is put at `place`, in the space of that.
    pub fn placed(&self, place: &Similarity) -> Self {
        let rotation = place.rotation();
        let back = rotation.inverse();
        let local =
            Mat4::from_scale_rotation_translation(Vec3::splat(place.scale), rotation, place.offset);
        Self {
            view_projection: self.view_projection * local,
            size: self.size,
            eye: back * (self.eye - place.offset) / place.scale,
            forward: back * self.forward,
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
        (point - self.eye).normalize_or(self.forward)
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
    use super::*;

    fn lens() -> Lens {
        let mut camera = OrbitCamera::default();
        camera.yaw_pitch_delta(0.4, -0.3);
        Lens::new(&camera, Size::new(800.0, 600.0))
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
