//! The shaders which spread points over shapes, see `distribute` of
//! oneiroi-nodes, which computes the same on the CPU.

use std::fmt::Write;

use crate::{
    shader::{PCG, ROTATE_WGSL, SURFACE_POINT},
    types::{Domain, Spacing, Strategy},
};

const DISTRIBUTE: &str = crate::wgsl!(
    Domain::WGSL,
    Strategy::WGSL,
    Spacing::WGSL,
    PCG,
    include_str!("wgsl/distribute.wgsl"),
);

/// The tree over the patches of a surface, for a shader which has
/// `fn element(index: u32)` and `fn surface_point(shape, uv: vec2<f32>)`.
/// Surfaces have two parameters.
pub fn distribute_tree(out: &mut String) {
    let _ = writeln!(
        out,
        "const DISTRIBUTE_DIMS: u32 = 2u;

fn distribute_position(index: u32, p: vec3<f32>) -> vec3<f32> {{
    return surface_point(element(index), p.xy).position;
}}

// The normal, and the tangent along `u` without what of it leans into the
// normal, from the neighbouring points.
fn distribute_frame(index: u32, p: vec3<f32>) -> DistributeFrame {{
    let point = surface_point(element(index), p.xy);
    let low = max(p.x - DISTRIBUTE_STEP, 0.0);
    let high = min(p.x + DISTRIBUTE_STEP, 1.0);
    let along = distribute_position(index, vec3<f32>(high, p.y, 0.0))
        - distribute_position(index, vec3<f32>(low, p.y, 0.0));
    let normal = distribute_normalized(point.normal);
    let tangent = distribute_normalized(along - normal * dot(along, normal));
    return DistributeFrame(point.position, tangent, normal);
}}
"
    );
    let _ = writeln!(out, "{DISTRIBUTE}");
}

/// What a kernel spreads points over the patches of a surface with: the
/// surface of `surface` (see `Surface::WGSL` of oneiroi-nodes) for
/// patches of the WGSL type `element`, and the functions of the tree, which
/// work on `fn element(index: u32) -> element`. The kernel defines that
/// one, and `DistributeRecipe` comes from the type of its output.
pub fn distribute_surface(surface: &str, element: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{SURFACE_POINT}
{ROTATE_WGSL}
{}

fn surface_point(shape: {element}, uv: vec2<f32>) -> SurfacePoint {{
    return surface_at(shape, surface_row(shape, uv.x), uv);
}}
",
        surface.trim()
    );
    distribute_tree(&mut out);
    out
}
