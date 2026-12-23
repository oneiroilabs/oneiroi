//! The shader which checks how points are spread over shapes.

use std::fmt::Write;

use oneiroi_core::{
    compute::distribute_tree,
    node::{Drawable, Topology},
    wgsl::{ShaderError, validate},
};

use super::draw::declare_elements;

/// How many words [`probe_distribute`] writes for a point: where it is in
/// the tree (group, element, base cell, level and cell), then its
/// position, tangent and normal.
pub const DISTRIBUTE_PROBE_WORDS: u32 = 18;

/// What every shader which spreads points over elements of `drawable`
/// starts with: the elements, and the functions of the tree.
fn distribute_common(out: &mut String, drawable: &Drawable) -> Result<(), ShaderError> {
    let ty = &drawable.ty;
    if drawable.topology == Topology::Line {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "only points on surfaces are spread on the GPU so far".into(),
        });
    }
    declare_elements(out, drawable, false);
    distribute_tree(out);
    Ok(())
}

/// A compute shader which spreads points over every element of a surface
/// to the full depth of its tree, for checking that the GPU computes what
/// the CPU does.
///
/// Bound in group 0: binding 0 the page of the elements (read-only
/// `array<u32>`), binding 1 a uniform of `u32`s: where the elements start
/// in the page, how many there are, where the offsets of their groups
/// start in binding 3 and how many groups there are (none is one group of
/// all), the seed, the strategy, the spacing, the density and the jitter
/// (as `f32`), and how many points binding 2 has room for. Binding 2 is
/// where the points go (`array<atomic<u32>>`): how many there are and
/// then [`DISTRIBUTE_PROBE_WORDS`] for each, in no particular order.
/// Binding 3 the offsets of the groups (`array<u32>`). Entry point
/// `cs_probe`, one invocation per element in workgroups of 64.
pub fn probe_distribute(drawable: &Drawable) -> Result<String, ShaderError> {
    let ty = &drawable.ty;
    if ty.prototype.is_some() {
        return Err(ShaderError::Invalid {
            node: ty.name,
            message: "points are spread over instances by their shape".into(),
        });
    }
    let mut wgsl = String::new();
    let out = &mut wgsl;
    let _ = writeln!(
        out,
        "// Generated to probe points spread over `{}`.

struct ProbeArgs {{
    offset: u32,
    patches: u32,
    groups_offset: u32,
    groups: u32,
    seed: u32,
    strategy: u32,
    spacing: u32,
    density: f32,
    jitter: f32,
    capacity: u32,
}}

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var<uniform> args: ProbeArgs;
@group(0) @binding(2) var<storage, read_write> probed: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read> groups: array<u32>;
",
        ty.name
    );
    distribute_common(out, drawable)?;
    let _ = writeln!(
        out,
        "const PROBE_WORDS: u32 = {DISTRIBUTE_PROBE_WORDS}u;

// The group of the element at `index`, and which of the group it is.
fn probe_group(index: u32) -> vec2<u32> {{
    if (args.groups == 0u) {{
        return vec2<u32>(0u, index);
    }}
    var low = 0u;
    var high = args.groups;
    while (low + 1u < high) {{
        let middle = (low + high) / 2u;
        if (groups[args.groups_offset + middle] <= index) {{
            low = middle;
        }} else {{
            high = middle;
        }}
    }}
    return vec2<u32>(low, index - groups[args.groups_offset + low]);
}}

fn probe_write(at: u32, word: u32) {{
    atomicStore(&probed[at], word);
}}

fn probe_vec3(at: u32, v: vec3<f32>) {{
    probe_write(at, bitcast<u32>(v.x));
    probe_write(at + 1u, bitcast<u32>(v.y));
    probe_write(at + 2u, bitcast<u32>(v.z));
}}

@compute @workgroup_size(64)
fn cs_probe(@builtin(global_invocation_id) invocation: vec3<u32>) {{
    let index = invocation.x;
    if (index >= args.patches) {{
        return;
    }}
    let measure = distribute_measure(index, args.density, args.strategy, args.spacing);
    if (!(measure.size > 0.0)) {{
        return;
    }}
    let group = probe_group(index);
    var cells = 1u;
    for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {{
        cells *= measure.base[axis];
    }}
    for (var b = 0u; b < cells; b++) {{
        var base = vec3<u32>(0u);
        var rest = b;
        for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {{
            base[axis] = rest % measure.base[axis];
            rest /= measure.base[axis];
        }}
        for (var level = 0u; level <= measure.deepest; level++) {{
            let side = 1u << level;
            var count = 1u;
            for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {{
                count *= side;
            }}
            for (var c = 0u; c < count; c++) {{
                var cell = vec3<u32>(0u);
                var left = c;
                for (var axis = 0u; axis < DISTRIBUTE_DIMS; axis++) {{
                    cell[axis] = left % side;
                    left /= side;
                }}
                let id = DistributeId(group.x, group.y, base, level, cell);
                let candidate = distribute_candidate(index, measure, id, args.seed, args.strategy, args.jitter);
                if (!candidate.kept) {{
                    continue;
                }}
                let slot = atomicAdd(&probed[0], 1u);
                if (slot >= args.capacity) {{
                    continue;
                }}
                let frame = distribute_frame(index, candidate.p);
                let at = 1u + slot * PROBE_WORDS;
                probe_write(at, id.group);
                probe_write(at + 1u, id.element);
                probe_write(at + 2u, base.x);
                probe_write(at + 3u, base.y);
                probe_write(at + 4u, base.z);
                probe_write(at + 5u, level);
                probe_write(at + 6u, cell.x);
                probe_write(at + 7u, cell.y);
                probe_write(at + 8u, cell.z);
                probe_vec3(at + 9u, frame.position);
                probe_vec3(at + 12u, frame.tangent);
                probe_vec3(at + 15u, frame.normal);
            }}
        }}
    }}
}}"
    );
    validate(ty.name, &wgsl)?;
    Ok(wgsl)
}
