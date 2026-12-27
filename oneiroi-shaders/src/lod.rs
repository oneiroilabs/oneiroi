//! The shaders which draw a surface as fine as it appears on screen.

use std::fmt::Write;

use oneiroi_core::{
    node::{Drawable, QUAD_POINTS, QUAD_VIEWS, Topology},
    wgsl::{PCG, ShaderError, bindless, validate, validate_with},
};

use super::{
    AROUND, WORKGROUPS_PER_ROW,
    draw::{DrawMaterial, declare_elements, material_fragment, vertex_output},
};

/// How a [`LodShader`] turns patches into triangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LodMethod {
    /// Mesh shaders which draw what the prepass sorted. Needs a device with
    /// mesh shaders.
    MeshShader,
    /// Every patch is drawn as the finest grid there is, and the vertex
    /// shader lets the cells which are not needed collapse to nothing.
    /// Works everywhere and looks the same, but shades more vertices.
    VertexPulling,
}

/// The shaders which draw the patches of a surface as fine as they appear
/// on screen: every edge of a patch gets as many steps as it takes to stay
/// about as close to the surface as [`LodArgs::error`](super::LodArgs)
/// asks for, a straight one a single step, and the steps slide into place
/// when that number changes instead of popping. Triangles turn against the
/// clock on screen where their front is seen, so that a pipeline can leave
/// out their back. Two patches which share an edge agree on its
/// steps, so there is no gap between them. A patch which needs more steps
/// than one can have is cut into pieces where its type allows it, see
/// [`Drawable::split`]: as many as it needs from where it is seen.
///
/// First a prepass, [`LodShader::prepass`], looks at every patch once. It
/// goes over several views at once, each step a single dispatch for all of
/// them, so that small views do not wait for each other one by one: a
/// workgroup along z for each view, see the bindings below. How many
/// workgroups a step takes along x and y is in a buffer all of them share,
/// at binding 10 ([`LOD_VIEWS_WORDS`](super::LOD_VIEWS_WORDS), cleared
/// before the prepass, then copied to where it is dispatched from before
/// each step which is dispatched indirect):
///
/// 1. `cs_split_args`, a single invocation per view: workgroups for every
///    patch, at [`LOD_SPLIT_ARGS`](super::LOD_SPLIT_ARGS).
/// 2. `cs_split`, indirect from there, one invocation per patch in
///    workgroups of 64: into how many pieces it is cut, a record for each.
///    Those of references known to be too small for more than one step get no
///    record, and go right into the sorted list.
/// 3. `cs_split_done`, a single invocation per view: workgroups for the
///    records, at [`LOD_LOOK_ARGS`](super::LOD_LOOK_ARGS) for
///    `cs_look`, and at [`LOD_SORT_ARGS`](super::LOD_SORT_ARGS) for
///    `cs_sort`.
/// 4. `cs_look`, indirect from there, three records in a workgroup of
///    64 whose invocations each evaluate one of the points it looks at: how
///    fine each piece is drawn, whether it is seen at all, and which bucket
///    of the same detail levels it goes into. A piece is not seen when it is
///    out of view, or when all of it faces away from the camera: surfaces
///    have one side, the one their normals point to.
/// 5. `cs_buckets`, a workgroup per view with an invocation for every
///    bucket: where each bucket starts, a draw for each and the mesh
///    shaders for all.
/// 6. `cs_sort`, indirect, an invocation per record in workgroups of
///    64: every piece seen into the sorted list.
///
/// Then [`LodShader::wgsl`] draws the sorted pieces, reading how fine each
/// is from its record instead of finding out again:
///
/// - [`LodMethod::MeshShader`]: entry points `ms_main` and `fs_main`, no
///   task shader. Draw the mesh shaders at
///   [`LOD_MESH_ARGS`](super::LOD_MESH_ARGS) of the state.
/// - [`LodMethod::VertexPulling`]: entry points `vs_main` and `fs_main`.
///   Draw all buckets at [`LOD_DRAW_ARGS`](super::LOD_DRAW_ARGS) of the
///   state with one indexed multi draw of [`LOD_DRAWS`](super::LOD_DRAWS): one for
///   each bucket, and one for each grid small references are drawn with. Each
///   is indexed with [`lod_indices`](super::lod_indices), of 16 bits, and
///   starts at its first corner in [`lod_corners`](super::lod_corners), the
///   vertex buffer at location 0 (a `u32` per corner, see
///   [`LOD_CORNER_BITS`](super::LOD_CORNER_BITS)).
///
/// Group 0 of the draw: binding 0 is the page the patches live in
/// (read-only `array<u32>`), binding 1 a uniform [`LodArgs`](super::LodArgs)
/// (super::LodArgs), bindings 3 to 6 those of references (see
/// [`draw`](fn@super::draw)), binding 7 the records
/// ([`LOD_RECORD_WORDS`](super::LOD_RECORD_WORDS) each), binding 8 the
/// sorted list (a `u32` per piece, its record, or the patch itself with the
/// highest bit set where it has none) and binding 9 the state
/// ([`LOD_STATE_WORDS`](super::LOD_STATE_WORDS)), which is the indirect
/// buffer as well. The prepass writes them, the draw only reads them.
///
/// The prepass has the same bindings, but all except the page are binding
/// arrays of storage buffers with an element for each view, the one of the
/// workgroups at z of that index: the [`LodArgs`](super::LodArgs) and the
/// arguments of references too, as storage buffers. All views read the same
/// page. Binding 10 is the buffer they share.
/// Clear [`LOD_CLEARED`](super::LOD_CLEARED) of the state before the
/// prepass. The triangles of all pieces seen are added up at
/// [`LOD_TRIANGLES`](super::LOD_TRIANGLES): how a budget of them can be
/// held. Those of the pieces in view which face away are added up at
/// [`LOD_TURNED_AWAY`](super::LOD_TURNED_AWAY).
#[derive(Debug, Clone)]
pub struct LodShader {
    pub wgsl: String,
    pub prepass: String,
    /// The prepass for a device without binding arrays: one view at a
    /// time, with the bindings of the draw and binding 10 besides, and a
    /// single workgroup along z.
    pub prepass_alone: String,
}

impl LodShader {
    /// [`prepass_alone`](Self::prepass_alone) for what casts shadows into what the
    /// camera sees. Nothing is left out for being beside or behind the camera, as its
    /// shadow may still be seen, and what is far away is as coarse as what the camera
    /// sees that far away. `view_projection` is [`around_of`](super::around_of) the
    /// camera then, and `eye` all zeros.
    pub fn prepass_around(&self) -> Result<String, ShaderError> {
        debug_assert!(self.prepass_alone.contains(LOD_SEEN));
        let wgsl = self.prepass_alone.replace(LOD_SEEN, LOD_AROUND);
        validate_with("shadows", &wgsl, naga::valid::Capabilities::empty())?;
        Ok(wgsl)
    }

    /// The finest [`LodMethod::MeshShader`] draws.
    pub const MESH_MAX_DETAIL_LEVEL: u32 = 6;

    /// Into how many pieces a patch can be cut at most along each side.
    pub const MAX_SPLIT: u32 = 8;
}

/// The finest a patch can get: `2^MAX_DETAIL_LEVEL` steps along each side.
pub const MAX_DETAIL_LEVEL: u32 = 7;

/// How a surface drawn as fine as it appears is coloured, the `debug` of
/// [`LodArgs`](super::LodArgs) as a choice.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LodColors {
    /// In its own colour, lit.
    #[default]
    Shaded,
    /// By how fine each patch is drawn, from blue for coarse to red for fine.
    Detail,
    /// A colour for every meshlet: what one mesh shader makes, a block of
    /// a large patch or several small patches. Drawn without mesh shaders,
    /// there are no meshlets, and every patch gets a colour instead.
    Meshlets,
    /// Blue where a surface faces the camera, red where it faces away.
    /// Pieces which face away are drawn as well, so a surface which faces
    /// the wrong way shows red where the other colours leave a hole.
    Facing,
}

impl LodColors {
    const WGSL: &str = oneiroi_core::wgsl_words!(LodColors {
        Shaded,
        Detail,
        Meshlets,
        Facing,
    });
}

const LOD_COMMON: &str = oneiroi_core::wgsl!(LodColors::WGSL, include_str!("wgsl/lod_common.wgsl"));

/// What of [`LOD_COMMON`] is about the one who sees it, and the same for what casts
/// shadows, see [`LodShader::prepass_around`].
const LOD_SEEN: &str = include_str!("wgsl/lod_seen.wgsl");
const LOD_AROUND: &str = oneiroi_core::wgsl!(AROUND, include_str!("wgsl/lod_around.wgsl"));

const LOD_FRAGMENT: &str = oneiroi_core::wgsl!(PCG, include_str!("wgsl/lod_fragment.wgsl"));

const LOD_SUB: &str = include_str!("wgsl/lod_sub.wgsl");

const LOD_PREPASS: &str = include_str!("wgsl/lod_prepass.wgsl");

const LOD_VERTEX: &str = include_str!("wgsl/lod_vertex.wgsl");

/// The [`ShapeQuad`] and where the quads are kept.
const SHAPE_QUAD: &str = include_str!("wgsl/shape_quad.wgsl");

/// References which are a single quad, for [`draws_quads`].
const QUAD: &str = include_str!("wgsl/quad.wgsl");

/// Works out what those read.
const QUADS: &str = include_str!("wgsl/quads.wgsl");

/// What a shader has instead which draws none, for elements of type `ELEMENT`.
const NO_QUAD: &str = "
fn quad_at(index: u32) -> vec4<u32> {
    return vec4<u32>(0u);
}

fn quad_there(quad: vec4<u32>) -> bool {
    return false;
}

fn quad_patch(quad: vec4<u32>) -> u32 {
    return 0u;
}

fn quad_uv(quad: vec4<u32>) -> vec2<f32> {
    return vec2<f32>(0.0);
}

fn quad_point(quad: vec4<u32>, shape: ELEMENT) -> SurfacePoint {
    return SurfacePoint();
}

fn quad_corner(quad: vec4<u32>, shape: ELEMENT, corner: vec2<u32>) -> vec3<f32> {
    return vec3<f32>(0.0);
}
";

/// Declares the [`ShapeQuad`] a shader reads.
fn shape_quad(out: &mut String) {
    let _ = writeln!(
        out,
        "const QUAD_POINTS: u32 = {QUAD_POINTS}u;
const QUAD_VIEWS: u32 = {QUAD_VIEWS}u;
@group(0) @binding({QUAD_BINDING}) var<uniform> shape_quad: ShapeQuad;
{SHAPE_QUAD}"
    );
}

/// The shader which works out the quads of the smallest references of a view, once for each
/// instead of for each of its four corners, before what [`draws_quads`] reads them. The same for
/// every type.
///
/// Bound in group 0 as in the draw: 3 the page of the rows, 5 a uniform
/// [`ReferenceArgs`](super::ReferenceArgs), 6 the lists of what is visible, behind which it writes
/// the quads, and [`QUAD_BINDING`] the [`ShapeQuad`].
///
/// Entry point: `cs_quads`, with [`LOD_QUAD_ARGS`](super::LOD_QUAD_ARGS) of the state as its
/// arguments, which `cs_buckets` of the [prepass](LodShader) writes.
pub fn quads() -> Result<String, ShaderError> {
    let mut wgsl = String::new();
    let out = &mut wgsl;
    let _ = writeln!(
        out,
        "const WORKGROUPS_PER_ROW: u32 = {}u;",
        WORKGROUPS_PER_ROW
    );
    super::draw::declare_reference_rows(out);
    shape_quad(out);
    out.push_str(QUADS);
    validate("quads", &wgsl)?;
    Ok(wgsl)
}

/// Where a uniform of a [`ShapeQuad`] is bound, for what [`draws_quads`].
pub const QUAD_BINDING: u32 = 10;

/// Whether the shader which draws `drawable` can draw references as a single quad each:
/// not the ones of many values, which would each need a [`ShapeQuad`].
pub fn draws_quads(drawable: &Drawable, method: LodMethod) -> bool {
    method == LodMethod::VertexPulling && drawable.ty.prototype.is_some() && !drawable.placed
}

const LOD_MESH: &str = include_str!("wgsl/lod_mesh.wgsl");

/// What the draw shaders read of the prepass.
pub(super) const LOD_DRAW_BINDINGS: &str = "
@group(0) @binding(7) var<storage, read> lod_records: array<u32>;
@group(0) @binding(8) var<storage, read> lod_order: array<u32>;
@group(0) @binding(9) var<storage, read> lod_state: array<u32>;
";

/// Makes what the prepass shares with the draw read the arguments and
/// buffers of the view `lod_enter` chose, out of the binding arrays of all
/// views, see [`LodShader`].
fn every_view(prepass: &str, references: bool) -> String {
    let mut out = prepass.to_owned();
    let mut replace = |from: &str, to: &str| {
        assert!(out.contains(from), "the prepass has no `{from}`");
        out = out.replace(from, to);
    };
    let mut buffers = vec![
        ("lod_records[", "view_records[lod_view].words["),
        ("lod_order[", "view_order[lod_view].words["),
        ("lod_state[", "view_state[lod_view].words["),
    ];
    if references {
        buffers.extend([
            ("reference_rows[", "view_rows[lod_view].words["),
            ("reference_groups[", "view_groups[lod_view].words["),
            ("visible_references[", "view_visible[lod_view].words["),
        ]);
    }
    for (from, to) in buffers {
        replace(from, to);
    }
    replace(
        "@group(0) @binding(7) var<storage, read_write> lod_records: array<u32>;
@group(0) @binding(8) var<storage, read_write> lod_order: array<u32>;
@group(0) @binding(9) var<storage, read_write> lod_state: array<atomic<u32>>;",
        "@group(0) @binding(7) var<storage, read_write> view_records: binding_array<LodWords>;
@group(0) @binding(8) var<storage, read_write> view_order: binding_array<LodWords>;
@group(0) @binding(9) var<storage, read_write> view_state: binding_array<LodAtomicWords>;",
    );
    replace(
        "@group(0) @binding(1) var<uniform> args: LodArgs;",
        "@group(0) @binding(1) var<storage, read> view_args: binding_array<LodArgs>;
var<private> args: LodArgs;",
    );
    if references {
        replace(
            "@group(0) @binding(3) var<storage, read> reference_rows: array<u32>;
@group(0) @binding(4) var<storage, read> reference_groups: array<u32>;
@group(0) @binding(5) var<uniform> reference_args: ReferenceArgs;",
            "@group(0) @binding(3) var<storage, read> view_rows: binding_array<LodWords>;
@group(0) @binding(4) var<storage, read> view_groups: binding_array<LodWords>;
@group(0) @binding(5) var<storage, read> view_reference_args: binding_array<ReferenceArgs>;
var<private> reference_args: ReferenceArgs;",
        );
        replace(
            "@group(0) @binding(6) var<storage, read> visible_references: array<u32>;",
            "@group(0) @binding(6) var<storage, read> view_visible: binding_array<LodWords>;",
        );
    }
    out
}

/// How the prepass decides into how many pieces a patch is cut: by how
/// many steps the patch its type says decides that would like to have.
const LOD_SPLIT: &str =
    "let key = Sub(surface_split_from(element(index)), vec2<f32>(0.0), vec2<f32>(1.0));
    let wanted = lod_look(key).wanted;
    cuts = vec2<u32>(lod_cuts(wanted.x), lod_cuts(wanted.y));";

/// The constants both the prepass and the draw know.
fn constants(out: &mut String) {
    use super::args::*;
    let _ = writeln!(
        out,
        "const WORKGROUPS_PER_ROW: u32 = {WORKGROUPS_PER_ROW}u;
const LOD_RECORD_WORDS: u32 = {LOD_RECORD_WORDS}u;
const LOD_MAX_DETAIL_LEVEL: u32 = {MAX_DETAIL_LEVEL}u;
const LOD_BUCKETS: u32 = {LOD_BUCKETS}u;
const LOD_CORNER_BITS: u32 = {LOD_CORNER_BITS}u;
const LOD_GRIDS: u32 = {LOD_GRIDS}u;
const LOD_GRID_MAX_DETAIL_LEVEL: u32 = {LOD_GRID_MAX_DETAIL_LEVEL}u;
const LOD_GRID_FIRST: u32 = {LOD_GRID_FIRST}u;
const LOD_QUAD_ARGS: u32 = {LOD_QUAD_ARGS}u;
const LOD_SPLIT_ARGS: u32 = {LOD_SPLIT_ARGS}u;
const LOD_LOOK_ARGS: u32 = {LOD_LOOK_ARGS}u;
const LOD_SORT_ARGS: u32 = {LOD_SORT_ARGS}u;
const LOD_MESH_ARGS: u32 = {LOD_MESH_ARGS}u;
const LOD_DRAW_ARGS: u32 = {LOD_DRAW_ARGS}u;
const LOD_DRAW_WORDS: u32 = {LOD_DRAW_WORDS}u;
const LOD_SPLIT_TAKEN: u32 = {LOD_SPLIT_TAKEN}u;
const LOD_PATCHES_TAKEN: u32 = {LOD_PATCHES_TAKEN}u;
const LOD_TRIANGLES: u32 = {LOD_TRIANGLES}u;
const LOD_TOTAL: u32 = {LOD_TOTAL}u;
const LOD_TURNED_AWAY: u32 = {LOD_TURNED_AWAY}u;
const LOD_LOOKED: u32 = {LOD_LOOKED}u;
const LOD_COUNTS: u32 = {LOD_COUNTS}u;
const LOD_CURSORS: u32 = {LOD_CURSORS}u;
const LOD_BASES: u32 = {LOD_BASES}u;
const LOD_MESH_FIRST: u32 = {LOD_MESH_FIRST}u;
const LOD_SLICE_WORDS: u32 = {LOD_SLICE_WORDS}u;
const LOD_DRAW_BATCH_WORDS: u32 = {LOD_DRAW_BATCH_WORDS}u;
"
    );
}

/// What both the prepass and the draw start with: the patches and the
/// pieces of them.
pub(super) fn declare_subs(out: &mut String, drawable: &Drawable) -> &'static str {
    constants(out);
    let _ = writeln!(out, "{LOD_COMMON}\n{LOD_SEEN}");
    let element = declare_elements(out, drawable, true);
    let _ = writeln!(out, "{}", LOD_SUB.replace("ELEMENT", element));
    element
}

/// The shader which draws the pieces the prepass sorted, with `material`
/// if one is given: see [`draw_with`](super::draw_with).
fn lod_render(
    drawable: &Drawable,
    method: LodMethod,
    material: Option<DrawMaterial<'_>>,
) -> Result<String, ShaderError> {
    let ty = &drawable.ty;
    let mut wgsl = String::new();
    let out = &mut wgsl;
    if method == LodMethod::MeshShader {
        let _ = writeln!(out, "enable wgpu_mesh_shader;\n");
    }
    super::material_enables(out, material);
    let _ = writeln!(
        out,
        "// Generated to draw `{}` as fine as it appears.\n",
        ty.name
    );
    let element = declare_subs(out, drawable);
    let _ = writeln!(out, "{LOD_DRAW_BINDINGS}");
    vertex_output(out, drawable, element, true, material);
    match material {
        Some(material) => material_fragment(out, material),
        None => {
            let _ = writeln!(out, "{LOD_FRAGMENT}");
        }
    }
    if method == LodMethod::VertexPulling {
        match draws_quads(drawable, method) {
            true => {
                shape_quad(out);
                out.push_str(QUAD);
            }
            false => out.push_str(&NO_QUAD.replace("ELEMENT", element)),
        }
    }
    let _ = write!(
        out,
        "{}",
        match method {
            LodMethod::MeshShader => LOD_MESH,
            LodMethod::VertexPulling => LOD_VERTEX,
        }
    );
    let capabilities = match method {
        LodMethod::MeshShader => naga::valid::Capabilities::MESH_SHADER,
        LodMethod::VertexPulling => naga::valid::Capabilities::empty(),
    } | super::material_capabilities(material);
    validate_with(ty.name, &wgsl, capabilities)?;
    Ok(wgsl)
}

/// Only the shader which draws, see [`LodShader::wgsl`], with
/// `material`: the prepass is the same with every material.
pub fn draw_lod_with(
    drawable: &Drawable,
    method: LodMethod,
    material: DrawMaterial<'_>,
) -> Result<String, ShaderError> {
    let drawable = &drawable.drawn();
    if drawable.topology != Topology::Surface {
        return Err(ShaderError::Invalid {
            node: drawable.ty.name,
            message: "only a surface has detail to choose".into(),
        });
    }
    lod_render(drawable, method, Some(material))
}

/// Writes the shaders which draw a surface as fine as it appears, and
/// checks that they compile. Only surfaces can be drawn like that.
pub fn draw_lod(drawable: &Drawable, method: LodMethod) -> Result<LodShader, ShaderError> {
    let drawable = &drawable.drawn();
    let ty = &drawable.ty;
    if drawable.topology != Topology::Surface {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only a surface has detail to choose".into(),
        });
    }
    let wgsl = lod_render(drawable, method, None)?;

    let mut prepass = String::new();
    let out = &mut prepass;
    let _ = writeln!(
        out,
        "// Generated to find how fine `{}` is drawn.\n",
        ty.name
    );
    declare_subs(out, drawable);
    let split = match drawable.split {
        true => LOD_SPLIT,
        false => "// Patches of this type are never cut.",
    };
    let references = ty.prototype.is_some();
    let _ = write!(
        out,
        "{}",
        LOD_PREPASS.replace("LOD_SPLIT\n", &format!("{split}\n"))
    );
    let prepass_alone = prepass.replace("LOD_ENTER", "");
    validate_with(ty.name, &prepass_alone, naga::valid::Capabilities::empty())?;
    let enter = match references {
        true => "args = view_args[view];\n    reference_args = view_reference_args[view];",
        false => "args = view_args[view];",
    };
    let prepass = format!(
        "enable wgpu_binding_array;\n\n{}",
        every_view(&prepass.replace("LOD_ENTER", enter), references)
    );
    validate_with(ty.name, &prepass, bindless())?;
    Ok(LodShader {
        wgsl,
        prepass,
        prepass_alone,
    })
}
