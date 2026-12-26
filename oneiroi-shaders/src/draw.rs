//! The shaders which draw values, and cull copies before that.

use std::fmt::Write;

use oneiroi_core::{
    material::{
        AlphaMode, BAKE_ENTRIES, Lighting, MATERIAL_INTERFACE, MAX_MATERIAL_TEXTURES,
        MaterialSettings, SAMPLERS,
    },
    node::{Drawable, Topology},
    types::{CopyRow, DataType, TypeInfo},
    wgsl::{
        PCG, ROTATE_WGSL, SIMILARITY_WGSL, SURFACE_POINT, ShaderError, declare, read_element,
        validate, validate_with,
    },
};

use super::{
    AROUND, BLOCK_BINS, CLUSTER_COPIES, FRUSTUM, MOST_SEEN, NO_OUTER, PLACE_WORDS,
    PLACED_VALUE_WORDS, PLACES_ACROSS, VISIBLE_HEADER, WORKGROUPS_PER_ROW,
};

/// A shader which draws the elements of a [`Drawable`] type straight out
/// of a page of the store. No vertices are stored anywhere: every one is
/// computed from the index it is drawn with.
///
/// The entry points are `vs_main` and `fs_main` and everything is bound in
/// group 0:
///
/// - binding 0: the page the elements live in, read-only `array<u32>`
/// - binding 1: a uniform [`DrawArgs`](super::DrawArgs)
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
const SEEN: &str = include_str!("wgsl/seen.wgsl");
/// Fewer but larger copies far away.
const THIN: &str = include_str!("wgsl/thin.wgsl");
/// Copies next to each other, see [`CLUSTER_COPIES`].
const CLUSTER: &str = include_str!("wgsl/cluster.wgsl");
const CLUSTER_FIND: &str = include_str!("wgsl/cluster_find.wgsl");
const CLUSTER_SEEN: &str = include_str!("wgsl/cluster_seen.wgsl");
const CHUNK_FIND: &str = include_str!("wgsl/chunk_find.wgsl");
const BLOCKS: &str = include_str!("wgsl/blocks.wgsl");
const BLOCK_UNITS: &str = include_str!("wgsl/block_units.wgsl");
const BLOCK_OUTER: &str = include_str!("wgsl/block_outer.wgsl");
const BLOCK_OPENED_ROWS: &str = include_str!("wgsl/block_opened_rows.wgsl");
const BLOCK_OPENED_PLACES: &str = include_str!("wgsl/block_opened_places.wgsl");
const BLOCK_GROUPS: &str = include_str!("wgsl/block_groups.wgsl");
/// The lists of visible copies, see [`VISIBLE_HEADER`].
pub(super) const VISIBLE: &str = include_str!("wgsl/visible.wgsl");
const WORLD_NORMAL: &str = include_str!("wgsl/world_normal.wgsl");

pub(super) const SETTLE: &str = include_str!("wgsl/settle.wgsl");

const LINE_STAGES: &str = include_str!("wgsl/line_stages.wgsl");

/// What a draw shader of copies has besides the rest: where the rows
/// and the offsets of the groups of the shape are, and turning.
const COPIES_WGSL: &str = include_str!("wgsl/copies.wgsl");

const COPY_GROUPS_WGSL: &str = include_str!("wgsl/copy_groups.wgsl");

/// What a shader has besides which goes over values in many places: a
/// [`Place`] for each, and a [`PlacedValue`] for each of the values.
const PLACES_WGSL: &str = oneiroi_core::wgsl!(PLACE_ROWS, include_str!("wgsl/places.wgsl"));

/// The matrix of a place, and the same for a language with square ones only.
pub(super) const PLACE_ROWS: &str = include_str!("wgsl/place_rows.wgsl");
pub(super) const PLACE_ROWS_SQUARE: &str = include_str!("wgsl/place_rows_square.wgsl");

/// Writes [`PLACES_WGSL`], which reads the words of its table with `word`.
fn declare_places(out: &mut String, word: &str) {
    let _ = writeln!(
        out,
        "const PLACE_WORDS: u32 = {PLACE_WORDS}u;
const PLACED_VALUE_WORDS: u32 = {PLACED_VALUE_WORDS}u;

fn place_word(at: u32) -> u32 {{
    return {word}[at];
}}

{PLACES_WGSL}"
    );
}

/// Writes how a draw shader gets to the elements it draws: the structs, `fn
/// element(index: u32)` and the functions of the drawable. Returns the
/// type of an element.
///
/// An element of copies is one of the shape with the transform of its
/// copy: the elements of all copies are counted one after the
/// other, and the row of one is found by where the rows start. Its points
/// are the ones of the shape, turned, scaled and moved. Everything which
/// works on elements, like choosing their detail, then sees each copy
/// where it is.
pub(super) fn declare_elements(out: &mut String, drawable: &Drawable, lod: bool) -> &'static str {
    let _ = writeln!(out, "{ROTATE_WGSL}");
    if drawable.topology == Topology::Surface {
        let _ = writeln!(out, "{SURFACE_POINT}");
    }
    if drawable.topology == Topology::Surface || drawable.placed {
        let _ = writeln!(out, "{WORLD_NORMAL}");
    }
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
            "fn element_present(index: u32) -> bool {{\n    return true;\n}}\n"
        );
        if lod {
            let _ = writeln!(
                out,
                "fn element_count() -> u32 {{\n    return args.patches;\n}}\n"
            );
            let _ = writeln!(
                out,
                "fn element_is_small(index: u32) -> bool {{\n    return false;\n}}\n"
            );
            let _ = writeln!(
                out,
                "fn element_has_single_step() -> bool {{\n    return false;\n}}\n\nconst DRAWS_COPIES: bool = false;\n"
            );
            // Only copies are ever drawn with a grid.
            let _ = writeln!(
                out,
                "fn element_mirrored(shape: {}) -> bool {{
    return false;
}}

fn grid_patches(grid: u32) -> vec2<u32> {{
    return vec2<u32>(0u);
}}

fn grid_steps(grid: u32) -> vec2<u32> {{
    return vec2<u32>(1u);
}}

fn grid_is_mirrored() -> bool {{
    return false;
}}

fn grid_is_quads(grid: u32) -> bool {{
    return false;
}}

fn grid_patch_present(index: u32) -> bool {{
    return false;
}}
",
                ty.wgsl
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
    let _ = writeln!(
        out,
        "const VISIBLE_HEADER: u32 = {VISIBLE_HEADER}u;\n{COPIES_WGSL}"
    );
    match drawable.placed {
        false => declare_copies(out, drawable, shape),
        true => declare_placed(out, drawable, shape),
    }
    if lod {
        let _ = writeln!(
            out,
            "const DRAWS_COPIES: bool = true;

// Never more than there is room for in the sorted list.
fn element_count() -> u32 {{
    return min(visible_copies[0], args.patches / copy_args.slots) * copy_args.slots;
}}

// Which patch is the first drawn with grid `grid`, and how many are, see
// `visible_put`: those of the copies in the list of the grid. The copies
// themselves where they are quads.
fn grid_patches(grid: u32) -> vec2<u32> {{
    let copies = visible_copies[1u + grid];
    let half = (grid + 1u) / 2u * copy_args.rows;
    let first = half + select(0u, copy_args.rows - copies, (grid & 1u) == 0u);
    if (grid_is_quads(grid)) {{
        return vec2<u32>(first, copies);
    }}
    return vec2<u32>(first, copies) * copy_args.slots;
}}

// The steps of a grid, along and across. Picked without an index: with one, the Vulkan
// driver of AMD puts all of them into memory (scratch) in `cs_buckets`.
fn grid_steps(grid: u32) -> vec2<u32> {{
    let four = select(copy_args.grids[0], copy_args.grids[1], grid >= 4u);
    let two = select(four.xy, four.zw, (grid & 2u) != 0u);
    let steps = select(two.x, two.y, (grid & 1u) != 0u);
    return vec2<u32>(steps & 0xffffu, steps >> 16u);
}}

fn grid_is_mirrored() -> bool {{
    return copy_args.grids_mirrored != 0u;
}}

fn grid_is_quads(grid: u32) -> bool {{
    return grid == 0u && copy_args.quads != 0u;
}}

// Whether there is a patch at `index`: groups may differ in how many they have.
fn grid_patch_present(index: u32) -> bool {{
    if (copy_args.full != 0u) {{
        return true;
    }}
    return element_present(index);
}}

// Whether a patch can be drawn with a single step and still cover something.
fn element_has_single_step() -> bool {{
    return copy_args.single_step_error >= 0.0;
}}

// Whether the copy of an element is known to be so small that every
// patch of it takes a single step.
fn element_is_small(index: u32) -> bool {{
    let sphere = copy_sphere(index);
    let scale = sphere.w;
    return element_has_single_step()
        && lod_is_small(
            sphere.xyz,
            copy_args.reach * scale,
            copy_args.single_step_error * scale,
            copy_args.longest_line * scale,
        );
}}
"
        );
    }
    // The functions of the shape under other names, and the ones of a
    // element around them.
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
    return shape_surface_row(placed.shape, u);
}

// In meters on the shape as it is, before the copy scales it: an
// image laid on in meters grows with the copy.
fn surface_meters(placed: Placed, uv: vec2<f32>) -> vec2<f32> {
    return shape_surface_meters(placed.shape, uv);
}

fn surface_at(placed: Placed, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint {
    let point = shape_surface_at(placed.shape, row, uv);
    return SurfacePoint(
        placed_position(placed, point.position),
        placed_normal(placed, point.normal),
    );
}
",
            Topology::Line =>
                "fn line_point(placed: Placed, u: f32) -> vec3<f32> {
    return placed_position(placed, shape_line_point(placed.shape, u));
}
",
        }
    );
    if drawable.split {
        let _ = writeln!(
            out,
            "fn surface_split_from(placed: Placed) -> Placed {{
    var split = placed;
    split.shape = shape_surface_split_from(placed.shape);
    return split;
}}
"
        );
    }
    if drawable.topology == Topology::Surface {
        let _ = writeln!(out, "{}", surface_point("Placed"));
    }
    "Placed"
}

/// The elements of copies, see [`declare_elements`].
fn declare_copies(out: &mut String, drawable: &Drawable, shape: &TypeInfo) {
    let ty = &drawable.ty;
    let _ = writeln!(
        out,
        "{SIMILARITY_WGSL}
{COPY_GROUPS_WGSL}
struct Placed {{
    shape: {shape},
    transform: Similarity,
    // See `copy_shift`.
    shift: vec3<f32>,
    // Of the copy, the same from frame to frame.
    number: u32,
}}

fn copy_row_at(base: u32) -> {row} {{
    return {read_row};
}}

// Copy `index`, whose row may be one of a block which is in many places. That takes a
// branch and no shader of its own, which every material would need another one for.
// If `first` is the number of the copy, that of a place is the one of its first.
fn copy_row(index: u32) -> {row} {{
    let block = copy_args.rows_each;
    if (block == 0u) {{
        return copy_row_at(copy_args.rows_offset + index * {row_words}u);
    }}
    // Off by one at most, as there may be more copies than an `f32` counts exactly.
    var at = u32(f32(index) * copy_args.share);
    var within = index - at * block;
    if (within >= block) {{
        let over = within < 0x80000000u;
        at = select(at - 1u, at + 1u, over);
        within = select(within + block, within - block, over);
    }}
    let place = copy_row_at(copy_args.places_offset + at * {row_words}u);
    let row = copy_row_at(copy_args.rows_offset + within * {row_words}u);
    var number = 0u;
    if (copy_args.numbered != 0u) {{
        number = place.first + within;
    }}
    return {row}(similarity_then(place.transform, row.transform), row.group, number);
}}

// Every visible copy has `slots` places for elements, as many as the
// longest group of the shape has. Those beyond its own group are empty.
fn element_present(index: u32) -> bool {{
    let row = copy_row(copy_at(index));
    return copy_group_start(row.group) + index % copy_args.slots < copy_group_end(row.group);
}}

fn element(index: u32) -> Placed {{
    let at = copy_at(index);
    var row = copy_row(at);
    let size = copy_size(index);
    row.transform.scale *= size;
    let base = args.offset + (copy_group_start(row.group) + index % copy_args.slots) * {words}u;
    let number = select(at, row.first, copy_args.numbered != 0u);
    return Placed({read}, row.transform, copy_shift(size), number);
}}

// Where the copy of an element is, and how much larger than its shape.
fn copy_sphere(index: u32) -> vec4<f32> {{
    let t = copy_row(copy_at(index)).transform;
    return vec4<f32>(t.offset, abs(t.scale) * copy_size(index));
}}

// Whether its triangles go around the other way than those of its shape.
fn element_mirrored(placed: Placed) -> bool {{
    return false;
}}

fn placed_position(placed: Placed, position: vec3<f32>) -> vec3<f32> {{
    return copy_place(placed.transform, position + placed.shift);
}}

fn placed_normal(placed: Placed, normal: vec3<f32>) -> vec3<f32> {{
    return quat_rotate(placed.transform.rotation, normal);
}}
",
        shape = shape.wgsl,
        row = ty.wgsl,
        row_words = ty.words,
        read_row = read_element(ty, "copy_rows", "base"),
        words = shape.words,
        read = read_element(shape, "page", "base"),
    );
}

/// The elements of [placed](Drawable::placed) values: a [`Place`] for each, and
/// at each place the copies the value there is made of, or it itself. Which
/// copy is `index` of all of them is `place * rows_each + row`, so that nothing
/// has to be added up or searched, and nothing stores where a copy ends up.
fn declare_placed(out: &mut String, drawable: &Drawable, shape: &TypeInfo) {
    let ty = &drawable.ty;
    declare_places(out, "copy_groups");
    let _ = writeln!(
        out,
        "struct Placed {{
    shape: {shape},
    // Of its copy on the value which is placed.
    transform: Similarity,
    world: PlaceRows,
    growth: f32,
    // Which copy of the value it is.
    number: u32,
    // Which value it is.
    look: u32,
}}

struct PlacedCopy {{
    place: Place,
    transform: Similarity,
    // Between which words its elements are.
    start: u32,
    end: u32,
}}

fn placed_copy(at: u32) -> PlacedCopy {{
    let place = place_at(copy_args.places_offset, at / copy_args.rows_each);
    let value = placed_value(copy_args.values_offset, place.value);
    var transform = Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    var group = value.groups;
    if (value.rows != NO_ROWS) {{
        let base = value.rows + at % copy_args.rows_each * {row_words}u;
        let row = {read_row};
        transform = row.transform;
        group += row.group;
    }}
    let words = copy_args.groups_offset + group * 2u;
    return PlacedCopy(place, transform, copy_groups[words], copy_groups[words + 1u]);
}}

// Every visible copy has `slots` places for elements, as many as the
// longest group of all values has. Those beyond its own group are empty.
fn element_present(index: u32) -> bool {{
    let copy = placed_copy(copy_at(index));
    return copy.start + index % copy_args.slots * {words}u < copy.end;
}}

fn element(index: u32) -> Placed {{
    let at = copy_at(index);
    var copy = placed_copy(at);
    copy.transform.scale *= copy_size(index);
    let base = copy.start + index % copy_args.slots * {words}u;
    return Placed({read}, copy.transform, copy.place.world, copy.place.growth, at % copy_args.rows_each, copy.place.value);
}}

// Where the copy of an element is, and how much larger than its shape.
fn copy_sphere(index: u32) -> vec4<f32> {{
    let copy = placed_copy(copy_at(index));
    let center = place_point(copy.place.world, copy.transform.offset);
    return vec4<f32>(center, abs(copy.transform.scale) * copy_size(index) * copy.place.growth);
}}

// Whether its triangles go around the other way than those of its shape.
fn element_mirrored(placed: Placed) -> bool {{
    let world = placed.world;
    return dot(world[0].xyz, cross(world[1].xyz, world[2].xyz)) < 0.0;
}}

fn placed_position(placed: Placed, position: vec3<f32>) -> vec3<f32> {{
    return place_point(placed.world, copy_place(placed.transform, position));
}}

// About as long as `normal`, or it would be taken for none at all on what is
// small. The same factor everywhere, so that it is lit as if it were on its own.
fn placed_normal(placed: Placed, normal: vec3<f32>) -> vec3<f32> {{
    let turned = world_normal(placed.world, quat_rotate(placed.transform.rotation, normal));
    return turned / max(placed.growth * placed.growth, 1e-30);
}}
",
        shape = shape.wgsl,
        row_words = ty.words,
        read_row = read_element(ty, "copy_rows", "base"),
        words = shape.words,
        read = read_element(shape, "page", "base"),
    );
}

/// `fn {prefix}surface_meters` of a shape of type `element` where `drawable`
/// has none of its own: its surface UV, `v` first like the meters of the
/// types which have them.
fn surface_meters(drawable: &Drawable, element: &str, prefix: &str) -> String {
    match drawable.meters {
        true => String::new(),
        false => format!(
            "fn {prefix}surface_meters(shape: {element}, uv: vec2<f32>) -> vec2<f32> {{
    return uv.yx;
}}
"
        ),
    }
}

/// `surface_point` of a shape of type `element`, for shaders which need single
/// points: the row at its `u`, and the point of that.
fn surface_point(element: &str) -> String {
    format!(
        "fn surface_point(shape: {element}, uv: vec2<f32>) -> SurfacePoint {{
    return surface_at(shape, surface_row(shape, uv.x), uv);
}}
"
    )
}

/// Which copies [`cull`] goes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Culled {
    /// Rows, one by one.
    Rows,
    /// Rows whose [`clusters`] were found: whole ones are left out at once.
    Clustered,
    /// Values in many places, see [`Place`].
    Placed,
}

/// The shader which finds the copies which are worth drawing, before
/// they are drawn. Copies are left out which are entirely beside what
/// the camera sees, or smaller on screen than `min_pixels`. The sphere
/// around each group of the shape is known, and turned, scaled and moved
/// with a copy it is around it as well.
///
/// Bound in group 0: binding 0 the page of the rows, 1 a uniform
/// [`CullArgs`](super::CullArgs), 2 the spheres (`array<vec4<f32>>`, center and radius),
/// 3 where the visible ones go (`array<atomic<u32>>`, see [`VISIBLE_HEADER`],
/// whose words are zero before), 4 the indirect buffer, 5 the
/// table of values in many places, see [`Place`], which only the shader of
/// [`Culled::Placed`] copies reads. In group 1, binding 0 are the clusters which
/// [`clusters`] finds, for [`Culled::Clustered`] ones. Each has a shader of its own, so that
/// others are culled with fewer registers and no wait for what they have not.
///
/// Entry points: `cs_cull`, `ceil(rows / 64)` workgroups, wrapped at
/// [`WORKGROUPS_PER_ROW`], and then
/// `cs_finish`, a single one, which writes the arguments of the draw.
pub fn cull(culled: Culled) -> Result<String, ShaderError> {
    let wgsl = cull_with(culled, "", SEEN_FROM_FRONT);
    validate("cull", &wgsl)?;
    Ok(wgsl)
}

/// [`cull`] for [`Culled::Placed`] copies which cast shadows into what the camera sees:
/// only those too small to see are left out, as `view_projection` is
/// [`around_of`](super::around_of) the camera, and `sight` [`Sight::around`] that. Those thinned out are the same the
/// camera sees fewer of, so that their shadows fit them.
pub fn cull_around() -> Result<String, ShaderError> {
    let wgsl = cull_with(Culled::Placed, AROUND, SEEN_FROM_ALL_SIDES);
    validate("cull around", &wgsl)?;
    Ok(wgsl)
}

/// How `cs_cull` finds how far away a copy is, `depth`, and `across`, how much of half
/// the height of the screen something of length 1 takes at a depth of 1, whether all
/// of the copy is `in_front`, and `seen_at` for `visible_list`. Without perspective everything is at a depth of 1.
const SEEN_FROM_FRONT: &str = "    let seen_at = sight_of(center);
    if (outside(seen_at, radius)) {
        return none;
    }
    // How large it is on screen, where its center is in front.
    let depth = seen_at.z;
    let across = args.sight.lengths.y;
    let in_front = depth > radius * args.sight.lengths.z;";
const SEEN_FROM_ALL_SIDES: &str = "    let depth = around_away(args.view_projection, center);
    let seen_at = vec3<f32>(0.0, 0.0, depth);
    let across = args.sight.lengths.y;
    let in_front = depth > radius;";

/// `visible_of`: whether something is drawn, and how, of which `radius` around `center` is
/// a sphere, `scale` times as large as its shape. `place` says when it is thinned out,
/// see `thin.wgsl`.
fn visible_of(sight: &str) -> String {
    format!(
        "{PCG}
{THIN}
const VISIBLE_HEADER: u32 = {VISIBLE_HEADER}u;
{VISIBLE}
fn visible_of(center: vec3<f32>, radius: f32, scale: f32, place: f32) -> Visible {{
    let none = Visible(NOT_VISIBLE, 0.0);
{sight}
    var size = 1.0;
    if (in_front) {{
        let pixels = radius * across / depth * args.viewport.y;
        size = thinned_size(place, pixels);
        if (size <= 0.0 || pixels * size < args.min_pixels) {{
            return none;
        }}
    }}
    return Visible(visible_list(seen_at, radius * size, scale * size), size);
}}
"
    )
}

/// `cluster_seen`, of what the camera sees or of all `around` it.
fn cluster_seen(around: bool) -> String {
    let (seen, unseen) = match around {
        false => (
            "    let at = sight_of(cluster.center);",
            "outside(at, cluster.radius)",
        ),
        true => (
            "    let at = vec3<f32>(0.0, 0.0, around_away(args.view_projection, cluster.center));",
            "false",
        ),
    };
    CLUSTER_SEEN
        .replace("{seen}", seen)
        .replace("{unseen}", unseen)
}

fn cull_with(culled: Culled, view: &str, sight: &str) -> String {
    let row = &CopyRow::INFO;
    let mut wgsl = String::new();
    let out = &mut wgsl;
    declare(out, &mut Vec::new(), row);
    if culled == Culled::Placed {
        out.push_str("@group(0) @binding(5) var<storage, read> table: array<u32>;\n");
        declare_places(out, "table");
    }
    // The cluster of a workgroup is found with nothing but its number, so it is
    // read and looked at once for all of its threads.
    let (binding, seen, cluster, parameter, argument, leave_out) = match culled {
        Culled::Rows | Culled::Placed => ("", "", "", "", "", ""),
        Culled::Clustered => (
            "@group(1) @binding(0) var<storage, read> clusters: array<Cluster>;",
            &*cluster_seen(false),
            "    var cluster = NOT_IN_A_CLUSTER;
    if (index - lane < args.rows) {
        cluster = cluster_seen(clusters[workgroup]);
    }
    if (!cluster.any) {
        return;
    }
",
            ", cluster: ClusterSeen",
            ", cluster",
            "    if (thinned_out(thin_place(at), cluster.pixels)) {
        return none;
    }
",
        ),
    };
    let (find, center) = match culled {
        Culled::Placed => (
            format!(
                "    let place = place_at(args.places_offset, index / args.rows_each);
    let value = placed_value(args.values_offset, place.value);
    let at = index % args.rows_each;
    if (at >= value.count) {{
        return none;
    }}
    var group = value.groups;
    var t = Similarity(vec4<f32>(0.0, 0.0, 0.0, 1.0), vec3<f32>(0.0), 1.0);
    if (value.rows != NO_ROWS) {{
        let row = row_at(value.rows + at * {}u);
        t = row.transform;
        group += row.group;
    }}",
                row.words
            ),
            "    center = place_point(place.world, center);
    radius *= place.growth;
    scale *= place.growth;",
        ),
        Culled::Rows | Culled::Clustered => (
            format!(
                "    let at = index;
{leave_out}    let row = row_at(args.rows_offset + at * {}u);
    let t = row.transform;
    let group = row.group;",
                row.words
            ),
            "",
        ),
    };
    cull_inputs(out, row);
    let visible_of = visible_of(sight);
    let _ = writeln!(
        out,
        "@group(0) @binding(3) var<storage, read_write> visible: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> indirect: array<u32>;
{binding}

fn thin_pixels() -> f32 {{
    return args.thin_pixels;
}}

fn thin_least(pixels: f32) -> f32 {{
    return THIN_LEAST;
}}

{view}
{visible_of}
{seen}
// Whether copy `index` is drawn, and how.
fn look_for(index: u32{parameter}) -> Visible {{
    let none = Visible(NOT_VISIBLE, 0.0);
    if (index >= args.rows) {{
        return none;
    }}
{find}
    let sphere = spheres[group];
    if (sphere.w < 0.0) {{
        // An empty group: there is nothing to draw.
        return none;
    }}
    let around = copy_sphere(t, sphere);
    var center = around.xyz;
    var radius = around.w;
    // How much larger it is than its shape.
    var scale = abs(t.scale);
{center}
    return visible_of(center, radius, scale, thin_place(at));
}}

@compute @workgroup_size(64)
fn cs_cull(
    @builtin(workgroup_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {{
    // The workgroups are wrapped.
    let workgroup = id.x + id.y * WORKGROUPS_PER_ROW;
    let index = workgroup * 64u + lane;
{cluster}    let found = look_for(index{argument});
    let taken = visible_take(lane, found.list, 1u);
    if (found.list != NOT_VISIBLE) {{
        visible_put(index, found, taken, args.rows);
    }}
}}

@compute @workgroup_size(1)
fn cs_finish() {{
    let elements = visible_looked_at() * args.slots;
    indirect[0] = args.vertices;
    indirect[1] = elements;
    indirect[2] = 0u;
    indirect[3] = 0u;
}}
",
    );
    wgsl
}

/// What the shaders which go over the rows of copies read: bindings 0 to 2 of
/// [`cull`].
fn cull_inputs(out: &mut String, row: &TypeInfo) {
    let _ = writeln!(
        out,
        "{FRUSTUM}
struct CullArgs {{
    view_projection: mat4x4<f32>,
    grid_scales: array<vec4<f32>, 2>,
    most_looked_at: u32,
    finest_list: u32,
    viewport: vec2<f32>,
    min_pixels: f32,
    rows_offset: u32,
    rows: u32,
    slots: u32,
    vertices: u32,
    thin_pixels: f32,
    // Of values in many places.
    places_offset: u32,
    values_offset: u32,
    rows_each: u32,
    sight: Sight,
}}

@group(0) @binding(1) var<uniform> args: CullArgs;"
    );
    row_inputs(out, row);
}

/// The rows of copies and the spheres around their shape, bindings 0 and 2.
fn row_inputs(out: &mut String, row: &TypeInfo) {
    let _ = writeln!(
        out,
        "@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(2) var<storage, read> spheres: array<vec4<f32>>;

const WORKGROUPS_PER_ROW: u32 = {WORKGROUPS_PER_ROW}u;
const CLUSTER_COPIES: u32 = {CLUSTER_COPIES}u;
const ROW_WORDS: u32 = {words}u;

fn row_at(base: u32) -> {name} {{
    return {read};
}}

{ROTATE_WGSL}
{CLUSTER}",
        words = row.words,
        name = row.wgsl,
        read = read_element(row, "page", "base"),
    );
}

/// What the shaders of copies which are places of a block read: like [`cull_inputs`].
fn block_inputs(out: &mut String, row: &TypeInfo) {
    let _ = writeln!(
        out,
        "{FRUSTUM}
struct BlockChunks {{
    count: u32,
    rows: u32,
    share: f32,
    step: u32,
    step_back: u32,
}}

struct BlockArgs {{
    view_projection: mat4x4<f32>,
    sight: Sight,
    grid_scales: array<vec4<f32>, 2>,
    most_looked_at: u32,
    finest_list: u32,
    viewport: vec2<f32>,
    min_pixels: f32,
    thin_pixels: f32,
    rows_offset: u32,
    rows: u32,
    places_offset: u32,
    room: u32,
    slots: u32,
    vertices: u32,
    units: u32,
    clusters: u32,
    // Of places which are in places themselves.
    outer_offset: u32,
    outer: u32,
    inner: u32,
    inner_units: u32,
    inner_groups: u32,
    outer_list: u32,
    outer_room: u32,
    opened: u32,
    opened_at: u32,
    @align(16) chunks: BlockChunks,
}}

@group(0) @binding(1) var<uniform> args: BlockArgs;"
    );
    row_inputs(out, row);
}

/// The shader which culls copies which are places of a block, see
/// [`CopyTotal::places`](oneiroi_core::types::CopyTotal::places), and finds from which
/// size on they are thinned out so that those which are drawn fit into
/// [`BlockArgs::room`](super::BlockArgs::room).
///
/// Bound in group 0: bindings 0 and 2 to 4 are those of [`cull`], 1 a uniform
/// [`BlockArgs`](super::BlockArgs), 5 what it keeps between its steps, of which the first
/// [`BLOCK_CLEARED`](super::BLOCK_CLEARED) words are zero before, and 6 what
/// [`block_clusters`] found. In group 1, binding 0 are the arguments of the
/// dispatch of the next step, three words which are zero before.
///
/// Entry points, each in a pass of its own as it reads what the one before wrote:
/// `cs_units`, `ceil(units / 64)` workgroups, wrapped at [`WORKGROUPS_PER_ROW`], `cs_fit`,
/// a single one, `cs_spread` and `cs_copies`, by the arguments of the one before. For a
/// draw which does not look at patches `cs_finish` writes its arguments, a single one.
///
/// Places which are [in places themselves](oneiroi_core::types::CopyTotal::outer) have a
/// shader of their own, with `outer`, and nobody else pays for it. It has `cs_outer`, a
/// workgroup for each 64 of the outer places times [`BlockArgs::inner_groups`], and then
/// `cs_open` by the arguments that wrote, instead of `cs_units`. Binding 7 are the rows of
/// the view, room for [`BlockArgs::opened`] places and those of the block behind them.
///
/// [`BlockArgs::inner_groups`]: super::BlockArgs::inner_groups
/// [`BlockArgs::opened`]: super::BlockArgs::opened
pub fn cull_blocks(outer: bool) -> Result<String, ShaderError> {
    let units = match outer {
        true => format!("{SIMILARITY_WGSL}\n{BLOCK_OUTER}\n{BLOCK_OPENED_ROWS}"),
        false => BLOCK_UNITS.into(),
    };
    cull_blocks_with(&units, false)
}

/// [`cull_blocks`] for a view which draws copies in [pieces](super::draw_pieces), as those
/// of a single value in many places: each unit which is seen gets a [`Place`](super::Place), and nothing
/// but this knows of blocks. All places are taken for ones in outer places, a single one if
/// [`BlockArgs::outer_offset`](super::BlockArgs::outer_offset) is [`NO_OUTER`], so the
/// entry points are those of `outer`.
///
/// Binding 7 is the table of values of the view, with room for
/// [`BlockArgs::opened`](super::BlockArgs::opened) places from the word
/// [`BlockArgs::opened_at`](super::BlockArgs::opened_at) on and then a word for each. 8 is the image
/// of those places, `rgba32float`, see [`PieceShader`](super::PieceShader).
///
/// With `around` it is for what casts shadows into what the camera sees, as in
/// [`cull_around`].
pub fn cull_blocks_in_pieces(around: bool) -> Result<String, ShaderError> {
    let units = format!(
        "const NO_OUTER: u32 = {NO_OUTER}u;
const PLACE_WORDS: u32 = {PLACE_WORDS}u;
const PLACES_ACROSS: u32 = {PLACES_ACROSS}u;
{SIMILARITY_WGSL}\n{BLOCK_OUTER}\n{BLOCK_OPENED_PLACES}"
    );
    cull_blocks_with(&units, around)
}

/// The shader of [`cull_blocks`] which finds the units with `units`.
fn cull_blocks_with(units: &str, around: bool) -> Result<String, ShaderError> {
    let row = &CopyRow::INFO;
    let mut wgsl = String::new();
    declare(&mut wgsl, &mut Vec::new(), row);
    block_inputs(&mut wgsl, row);
    let (view, sight) = match around {
        true => (AROUND, SEEN_FROM_ALL_SIDES),
        false => ("", SEEN_FROM_FRONT),
    };
    let _ = writeln!(
        wgsl,
        "@group(0) @binding(3) var<storage, read_write> visible: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> indirect: array<u32>;

const BINS: u32 = {BLOCK_BINS}u;
const MOST_SEEN: u32 = {MOST_SEEN}u;
{view}
{}
{}
{BLOCKS}
{units}",
        visible_of(sight),
        cluster_seen(around),
    );
    validate("blocks", &wgsl)?;
    Ok(wgsl)
}

/// Finds the clusters of a block and then one around each of its chunks, which
/// [`cull_blocks`] looks at.
///
/// Bound in group 0: bindings 0 to 2 are those of [`cull_blocks`], and 6 is where they go,
/// [`CLUSTER_WORDS`](super::CLUSTER_WORDS) each, those of the chunks last.
///
/// Entry points: `cs_clusters`, a workgroup for each cluster, wrapped at
/// [`WORKGROUPS_PER_ROW`], and then `cs_chunks`, `ceil(chunks / 64)`.
///
/// With `outer` it is for places which are in places themselves. Then there are also
/// `cs_groups` after those, [`BlockArgs::inner_groups`](super::BlockArgs::inner_groups)
/// workgroups, wrapped as well, and `cs_rows`, `ceil(rows / 64)`, which writes the rows of
/// the block into binding 7 of [`cull_blocks`].
pub fn block_clusters(outer: bool) -> Result<String, ShaderError> {
    let row = &CopyRow::INFO;
    let mut wgsl = String::new();
    declare(&mut wgsl, &mut Vec::new(), row);
    block_inputs(&mut wgsl, row);
    let _ = writeln!(
        wgsl,
        "@group(0) @binding(6) var<storage, read_write> clusters: array<Cluster>;

{CLUSTER_FIND}
{CHUNK_FIND}"
    );
    if outer {
        let _ = writeln!(
            wgsl,
            "@group(0) @binding(7) var<storage, read_write> opened: array<u32>;\n\n{BLOCK_GROUPS}"
        );
    }
    validate("block clusters", &wgsl)?;
    Ok(wgsl)
}

/// Finds the clusters of copies, see [`CLUSTER_COPIES`], which [`cull`] looks at
/// before it reads a row: they hold for as long as the rows and the shape stay.
///
/// Bound in group 0: bindings 0 to 2 are those of [`cull`], and 6 is where the
/// clusters go, [`CLUSTER_WORDS`](super::CLUSTER_WORDS) each.
///
/// Entry point: `cs_clusters`, a workgroup for each cluster, wrapped at
/// [`WORKGROUPS_PER_ROW`].
pub fn clusters() -> Result<String, ShaderError> {
    let row = &CopyRow::INFO;
    let mut wgsl = String::new();
    declare(&mut wgsl, &mut Vec::new(), row);
    cull_inputs(&mut wgsl, row);
    let _ = writeln!(
        wgsl,
        "@group(0) @binding(6) var<storage, read_write> clusters: array<Cluster>;

{CLUSTER_FIND}"
    );
    validate("clusters", &wgsl)?;
    Ok(wgsl)
}

/// Writes the shader which draws values of a drawable type, and checks
/// that it compiles.
pub fn draw(drawable: &Drawable) -> Result<DrawShader, ShaderError> {
    draw_with(drawable, None)
}

/// [`draw`] with `material`, if it is given, instead of the plain colour
/// of the preview. Only surfaces have materials. Its constants are bound
/// at binding [`MATERIAL_BINDING`], see `material_fragment`.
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
    let _ = writeln!(out, "{DRAW_ARGS}");
    let element = declare_elements(out, drawable, false);
    match drawable.topology {
        Topology::Surface => {
            vertex_output(out, drawable, element, false, material);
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

/// The shader of a material, see [`oneiroi_core::material`], as a draw shader
/// puts it in: [`Generated::wgsl`](oneiroi_core::material::Generated::wgsl) and
/// its settings.
#[derive(Debug, Clone, Copy)]
pub struct DrawMaterial<'a> {
    pub wgsl: &'a str,
    pub settings: MaterialSettings,
    /// How many constants it reads.
    pub constants: u32,
    /// How many images it reads, see
    /// [`Generated::textures`](oneiroi_core::material::Generated::textures).
    pub textures: u32,
    pub images: Images,
    /// What of it each value has of its own, see [`MATERIAL_BINDING`].
    pub looks: Looks,
    /// What lights it: WGSL of whoever draws, see [`HOST_LIGHT_GROUPS`].
    /// Without, it is drawn in its own colour, lit or not.
    pub host: Option<&'a str>,
}

/// The groups a light may bind, behind the two of a draw shader. What draws
/// brings it, for materials to look like everything else there.
///
/// Its WGSL has everything it needs besides, no name which is in a draw shader
/// already, and these two functions. The first says where the camera is, with
/// `w = 1`, or for one without perspective the way back towards it, `w = 0`.
/// The second returns the colour of a pixel the way it is written into the
/// target:
///
/// ```wgsl
/// fn host_eye() -> vec4<f32>
///
/// fn host_light(
///     base_color: vec3<f32>,
///     metallic: f32,
///     perceptual_roughness: f32,
///     reflectance: f32,
///     occlusion: f32,
///     emissive: vec3<f32>, // exposed already
///     lit: bool,           // or only its emissive colour
///     position: vec3<f32>, // in the world
///     normal: vec3<f32>,   // in the world, of the side which is seen
///     pixel: vec4<f32>,    // `@builtin(position)`
///     footprint: f32,      // how far apart pixels are there, in the world
/// ) -> vec4<f32>
/// ```
///
/// It may start with `enable` directives, each on a line of its own.
pub const HOST_LIGHT_GROUPS: [u32; 2] = [MATERIALS_GROUP + 1, MATERIALS_GROUP + 2];

/// What of a material differs between the values which are drawn at once. Only
/// [placed](Drawable::placed) ones can differ: a pixel has to find out which it is
/// of, and then where to read.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Looks {
    #[default]
    Same,
    /// Where its constants are.
    Constants,
    /// Its images as well. Only with [`Images::Bindless`].
    Images,
}

/// How a draw shader with a material gets at its images.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Images {
    /// All images the host has are an array in [`MATERIALS_GROUP`], at
    /// [`IMAGES_BINDING`], and the entries of the material's constants
    /// are followed by where in it each of its images is: the `x` of an
    /// entry each, in their order. All pages constants are in are an
    /// array in that group as well, at [`MATERIAL_PAGES_BINDING`].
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
///
/// With [`DrawMaterial::looks`] the words the constants start at follow behind all
/// of that, those of each value after those of the one before.
pub const MATERIAL_BINDING: u32 = 11;

/// Where all pages constants of materials are in are bound for
/// [`Images::Bindless`]: a partially bound `binding_array` of read-only
/// `array<u32>`s in [`MATERIALS_GROUP`], behind the images. Not in group 0:
/// it binds uniforms, which no group with a binding array may.
pub const MATERIAL_PAGES_BINDING: u32 = IMAGES_BINDING + 1;

/// Where the pages of the constants of the materials of a draw are bound
/// for [`Images::Slots`]: one read-only `array<u32>` each in group 0,
/// [`MATERIAL_PAGE_SLOTS`] from here on.
pub const MATERIAL_PAGE_SLOTS_BINDING: u32 = IMAGE_SLOTS_BINDING + MAX_MATERIAL_TEXTURES as u32;

/// How many pages the constants of the materials of one draw may be in,
/// without binding arrays: storage buffers are few, as few as 8 in a stage,
/// and the fragments of a material may read two others.
pub const MATERIAL_PAGE_SLOTS: u32 = 4;

/// Where the images of a material are bound for [`Images::Slots`]: one
/// `texture_2d<f32>` each in group 0, from this binding on.
pub const IMAGE_SLOTS_BINDING: u32 = 12;

/// Where in [`MATERIALS_GROUP`] the samplers of images are, one for every
/// [sampler](oneiroi_core::material::sampler), from this binding on: filtering
/// samplers with mips, in any way images are bound.
pub const SAMPLERS_BINDING: u32 = 0;

/// Where in [`MATERIALS_GROUP`] all images are for [`Images::Bindless`]:
/// a `binding_array<texture_2d<f32>>`, partially bound.
pub const IMAGES_BINDING: u32 = SAMPLERS_BINDING + SAMPLERS;

/// The group of what all materials read, in every draw shader with one: the
/// samplers and images, see [`SAMPLERS_BINDING`] and [`IMAGES_BINDING`], and
/// the pages of constants, see [`MATERIAL_PAGES_BINDING`]. For fragments only.
pub const MATERIALS_GROUP: u32 = 1;

/// What the vertex stage hands the fragment stage, and
/// `fn material_vertex(out, shape, uv, point)`, which every vertex calls
/// with the shape it is of, where on its patch it is and its point: what
/// a material needs to know of a pixel, or nothing without one.
pub(super) fn vertex_output(
    out: &mut String,
    drawable: &Drawable,
    element: &str,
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
            "    // How fine the patch is drawn, from 0 to 1, or for `LodColors_Facing` how
    // much it faces the camera, from -1 to 1.
    @location(1) detail: f32,
    // What it was drawn as a part of: the meshlet of a mesh shader, or
    // the patch when vertices are pulled. Only for the colours of
    // `LodColors_Meshlets`.
    @location(2) @interpolate(flat) meshlet: u32,"
        );
    }
    let Some(material) = material else {
        let _ = writeln!(
            out,
            "}}

fn material_vertex(out: ptr<function, VertexOutput>, shape: {element}, uv: vec2<f32>, point: SurfacePoint) {{}}

fn material_place(out: ptr<function, VertexOutput>, position: vec3<f32>) {{}}
"
        );
        return;
    };
    let (look, set_look) = match material.looks {
        Looks::Constants | Looks::Images => (
            "    @location(10) @interpolate(flat) look: u32,\n",
            "    (*out).look = shape.look;\n",
        ),
        Looks::Same => ("", ""),
    };
    let _ = writeln!(
        out,
        "    @location(3) world: vec3<f32>,
    @location(4) rest: vec3<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) @interpolate(flat) instance: u32,
    @location(7) @interpolate(flat) origin: vec3<f32>,
    @location(8) rest_normal: vec3<f32>,
    @location(9) meters: vec2<f32>,
{look}}}

// Where it is shaded, if that is not where its point is.
fn material_place(out: ptr<function, VertexOutput>, position: vec3<f32>) {{
    (*out).world = position;
}}

fn material_vertex(out: ptr<function, VertexOutput>, shape: {element}, uv: vec2<f32>, point: SurfacePoint) {{
{set_look}    (*out).world = point.position;
    (*out).uv = uv;
    (*out).meters = surface_meters(shape, uv);"
    );
    let _ = writeln!(
        out,
        "{}",
        match drawable.ty.prototype.map(|_| drawable.placed) {
            // The point on the shape before its copy put it somewhere:
            // the same however the copy is placed.
            Some(placed) => format!(
                "{}
    let t = shape.transform;
    let turned_back = vec4<f32>(-t.rotation.xyz, t.rotation.w);
    (*out).rest = quat_rotate(turned_back, position - t.offset) / t.scale;
    // Scaling by a negative number turns the normal around as well.
    (*out).rest_normal = quat_rotate(turned_back, normal) * t.scale;
    (*out).instance = shape.number;
}}
",
                match placed {
                    false =>
                        "    let position = point.position;
    let normal = point.normal;
    (*out).origin = shape.transform.offset;",
                    // First back to where the value is itself.
                    true =>
                        "    let x = shape.world[0];
    let y = shape.world[1];
    let z = shape.world[2];
    let across = mat3x3<f32>(cross(y.xyz, z.xyz), cross(z.xyz, x.xyz), cross(x.xyz, y.xyz));
    let position = across * (point.position - vec3<f32>(x.w, y.w, z.w)) / dot(x.xyz, across[0]);
    let normal = point.normal * mat3x3<f32>(
        vec3<f32>(x.x, y.x, z.x), vec3<f32>(x.y, y.y, z.y), vec3<f32>(x.z, y.z, z.z),
    );
    (*out).origin = place_point(shape.world, shape.transform.offset);",
                }
            ),
            None => "    (*out).rest = point.position;
    (*out).rest_normal = point.normal;
    (*out).instance = 0u;
    (*out).origin = vec3<f32>(0.0);
}
"
            .to_owned(),
        }
    );
}

/// The fragment stage of a draw with a material: its constants, the
/// interface, the material itself and `fs_main`, which lights what the
/// material says the surface is.
pub(super) fn material_fragment(out: &mut String, material: DrawMaterial<'_>) {
    let look = match material.looks {
        Looks::Constants | Looks::Images => "    material_look = input.look;\n",
        Looks::Same => "",
    };
    let discard = match material.settings.alpha_mode {
        AlphaMode::Opaque => "",
        AlphaMode::Mask => {
            "    if (surface.alpha < surface.alpha_cutoff) {\n        discard;\n    }\n"
        }
    };
    let (before, shade, light) = match material.host {
        // In its own colour, with nothing which lights it.
        None => (
            "",
            "    return vec4<f32>(surface.base_color + surface.emissive, 1.0);".to_owned(),
            String::new(),
        ),
        Some(host) => {
            // What a host does to a colour besides, like fog, it does to an
            // unlit one as well.
            let (emissive, lit) = match material.settings.lighting {
                Lighting::Lit => ("surface.emissive", true),
                Lighting::Unlit => ("surface.base_color + surface.emissive", false),
            };
            (
                // What compares a pixel with those next to it comes before
                // anything can branch or discard, where the derivatives of a
                // quad still hold.
                "    let footprint = surface_footprint(world);
    let seen = surface_seen_side(world, normal);
",
                format!(
                    "    return host_light(surface.base_color, surface.metallic, surface.perceptual_roughness,
        surface.reflectance, surface.occlusion, {emissive}, {lit}, world, normalize(seen), input.position,
        footprint);"
                ),
                format!("{}\n{SEEN}", super::without_enables(host)),
            )
        }
    };
    let _ = writeln!(
        out,
        "{constants}
{images}
{MATERIAL_INTERFACE}
{light}
{wgsl}
@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {{
{look}    let world = vec4<f32>(input.world, 1.0) * args.world;
    let normal = world_normal(args.world, input.normal);
    var pixel: MaterialInput;
    pixel.world_position = world;
    pixel.rest_position = input.rest;
    pixel.normal = normalize(normal);
    pixel.rest_normal = normalize(input.rest_normal);
    pixel.surface_uv = vec3<f32>(input.uv, 0.0);
    pixel.uv_meters = vec3<f32>(input.meters, 0.0);
    pixel.part = 0.0;
    pixel.instance = input.instance;
    pixel.instance_position = vec4<f32>(input.origin, 1.0) * args.world;
{before}    let surface = material(pixel);
{discard}{shade}
}}",
        wgsl = material.wgsl,
        constants = material_constants(material),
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
{look}    let world = vec4<f32>(input.world, 1.0) * args.world;
    let normal = world_normal(args.world, input.normal);
    var pixel: MaterialInput;
    pixel.world_position = world;
    pixel.rest_position = input.rest;
    pixel.normal = normalize(normal);
    pixel.rest_normal = normalize(input.rest_normal);
    pixel.surface_uv = vec3<f32>(input.uv, 0.0);
    pixel.uv_meters = vec3<f32>(input.meters, 0.0);
    pixel.part = 0.0;
    pixel.instance = input.instance;
    pixel.instance_position = vec4<f32>(input.origin, 1.0) * args.world;
    let surface = material(pixel);
{discard}}}"
        );
    }
}

/// How a draw shader reads the constants of its material where they are,
/// see [`MATERIAL_BINDING`]: `fn material_constant(index)` of the
/// material: the same for every pixel of a draw, so read once for all of
/// them, and all the loads at once. Only with [`DrawMaterial::looks`] each pixel
/// reads the ones of its value. And `fn material_image_at(image)`, where an image is
/// in the array of all of them.
fn material_constants(material: DrawMaterial<'_>) -> String {
    let pages = match material.images {
        Images::Bindless => format!(
            "struct MaterialPage {{
    words: array<u32>,
}}

@group({MATERIALS_GROUP}) @binding({MATERIAL_PAGES_BINDING}) var<storage, read> material_pages: binding_array<MaterialPage>;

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
    let shared = "fn material_at(index: u32) -> u32 {
    return material_table[index].y;
}";
    let shared_image = format!(
        "fn material_image_at(image: u32) -> u32 {{
    return material_table[{}u + image].x;
}}",
        material.constants
    );
    let own = |name: &str, stride: u32, skipped: u32| {
        // Behind the entries of the constants and the images.
        let first = material.constants
            + match material.images {
                Images::Bindless => material.textures,
                Images::Slots => 0,
            };
        format!(
            "fn {name}(index: u32) -> u32 {{
    let at = material_look * {stride}u + {skipped}u + index;
    return material_table[{first}u + at / 4u][at % 4u];
}}"
        )
    };
    let look = "// The value the pixel is of.
var<private> material_look: u32;";
    let (constants, textures) = (material.constants, material.textures);
    let at = match material.looks {
        Looks::Same => format!("{shared}\n{shared_image}"),
        Looks::Constants => {
            let at = own("material_at", constants, 0);
            format!("{look}\n{at}\n{shared_image}")
        }
        // Those of the constants first, for each value.
        Looks::Images => {
            let at = own("material_at", constants + textures, 0);
            let image_at = own("material_image_at", constants + textures, constants);
            format!("{look}\n{at}\n{image_at}")
        }
    };
    format!(
        "@group(0) @binding({MATERIAL_BINDING}) var<storage, read> material_table: array<vec4<u32>>;
{pages}

{at}

// All four words, whatever the constant has: a material reads only the
// ones its constant has, and the rest of the loads goes once this is
// inlined, so that a single value costs a single load.
fn material_constant(index: u32) -> vec4<f32> {{
    let page = material_table[index].x;
    let at = material_at(index);
    return bitcast<vec4<f32>>(vec4<u32>(
        material_word(page, at),
        material_word(page, at + 1u),
        material_word(page, at + 2u),
        material_word(page, at + 3u),
    ));
}}"
    )
}

/// The shader a material is baked with, see
/// [`BAKE_ENTRIES`](oneiroi_core::material::BAKE_ENTRIES): its `constants` in group
/// 0 at [`MATERIAL_BINDING`], its `textures` images bound one each from
/// [`IMAGE_SLOTS_BINDING`] on, since the images it bakes into are among
/// all the others, and the samplers in group [`MATERIALS_GROUP`] from
/// [`SAMPLERS_BINDING`] on, the same as for drawing. Behind its constants
/// is one more, the period of its tile in `x`, see
/// [`BakePlan::period`](oneiroi_core::material::BakePlan::period).
pub fn bake(wgsl: &str, constants: u32, textures: u32) -> String {
    let images = material_images(DrawMaterial {
        wgsl,
        settings: Default::default(),
        constants,
        textures,
        images: Images::Slots,
        looks: Looks::Same,
        host: None,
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
/// `fn material_sample(image, sampler_index, uv)`, see
/// [`MATERIAL_INTERFACE`](oneiroi_core::material::MATERIAL_INTERFACE).
fn material_images(material: DrawMaterial<'_>) -> String {
    let mut out = String::new();
    if material.textures == 0 {
        return out;
    }
    for sampler_index in 0..SAMPLERS {
        let _ = writeln!(
            out,
            "@group({MATERIALS_GROUP}) @binding({}) var material_sampler_{sampler_index}: sampler;",
            SAMPLERS_BINDING + sampler_index
        );
    }
    let read = |image: &str| {
        let mut cases = String::new();
        for sampler_index in 0..SAMPLERS {
            let _ = writeln!(
                cases,
                "        case {sampler_index}u: {{ return textureSampleGrad({image}, material_sampler_{sampler_index}, uv, dx, dy); }}"
            );
        }
        format!(
            "    switch sampler_index {{\n{cases}        default: {{ return vec4<f32>(1.0, 0.0, 1.0, 1.0); }}\n    }}\n"
        )
    };
    match material.images {
        Images::Bindless => {
            let _ = writeln!(
                out,
                "@group({MATERIALS_GROUP}) @binding({IMAGES_BINDING}) var material_images: binding_array<texture_2d<f32>>;

fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let at = material_image_at(image);
{read}}}",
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
                "fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{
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
    declare_elements(out, drawable, false);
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
    let shape = element(id.x / (side * side));
    let point = surface_point(shape, uv);
    let meters = surface_meters(shape, uv);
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
