//! Spatial shaders of Godot out of the WGSL everything else is drawn with.

use std::fmt::Write;

use naga::back::glsl;
use oneiroi::{
    material::{
        AlphaMode, Faces, Lighting, MATERIAL_INTERFACE, MaterialSettings, default_material,
    },
    node::Drawable,
    shaders::{PIECE_SIZES, draw_pieces, items::ItemMaterial},
    wgsl::ShaderError,
};

/// The parameters of the shaders.
pub const WORDS: &str = "words";
pub const PIECES: &str = "pieces";
/// The word each constant of the material starts at.
pub const CONSTANTS: &str = "constants";

/// Names as naga writes them, and what they are called here.
const NAMES: [(&str, &str); 3] = [
    ("mat4x4", "mat4"),
    ("_group_0_binding_14_fs", WORDS),
    ("_group_0_binding_11_fs", PIECES),
];

/// Names Godot keeps for itself, and GLSL does not.
const RESERVED: [&str; 7] = [
    "instance",
    "global",
    "group_uniforms",
    "render_mode",
    "shader_type",
    "stencil_mode",
    "varying",
];

/// What a surface of Godot is drawn with.
pub struct Material<'a> {
    /// `fn material(input: MaterialInput) -> MaterialSurface` and what it calls.
    pub wgsl: &'a str,
    pub settings: MaterialSettings,
    pub constants: usize,
}

/// The shader of `drawable` with `material`, or with the plain one. For what casts
/// `shadows` nothing of a material counts but its holes, and which way a piece goes
/// around is not known.
pub fn of(
    drawable: &Drawable,
    material: Option<&ItemMaterial>,
    shadows: bool,
) -> Result<String, ShaderError> {
    let plain = default_material();
    let mut look = match material {
        Some(material) if !shadows || material.settings.alpha_mode == AlphaMode::Mask => Material {
            wgsl: &material.wgsl,
            settings: material.settings,
            constants: material.constants.len(),
        },
        _ => Material {
            wgsl: &plain.wgsl,
            settings: plain.settings,
            constants: 0,
        },
    };
    if shadows {
        look.settings.faces = Faces::Both;
    }
    spatial(drawable, &look)
}

/// The spatial shader which draws `drawable` with `material`.
///
/// A vertex says in `VERTEX` which cell of its grid it is of, which corner of that
/// it is, and how many cells the grid has, see [`PIECE_SIZES`]: every instance is a
/// piece of the surface of the size, in the order of the image of pieces.
pub fn spatial(drawable: &Drawable, material: &Material<'_>) -> Result<String, ShaderError> {
    let functions = functions(drawable, material)?;
    let settings = &material.settings;
    let faces = match settings.faces {
        Faces::Front => "cull_back",
        Faces::Both => "cull_disabled",
    };
    let light = match settings.lighting {
        Lighting::Lit => "",
        Lighting::Unlit => ", unshaded",
    };
    let alpha = match settings.alpha_mode {
        AlphaMode::Opaque => "",
        AlphaMode::Mask => {
            "
    ALPHA = surface.alpha;
    ALPHA_SCISSOR_THRESHOLD = surface.alpha_cutoff;"
        }
    };
    let constants = match material.constants {
        0 => String::new(),
        count => format!("uniform uint {CONSTANTS}[{count}];\n"),
    };
    Ok(format!(
        "shader_type spatial;
render_mode {faces}{light};

uniform usampler2D {WORDS} : filter_nearest, repeat_disable;
uniform usampler2D {PIECES} : filter_nearest, repeat_disable;
{constants}
varying vec3 at_world;
varying vec3 at_rest;
varying vec3 at_rest_normal;
varying vec2 at_uv;
varying vec2 at_meters;
varying flat vec3 at_origin;
varying flat uint at_number;

{functions}
void vertex() {{
    // The size comes from the mesh: with D3D12 an instance does not know at which
    // one its draw starts.
    uvec3 at = uvec3(VERTEX + 0.5);
    VertexOutput point = piece_vertex(at.z, uint(INSTANCE_ID), at.x, at.y);
    VERTEX = point.world;
    NORMAL = point.normal;
    at_world = (MODEL_MATRIX * vec4(point.world, 1.0)).xyz;
    at_rest = point.rest;
    at_rest_normal = point.rest_normal;
    at_uv = point.uv;
    at_meters = point.meters;
    at_origin = (MODEL_MATRIX * vec4(point.origin, 1.0)).xyz;
    at_number = point.instance_0;
}}

void fragment() {{
    MaterialInput pixel;
    pixel.world_position = at_world;
    pixel.rest_position = at_rest;
    // Of the side the normal points to, also where the back is seen.
    pixel.normal = normalize((INV_VIEW_MATRIX * vec4(FRONT_FACING ? NORMAL : -NORMAL, 0.0)).xyz);
    pixel.rest_normal = normalize(at_rest_normal);
    pixel.surface_uv = vec3(at_uv, 0.0);
    pixel.uv_meters = vec3(at_meters, 0.0);
    pixel.part = 0.0;
    pixel.instance_0 = at_number;
    pixel.instance_position = at_origin;
    MaterialSurface surface = material(pixel);
    ALBEDO = surface.base_color;
    METALLIC = surface.metallic;
    ROUGHNESS = surface.perceptual_roughness;
    SPECULAR = surface.reflectance;
    EMISSION = surface.emissive;
    AO = surface.occlusion;{alpha}
}}
"
    ))
}

/// `piece_vertex`, `material` and all they call, in the language of Godot.
fn functions(drawable: &Drawable, material: &Material<'_>) -> Result<String, ShaderError> {
    const { assert!(PIECE_SIZES < 256) };
    let mut wgsl = draw_pieces(drawable)?.vertex;
    let _ = writeln!(
        wgsl,
        "{MATERIAL_INTERFACE}
// Only Godot knows, see `constant_start`.
fn constant_start(index: u32) -> u32 {{
    return index;
}}

fn material_constant(index: u32) -> vec4<f32> {{
    let at = constant_start(index);
    return bitcast<vec4<f32>>(vec4<u32>(words_at(at), words_at(at + 1u), words_at(at + 2u), words_at(at + 3u)));
}}

fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{
    return vec4<f32>(1.0);
}}

{}

// Only so that both are used.
@fragment
fn fs_main(@location(0) @interpolate(flat) at: vec4<u32>) -> @location(0) vec4<f32> {{
    let point = piece_vertex(at.x, at.y, at.z, at.w);
    var input: MaterialInput;
    input.world_position = point.world + point.normal + point.rest + point.rest_normal + point.origin;
    input.uv_meters = vec3<f32>(point.uv, f32(point.instance));
    input.surface_uv = vec3<f32>(point.meters, 0.0);
    return vec4<f32>(material(input).base_color, 1.0);
}}",
        material.wgsl
    );
    translate(&wgsl).map_err(|message| ShaderError::Invalid {
        node: drawable.ty.name,
        message,
    })
}

/// The functions and types of `wgsl` which its entry point needs.
fn translate(wgsl: &str) -> Result<String, String> {
    let mut module =
        naga::front::wgsl::parse_str(wgsl).map_err(|error| error.emit_to_string(wgsl))?;
    // The draws of others need more of what the WGSL has.
    naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    let info = validator
        .validate(&module)
        .map_err(|error| error.emit_to_string(wgsl))?;
    let options = glsl::Options {
        version: glsl::Version::Desktop(450),
        ..Default::default()
    };
    let pipeline = glsl::PipelineOptions {
        shader_stage: naga::ShaderStage::Fragment,
        entry_point: "fs_main".into(),
        multiview: None,
    };
    let mut glsl = String::new();
    glsl::Writer::new(
        &mut glsl,
        &module,
        &info,
        &options,
        &pipeline,
        Default::default(),
    )
    .and_then(|mut writer| writer.write())
    .map_err(|error| error.to_string())?;
    Ok(godot(&glsl))
}

/// The types and functions of `glsl` in the language of Godot, which is close to it.
fn godot(glsl: &str) -> String {
    let end = glsl.find("void main() {").unwrap_or(glsl.len());
    let mut out = String::new();
    let mut lines = glsl[..end].lines();
    while let Some(line) = lines.next() {
        // What only says how to bind something, which Godot does itself.
        if ["#", "layout(", "uniform "]
            .iter()
            .any(|start| line.starts_with(start))
        {
            continue;
        }
        if line.starts_with("uint constant_start(") {
            let _ = writeln!(
                out,
                "uint constant_start(uint index) {{\n    return {CONSTANTS}[index];\n}}"
            );
            lines.by_ref().find(|line| *line == "}");
            continue;
        }
        rename(&mut out, line);
        out.push('\n');
    }
    out
}

/// Adds `line` with every name which is taken called something else.
fn rename(out: &mut String, line: &str) {
    let mut rest = line;
    let in_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    while !rest.is_empty() {
        let name = rest.len() - rest.trim_start_matches(in_name).len();
        let (word, after) = rest.split_at(name);
        match NAMES.iter().find(|(from, _)| *from == word) {
            Some((_, to)) => out.push_str(to),
            None => out.push_str(word),
        }
        if RESERVED.contains(&word) {
            // naga ends its own names with one of these at most.
            out.push_str("_0");
        }
        let other = after.len() - after.trim_start_matches(|c| !in_name(c)).len();
        out.push_str(&after[..other]);
        rest = &after[other..];
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use oneiroi::{material::default_material, node::NodeRegistry, nodes};
    #[test]
    fn dump() {
        let mut registry = NodeRegistry::new();
        nodes::register(&mut registry);
        for d in registry.drawables() {
            if d.topology != oneiroi::node::Topology::Surface {
                continue;
            }
            let m = default_material();
            let r = spatial(
                d,
                &Material {
                    wgsl: &m.wgsl,
                    settings: m.settings,
                    constants: 0,
                },
            );
            match r {
                Ok(t) => std::fs::write(
                    format!("/tmp/sh/{}.txt", d.ty.name.replace(['<', '>'], "_")),
                    t,
                )
                .unwrap(),
                Err(e) => println!("{e}"),
            }
        }
    }
}
