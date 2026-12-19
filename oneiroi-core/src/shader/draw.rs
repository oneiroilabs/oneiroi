//! The shaders which draw values, and cull instances before that.

use std::fmt::Write;

use crate::{
    material::{
        AlphaMode, BAKE_ENTRIES, Lighting, MATERIAL_INTERFACE, MAX_MATERIAL_TEXTURES,
        MaterialSettings, SAMPLERS,
    },
    node::{Drawable, Topology},
    shader::{
        CULL_COUNT, CULL_DRAW, CULL_TASKS, FOLD, LodShader, ShaderError, declare, read_element,
        validate, validate_with,
    },
    types::{DataType, InstanceRow},
};

/// A shader which draws the elements of a [`Drawable`] type straight out
/// of a page of the store. No vertices are stored anywhere: every one is
/// computed from the index it is drawn with.
///
/// The entry points are `vs_main` and `fs_main` and everything is bound in
/// group 0:
///
/// - binding 0: the page the elements live in, read-only `array<u32>`
/// - binding 1: a uniform [`DrawArgs`]
///
/// Draw every element as one instance. A surface is a triangle list with
/// `rings * sides * 6` vertices, a line a line list with `rings * 2`.
#[derive(Debug, Clone)]
pub struct DrawShader {
    pub wgsl: String,
}

const DRAW_ARGS: &str = include_str!("wgsl/draw_args.wgsl");

const SURFACE_STAGES: &str = include_str!("wgsl/surface_stages.wgsl");

const SURFACE_FRAGMENT: &str = include_str!("wgsl/surface_fragment.wgsl");
const LIGHTING: &str = include_str!("wgsl/lighting.wgsl");

const LINE_STAGES: &str = include_str!("wgsl/line_stages.wgsl");

/// What a draw shader of instances has besides the rest: where the rows
/// and the offsets of the groups of the shape are, and turning.
const INSTANCED: &str = include_str!("wgsl/instanced.wgsl");

/// Writes how a draw shader gets to the pieces it draws: the structs, `fn
/// element(index: u32)` and the functions of the drawable. Returns the
/// type of a piece.
///
/// A piece of instances is a piece of the shape with the transform of its
/// instance: the elements of all instances are counted one after the
/// other, and the row of one is found by where the rows start. Its points
/// are the ones of the shape, turned, scaled and moved. Everything which
/// works on pieces, like choosing their detail, then sees each instance
/// where it is.
pub(super) fn draw_pieces(out: &mut String, drawable: &Drawable, lod: bool) -> &'static str {
    let ty = &drawable.ty;
    let mut declared = Vec::new();
    let Some(shape) = ty.prototype else {
        declare(out, &mut declared, ty);
        let _ = writeln!(
            out,
            "fn element(index: u32) -> {} {{\n    let base = args.offset + index * {}u;\n    return {};\n}}\n",
            ty.wgsl,
            ty.words,
            read_element(ty, "page", "base")
        );
        let _ = writeln!(
            out,
            "fn piece_present(index: u32) -> bool {{\n    return true;\n}}\n"
        );
        if lod {
            let _ = writeln!(
                out,
                "fn piece_count() -> u32 {{\n    return args.patches;\n}}\n"
            );
        }
        let _ = writeln!(out, "{}\n", drawable.wgsl.trim());
        if drawable.topology == Topology::Surface {
            let _ = writeln!(out, "{}", surface_meters(drawable, ty.wgsl, ""));
            let _ = writeln!(out, "{}", surface_point(ty.wgsl));
        }
        return ty.wgsl;
    };

    declare(out, &mut declared, shape);
    declare(out, &mut declared, ty);
    let _ = writeln!(out, "{INSTANCED}");
    let _ = writeln!(
        out,
        "struct Placed {{\n    piece: {shape},\n    transform: Similarity,\n    // The row of the instance.\n    row: u32,\n}}\n

fn instance_row(index: u32) -> {row} {{
    let base = instance_args.rows_offset + index * {row_words}u;
    return {read_row};
}}

// Every visible instance has `slots` places for pieces, as many as the
// longest group of the shape has. Those beyond its own group are empty.
fn piece_count() -> u32 {{
    return instance_visible[0] * instance_args.slots;
}}

fn instance_of(index: u32) -> {row} {{
    return instance_row(instance_visible[1u + index / instance_args.slots]);
}}

fn piece_present(index: u32) -> bool {{
    let row = instance_of(index);
    let start = instance_group_start(row.group);
    return start + index % instance_args.slots < instance_group_end(row.group);
}}

fn element(index: u32) -> Placed {{
    let at = instance_visible[1u + index / instance_args.slots];
    let row = instance_row(at);
    let base = args.offset + (instance_group_start(row.group) + index % instance_args.slots) * {words}u;
    return Placed({read}, row.transform, at);
}}
",
        shape = shape.wgsl,
        row = ty.wgsl,
        row_words = ty.words,
        read_row = read_element(ty, "instance_rows", "base"),
        words = shape.words,
        read = read_element(shape, "page", "base"),
    );
    // The functions of the shape under other names, and the ones of a
    // piece around them.
    let wgsl = drawable
        .wgsl
        .replace("fn surface_row(", "fn shape_surface_row(")
        .replace("fn surface_at(", "fn shape_surface_at(")
        .replace("fn surface_split_from(", "fn shape_surface_split_from(")
        .replace("fn surface_meters(", "fn shape_surface_meters(")
        .replace("fn line_point(", "fn shape_line_point(");
    let _ = writeln!(out, "{}\n", wgsl.trim());
    if drawable.topology == Topology::Surface {
        let _ = writeln!(out, "{}", surface_meters(drawable, shape.wgsl, "shape_"));
    }
    let _ = writeln!(
        out,
        "{}",
        match drawable.topology {
            Topology::Surface =>
                "fn surface_row(placed: Placed, u: f32) -> SurfaceRow {
    return shape_surface_row(placed.piece, u);
}

// In meters on the shape as it is, before the instance scales it: an
// image laid on in meters grows with the instance.
fn surface_meters(placed: Placed, uv: vec2<f32>) -> vec2<f32> {
    return shape_surface_meters(placed.piece, uv);
}

fn surface_at(placed: Placed, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint {
    let point = shape_surface_at(placed.piece, row, uv);
    return SurfacePoint(
        instance_place(placed.transform, point.position),
        instance_rotate(placed.transform.rotation, point.normal),
    );
}
",
            Topology::Line =>
                "fn line_point(placed: Placed, u: f32) -> vec3<f32> {
    return instance_place(placed.transform, shape_line_point(placed.piece, u));
}
",
        }
    );
    if drawable.split {
        let _ = writeln!(
            out,
            "fn surface_split_from(placed: Placed) -> Placed {{
    return Placed(shape_surface_split_from(placed.piece), placed.transform, placed.row);
}}
"
        );
    }
    if drawable.topology == Topology::Surface {
        let _ = writeln!(out, "{}", surface_point("Placed"));
    }
    "Placed"
}

/// `fn {prefix}surface_meters` of a piece of type `piece` where `drawable`
/// has none of its own: its surface UV, `v` first like the meters of the
/// types which have them.
fn surface_meters(drawable: &Drawable, piece: &str, prefix: &str) -> String {
    match drawable.meters {
        true => String::new(),
        false => format!(
            "fn {prefix}surface_meters(piece: {piece}, uv: vec2<f32>) -> vec2<f32> {{
    return uv.yx;
}}
"
        ),
    }
}

/// `surface_point` of a piece of type `piece`, for whatever needs single
/// points: the row at its `u`, and the point of that.
fn surface_point(piece: &str) -> String {
    format!(
        "fn surface_point(piece: {piece}, uv: vec2<f32>) -> SurfacePoint {{
    return surface_at(piece, surface_row(piece, uv.x), uv);
}}
"
    )
}

/// The shader which finds the instances which are worth drawing, before
/// they are drawn. Instances are left out which are entirely beside what
/// the camera sees, or smaller on screen than `min_pixels`. The sphere
/// around each group of the shape is known, and turned, scaled and moved
/// with an instance it is around it as well.
///
/// Bound in group 0: binding 0 the page of the rows, 1 a uniform
/// [`CullArgs`], 2 the spheres (`array<vec4<f32>>`, center and radius),
/// 3 where the visible ones go (`array<atomic<u32>>`, how many and then
/// which rows; zero the first word before), 4 the indirect buffer.
///
/// Entry points: `cs_cull`, `ceil(rows / 64)` workgroups, and then
/// `cs_finish`, a single one, which writes the arguments of the draw.
pub fn cull() -> Result<String, ShaderError> {
    let row = &InstanceRow::INFO;
    let mut wgsl = String::new();
    let out = &mut wgsl;
    declare(out, &mut Vec::new(), row);
    let _ = writeln!(
        out,
        "struct CullArgs {{
    view_projection: mat4x4<f32>,
    viewport: vec2<f32>,
    min_pixels: f32,
    rows_offset: u32,
    rows: u32,
    slots: u32,
    vertices: u32,
}}

const FOLD: u32 = {FOLD}u;
const PATCHES: u32 = {patches}u;
const COUNT_GROUP: u32 = {count}u;

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var<uniform> args: CullArgs;
@group(0) @binding(2) var<storage, read> spheres: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> visible: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> indirect: array<u32>;

fn row_at(index: u32) -> {name} {{
    let base = args.rows_offset + index * {words}u;
    return {read};
}}

fn rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {{
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}}

fn matrix_row(m: mat4x4<f32>, i: u32) -> vec4<f32> {{
    return vec4<f32>(m[0][i], m[1][i], m[2][i], m[3][i]);
}}

// Whether a sphere is entirely beyond a plane of what the camera sees.
fn beyond(plane: vec4<f32>, center: vec3<f32>, radius: f32) -> bool {{
    return dot(plane.xyz, center) + plane.w < -radius * length(plane.xyz);
}}

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) id: vec3<u32>) {{
    if (id.x >= args.rows) {{
        return;
    }}
    let row = row_at(id.x);
    let sphere = spheres[row.group];
    if (sphere.w < 0.0) {{
        // An empty group: there is nothing to draw.
        return;
    }}
    let t = row.transform;
    let center = rotate(t.rotation, sphere.xyz) * t.scale + t.offset;
    // Some room for what bulges out between the points the sphere was
    // found with.
    let radius = sphere.w * abs(t.scale) * 1.1 + 1e-4;

    let m = args.view_projection;
    let x = matrix_row(m, 0u);
    let y = matrix_row(m, 1u);
    let w = matrix_row(m, 3u);
    if (beyond(w + x, center, radius) || beyond(w - x, center, radius)
        || beyond(w + y, center, radius) || beyond(w - y, center, radius)
        || beyond(w, center, radius)) {{
        return;
    }}
    // How large it is on screen, where its center is in front.
    let depth = dot(w.xyz, center) + w.w;
    if (depth > radius) {{
        let pixels = radius * length(y.xyz) / depth * args.viewport.y;
        if (pixels < args.min_pixels) {{
            return;
        }}
    }}
    let slot = atomicAdd(&visible[0], 1u);
    atomicStore(&visible[1u + slot], id.x);
}}

// Workgroups for `count` invocations which each take `per` of them, folded.
fn folded(count: u32, per: u32) -> vec2<u32> {{
    let groups = (count + per - 1u) / per;
    return vec2<u32>(min(groups, FOLD), (groups + FOLD - 1u) / FOLD);
}}

@compute @workgroup_size(1)
fn cs_finish() {{
    let pieces = atomicLoad(&visible[0]) * args.slots;
    let tasks = folded(pieces, PATCHES);
    indirect[{tasks_at}] = tasks.x;
    indirect[{tasks_at} + 1] = tasks.y;
    indirect[{tasks_at} + 2] = 1u;
    indirect[{draw_at}] = args.vertices;
    indirect[{draw_at} + 1] = pieces;
    indirect[{draw_at} + 2] = 0u;
    indirect[{draw_at} + 3] = 0u;
    let count = folded(pieces, COUNT_GROUP);
    indirect[{count_at}] = count.x;
    indirect[{count_at} + 1] = count.y;
    indirect[{count_at} + 2] = 1u;
}}
",
        patches = LodShader::TASK_GROUP,
        count = LodShader::COUNT_GROUP,
        name = row.wgsl,
        words = row.words,
        read = read_element(row, "page", "base"),
        tasks_at = CULL_TASKS,
        draw_at = CULL_DRAW,
        count_at = CULL_COUNT,
    );
    validate("cull", &wgsl)?;
    Ok(wgsl)
}

/// Writes the shader which draws values of a drawable type, and checks
/// that it compiles.
pub fn draw(drawable: &Drawable) -> Result<DrawShader, ShaderError> {
    draw_with(drawable, None)
}

/// [`draw`] with `material`, if it is given, instead of the plain colour
/// of the preview. Only surfaces have materials. Its constants are bound
/// at binding [`MATERIAL_BINDING`], see [`material_fragment`].
pub fn draw_with(
    drawable: &Drawable,
    material: Option<DrawMaterial<'_>>,
) -> Result<DrawShader, ShaderError> {
    let drawable = &drawable.drawn();
    let ty = &drawable.ty;
    if material.is_some() && drawable.topology != Topology::Surface {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only a surface is drawn with a material".into(),
        });
    }
    let mut wgsl = String::new();
    let out = &mut wgsl;
    super::material_enables(out, material);

    let _ = writeln!(out, "// Generated to draw `{}`.\n", ty.name);
    if drawable.topology == Topology::Surface {
        let _ = writeln!(
            out,
            "struct SurfacePoint {{\n    position: vec3<f32>,\n    normal: vec3<f32>,\n}}\n"
        );
    }
    let _ = writeln!(out, "{DRAW_ARGS}");
    let piece = draw_pieces(out, drawable, false);
    match drawable.topology {
        Topology::Surface => {
            vertex_output(out, piece, false, material);
            let _ = writeln!(out, "{SURFACE_STAGES}");
            match material {
                Some(material) => material_fragment(out, material),
                None => {
                    let _ = write!(out, "{SURFACE_FRAGMENT}");
                }
            }
        }
        Topology::Line => {
            let _ = write!(out, "{LINE_STAGES}");
        }
    }

    validate_with(ty.name, &wgsl, super::material_capabilities(material))?;
    Ok(DrawShader { wgsl })
}

/// The shader of a material, see [`crate::material`], as a draw shader
/// puts it in: [`Generated::wgsl`](crate::material::Generated::wgsl) and
/// its settings.
#[derive(Debug, Clone, Copy)]
pub struct DrawMaterial<'a> {
    pub wgsl: &'a str,
    pub settings: MaterialSettings,
    /// How many constants it reads.
    pub constants: u32,
    /// How many images it reads, see
    /// [`Generated::textures`](crate::material::Generated::textures).
    pub textures: u32,
    pub images: Images,
}

/// How a draw shader with a material gets at its images.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Images {
    /// All images the host has are an array in the lighting group, at
    /// [`IMAGES_BINDING`], and the entries of the material's constants
    /// are followed by where in it each of its images is: the `x` of an
    /// entry each, in their order. All pages constants are in are an
    /// array in the lighting group as well, at [`MATERIAL_PAGES_BINDING`].
    #[default]
    Bindless,
    /// The images of the material are bound with every draw of it, in
    /// group 0 from [`IMAGE_SLOTS_BINDING`] on, one binding each, and the
    /// pages its constants are in from [`MATERIAL_PAGE_SLOTS_BINDING`] on,
    /// [`MATERIAL_PAGE_SLOTS`] of them. For devices without binding arrays.
    Slots,
}

/// Where a draw shader with a material finds its constants: a read-only
/// `array<vec4<u32>>` in group 0, an entry for every constant of the
/// material in the order it reads them, and for [`Images::Bindless`]
/// where its images are. The entry of a constant is where it is: which
/// page it is in, of the array at [`MATERIAL_PAGES_BINDING`] or of the
/// slots at [`MATERIAL_PAGE_SLOTS_BINDING`], and the word it starts at
/// there; the shader reads the four from there on. The shader
/// reads constants right where the graph left them, so a constant which
/// changes is never copied.
pub const MATERIAL_BINDING: u32 = 11;

/// Where all pages constants of materials are in are bound for
/// [`Images::Bindless`]: a partially bound `binding_array` of read-only
/// `array<u32>`s in the lighting group, behind the images. Not in group 0:
/// it binds uniforms, which no group with a binding array may.
pub const MATERIAL_PAGES_BINDING: u32 = IMAGES_BINDING + 1;

/// Where the pages of the constants of the materials of a draw are bound
/// for [`Images::Slots`]: one read-only `array<u32>` each in group 0,
/// [`MATERIAL_PAGE_SLOTS`] from here on.
pub const MATERIAL_PAGE_SLOTS_BINDING: u32 = IMAGE_SLOTS_BINDING + MAX_MATERIAL_TEXTURES as u32;

/// How many pages the constants of the materials of one draw may be in,
/// without binding arrays: storage buffers are few, as few as 8 in a stage,
/// and the fragments of a material read three others.
pub const MATERIAL_PAGE_SLOTS: u32 = 4;

/// Where the images of a material are bound for [`Images::Slots`]: one
/// `texture_2d<f32>` each in group 0, from this binding on.
pub const IMAGE_SLOTS_BINDING: u32 = 12;

/// Where in the lighting group the samplers of images are, one for every
/// [sampler](crate::material::sampler), from this binding on: filtering
/// samplers with mips, in any way images are bound.
pub const SAMPLERS_BINDING: u32 = 6;

/// Where in the lighting group all images are for [`Images::Bindless`]:
/// a `binding_array<texture_2d<f32>>`, partially bound.
pub const IMAGES_BINDING: u32 = SAMPLERS_BINDING + SAMPLERS;

/// The group of how a lit material is lit, in every draw shader with a
/// material, lit or not: binding 0 the [`LightingArgs`](super::LightingArgs)
/// (uniform), 1 the radiance of the environment as 9 spherical harmonics
/// (read-only storage, `array<vec4<f32>, 9>`), 2 the glossy cube map,
/// prefiltered by roughness along its mips, 3 its filtering sampler, 4 the
/// shadow map of the sun (`texture_depth_2d`), 5 its comparison sampler
/// (greater or equal, reversed depth), and then the samplers and images
/// of materials, see [`SAMPLERS_BINDING`] and [`IMAGES_BINDING`]. All for
/// fragments only.
pub const LIGHTING_GROUP: u32 = 1;

/// What the vertex stage hands the fragment stage, and
/// `fn material_vertex(out, piece, uv, point)`, which every vertex calls
/// with the piece it is of, where on its patch it is and its point: what
/// a material needs to know of a pixel, or nothing without one.
pub(super) fn vertex_output(
    out: &mut String,
    piece: &str,
    lod: bool,
    material: Option<DrawMaterial<'_>>,
) {
    let _ = writeln!(
        out,
        "struct VertexOutput {{
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,"
    );
    if lod {
        let _ = writeln!(
            out,
            "    // How fine the patch is drawn, from 0 to 1, or for `LOD_FACING` how
    // much it faces the camera, from -1 to 1.
    @location(1) detail: f32,
    // What it was drawn as a part of: the meshlet of a mesh shader, or
    // the patch when vertices are pulled. Only for the colours of
    // `LOD_MESHLETS`.
    @location(2) @interpolate(flat) group: u32,"
        );
    }
    if material.is_none() {
        let _ = writeln!(
            out,
            "}}

fn material_vertex(out: ptr<function, VertexOutput>, piece: {piece}, uv: vec2<f32>, point: SurfacePoint) {{}}
"
        );
        if lod {
            let _ = writeln!(
                out,
                "fn material_record(out: ptr<function, VertexOutput>, record: u32) {{}}\n"
            );
        }
        return;
    }
    let instanced = piece == "Placed";
    let _ = writeln!(
        out,
        "    @location(3) world: vec3<f32>,
    @location(4) rest: vec3<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) @interpolate(flat) instance: u32,
    @location(7) @interpolate(flat) origin: vec3<f32>,
    @location(8) rest_normal: vec3<f32>,
    @location(9) meters: vec2<f32>,
    // Where the constants of its material start: the material of its run.
    @location(10) @interpolate(flat) material_base: u32,
}}

fn material_vertex(out: ptr<function, VertexOutput>, piece: {piece}, uv: vec2<f32>, point: SurfacePoint) {{
    (*out).world = point.position;
    (*out).material_base = 0u;
    (*out).uv = uv;
    (*out).meters = surface_meters(piece, uv);"
    );
    let _ = writeln!(
        out,
        "{}",
        match instanced {
            // The point on the shape before its instance put it somewhere:
            // the same however the instance is placed.
            true =>
                "    let t = piece.transform;
    let turned_back = vec4<f32>(-t.rotation.xyz, t.rotation.w);
    (*out).rest = instance_rotate(turned_back, point.position - t.offset) / t.scale;
    // Scaling by a negative number turns the normal around as well.
    (*out).rest_normal = instance_rotate(turned_back, point.normal) * t.scale;
    (*out).instance = piece.row;
    (*out).origin = t.offset;
}
",
            false =>
                "    (*out).rest = point.position;
    (*out).rest_normal = point.normal;
    (*out).instance = 0u;
    (*out).origin = vec3<f32>(0.0);
}
",
        }
    );
    if lod {
        // Where the constants of the material of the record start, which
        // the prepass found in the run table.
        let _ = writeln!(
            out,
            "fn material_record(out: ptr<function, VertexOutput>, record: u32) {{
    (*out).material_base = lod_records[record * LOD_RECORD_WORDS + 9u];
}}
"
        );
    }
}

/// The fragment stage of a draw with a material: its constants, the
/// interface, the material itself and `fs_main`, which lights what the
/// material says the surface is.
pub(super) fn material_fragment(out: &mut String, material: DrawMaterial<'_>) {
    let discard = match material.settings.alpha_mode {
        AlphaMode::Opaque => "",
        AlphaMode::Mask => {
            "    if (surface.alpha < surface.alpha_cutoff) {\n        discard;\n    }\n"
        }
    };
    let shade = match material.settings.lighting {
        Lighting::Unlit => "    return vec4<f32>(surface.base_color + surface.emissive, 1.0);",
        Lighting::Lit => {
            "    let lit = lighting_shade(surface, input.world, input.normal);
    return vec4<f32>(lit + surface.emissive, 1.0);"
        }
    };
    let _ = writeln!(
        out,
        "{constants}
{images}
{MATERIAL_INTERFACE}
{LIGHTING}
{wgsl}
@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {{
    material_base = input.material_base;
    var pixel: MaterialInput;
    pixel.world_position = input.world;
    pixel.rest_position = input.rest;
    pixel.normal = normalize(input.normal);
    pixel.rest_normal = normalize(input.rest_normal);
    pixel.surface_uv = vec3<f32>(input.uv, 0.0);
    pixel.uv_meters = vec3<f32>(input.meters, 0.0);
    pixel.part = 0.0;
    pixel.instance = input.instance;
    pixel.instance_position = input.origin;
    let surface = material(pixel);
{discard}{shade}
}}",
        wgsl = material.wgsl,
        constants = material_constants(material.images),
        images = material_images(material),
    );
    // What casts shadows only needs depth, and only a mask has to compute
    // its material for that.
    if material.settings.alpha_mode == AlphaMode::Mask {
        let _ = writeln!(
            out,
            "
@fragment
fn fs_depth(input: VertexOutput) {{
    material_base = input.material_base;
    var pixel: MaterialInput;
    pixel.world_position = input.world;
    pixel.rest_position = input.rest;
    pixel.normal = normalize(input.normal);
    pixel.rest_normal = normalize(input.rest_normal);
    pixel.surface_uv = vec3<f32>(input.uv, 0.0);
    pixel.uv_meters = vec3<f32>(input.meters, 0.0);
    pixel.part = 0.0;
    pixel.instance = input.instance;
    pixel.instance_position = input.origin;
    let surface = material(pixel);
{discard}}}"
        );
    }
}

/// How a draw shader reads the constants of its material where they are,
/// see [`MATERIAL_BINDING`]: `fn material_constant(index)` of the
/// material of the pixel, whose entries start at `material_base`.
fn material_constants(images: Images) -> String {
    let pages = match images {
        Images::Bindless => format!(
            "struct MaterialPage {{
    words: array<u32>,
}}

@group({LIGHTING_GROUP}) @binding({MATERIAL_PAGES_BINDING}) var<storage, read> material_pages: binding_array<MaterialPage>;

fn material_word(page: u32, at: u32) -> u32 {{
    return material_pages[page].words[at];
}}"
        ),
        Images::Slots => {
            let mut out = String::new();
            let mut cases = String::new();
            for page in 0..MATERIAL_PAGE_SLOTS {
                let _ = writeln!(
                    out,
                    "@group(0) @binding({}) var<storage, read> material_page_{page}: array<u32>;",
                    MATERIAL_PAGE_SLOTS_BINDING + page
                );
                let _ = writeln!(
                    cases,
                    "        case {page}u: {{ return material_page_{page}[at]; }}"
                );
            }
            let _ = write!(
                out,
                "
fn material_word(page: u32, at: u32) -> u32 {{
    switch page {{
{cases}        default: {{ return 0u; }}
    }}
}}"
            );
            out
        }
    };
    format!(
        "@group(0) @binding({MATERIAL_BINDING}) var<storage, read> material_table: array<vec4<u32>>;
{pages}

// Where the entries of the material of this pixel start.
var<private> material_base: u32;

// All four words, whatever the constant has: a material reads only the
// ones its constant has, and the rest of the loads goes once this is
// inlined, so that a single value costs a single load.
fn material_constant(index: u32) -> vec4<f32> {{
    let entry = material_table[material_base + index];
    return bitcast<vec4<f32>>(vec4<u32>(
        material_word(entry.x, entry.y),
        material_word(entry.x, entry.y + 1u),
        material_word(entry.x, entry.y + 2u),
        material_word(entry.x, entry.y + 3u),
    ));
}}"
    )
}

/// The shader a material is baked with, see
/// [`BAKE_ENTRIES`](crate::material::BAKE_ENTRIES): its `constants` in group
/// 0 at [`MATERIAL_BINDING`], its `textures` images bound one each from
/// [`IMAGE_SLOTS_BINDING`] on, since the images it bakes into are among
/// all the others, and the samplers in group [`LIGHTING_GROUP`] from
/// [`SAMPLERS_BINDING`] on, the same as for drawing. Behind its constants
/// is one more, the period of its tile in `x`, see
/// [`BakePlan::period`](crate::material::BakePlan::period).
pub fn bake(wgsl: &str, constants: u32, textures: u32) -> String {
    let images = material_images(DrawMaterial {
        wgsl,
        settings: Default::default(),
        constants,
        textures,
        images: Images::Slots,
    });
    format!(
        "@group(0) @binding({MATERIAL_BINDING}) var<storage, read> material_constants: array<vec4<f32>>;

fn material_constant(index: u32) -> vec4<f32> {{
    return material_constants[index];
}}

fn bake_period() -> f32 {{
    return material_constants[{constants}u].x;
}}
{images}
{MATERIAL_INTERFACE}
{wgsl}
{BAKE_ENTRIES}"
    )
}

/// The samplers and images of a material, and
/// `fn material_sample(image, way, uv)`, see
/// [`MATERIAL_INTERFACE`](crate::material::MATERIAL_INTERFACE).
fn material_images(material: DrawMaterial<'_>) -> String {
    let mut out = String::new();
    if material.textures == 0 {
        return out;
    }
    for way in 0..SAMPLERS {
        let _ = writeln!(
            out,
            "@group({LIGHTING_GROUP}) @binding({}) var material_sampler_{way}: sampler;",
            SAMPLERS_BINDING + way
        );
    }
    let read = |image: &str| {
        let mut ways = String::new();
        for way in 0..SAMPLERS {
            let _ = writeln!(
                ways,
                "        case {way}u: {{ return textureSampleGrad({image}, material_sampler_{way}, uv, dx, dy); }}"
            );
        }
        format!(
            "    switch way {{\n{ways}        default: {{ return vec4<f32>(1.0, 0.0, 1.0, 1.0); }}\n    }}\n"
        )
    };
    match material.images {
        Images::Bindless => {
            let _ = writeln!(
                out,
                "@group({LIGHTING_GROUP}) @binding({IMAGES_BINDING}) var material_images: binding_array<texture_2d<f32>>;

fn material_sample(image: u32, way: u32, uv: vec2<f32>) -> vec4<f32> {{
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let at = material_table[material_base + {constants}u + image].x;
{read}}}",
                constants = material.constants,
                read = read("material_images[at]"),
            );
        }
        Images::Slots => {
            for slot in 0..material.textures {
                let _ = writeln!(
                    out,
                    "@group(0) @binding({}) var material_image_{slot}: texture_2d<f32>;",
                    IMAGE_SLOTS_BINDING + slot
                );
            }
            let mut slots = String::new();
            for slot in 0..material.textures {
                let _ = write!(
                    slots,
                    "    if (image == {slot}u) {{\n{}    }}\n",
                    read(&format!("material_image_{slot}"))
                        .lines()
                        .map(|line| format!("    {line}\n"))
                        .collect::<String>()
                );
            }
            let _ = writeln!(
                out,
                "fn material_sample(image: u32, way: u32, uv: vec2<f32>) -> vec4<f32> {{
    let dx = dpdx(uv);
    let dy = dpdy(uv);
{slots}    return vec4<f32>(1.0, 0.0, 1.0, 1.0);
}}"
            );
        }
    }
    out
}

/// A compute shader which evaluates points of a surface at a grid of
/// parameters, for checking that the GPU computes what the CPU does.
///
/// Bound in group 0: binding 0 the page of the patches (read-only
/// `array<u32>`), binding 1 a uniform of three `u32`s (where the patches
/// start in the page, how many there are, and the steps of the grid both
/// ways), binding 2 where the points go (`array<f32>`, eight per point:
/// position, normal and where it is in meters, see
/// [`Drawable::meters`]). The points of a patch are `(steps + 1)²`, `u`
/// in the outer and `v` in the inner loop. Entry point `cs_probe`, one
/// invocation per point in workgroups of 64.
pub fn probe_surface(drawable: &Drawable) -> Result<String, ShaderError> {
    let ty = &drawable.ty;
    if drawable.topology != Topology::Surface || ty.prototype.is_some() {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only the patches of a surface can be probed".into(),
        });
    }
    let mut wgsl = String::new();
    let out = &mut wgsl;
    let _ = writeln!(
        out,
        "// Generated to probe `{}`.

struct SurfacePoint {{
    position: vec3<f32>,
    normal: vec3<f32>,
}}

struct ProbeArgs {{
    offset: u32,
    patches: u32,
    steps: u32,
}}

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var<uniform> args: ProbeArgs;
@group(0) @binding(2) var<storage, read_write> probed: array<f32>;
",
        ty.name
    );
    draw_pieces(out, drawable, false);
    let _ = writeln!(
        out,
        "@compute @workgroup_size(64)
fn cs_probe(@builtin(global_invocation_id) id: vec3<u32>) {{
    let side = args.steps + 1u;
    if (id.x >= args.patches * side * side) {{
        return;
    }}
    let at = id.x % (side * side);
    let uv = vec2<f32>(f32(at / side), f32(at % side)) / f32(args.steps);
    let piece = element(id.x / (side * side));
    let point = surface_point(piece, uv);
    let meters = surface_meters(piece, uv);
    let base = id.x * 8u;
    probed[base] = point.position.x;
    probed[base + 1u] = point.position.y;
    probed[base + 2u] = point.position.z;
    probed[base + 3u] = point.normal.x;
    probed[base + 4u] = point.normal.y;
    probed[base + 5u] = point.normal.z;
    probed[base + 6u] = meters.x;
    probed[base + 7u] = meters.y;
}}"
    );
    validate(ty.name, &wgsl)?;
    Ok(wgsl)
}
