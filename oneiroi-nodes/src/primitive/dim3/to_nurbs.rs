//! Turning primitives into NURBS surfaces, for what needs control points.

use std::marker::PhantomData;

use glam::{Mat3, Vec3, Vec4};
use oneiroi_core::node::{GenericPort, Inputs, NodeDef, NodeRegistry, Outputs, PortDecl};

use super::{Cone, Cylinder, Disk, Frame, Plane, Sphere, Torus, round::Face};
use crate::{
    curve::{nurbs::CubicNurbsSegmentCache, polyline},
    generic::version,
    instance::Placement,
    nurbs_surface::{NurbsPatch, arc, revolve},
    surface::Surface,
};

describe_trait! {
    /// An exact primitive surface: a sphere, a torus, a cylinder, a cone, a
    /// disk or a plane. It is kept as the few numbers it is made of, and
    /// turned into a NURBS surface only where control points are needed.
    pub const PRIMITIVE = "primitive" { label: "Primitive", hue: Teal }
}

/// A primitive which can be turned into a NURBS surface, exactly: NURBS
/// are exact for all of them.
pub trait ToNurbs: Surface {
    /// The patches of the same surface.
    fn to_nurbs(&self) -> Vec<NurbsPatch>;
}

/// `patches` of a shape around the origin put where `frame` is.
fn framed(patches: Vec<NurbsPatch>, frame: &Frame) -> Vec<NurbsPatch> {
    let place = Placement {
        rotation: Mat3::from_quat(frame.rotation()),
        scale: 1.0,
        offset: frame.origin,
    };
    patches.iter().map(|patch| patch.placed(&place)).collect()
}

/// The surface `profile` sweeps out turned all the way around `y`.
fn around(profile: &[CubicNurbsSegmentCache]) -> Vec<NurbsPatch> {
    revolve(profile, Vec3::Y, 360.0)
}

/// Straight from point to point, each `[x, y]` in the plane of `x` and `y`.
fn line(points: &[[f32; 2]]) -> Vec<CubicNurbsSegmentCache> {
    let points: Vec<_> = points.iter().map(|&[x, y]| Vec3::new(x, y, 0.0)).collect();
    polyline(&points, false)
}

impl ToNurbs for Sphere {
    /// Half a circle turned around: eight patches, a quarter of a turn and
    /// half of the way from pole to pole each. Scaled to an ellipsoid,
    /// which keeps it exact.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        let radii = self.radii().extend(1.0);
        let patches = around(&arc(1.0, -90.0, 90.0))
            .iter()
            .map(|patch| patch.mapped(|point| point * radii))
            .collect();
        framed(patches, self.frame())
    }
}

impl ToNurbs for Torus {
    /// A circle around the ring turned around: sixteen patches.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        let (major, minor) = self.radii();
        let circle: Vec<_> = arc(minor.abs(), 0.0, 360.0)
            .iter()
            .map(|segment| segment.translated(Vec3::X * major))
            .collect();
        framed(around(&circle), self.frame())
    }
}

/// The profile of face `face` of something round, see [`super::round`].
fn round_profile(bottom: f32, top: f32, height: f32, face: Face) -> Vec<CubicNurbsSegmentCache> {
    match face {
        Face::Side => line(&[[bottom, 0.0], [top, height]]),
        Face::Bottom => line(&[[0.0, 0.0], [bottom, 0.0]]),
        Face::Top => line(&[[top, height], [0.0, height]]),
    }
}

impl ToNurbs for Cylinder {
    /// A line turned around: four patches per face.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        let profile = round_profile(self.radius(), self.radius(), self.height(), self.face());
        framed(around(&profile), self.frame())
    }
}

impl ToNurbs for Cone {
    /// A line turned around: four patches per face.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        let (bottom, top, height) = self.sizes();
        framed(
            around(&round_profile(bottom, top, height, self.face())),
            self.frame(),
        )
    }
}

impl ToNurbs for Disk {
    /// A line from the rim to the middle turned around: four patches.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        framed(
            around(&line(&[[self.radius(), 0.0], [0.0, 0.0]])),
            self.frame(),
        )
    }
}

impl ToNurbs for Plane {
    /// A single flat patch.
    fn to_nurbs(&self) -> Vec<NurbsPatch> {
        let size = self.size();
        let points = [0, 1, 2, 3].map(|i| {
            [0, 1, 2, 3].map(|j| {
                let (u, v) = (i as f32 / 3.0, j as f32 / 3.0);
                Vec4::new(size.x * (v - 0.5), 0.0, size.y * (0.5 - u), 1.0)
            })
        });
        framed(
            vec![NurbsPatch::new(points, [0.0, size.y], [0.0, size.x])],
            self.frame(),
        )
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
}

fn to_nurbs<T: ToNurbs>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let primitives = inputs.get::<T>(0);
    let mut patches = Vec::new();
    let mut offsets = vec![0];
    for surface in inputs.groups(0) {
        for primitive in &primitives[surface] {
            patches.extend(primitive.to_nurbs());
        }
        offsets.push(patches.len() as u32);
    }
    outputs.set(0, &patches);
    outputs.set_groups(0, &offsets);
}

/// Makes `T` a primitive: [`TO_NURBS`] takes it, and so does every port
/// which takes a NURBS surface.
fn register_primitive<T: ToNurbs>(registry: &mut NodeRegistry) {
    let node = version(&TO_NURBS, T::NAME, |id| NodeDef {
        id,
        inputs: Ports::<T>::INPUTS,
        outputs: Ports::<T>::OUTPUTS,
        version: 1,
        cpu: to_nurbs::<T>,
        gpu: &[],
    });
    registry.register_instance(&TO_NURBS, node);
}

pub(super) fn register(registry: &mut NodeRegistry) {
    register_primitive::<Sphere>(registry);
    register_primitive::<Torus>(registry);
    register_primitive::<Cylinder>(registry);
    register_primitive::<Cone>(registry);
    register_primitive::<Disk>(registry);
    register_primitive::<Plane>(registry);
    registry.add_conversion(&TO_NURBS);
}
