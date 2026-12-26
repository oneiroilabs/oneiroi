//! Lines, like curves nothing was made of yet. A line is as thick as a pixel, takes no
//! light and throws no shadow, as in all hosts.

use godot::{
    classes::{
        ArrayMesh, RenderingServer, Shader, ShaderMaterial, mesh,
        rendering_server::{MultimeshTransformFormat, ShadowCastingSetting},
    },
    prelude::*,
};
use oneiroi::{
    node::Drawable,
    shaders::{NO_LINE_ROWS, draw_lines},
    wgsl::ShaderError,
};

use super::{
    blocks::Block,
    shader,
    surface::MOST_PIECES,
    value::{Value, aabb},
    words::Words,
};

/// How many straight parts an element is drawn with, as in all hosts.
const STEPS: u32 = 64;

/// As in all hosts.
const COLOR: Color = Color::from_rgb(0.8, 0.7, 0.6);

/// The words the shader finds a value with, see [`draw_lines`]: the first four, the fifth
/// and those which say where its places are.
const VALUE: &str = "value";
const ELEMENTS: &str = "elements";
const BLOCK: &str = "block";

/// The mesh all elements are drawn with, of nothing but where along them a vertex is.
pub(super) fn steps() -> Gd<ArrayMesh> {
    let points = (0..STEPS)
        .flat_map(|step| [step, step + 1])
        .map(|step| Vector3::new(step as f32 / STEPS as f32, 0.0, 0.0));
    let points: PackedVector3Array = points.collect();
    let mut arrays = VarArray::new();
    arrays.resize(mesh::ArrayType::MAX.ord() as usize, &Variant::nil());
    arrays.set(mesh::ArrayType::VERTEX.ord() as usize, &points.to_variant());
    let mut steps = ArrayMesh::new_gd();
    steps.add_surface_from_arrays(mesh::PrimitiveType::LINES, &arrays);
    steps
}

/// The shader of `drawable`, which is references to a line.
pub(super) fn shader(drawable: &Drawable) -> Result<Gd<Shader>, ShaderError> {
    let mut shader = Shader::new_gd();
    shader.set_code(&spatial(drawable)?);
    Ok(shader)
}

fn spatial(drawable: &Drawable) -> Result<String, ShaderError> {
    let wgsl = format!(
        "{}
// Only so that it is used.
@fragment
fn fs_main(@location(0) @interpolate(flat) value: vec4<u32>, @location(1) @interpolate(flat) at: vec2<u32>, @location(2) @interpolate(flat) block: vec4<u32>) -> @location(0) vec4<f32> {{
    return line_vertex(LineValue(value.x, value.y, value.z, value.w, at.x, block.x, block.y, block.z, block.w), at.y, 0.5);
}}",
        draw_lines(drawable)?
    );
    let functions = shader::translate(&wgsl, "").map_err(|message| ShaderError::Invalid {
        node: drawable.ty.name,
        message,
    })?;
    Ok(format!(
        "shader_type spatial;
render_mode unshaded, shadows_disabled;

uniform usampler2D {words} : filter_nearest, repeat_disable;
uniform uvec4 {VALUE};
uniform uint {ELEMENTS};
uniform uvec4 {BLOCK};

{functions}
void vertex() {{
    LineValue all = LineValue({VALUE}.x, {VALUE}.y, {VALUE}.z, {VALUE}.w, {ELEMENTS}, {BLOCK}.x, {BLOCK}.y, {BLOCK}.z, {BLOCK}.w);
    vec4 at = line_vertex(all, uint(INSTANCE_ID), VERTEX.x);
    VERTEX = at.xyz;
    POSITION = PROJECTION_MATRIX * (MODELVIEW_MATRIX * at);
}}

void fragment() {{
    ALBEDO = vec3({}, {}, {});
}}
",
        COLOR.r,
        COLOR.g,
        COLOR.b,
        words = shader::WORDS,
    ))
}

/// A value of lines and what draws it. Nothing runs for it in a frame: a vertex finds all
/// it needs among the values, and there is nothing to choose.
pub(super) struct Lines {
    value: Value,
    copied: bool,
    material: Gd<ShaderMaterial>,
    multimesh: Rid,
    instance: Rid,
    /// How many elements it draws.
    count: u32,
}

impl Lines {
    /// Draws nothing until it is [shown](Self::show).
    pub fn new(steps: &Gd<ArrayMesh>, words: &Words, shader: &Gd<Shader>, value: Value) -> Self {
        let mut server = RenderingServer::singleton();
        let mut material = ShaderMaterial::new_gd();
        material.set_shader(shader);
        material.set_shader_parameter(shader::WORDS, &words.texture().to_variant());
        let multimesh = server.multimesh_create();
        server.multimesh_set_mesh(multimesh, steps.get_rid());
        let instance = server.instance_create();
        server.instance_set_base(instance, multimesh);
        server.instance_geometry_set_material_override(instance, material.get_rid());
        server.instance_geometry_set_cast_shadows_setting(instance, ShadowCastingSetting::OFF);
        let mut lines = Self {
            value,
            copied: false,
            material,
            multimesh,
            instance,
            count: 0,
        };
        lines.follow();
        lines
    }

    #[cfg(feature = "check")]
    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn ty(&self) -> &'static str {
        self.value.drawable.ty.name
    }

    /// Draws `value` of the same type instead.
    pub fn show(&mut self, value: Value) {
        self.value = value;
        self.copied = false;
        self.follow();
    }

    fn follow(&mut self) {
        let mut server = RenderingServer::singleton();
        let Some(ready) = &self.value.ready else {
            self.count = 0;
            server.multimesh_set_visible_instances(self.multimesh, 0);
            return;
        };
        let slots = ready.summary.slots;
        let references = ready.rows.map_or(1, |(_, count)| count);
        let places = ready.block.as_ref().map_or(1, Block::count);
        let count = (places * u64::from(references) * u64::from(slots)).min(MOST_PIECES) as u32;
        if count != self.count {
            self.count = count;
            server.multimesh_allocate_data(
                self.multimesh,
                count as i32,
                MultimeshTransformFormat::TRANSFORM_2D,
            );
            let identity = [1f32, 0., 0., 0., 0., 1., 0., 0.];
            let transforms = identity.iter().copied().cycle().take(8 * count as usize);
            server.multimesh_set_buffer(self.multimesh, &transforms.collect());
            server.multimesh_set_visible_instances(self.multimesh, -1);
        }
        let bounds = aabb(ready.bounds);
        server.multimesh_set_custom_aabb(self.multimesh, bounds);

        let rows = ready.rows.map_or(NO_LINE_ROWS, |(start, _)| start);
        let groups = ready.groups.unwrap_or(NO_LINE_ROWS);
        let value = [ready.elements, rows, groups, slots].map(|word| word as i32);
        let value = Vector4i::from_array(value);
        let elements = ready.summary.groups.iter().map(|[_, end]| *end).max();
        let elements = elements.unwrap_or(0) as i32;
        self.material
            .set_shader_parameter(VALUE, &value.to_variant());
        let block = ready.block.as_ref().map_or([0; 4], Block::words);
        let block = Vector4i::from_array(block.map(|word| word as i32));
        self.material
            .set_shader_parameter(BLOCK, &block.to_variant());
        self.material
            .set_shader_parameter(ELEMENTS, &elements.to_variant());
    }

    pub fn place(&self, scenario: Rid, world: Transform3D, visible: bool) {
        let mut server = RenderingServer::singleton();
        server.instance_set_scenario(self.instance, scenario);
        server.instance_set_transform(self.instance, world);
        server.instance_set_visible(self.instance, visible);
    }

    /// Has what it reads copied into the image, all again if the image is `anew`.
    pub fn copy_words(&mut self, words: &mut Words, anew: bool) {
        if let Some(ready) = &self.value.ready
            && (anew || !self.copied)
        {
            words.copy_all(&ready.ranges);
        }
        self.copied = true;
    }
}

impl Drop for Lines {
    fn drop(&mut self) {
        let mut server = RenderingServer::singleton();
        server.free_rid(self.instance);
        server.free_rid(self.multimesh);
    }
}

#[cfg(test)]
mod tests {
    use oneiroi::{
        node::{NodeRegistry, Topology},
        nodes,
    };

    use super::*;

    #[test]
    fn every_line_has_a_shader() {
        let mut registry = NodeRegistry::new();
        nodes::register(&mut registry);
        let references = registry.drawables().filter(|drawable| {
            let is_references = drawable.ty.prototype.is_some() && drawable.scatter.is_none();
            drawable.topology == Topology::Line && is_references
        });
        let mut lines = 0;
        for drawable in references {
            let code = spatial(drawable).unwrap_or_else(|error| panic!("{error}"));
            // From the image all values are in, and not from a buffer no material has.
            assert!(code.contains("texelFetch(words, "), "{code}");
            lines += 1;
        }
        assert_eq!(lines, 2, "references to curves and of circles");
    }
}
