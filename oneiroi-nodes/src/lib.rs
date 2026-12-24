use oneiroi_core::node::NodeRegistry;

#[doc(hidden)]
pub use oneiroi_core as __core;
#[cfg(feature = "meta")]
#[doc(hidden)]
pub use oneiroi_meta as __meta;
#[cfg(feature = "meta")]
pub use oneiroi_meta as meta;
#[cfg(feature = "meta")]
#[doc(hidden)]
pub use paste as __paste;

#[macro_use]
mod describe;

mod bounds;
pub mod curve;
pub mod distribute;
mod generic;
pub use generic::with_defaults;
#[cfg(feature = "meta")]
pub mod gizmo;
pub mod instance;
mod lanes;
pub mod material;
pub mod nurbs_surface;
mod parallel;
pub mod points;
pub mod primitive;
pub mod surface;
pub mod value;

/// Makes every node of this crate known to `registry`.
pub fn register(registry: &mut NodeRegistry) {
    curve::register(registry);
    value::register(registry);
    points::register(registry);
    instance::register(registry);
    nurbs_surface::register(registry);
    primitive::dim3::register(registry);
    distribute::register(registry);
    // Last, as Set Material is made for every type which can be drawn.
    material::register(registry);
}

/// A data type with what people see of it, see [`describe_type!`].
#[cfg(feature = "meta")]
pub trait Described {
    const META: oneiroi_meta::TypeMeta;
}

/// Makes what people see of every node, type and trait of this crate known
/// to `meta`.
#[cfg(feature = "meta")]
pub fn describe(meta: &mut oneiroi_meta::MetaRegistry) {
    use curve::{EvaluatedFrame, SweptPatch, TubePatch, nurbs::CurveSegment};
    use glam::{Vec2, Vec3};

    for node in [
        &value::F32_META,
        &value::VEC3_META,
        &value::MATH_META,
        &value::COMBINE_XYZ_META,
        &value::SEPARATE_XYZ_META,
        &value::MIX_META,
        &value::NOISE_META,
        &value::RANDOM_META,
        &value::MAP_RANGE_META,
        &value::VECTOR_MATH_META,
        &value::DISTANCE_META,
        &value::TO_WHOLE_META,
        &value::TO_NUMBER_META,
        &curve::NURBS_META,
        &curve::SAMPLE_CURVE_META,
        &curve::TRANSLATE_META,
        &curve::SWEEP_META,
        &primitive::CIRCLE_META,
        &primitive::RECTANGLE_META,
        &curve::POLYLINE_META,
        &curve::TO_CURVE_META,
        &curve::TO_FRAMES_META,
        &curve::TO_POINTS_META,
        &curve::TO_CONTROL_POINTS_META,
        &curve::CURVE_2D_META,
        &surface::MESH_META,
        &points::LINE_META,
        &points::GRID_META,
        &points::CIRCLE_META,
        &instance::INSTANCE_META,
        &instance::TRANSFORM_META,
        &instance::REALIZE_META,
        &distribute::DISTRIBUTE_META,
        &nurbs_surface::ARC_META,
        &nurbs_surface::REVOLVE_META,
        &nurbs_surface::LOFT_META,
        &primitive::dim3::SPHERE_META,
        &primitive::dim3::TORUS_META,
        &primitive::dim3::CYLINDER_META,
        &primitive::dim3::CONE_META,
        &primitive::dim3::DISK_META,
        &primitive::dim3::PLANE_META,
        &primitive::dim3::TO_NURBS_META,
    ] {
        meta.add_node(*node);
    }
    for ty in [
        f32::META,
        u32::META,
        Vec2::META,
        Vec3::META,
        curve::ControlPoint::META,
        CurveSegment::META,
        EvaluatedFrame::META,
        primitive::Circle::META,
        primitive::Rectangle::META,
        TubePatch::META,
        SweptPatch::META,
        nurbs_surface::NurbsPatch::META,
        primitive::dim3::Sphere::META,
        primitive::dim3::Torus::META,
        primitive::dim3::Cylinder::META,
        primitive::dim3::Cone::META,
        primitive::dim3::Disk::META,
        primitive::dim3::Plane::META,
    ] {
        meta.add_type(ty);
    }
    meta.add_trait(value::NUMBER_META);
    meta.add_trait(value::VECTOR_META);
    meta.add_trait(curve::PROFILE_META);
    meta.add_trait(curve::OUTLINE_META);
    meta.add_trait(curve::LOCATED_META);
    meta.add_trait(surface::SURFACE_META);
    meta.add_trait(instance::PLACEABLE_META);
    meta.add_trait(instance::POINTS_META);
    meta.add_trait(distribute::DISTRIBUTABLE_META);
    meta.add_trait(primitive::dim3::PRIMITIVE_META);
    instance::describe(meta);
    material::describe(meta);
    distribute::describe(meta);
    gizmo::describe(meta);
}
