//! Turning primitives into NURBS surfaces, for what needs control points.

use std::marker::PhantomData;

use glam::{Vec2, Vec3, Vec4, Vec4Swizzles};
use oneiroi_core::{
    cost,
    node::{
        DeviceCaps, GenericPort, GpuKernel, GpuOutput, Inputs, NodeDef, NodeRegistry, Outputs,
        PortDecl,
    },
    wgsl,
    wgsl::ROTATE_WGSL,
};

use super::{Cone, Cylinder, Disk, Plane, PrimitivePose, Sphere, Torus, rotate, round::Face};
use crate::{
    bounds,
    generic::variant,
    nurbs_surface::{NurbsPatch, arc_around},
    reference::{Placeable, Placement},
    surface::Surface,
};

describe_trait! {
    /// An exact primitive surface: a sphere, a torus, a cylinder, a cone, a
    /// disk or a plane. It is kept as the few numbers it is made of, and
    /// turned into a NURBS surface only where control points are needed.
    pub const PRIMITIVE = "primitive" { kinds: [Surface] }
}

/// A primitive which can be turned into a NURBS surface, exactly: NURBS
/// are exact for all of them. Every one of a type becomes as many patches,
/// [`ToNurbs::PATCHES`], whatever its size, so where each one's patches
/// are is known without looking at it, on the GPU as well. A face which
/// has shrunk to nothing, like the top of a pointed cone, still has its
/// patches: they are a single point.
pub trait ToNurbs: Surface + Placeable {
    /// How many patches every one of the type becomes.
    const PATCHES: u32;

    /// The kernel of [`TO_NURBS`] for the type: `const TO_NURBS_PATCHES`,
    /// the same as [`ToNurbs::PATCHES`], and `fn to_nurbs_patch(index: u32)
    /// -> NurbsPatch`, patch `index % PATCHES` of primitive `index /
    /// PATCHES`, the same as [`ToNurbs::patch`].
    const KERNEL: &'static str;

    /// Patch `index` of the same surface, below [`ToNurbs::PATCHES`].
    fn patch(&self, index: u32) -> NurbsPatch;

    /// All patches of the same surface.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        (0..Self::PATCHES).map(|index| self.patch(index)).collect()
    }
}

/// The WGSL every kernel of [`TO_NURBS`] starts with, then `$body`.
macro_rules! kernel {
    ($body:literal) => {
        wgsl!(
            ROTATE_WGSL,
            Face::WGSL,
            include_str!("primitive.wgsl"),
            include_str!("../../nurbs_arc.wgsl"),
            include_str!("to_nurbs.wgsl"),
            $body
        )
    };
}

/// A quarter of a turn, in radians.
const QUARTER: f32 = std::f32::consts::FRAC_PI_2;

/// A piece of the profile which is turned around `y`: the control points
/// of a rational cubic in the plane of `x` and `y`, and where along the
/// whole profile it is. The same as `ToNurbsProfile` on the GPU.
struct Profile {
    points: [Vec4; 4],
    along: [f32; 2],
}

/// Straight from `a` to `b`, starting `from` along the profile.
fn line(a: Vec2, b: Vec2, from: f32) -> Profile {
    let points = [0.0, 1.0, 2.0, 3.0].map(|i: f32| {
        let t = i / 3.0;
        (a * (1.0 - t) + b * t).extend(0.0).extend(1.0)
    });
    Profile {
        points,
        along: [from, from + a.distance(b)],
    }
}

/// Quarter `index` of a circle of `radius` around `x = shift`, starting at
/// the angle `start`.
fn quarter(radius: f32, start: f32, shift: f32, index: u32) -> Profile {
    let points = arc_around(Vec3::X * radius, Vec3::Z, start, start + QUARTER, 1.0)
        .map(|point| point + Vec4::X * shift * point.w);
    let length = radius * QUARTER;
    Profile {
        points,
        along: [index as f32 * length, (index + 1) as f32 * length],
    }
}

/// `profile` turned around `y` by quarter `turn`, scaled by `scale` and put
/// where `pose` is.
fn revolved(profile: &Profile, turn: u32, scale: Vec3, pose: &PrimitivePose) -> NurbsPatch {
    let (from, to) = (QUARTER * turn as f32, QUARTER * (turn + 1) as f32);
    let points = profile.points.map(|point| {
        arc_around(point.xyz() / point.w, Vec3::Y, from, to, point.w)
            .map(|q| (rotate(pose.rotation, q.xyz() * scale) + pose.origin * q.w).extend(q.w))
    });
    let around = [turn as f32 / 4.0, (turn + 1) as f32 / 4.0];
    NurbsPatch::new(points, profile.along, around)
}

impl ToNurbs for Sphere {
    /// Half a circle turned around: eight patches, a quarter of a turn and
    /// half of the way from pole to pole each. Scaled to an ellipsoid,
    /// which keeps it exact.
    const PATCHES: u32 = 8;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 8u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let sphere = in_surface(index / 8u);
    let k = index % 8u;
    let quadrant = k / 4u;
    let profile = to_nurbs_quarter(1.0, TO_NURBS_QUARTER * (f32(quadrant) - 1.0), 0.0, quadrant);
    return to_nurbs_revolved(profile, k % 4u, sphere.radii, sphere.rotation, sphere.origin);
}
"
    );

    fn patch(&self, index: u32) -> NurbsPatch {
        let quadrant = index / 4;
        let profile = quarter(1.0, QUARTER * (quadrant as f32 - 1.0), 0.0, quadrant);
        revolved(&profile, index % 4, self.radii(), self.pose())
    }
}

impl ToNurbs for Torus {
    /// A circle around the ring turned around: sixteen patches.
    const PATCHES: u32 = 16;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 16u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let torus = in_surface(index / 16u);
    let k = index % 16u;
    let quadrant = k / 4u;
    let profile = to_nurbs_quarter(abs(torus.minor), TO_NURBS_QUARTER * f32(quadrant), torus.major, quadrant);
    return to_nurbs_revolved(profile, k % 4u, vec3<f32>(1.0), torus.rotation, torus.origin);
}
"
    );

    fn patch(&self, index: u32) -> NurbsPatch {
        let (major, minor) = self.radii();
        let quadrant = index / 4;
        let profile = quarter(minor.abs(), QUARTER * quadrant as f32, major, quadrant);
        revolved(&profile, index % 4, Vec3::ONE, self.pose())
    }
}

/// The profile of face `face` of something round, see [`super::round`].
/// The same as `to_nurbs_round` on the GPU.
fn round_profile(bottom: f32, top: f32, height: f32, face: Face) -> Profile {
    match face {
        Face::Side => line(Vec2::new(bottom, 0.0), Vec2::new(top, height), 0.0),
        Face::Bottom => line(Vec2::ZERO, Vec2::new(bottom, 0.0), 0.0),
        Face::Top => line(Vec2::new(top, height), Vec2::new(0.0, height), 0.0),
    }
}

impl ToNurbs for Cylinder {
    /// A line turned around: four patches per face.
    const PATCHES: u32 = 4;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 4u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let cylinder = in_surface(index / 4u);
    let profile = to_nurbs_round(cylinder.radius, cylinder.radius, cylinder.height, cylinder.face);
    return to_nurbs_revolved(profile, index % 4u, vec3<f32>(1.0), cylinder.rotation, cylinder.origin);
}
"
    );

    fn patch(&self, index: u32) -> NurbsPatch {
        let profile = round_profile(self.radius(), self.radius(), self.height(), self.face());
        revolved(&profile, index, Vec3::ONE, self.pose())
    }
}

impl ToNurbs for Cone {
    /// A line turned around: four patches per face.
    const PATCHES: u32 = 4;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 4u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let cone = in_surface(index / 4u);
    let profile = to_nurbs_round(cone.bottom, cone.top, cone.height, cone.face);
    return to_nurbs_revolved(profile, index % 4u, vec3<f32>(1.0), cone.rotation, cone.origin);
}
"
    );

    fn patch(&self, index: u32) -> NurbsPatch {
        let (bottom, top, height) = self.sizes();
        let profile = round_profile(bottom, top, height, self.face());
        revolved(&profile, index, Vec3::ONE, self.pose())
    }
}

impl ToNurbs for Disk {
    /// A line from the rim to the middle turned around: four patches.
    const PATCHES: u32 = 4;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 4u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let disk = in_surface(index / 4u);
    let profile = to_nurbs_line(vec2<f32>(disk.radius, 0.0), vec2<f32>(0.0), 0.0);
    return to_nurbs_revolved(profile, index % 4u, vec3<f32>(1.0), disk.rotation, disk.origin);
}
"
    );

    fn patch(&self, index: u32) -> NurbsPatch {
        let profile = line(Vec2::new(self.radius(), 0.0), Vec2::ZERO, 0.0);
        revolved(&profile, index, Vec3::ONE, self.pose())
    }
}

impl ToNurbs for Plane {
    /// A single flat patch.
    const PATCHES: u32 = 1;

    const KERNEL: &'static str = kernel!(
        "
const TO_NURBS_PATCHES: u32 = 1u;

fn to_nurbs_patch(index: u32) -> NurbsPatch {
    let plane = in_surface(index);
    var rows: array<mat4x4<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        for (var j = 0u; j < 4u; j++) {
            let u = f32(i) / 3.0;
            let v = f32(j) / 3.0;
            let local = vec3<f32>(plane.size.x * (v - 0.5), 0.0, plane.size.y * (0.5 - u));
            rows[i][j] = vec4<f32>(quat_rotate(plane.rotation, local) + plane.origin, 1.0);
        }
    }
    return NurbsPatch(rows[0], rows[1], rows[2], rows[3], vec2<f32>(0.0, plane.size.y), vec2<f32>(0.0, plane.size.x));
}
"
    );

    fn patch(&self, _: u32) -> NurbsPatch {
        let size = self.size();
        let points = [0, 1, 2, 3].map(|i| {
            [0, 1, 2, 3].map(|j| {
                let (u, v) = (i as f32 / 3.0, j as f32 / 3.0);
                let local = Vec3::new(size.x * (v - 0.5), 0.0, size.y * (0.5 - u));
                self.pose().point(local).extend(1.0)
            })
        });
        NurbsPatch::new(points, [0.0, size.y], [0.0, size.x])
    }
}

generic_node! {
    /// The NURBS surface of a primitive, exactly the same surface but made
    /// of control points: what bending, twisting and the like need.
    ///
    /// A primitive linked to a port which takes a NURBS surface goes
    /// through this on its own, so it is only needed to make that visible.
    pub static TO_NURBS = "surface.to_nurbs" {
        label: "To NURBS Surface",
        category: "Surface",
        inputs {
            /// The primitives.
            port GenericPort::implementing("surface", PRIMITIVE).grouped(), "Primitives";
        }
        outputs {
            /// A NURBS surface for each of them.
            port GenericPort::exact::<NurbsPatch>("nurbs").grouped(), "NURBS surfaces";
        }
    }
}

struct Ports<T>(PhantomData<T>);

impl<T: ToNurbs> Ports<T> {
    const INPUTS: &'static [PortDecl] = &[PortDecl::new::<T>("surface").grouped()];
    const OUTPUTS: &'static [PortDecl] = &[PortDecl::new::<NurbsPatch>("nurbs").grouped()];
    const GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: T::KERNEL,
        outputs: &[
            GpuOutput {
                entry: "to_nurbs_patch",
                len: Self::len,
                words: None,
            },
            GpuOutput {
                entry: "to_nurbs_offset",
                len: Self::groups,
                words: Some(Self::offsets),
            },
        ],
        requires: DeviceCaps::NONE,
        // Where the primitives of every group start says where their
        // patches do.
        reads: &[1],
        accepts: None,
        examples: &[Self::example],
        work: cost::measure,
        stages: &[],
    }];

    fn len(inputs: &Inputs<'_>) -> usize {
        inputs.len(0) * T::PATCHES as usize
    }

    fn groups(inputs: &Inputs<'_>) -> usize {
        inputs.group_count(0) + 1
    }

    fn offsets(inputs: &Inputs<'_>) -> Vec<u32> {
        let mut offsets = vec![0];
        for group in inputs.groups(0) {
            offsets.push(offsets.last().unwrap() + group.len() as u32 * T::PATCHES);
        }
        offsets
    }

    /// The examples of the type, and the same turned and moved somewhere
    /// awkward, so that nothing holds only around the origin.
    fn example() -> Vec<Vec<u32>> {
        let place = Placement {
            rotation: glam::Mat3::from_euler(glam::EulerRot::XYZ, 0.4, -1.1, 2.3),
            scale: 1.5,
            offset: Vec3::new(3.0, -2.0, 0.5),
        };
        let mut values = Vec::new();
        let mut offsets = vec![0];
        for (examples, groups) in T::examples() {
            for group in groups.windows(2) {
                values.extend_from_slice(&examples[group[0] as usize..group[1] as usize]);
                offsets.push(values.len() as u32);
            }
            values.extend(examples.iter().map(|value| value.placed(&place)));
            offsets.push(values.len() as u32);
        }
        vec![bytemuck::cast_slice(&values).to_vec(), offsets]
    }
}

fn to_nurbs<T: ToNurbs>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let primitives = inputs.get::<T>(0);
    let mut patches = Vec::with_capacity(primitives.len() * T::PATCHES as usize);
    let mut offsets = vec![0];
    for surface in inputs.groups(0) {
        for primitive in &primitives[surface] {
            patches.extend((0..T::PATCHES).map(|index| primitive.patch(index)));
        }
        offsets.push(patches.len() as u32);
    }
    outputs.set(0, &patches);
    outputs.set_groups(0, &offsets);
}

/// Makes `T` a primitive: [`TO_NURBS`] takes it, and so does every port
/// which takes a NURBS surface.
fn register_primitive<T: ToNurbs>(registry: &mut NodeRegistry) {
    let node = variant(&TO_NURBS, T::NAME, |id| NodeDef {
        id,
        inputs: Ports::<T>::INPUTS,
        outputs: Ports::<T>::OUTPUTS,
        version: 2,
        cpu: to_nurbs::<T>,
        bounds: Some(bounds::as_given),
        gpu: Ports::<T>::GPU,
    });
    registry.register_variant(&TO_NURBS, node);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_primitive::<Sphere>(registry);
    register_primitive::<Torus>(registry);
    register_primitive::<Cylinder>(registry);
    register_primitive::<Cone>(registry);
    register_primitive::<Disk>(registry);
    register_primitive::<Plane>(registry);
    registry.add_conversion(&TO_NURBS);
    registry.hide(TO_NURBS.id);
}
