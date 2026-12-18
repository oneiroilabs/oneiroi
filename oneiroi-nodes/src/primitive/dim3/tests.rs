use glam::{Quat, Vec2, Vec3};

use super::*;
use crate::{
    instance::{Placeable, Placement},
    nurbs_surface::NurbsPatch,
    surface::Surface,
};

/// Turned and moved somewhere awkward, so that nothing holds only because
/// a primitive is around the origin.
fn awkward() -> Frame {
    Frame {
        rotation: Quat::from_euler(glam::EulerRot::XYZ, 0.4, -1.1, 2.3).to_array(),
        origin: Vec3::new(3.0, -2.0, 0.5),
    }
}

/// Points all over a patch, the edges included, with `u` and `v`.
fn grid<S: Surface>(patch: &S, steps: usize) -> Vec<(f32, f32, Vec3, Vec3)> {
    let at = |step: usize| step as f32 / steps as f32;
    (0..=steps)
        .flat_map(|i| {
            (0..=steps).map(move |j| {
                let (point, normal) = patch.point(at(i), at(j));
                (at(i), at(j), point, normal)
            })
        })
        .collect()
}

/// Where `point` is in `frame`, around its origin and not turned.
fn local(frame: &Frame, point: Vec3) -> Vec3 {
    frame.rotation().inverse() * (point - frame.origin)
}

/// The gradient of `f` at `point`, by central differences.
fn gradient(f: impl Fn(Vec3) -> f32, point: Vec3) -> Vec3 {
    let h = 1e-3;
    Vec3::new(
        f(point + Vec3::X * h) - f(point - Vec3::X * h),
        f(point + Vec3::Y * h) - f(point - Vec3::Y * h),
        f(point + Vec3::Z * h) - f(point - Vec3::Z * h),
    ) / (2.0 * h)
}

/// One face of a primitive as something to check points against: how far
/// a point is from it (`0` on it, signed like an implicit surface, outside
/// above), and whether a point is within the part of that surface the face
/// covers.
struct Face {
    implicit: Box<dyn Fn(Vec3) -> f32>,
    covers: Box<dyn Fn(Vec3) -> bool>,
    /// How large it is, which tolerances are relative to.
    size: f32,
}

impl Face {
    /// Checks that `point` is on the face and `normal` is the outward unit
    /// normal there: along the gradient of the implicit surface.
    fn check(&self, what: &str, point: Vec3, normal: Vec3) {
        let off = (self.implicit)(point);
        assert!(
            off.abs() < 1e-4 * self.size,
            "{what}: {point} is {off} off the surface"
        );
        assert!((self.covers)(point), "{what}: {point} is beside the face");
        assert!(
            (normal.length() - 1.0).abs() < 1e-4,
            "{what}: the normal {normal} at {point} is not a unit vector"
        );
        let expected = gradient(&self.implicit, point).normalize();
        assert!(
            normal.dot(expected) > 1.0 - 1e-4,
            "{what}: the normal at {point} is {normal}, the gradient says {expected}"
        );
    }
}

fn sphere_face(sphere: Sphere) -> Face {
    Face {
        implicit: Box::new(move |point| sphere.implicit(point)),
        covers: Box::new(|_| true),
        size: sphere.radii().max_element(),
    }
}

fn torus_face(torus: Torus) -> Face {
    let (major, minor) = torus.radii();
    Face {
        // The implicit form of the torus grows like the square of the
        // distance; its square root is the distance itself.
        implicit: Box::new(move |point| {
            let local = local(torus.frame(), point);
            let ring = Vec2::new(local.x, local.z).length() - major;
            Vec2::new(ring, local.y).length() - minor
        }),
        covers: Box::new(|_| true),
        size: major + minor,
    }
}

/// Face `face` of something round on `frame`.
fn round_face(frame: Frame, bottom: f32, top: f32, height: f32, face: round::Face) -> Face {
    let size = bottom.max(top).max(height);
    let slack = 1e-4 * size;
    let radial = move |point: Vec3| {
        let local = local(&frame, point);
        (Vec2::new(local.x, local.z).length(), local.y)
    };
    match face {
        round::Face::Side => Face {
            implicit: Box::new(move |point| {
                let (out, up) = radial(point);
                // How far out the side is at that height, along the slant.
                let slant = Vec2::new(height, bottom - top).normalize();
                (out - (bottom + (top - bottom) * up / height)) * slant.x
            }),
            covers: Box::new(move |point| {
                let up = radial(point).1;
                up > -slack && up < height + slack
            }),
            size,
        },
        round::Face::Bottom => Face {
            implicit: Box::new(move |point| -radial(point).1),
            covers: Box::new(move |point| radial(point).0 < bottom + slack),
            size,
        },
        round::Face::Top => Face {
            implicit: Box::new(move |point| radial(point).1 - height),
            covers: Box::new(move |point| radial(point).0 < top + slack),
            size,
        },
    }
}

fn cylinder_face(cylinder: Cylinder) -> Face {
    let (r, h) = (cylinder.radius(), cylinder.height());
    round_face(*cylinder.frame(), r, r, h, cylinder.face())
}

fn cone_face(cone: Cone) -> Face {
    let (bottom, top, height) = cone.sizes();
    round_face(*cone.frame(), bottom, top, height, cone.face())
}

fn disk_face(disk: Disk) -> Face {
    let (frame, radius) = (*disk.frame(), disk.radius());
    Face {
        implicit: Box::new(move |point| local(&frame, point).y),
        covers: Box::new(move |point| {
            let local = local(&frame, point);
            Vec2::new(local.x, local.z).length() < radius * (1.0 + 1e-4)
        }),
        size: radius,
    }
}

fn plane_face(plane: Plane) -> Face {
    let (frame, half) = (*plane.frame(), plane.size() * 0.5);
    Face {
        implicit: Box::new(move |point| local(&frame, point).y),
        covers: Box::new(move |point| {
            let local = local(&frame, point);
            local.x.abs() <= half.x * (1.0 + 1e-4) && local.z.abs() <= half.y * (1.0 + 1e-4)
        }),
        size: half.max_element(),
    }
}

fn spheres() -> Vec<Sphere> {
    vec![
        Sphere::new(Vec3::splat(1.5)),
        Sphere::at(awkward(), Vec3::new(2.0, 0.5, 1.0)),
    ]
}

fn tori() -> Vec<Torus> {
    vec![Torus::new(1.0, 0.25), Torus::at(awkward(), 2.0, 0.75)]
}

fn cylinders() -> Vec<Cylinder> {
    let mut cylinders = Cylinder::faces(0.5, 2.0, Caps::Both);
    cylinders.extend(
        Cylinder::faces(1.5, 0.25, Caps::Both)
            .iter()
            .map(|face| Cylinder::at(awkward(), 1.5, 0.25, face.face())),
    );
    cylinders
}

fn cones() -> Vec<Cone> {
    let mut cones = Cone::faces(1.0, 0.0, 2.0, Caps::Both);
    cones.extend(
        Cone::faces(0.5, 1.5, 1.0, Caps::Both)
            .iter()
            .map(|face| Cone::at(awkward(), 0.5, 1.5, 1.0, face.face())),
    );
    cones
}

fn disks() -> Vec<Disk> {
    vec![Disk::new(0.75), Disk::at(awkward(), 2.0)]
}

fn planes() -> Vec<Plane> {
    vec![
        Plane::new(1.0, 3.0),
        Plane::at(awkward(), Vec2::new(2.0, 0.5)),
    ]
}

#[test]
fn points_are_on_the_shape_and_normals_point_out_along_the_gradient() {
    for sphere in spheres() {
        let face = sphere_face(sphere);
        for (u, v, point, normal) in grid(&sphere, 16) {
            face.check(&format!("sphere at {u} {v}"), point, normal);
        }
    }
    for torus in tori() {
        let face = torus_face(torus);
        for (u, v, point, normal) in grid(&torus, 16) {
            face.check(&format!("torus at {u} {v}"), point, normal);
        }
    }
    for cylinder in cylinders() {
        let face = cylinder_face(cylinder);
        for (u, v, point, normal) in grid(&cylinder, 16) {
            let what = format!("cylinder face {:?} at {u} {v}", cylinder.face());
            face.check(&what, point, normal);
        }
    }
    for cone in cones() {
        let face = cone_face(cone);
        for (u, v, point, normal) in grid(&cone, 16) {
            // The apex of a pointed cone is on the side at every angle, and
            // its normal is the one of the side along that angle, which no
            // single gradient can say.
            if cone.face() == round::Face::Side && cone.sizes().1 == 0.0 && u == 1.0 {
                continue;
            }
            face.check(
                &format!("cone face {:?} at {u} {v}", cone.face()),
                point,
                normal,
            );
        }
    }
    for disk in disks() {
        let face = disk_face(disk);
        for (u, v, point, normal) in grid(&disk, 16) {
            face.check(&format!("disk at {u} {v}"), point, normal);
        }
    }
    for plane in planes() {
        let face = plane_face(plane);
        for (u, v, point, normal) in grid(&plane, 16) {
            face.check(&format!("plane at {u} {v}"), point, normal);
        }
    }
}

/// Checks that `v` along and `u` across, the way the triangles of a mesh
/// are wound, turn counter-clockwise seen from where the normal points:
/// what a mesh of it relies on to face outwards.
fn winds_outwards<S: Surface>(what: &str, patch: &S) {
    let h = 1e-3;
    for i in 1..8 {
        for j in 0..8 {
            let (u, v) = (i as f32 / 8.0, j as f32 / 8.0 + 0.01);
            let (point, normal) = patch.point(u, v);
            let along = patch.point(u + h, v).0 - point;
            let across = patch.point(u, v + h).0 - point;
            let wound = across.cross(along).normalize_or_zero();
            assert!(
                wound.dot(normal) > 0.99,
                "{what}: wound towards {wound} at {u} {v}, the normal is {normal}"
            );
        }
    }
}

#[test]
fn triangles_turn_the_same_way_as_the_normals() {
    for sphere in spheres() {
        winds_outwards("sphere", &sphere);
    }
    for torus in tori() {
        winds_outwards("torus", &torus);
    }
    for cylinder in cylinders() {
        winds_outwards(&format!("cylinder face {:?}", cylinder.face()), &cylinder);
    }
    for cone in cones() {
        // A cap of nothing at the top of a pointed cone has no triangles.
        if cone.face() == round::Face::Top && cone.sizes().1 == 0.0 {
            continue;
        }
        winds_outwards(&format!("cone face {:?}", cone.face()), &cone);
    }
    for disk in disks() {
        winds_outwards("disk", &disk);
    }
    for plane in planes() {
        winds_outwards("plane", &plane);
    }
}

/// Checks that the edge at `v = 0` is the one at `v = 1`, to the bit.
fn closes<S: Surface>(what: &str, patch: &S) {
    for i in 0..=16 {
        let u = i as f32 / 16.0;
        assert_eq!(
            patch.point(u, 0.0).0,
            patch.point(u, 1.0).0,
            "{what}: open at {u}"
        );
    }
}

#[test]
fn faces_meet_and_close_without_a_gap() {
    // Where a cap meets the side, both have the same points, to the bit:
    // drawn on their own they can not leave a crack.
    for (faces, name) in [
        (&cylinders()[..3], "cylinder"),
        (&cylinders()[3..], "moved"),
    ] {
        let [side, bottom, top] = [faces[0], faces[1], faces[2]];
        for j in 0..=32 {
            let v = j as f32 / 32.0;
            assert_eq!(
                side.point(0.0, v).0,
                bottom.point(1.0, v).0,
                "{name} at {v}"
            );
            assert_eq!(side.point(1.0, v).0, top.point(0.0, v).0, "{name} at {v}");
        }
    }
    for faces in [&cones()[..3], &cones()[3..]] {
        let [side, bottom, top] = [faces[0], faces[1], faces[2]];
        for j in 0..=32 {
            let v = j as f32 / 32.0;
            assert_eq!(side.point(0.0, v).0, bottom.point(1.0, v).0);
            assert_eq!(side.point(1.0, v).0, top.point(0.0, v).0);
        }
    }
    // What goes around closes where it started.
    for sphere in spheres() {
        closes("sphere", &sphere);
        // And the poles are points.
        for u in [0.0, 1.0] {
            let pole = sphere.point(u, 0.0).0;
            for j in 0..=16 {
                assert_eq!(sphere.point(u, j as f32 / 16.0).0, pole);
            }
        }
    }
    for torus in tori() {
        closes("torus", &torus);
        for j in 0..=16 {
            let v = j as f32 / 16.0;
            assert_eq!(
                torus.point(0.0, v).0,
                torus.point(1.0, v).0,
                "around the ring"
            );
        }
    }
    for cylinder in cylinders() {
        closes("cylinder", &cylinder);
    }
    for cone in cones() {
        closes("cone", &cone);
    }
    for disk in disks() {
        closes("disk", &disk);
    }
}

/// Checks that the box of `patch` holds every point of it, and that it is
/// no larger than it has to be: points come close to each of its sides.
fn tight<S: Surface>(what: &str, patch: &S) {
    let (min, max) = patch.extent();
    let slack = (max - min).max_element() * 1e-4 + 1e-6;
    let (mut low, mut high) = (Vec3::MAX, Vec3::MIN);
    for (_, _, point, _) in grid(patch, 256) {
        assert!(
            point.cmpge(min - slack).all() && point.cmple(max + slack).all(),
            "{what}: {point} is outside of {min} to {max}"
        );
        (low, high) = (low.min(point), high.max(point));
    }
    let loose = (low - min).max(max - high).max_element();
    assert!(
        loose <= (max - min).max_element() * 1e-3,
        "{what}: the box is {loose} larger than the points, {min} to {max} for {low} to {high}"
    );
}

#[test]
fn boxes_hold_every_point_and_no_more() {
    for sphere in spheres() {
        tight("sphere", &sphere);
    }
    for torus in tori() {
        tight("torus", &torus);
    }
    for cylinder in cylinders() {
        tight(&format!("cylinder face {:?}", cylinder.face()), &cylinder);
    }
    for cone in cones() {
        tight(&format!("cone face {:?}", cone.face()), &cone);
    }
    for disk in disks() {
        tight("disk", &disk);
    }
    for plane in planes() {
        tight("plane", &plane);
    }
}

/// Checks that `patch` placed by `place` is where its points go, with its
/// normals turned along.
fn placed_alike<P: Placeable + Surface>(what: &str, patch: &P) {
    let place = Placement {
        rotation: glam::Mat3::from_quat(Quat::from_euler(glam::EulerRot::YXZ, 1.0, 0.3, -0.7)),
        scale: 1.75,
        offset: Vec3::new(-1.0, 4.0, 2.0),
    };
    let placed = patch.placed(&place);
    for ((u, v, point, normal), (_, _, moved, turned)) in
        grid(patch, 8).into_iter().zip(grid(&placed, 8))
    {
        let expected = place.point(point);
        assert!(
            moved.distance(expected) < 1e-4 * expected.length().max(1.0),
            "{what} at {u} {v}: {moved}, not {expected}"
        );
        assert!(
            turned.distance(place.rotation * normal) < 1e-4,
            "{what} at {u} {v}: the normal {turned} is not turned along"
        );
    }
}

#[test]
fn a_placed_primitive_is_where_its_points_go() {
    for sphere in spheres() {
        placed_alike("sphere", &sphere);
    }
    for torus in tori() {
        placed_alike("torus", &torus);
    }
    for cylinder in cylinders() {
        placed_alike("cylinder", &cylinder);
    }
    for cone in cones() {
        placed_alike("cone", &cone);
    }
    for disk in disks() {
        placed_alike("disk", &disk);
    }
    for plane in planes() {
        placed_alike("plane", &plane);
    }
}

/// Checks that the NURBS surface of `primitive` is the same surface: all
/// of its points are on `face` with the same normals there, and they cover
/// as much as the primitive does.
fn same_as_nurbs<T: ToNurbs>(what: &str, primitive: &T, face: &Face, patches: usize) {
    let nurbs = primitive.to_nurbs();
    assert_eq!(nurbs.len(), patches, "{what}");
    let (mut low, mut high) = (Vec3::MAX, Vec3::MIN);
    for (index, patch) in nurbs.iter().enumerate() {
        for (u, v, point, normal) in grid::<NurbsPatch>(patch, 8) {
            face.check(&format!("{what}, patch {index} at {u} {v}"), point, normal);
        }
        for (_, _, point, _) in grid::<NurbsPatch>(patch, 64) {
            (low, high) = (low.min(point), high.max(point));
        }
    }
    let (min, max) = primitive.extent();
    let off = (low - min).abs().max((high - max).abs()).max_element();
    assert!(
        off < 1e-3 * face.size,
        "{what}: the NURBS surface reaches from {low} to {high}, the primitive from {min} to {max}"
    );
}

#[test]
fn the_nurbs_surface_of_a_primitive_is_the_same_surface() {
    for sphere in spheres() {
        same_as_nurbs("sphere", &sphere, &sphere_face(sphere), 8);
    }
    for torus in tori() {
        same_as_nurbs("torus", &torus, &torus_face(torus), 16);
    }
    for cylinder in cylinders() {
        let what = format!("cylinder face {:?}", cylinder.face());
        same_as_nurbs(&what, &cylinder, &cylinder_face(cylinder), 4);
    }
    for cone in cones() {
        let what = format!("cone face {:?}", cone.face());
        // A cap of nothing at the top of a pointed cone has no normal.
        if cone.face() == round::Face::Top && cone.sizes().1 == 0.0 {
            continue;
        }
        let face = cone_face(cone);
        let nurbs = cone.to_nurbs();
        assert_eq!(nurbs.len(), 4, "{what}");
        for patch in &nurbs {
            for (u, v, point, normal) in grid(patch, 8) {
                // At the apex every NURBS patch has the normal of a point
                // just below it; no single gradient says what it is.
                if cone.face() == round::Face::Side && cone.sizes().1 == 0.0 && u == 1.0 {
                    continue;
                }
                face.check(&format!("{what} at {u} {v}"), point, normal);
            }
        }
    }
    for disk in disks() {
        same_as_nurbs("disk", &disk, &disk_face(disk), 4);
    }
    for plane in planes() {
        same_as_nurbs("plane", &plane, &plane_face(plane), 1);
    }
}

#[test]
fn caps_say_which_faces_there_are() {
    use round::Face::{Bottom, Side, Top};
    let faces = |caps| -> Vec<round::Face> {
        Cylinder::faces(1.0, 1.0, caps)
            .iter()
            .map(Cylinder::face)
            .collect()
    };
    assert_eq!(faces(Caps::Both), [Side, Bottom, Top]);
    assert_eq!(faces(Caps::Bottom), [Side, Bottom]);
    assert_eq!(faces(Caps::Top), [Side, Top]);
    assert_eq!(faces(Caps::None), [Side]);

    // The input is the index of the choice, which is the number of the
    // caps, and a word read back is the caps it was made from.
    for (caps, name) in [
        (Caps::Both, "both"),
        (Caps::Bottom, "bottom"),
        (Caps::Top, "top"),
        (Caps::None, "none"),
    ] {
        assert_eq!(Caps::CHOICES[caps as usize], name);
        assert_eq!(Caps::from_word(caps as u32), caps);
    }
    for face in [Side, Bottom, Top] {
        assert_eq!(round::Face::from_word(face as u32), face);
    }
}

/// How far apart two points close to each other are in meters, for every
/// step of `step` (in `u` and `v`) over a patch, against how far apart
/// they are on it: the worst ratio, which is `1` for an exact length. Only
/// where `keep` says the length is meant to be exact.
fn stretch<S: Surface>(patch: &S, step: Vec2, keep: impl Fn(f32, f32) -> bool) -> f32 {
    let mut worst: f32 = 1.0;
    let steps = 16;
    for i in 0..steps {
        for j in 0..steps {
            let (u, v) = (
                (i as f32 + 0.5) / steps as f32,
                (j as f32 + 0.5) / steps as f32,
            );
            if !keep(u, v) {
                continue;
            }
            let (a, b) = (patch.point(u, v).0, patch.point(u + step.x, v + step.y).0);
            let meters = patch
                .meters(u, v)
                .distance(patch.meters(u + step.x, v + step.y));
            let ratio = meters / a.distance(b);
            worst = if (ratio - 1.0).abs() > (worst - 1.0).abs() {
                ratio
            } else {
                worst
            };
        }
    }
    worst
}

/// A step in meters on a primitive is a step as long on it, both ways:
/// images laid on in meters are their size everywhere, whatever the size
/// of the primitive. A sphere is exact along its equator and its
/// meridians, a torus around its tube, a cone up its slant.
#[test]
fn meters_of_primitives_are_as_long_as_the_surface() {
    let (along, around) = (Vec2::new(1e-3, 0.0), Vec2::new(0.0, 1e-3));
    let all = |_: f32, _: f32| true;
    let exact = |ratio: f32, what: &str| {
        assert!((ratio - 1.0).abs() < 0.01, "{what}: {ratio}");
    };
    let plane = Plane::at(awkward(), Vec2::new(3.0, 0.5));
    exact(stretch(&plane, along, all), "plane along");
    exact(stretch(&plane, around, all), "plane across");
    let disk = Disk::at(awkward(), 2.5);
    exact(stretch(&disk, along, all), "disk out");
    exact(stretch(&disk, around, all), "disk around");
    for face in [round::Face::Side, round::Face::Bottom, round::Face::Top] {
        let cylinder = Cylinder::at(awkward(), 0.7, 4.0, face);
        exact(stretch(&cylinder, along, all), "cylinder along");
        exact(stretch(&cylinder, around, all), "cylinder around");
        let cone = Cone::at(awkward(), 1.5, 0.5, 2.0, face);
        exact(stretch(&cone, along, all), "cone along");
        exact(stretch(&cone, around, all), "cone around");
    }
    let sphere = Sphere::at(awkward(), Vec3::splat(1.8));
    exact(stretch(&sphere, along, all), "sphere pole to pole");
    let equator = |u: f32, _: f32| (u - 0.5).abs() < 0.04;
    exact(
        stretch(&sphere, around, equator),
        "sphere around its equator",
    );
    let torus = Torus::at(awkward(), 3.0, 0.4);
    exact(stretch(&torus, around, all), "torus around its tube");
    // Around the ring through the middle of the tube, where it faces up
    // and down: only there, so only at those `v`.
    for v in [0.25, 0.75] {
        for u in [0.1, 0.4, 0.8] {
            let ratio = torus.meters(u + 1e-3, v).distance(torus.meters(u, v))
                / torus.point(u + 1e-3, v).0.distance(torus.point(u, v).0);
            exact(ratio, "torus around its ring");
        }
    }
}
