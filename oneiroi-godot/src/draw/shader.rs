//! Spatial shaders of Godot out of the WGSL everything else is drawn with.

use std::fmt::Write;

use naga::back::glsl;
use oneiroi::{
    material::{
        AlphaMode, ColorSpace, Faces, Lighting, MATERIAL_INTERFACE, MaterialSettings, TextureDecl,
        TextureFilter, TextureWrap, default_material, sampler_of,
    },
    node::Drawable,
    shaders::{PIECE_DRAWS, PieceRows, draw_pieces, items::ItemMaterial},
    wgsl::ShaderError,
};

/// The parameters of the shaders.
pub const WORDS: &str = "words";
pub const PIECES: &str = "pieces";
pub const PLACES: &str = "places";
/// The rows of copies on points, see [`Scatter`](super::scatter::Scatter).
pub const ROWS: &str = "rows";
/// The constants of the material, see [`Looks`](super::looks::Looks).
pub const CONSTANTS: &str = "constants";

/// The parameter for image `image` of a material as sampler `sampler` reads it: how an
/// image is read is part of the parameter in Godot.
pub fn image(image: u32, sampler: u32) -> String {
    format!("image_{image}_{sampler}")
}

/// Names as naga writes them, and what they are called here.
const NAMES: [(&str, &str); 7] = [
    ("mat3x3", "mat3"),
    ("mat4x4", "mat4"),
    ("_group_0_binding_14_fs", WORDS),
    ("_group_0_binding_11_fs", PIECES),
    ("_group_0_binding_15_fs", PLACES),
    ("_group_0_binding_16_fs", CONSTANTS),
    ("_group_0_binding_17_fs", ROWS),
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
    pub textures: &'a [TextureDecl],
}

impl Material<'_> {
    /// Every way an image is read in, by the numbers of the image and the sampler.
    fn samples(&self) -> Vec<(u32, u32)> {
        let mut samples = Vec::new();
        for call in self.wgsl.split("material_sample(").skip(1) {
            let mut numbers = call.split("u, ").map_while(|number| number.parse().ok());
            let sample = numbers.next().zip(numbers.next());
            samples.extend(sample.filter(|sample| !samples.contains(sample)));
        }
        samples
    }

    /// The parameters for its images, and `material_sample` which reads them.
    fn images(&self) -> (String, String) {
        let mut uniforms = String::new();
        let mut read = String::from("vec4 material_sample(uint image, uint way, vec2 uv) {\n");
        for (at, sampler) in self.samples() {
            let name = image(at, sampler);
            let (wrap, filter) = sampler_of(sampler);
            let color = match self.textures[at as usize].color {
                ColorSpace::Srgb => "source_color, ",
                ColorSpace::Linear => "",
            };
            let wrap = match wrap {
                TextureWrap::Repeat => "repeat_enable",
                TextureWrap::Clamp => "repeat_disable",
            };
            let filter = match filter {
                TextureFilter::Linear => "filter_linear_mipmap_anisotropic",
                TextureFilter::Nearest => "filter_nearest_mipmap",
            };
            let _ = writeln!(
                uniforms,
                "uniform sampler2D {name} : {color}{filter}, {wrap};"
            );
            let _ = writeln!(
                read,
                "    if (image == {at}u && way == {sampler}u) {{\n        return texture({name}, uv);\n    }}"
            );
        }
        read.push_str("    return vec4(1.0);\n}");
        (uniforms, read)
    }
}

/// The parameters `material` has for its images, and the number of the image each is for.
pub fn images_of(material: &ItemMaterial) -> Vec<(String, usize)> {
    let samples = Material::from(material).samples().into_iter();
    samples
        .map(|(at, sampler)| (image(at, sampler), at as usize))
        .collect()
}

impl<'a> From<&'a ItemMaterial> for Material<'a> {
    fn from(material: &'a ItemMaterial) -> Self {
        Self {
            wgsl: &material.wgsl,
            settings: material.settings,
            constants: material.constants.len(),
            textures: &material.textures,
        }
    }
}

/// The shader of `drawable` with `material`, or with the plain one. For what casts
/// `shadows` nothing of a material counts but its holes, and which way a piece goes
/// around is not known.
pub fn of(
    drawable: &Drawable,
    rows: PieceRows,
    material: Option<&ItemMaterial>,
    shadows: bool,
) -> Result<String, ShaderError> {
    let plain = default_material();
    let mut look = match material {
        Some(material) if !shadows || material.settings.alpha_mode == AlphaMode::Mask => {
            Material::from(material)
        }
        _ => Material {
            wgsl: &plain.wgsl,
            settings: plain.settings,
            constants: 0,
            textures: &[],
        },
    };
    if shadows {
        look.settings.faces = Faces::Both;
    }
    spatial(drawable, rows, &look)
}

/// The spatial shader which draws `drawable` with `material`.
///
/// A vertex says in `VERTEX` which cell of its grid it is of, which corner of that
/// it is, and which draw it is for, see [`PIECE_DRAWS`]: every instance is a piece of
/// the surface or a whole copy, in the order of the image of pieces.
pub fn spatial(
    drawable: &Drawable,
    rows: PieceRows,
    material: &Material<'_>,
) -> Result<String, ShaderError> {
    let functions = functions(drawable, rows, material)?;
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
        _ => {
            format!("uniform usampler2D {CONSTANTS} : filter_nearest, repeat_disable;\n")
        }
    };
    let (images, _) = material.images();
    let own_rows = match rows {
        PieceRows::Values => String::new(),
        PieceRows::View => {
            format!("uniform usampler2D {ROWS} : filter_nearest, repeat_disable;\n")
        }
    };
    Ok(format!(
        "shader_type spatial;
render_mode {faces}, skip_vertex_transform, diffuse_burley{light};

uniform usampler2D {WORDS} : filter_nearest, repeat_disable;
uniform usampler2D {PIECES} : filter_nearest, repeat_disable;
uniform sampler2D {PLACES} : filter_nearest, repeat_disable;
{own_rows}{constants}{images}
varying vec3 at_world;
varying vec3 at_rest;
varying vec3 at_rest_normal;
varying vec2 at_uv;
varying vec2 at_meters;
varying flat vec3 at_origin;
varying flat uint at_number;
varying flat uint at_look;

{functions}
void vertex() {{
    // Which draw it is comes from the mesh: with D3D12 an instance does not know at which
    // one its draw starts.
    uvec3 at = uvec3(VERTEX + 0.5);
    VertexOutput point = piece_vertex(at.z, uint(INSTANCE_ID), at.x, at.y);
    vec3 origin = (MODEL_MATRIX * vec4(point.origin, 1.0)).xyz;
    vec3 normal = MODEL_NORMAL_MATRIX * point.normal;
    vec3 world = (MODEL_MATRIX * vec4(point.world, 1.0)).xyz;
    if (point.position.w > 1.0) {{
        // Seen by the camera, or in shadow maps by the sun, which has no perspective.
        vec4 eye = PROJECTION_MATRIX[3][3] == 0.0
            ? vec4(INV_VIEW_MATRIX[3].xyz, 1.0)
            : vec4(INV_VIEW_MATRIX[2].xyz, 0.0);
        world = settled(world, normal, origin, point.position.w, eye);
    }}
    // Godot is not to put it anywhere, see `skip_vertex_transform`: it would do so where the
    // surface is itself, and there the camera is another one for each vertex.
    VERTEX = (VIEW_MATRIX * vec4(world, 1.0)).xyz;
    NORMAL = (VIEW_MATRIX * vec4(normal, 0.0)).xyz;
    at_world = world;
    at_rest = point.rest;
    at_rest_normal = point.rest_normal;
    at_uv = point.uv;
    at_meters = point.meters;
    at_origin = origin;
    at_number = point.instance_0;
    at_look = point.look;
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
fn functions(
    drawable: &Drawable,
    rows: PieceRows,
    material: &Material<'_>,
) -> Result<String, ShaderError> {
    const { assert!(PIECE_DRAWS < 256) };
    let mut wgsl = draw_pieces(drawable, rows)?.vertex;
    let _ = writeln!(
        wgsl,
        "{MATERIAL_INTERFACE}
@group(0) @binding(16) var constants_image: texture_2d<u32>;

// Which of the values a pixel is of, and an image: only Godot has them.
fn material_look() -> u32 {{
    return 0u;
}}

fn material_constant(index: u32) -> vec4<f32> {{
    let texel = (material_look() * {constants}u + index) * 2u;
    let a = textureLoad(constants_image, vec2<u32>(texel % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    let b = textureLoad(constants_image, vec2<u32>((texel + 1u) % PIECE_WIDTH, texel / PIECE_WIDTH), 0);
    return bitcast<vec4<f32>>(vec4<u32>(a.xz | (a.yw << vec2<u32>(16u)), b.xz | (b.yw << vec2<u32>(16u))));
}}

fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{
    return vec4<f32>(uv, f32(image), f32(sampler_index));
}}

{}

// Only so that both are used.
@fragment
fn fs_main(@location(0) @interpolate(flat) at: vec4<u32>) -> @location(0) vec4<f32> {{
    let point = piece_vertex(at.x, at.y, at.z, at.w);
    var input: MaterialInput;
    let settled_at = settled(point.world, point.normal, point.origin, point.position.w, vec4<f32>(at));
    input.world_position = settled_at + point.world + point.normal + point.rest + point.rest_normal + point.origin;
    input.uv_meters = vec3<f32>(point.uv, f32(point.instance + point.look));
    input.surface_uv = vec3<f32>(point.meters, 0.0);
    return vec4<f32>(material(input).base_color, 1.0);
}}",
        material.wgsl,
        constants = material.constants,
    );
    let (_, sample) = material.images();
    translate(&wgsl, &sample).map_err(|message| ShaderError::Invalid {
        node: drawable.ty.name,
        message,
    })
}

/// The functions and types of `wgsl` which its entry point needs.
pub(super) fn translate(wgsl: &str, sample: &str) -> Result<String, String> {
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
    godot(&glsl, sample)
}

/// Godot shifts what has a sign only by what has one, WGSL and GLSL never do.
const SHIFTS: &str = "
int shift_left(int a, uint b) { return a << int(b); }
ivec2 shift_left(ivec2 a, uvec2 b) { return a << ivec2(b); }
ivec3 shift_left(ivec3 a, uvec3 b) { return a << ivec3(b); }
uint shift_left(uint a, uint b) { return a << b; }
uvec2 shift_left(uvec2 a, uvec2 b) { return a << b; }
uvec3 shift_left(uvec3 a, uvec3 b) { return a << b; }
int shift_right(int a, uint b) { return a >> int(b); }
ivec2 shift_right(ivec2 a, uvec2 b) { return a >> ivec2(b); }
ivec3 shift_right(ivec3 a, uvec3 b) { return a >> ivec3(b); }
uint shift_right(uint a, uint b) { return a >> b; }
uvec2 shift_right(uvec2 a, uvec2 b) { return a >> b; }
uvec3 shift_right(uvec3 a, uvec3 b) { return a >> b; }
";

/// The types and functions of `glsl` in the language of Godot, which is close to it, with
/// `sample` for its `material_sample`.
fn godot(glsl: &str, sample: &str) -> Result<String, String> {
    let end = glsl.find("void main() {").unwrap_or(glsl.len());
    let mut out = String::from(SHIFTS);
    let mut lines = glsl[..end].lines();
    let mut switches: Vec<Switch> = Vec::new();
    while let Some(line) = lines.next() {
        // What only says how to bind something, which Godot does itself.
        if ["#", "layout(", "uniform "]
            .iter()
            .any(|start| line.starts_with(start))
        {
            continue;
        }
        let own = [
            (
                "uint material_look(",
                "uint material_look() {\n    return at_look;\n}",
            ),
            ("vec4 material_sample(", sample),
        ];
        if let Some((_, own)) = own.iter().find(|(start, _)| line.starts_with(start)) {
            let _ = writeln!(out, "{own}");
            lines.by_ref().find(|line| *line == "}");
            continue;
        }
        if let Some(replaced) = without_switches(line, &mut switches)? {
            for line in replaced.lines() {
                rename(&mut out, &shifts(line));
                out.push('\n');
            }
            continue;
        }
        match line.starts_with("const ") {
            true => rename(&mut out, line),
            false => rename(&mut out, &shifts(line)),
        }
        out.push('\n');
    }
    Ok(out)
}

/// A `switch` which is open.
struct Switch {
    /// How far it is indented.
    indent: usize,
    value: String,
    /// What the next case is taken for.
    values: Vec<String>,
    first: bool,
    /// Whether the last case is over which can be.
    done: bool,
}

/// What stands for `line` if it is part of a `switch`. Godot can parse them, but takes
/// the first `return` anywhere in a case for its end, so they become a chain of `if`.
fn without_switches(line: &str, open: &mut Vec<Switch>) -> Result<Option<String>, String> {
    let code = line.trim_start();
    let indent = line.len() - code.len();
    if let Some(value) = code.strip_prefix("switch(") {
        let value = value
            .strip_suffix(") {")
            .ok_or("a switch of another form")?;
        open.push(Switch {
            indent,
            value: value.into(),
            values: Vec::new(),
            first: true,
            done: false,
        });
        return Ok(Some(String::new()));
    }
    let Some(switch) = open.last_mut() else {
        return Ok(None);
    };
    if indent == switch.indent && code == "}" {
        open.pop();
        return Ok(Some(String::new()));
    }
    let (label, body) = match code.strip_suffix(" {") {
        Some(label) => (label, true),
        None => (code, false),
    };
    let label = label.strip_suffix(':');
    let case = label.and_then(|label| label.strip_prefix("case "));
    if indent == switch.indent + 4 && (case.is_some() || label == Some("default")) {
        if switch.done {
            return Err("a case after the default one".into());
        }
        switch.done = case.is_none();
        switch.values.extend(case.map(|value| value.to_owned()));
        if !body {
            return Ok(Some(String::new()));
        }
        let value = &switch.value;
        let tests = std::mem::take(&mut switch.values);
        let tests: Vec<_> = tests.iter().map(|is| format!("{value} == {is}")).collect();
        let chain = match (switch.first, switch.done) {
            (true, true) => "{".into(),
            (true, false) => format!("if ({}) {{", tests.join(" || ")),
            (false, true) => "else {".into(),
            (false, false) => format!("else if ({}) {{", tests.join(" || ")),
        };
        switch.first = false;
        return Ok(Some(chain));
    }
    if code == "break;" {
        // At the end of a case it is what happens anyway.
        return match indent == switch.indent + 8 {
            true => Ok(Some(String::new())),
            false => Err("a break inside of a case".into()),
        };
    }
    Ok(None)
}

/// `line` with functions of [`SHIFTS`] for its shifts. naga puts each in parentheses of
/// its own.
fn shifts(line: &str) -> String {
    let mut line = line.to_owned();
    for (operator, function) in [(" << ", "shift_left"), (" >> ", "shift_right")] {
        while let Some(at) = line.find(operator) {
            let mut depth = 0;
            let open = line[..at].rfind(|c| {
                depth += (c == ')') as i32 - (c == '(') as i32;
                depth < 0
            });
            let Some(open) = open else {
                break;
            };
            line.replace_range(at..at + operator.len(), ", ");
            line.insert_str(open, function);
        }
    }
    line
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
mod tests {
    use super::*;
    use oneiroi::{
        material::standard_material,
        node::{NodeRegistry, Topology},
        nodes,
    };

    /// All of them become a shader without what only GLSL has.
    #[test]
    fn every_surface_has_a_shader() {
        let mut registry = NodeRegistry::new();
        nodes::register(&mut registry);
        let settings = MaterialSettings::default();
        let standard = standard_material(&settings);
        let material = Material {
            wgsl: &standard.wgsl,
            settings,
            constants: standard.constants.len(),
            textures: &[],
        };
        let mut surfaces = 0;
        for drawable in registry.drawables() {
            if drawable.topology != Topology::Surface || drawable.ty.prototype.is_none() {
                continue;
            }
            surfaces += 1;
            for rows in [PieceRows::Values, PieceRows::View] {
                let code = spatial(&drawable.placed(), rows, &material)
                    .unwrap_or_else(|error| panic!("{error}"));
                for wrong in [
                    "_group_", "layout", "#version", " << _", "switch", "mat3x", "mat4x",
                ] {
                    assert!(!code.contains(wrong), "{}: {wrong}", drawable.ty.name);
                }
                assert!(code.contains("texelFetch(constants, "));
                assert_eq!(code.contains("texelFetch(rows, "), rows == PieceRows::View);
            }
        }
        assert!(surfaces > 0);
    }

    #[test]
    fn a_switch_becomes_a_chain() {
        let glsl = "float f(uint op) {
    switch(op) {
        case 0u:
        case 1u: {
            if (op == 0u) {
                return 1.0;
            }
            break;
        }
        default: {
            return 2.0;
        }
    }
    return 3.0;
}
";
        let code = godot(glsl, "").unwrap();
        let code = code.strip_prefix(SHIFTS).unwrap();
        let lines: Vec<_> = code
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(
            lines,
            [
                "float f(uint op) {",
                "if (op == 0u || op == 1u) {",
                "if (op == 0u) {",
                "return 1.0;",
                "}",
                "}",
                "else {",
                "return 2.0;",
                "}",
                "return 3.0;",
                "}",
            ]
        );
        // What it can't say is not drawn wrong.
        let nested = glsl.replace("                return 1.0;", "                break;");
        assert!(godot(&nested, "").is_err());
    }

    #[test]
    fn shifts_find_what_they_shift() {
        assert_eq!(
            shifts("int a = ((b + (c << d)) >> f(e, 1u));"),
            "int a = shift_right((b + shift_left(c, d)), f(e, 1u));"
        );
    }
}
