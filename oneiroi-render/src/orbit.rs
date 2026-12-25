use glam::{Mat4, Vec3};

/// A camera which turns around what it looks at. The world is right-handed: seen
/// from its front, where `z` points at the camera, `x` goes to the right and `y` up.
#[derive(Debug, Clone, Copy)]
pub struct OrbitCamera {
    target: glam::Vec3,
    yaw: f32,
    pitch: f32,
    radius: f32,
    dragging: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self::new(Vec3::new(0.0, 0.0, 0.0), 10.)
    }
}

impl OrbitCamera {
    pub fn new(target: Vec3, radius: f32) -> Self {
        Self {
            target,
            yaw: 0.0f32.to_radians(),
            pitch: 0.0f32.to_radians(),
            radius,
            dragging: false,
        }
    }

    pub fn position(&self) -> Vec3 {
        let cos_pitch = self.pitch.cos();
        let sin_pitch = self.pitch.sin();
        let cos_yaw = self.yaw.cos();
        let sin_yaw = self.yaw.sin();

        self.target
            + glam::Vec3::new(
                self.radius * cos_pitch * sin_yaw,
                self.radius * sin_pitch,
                self.radius * cos_pitch * cos_yaw,
            )
    }

    pub fn target(&self) -> Vec3 {
        self.target
    }

    /// Looks at `target` from `radius` away, keeping the direction.
    pub fn frame(&mut self, target: Vec3, radius: f32) {
        self.target = target;
        self.radius = radius;
    }

    fn view_matrix(&self) -> Mat4 {
        Mat4::look_at_rh(self.position(), self.target, Vec3::Y)
    }

    /// Where it is and how it is turned.
    pub fn world_from_view(&self) -> Mat4 {
        self.view_matrix().inverse()
    }

    pub fn view_projection(&self, aspect_ratio: f32) -> Mat4 {
        let view = self.view_matrix();
        let projection =
            Mat4::perspective_infinite_reverse_rh(45.0f32.to_radians(), aspect_ratio, 0.1);
        projection * view
    }

    pub fn set_dragging(&mut self, dragging: bool) {
        self.dragging = dragging
    }

    pub fn radius_delta(&mut self, delta: f32) {
        self.radius -= delta;
        //TODO maybe clamp?
    }
    pub fn yaw_pitch_delta(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch -= pitch;
        // Prevent camera flipping over.
        self.pitch = self
            .pitch
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
    }

    pub fn dragging(&self) -> bool {
        self.dragging
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_shaders::mirrors;

    use super::*;

    #[test]
    fn the_world_is_seen_right_handed() {
        // At yaw and pitch zero it looks from `+z`.
        let mut camera = OrbitCamera::default();
        let seen = |point| camera.view_projection(1.5).project_point3(point);
        assert!(seen(Vec3::X).x > 0.0 && seen(Vec3::Y).y > 0.0);
        // Reversed depth: what is nearer is larger.
        assert!(seen(Vec3::Z).z > seen(-Vec3::Z).z);

        camera.yaw_pitch_delta(2.3, -0.7);
        assert!(!mirrors(camera.view_projection(1.5)));
    }
}
