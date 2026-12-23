//! Shows what a graph makes in Godot's own passes: an indirect MultiMesh whose
//! vertices are worked out in a spatial shader from the patches themselves.
use std::fmt::Write;

use godot::{
    classes::{rendering_device::*, rendering_server::*, *},
    prelude::*,
};
use oneiroi::{
    engine::{Engine, Instance},
    material::{self, AlphaMode, Faces, Lighting, MATERIAL_INTERFACE},
    node::{Drawable, NodeRegistry, Topology},
    shader::{ROTATE_WGSL, SURFACE_POINT, declare, read_element},
    types::{CopyRow, DataType, Similarity},
};

use crate::kernels::{compute_shader, uniform};

const WIDTH: u32 = 4096;
/// Steps of the grid of each surface of the mesh.
const STEPS: [i32; 4] = [1, 4, 12, 32];
const TABLE: u32 = 4_242_424_242;

struct Item { pipeline: Rid, sets: [Rid; 1], commands: Rid, reset: PackedByteArray, params: Rid, groups: u32, head: [u32; 8], _material: Gd<ShaderMaterial> }

#[derive(GodotClass)]
#[class(tool, init, base=Node3D)]
pub struct OneiroiSurfaces {
    base: Base<Node3D>,
    #[var] graph: GString,
    /// Drawn this often in one MultiMesh, in a square grid this far apart.
    #[var] #[init(val = 1)] copies: i64,
    #[var] #[init(val = 2.5)] spacing: f32,
    items: Vec<Item>,
    instances: Vec<Rid>,
    keep: Vec<Variant>,
    #[var] shader_code: GString,
}

/// What the compute shader, the vertex and the fragment shader share.
fn shape_wgsl(drawable: &Drawable) -> String {
    let shape = drawable.ty.prototype.copied().unwrap_or(drawable.ty);
    let mut out = String::new();
    let mut declared = Vec::new();
    declare(&mut out, &mut declared, &CopyRow::INFO);
    declare(&mut out, &mut declared, &shape);
    let words = |text: String| text.replace("page[", "page_word(").replace(']', ")");
    let _ = writeln!(out, "{ROTATE_WGSL}\n{SURFACE_POINT}\n{}
@group(0) @binding(0) var page: texture_2d<u32>;
fn page_word(at: u32) -> u32 {{ let halves = textureLoad(page, vec2<i32>(i32((at >> 1u) & {mask}u), i32(at >> 13u)), 0);
    let half = select(halves.xy, halves.zw, (at & 1u) == 1u); return half.x | (half.y << 16u); }}
fn row_at(base: u32) -> CopyRow {{ return {row}; }}
fn shape_at(base: u32) -> {ty} {{ return {read}; }}
{meters}
struct Placed {{ position: vec3<f32>, normal: vec3<f32>, rest: vec3<f32>, rest_normal: vec3<f32>, meters: vec2<f32>, origin: vec3<f32> }}
fn placed_at(row_base: u32, shape_base: u32, uv: vec2<f32>) -> Placed {{
    let t = row_at(row_base).transform;
    let shape = shape_at(shape_base);
    let point = surface_at(shape, surface_row(shape, uv.x), uv);
    return Placed(quat_rotate(t.rotation, point.position) * t.scale + t.offset, quat_rotate(t.rotation, point.normal) * sign(t.scale),
        point.position, point.normal, surface_meters(shape, uv), t.offset);
}}", drawable.wgsl,
        mask = WIDTH - 1,
        row = words(read_element(&CopyRow::INFO, "page", "base")),
        ty = shape.wgsl,
        read = words(read_element(&shape, "page", "base")),
        meters = if drawable.meters { String::new() } else { format!("fn surface_meters(shape: {}, uv: vec2<f32>) -> vec2<f32> {{ return uv.yx; }}", shape.wgsl) });
    out
}

/// The functions of `wgsl` in the shading language of Godot.
fn godot_functions(wgsl: &str) -> Result<String, String> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl))?;
    let info = naga::valid::Validator::new(Default::default(), Default::default())
        .validate(&module).map_err(|e| e.emit_to_string(wgsl))?;
    let options = naga::back::glsl::Options { version: naga::back::glsl::Version::Desktop(450), ..Default::default() };
    let pipeline = naga::back::glsl::PipelineOptions { shader_stage: naga::ShaderStage::Fragment, entry_point: "main".into(), multiview: None };
    let mut out = String::new();
    naga::back::glsl::Writer::new(&mut out, &module, &info, &options, &pipeline, Default::default())
        .map_err(|e| e.to_string())?.write().map_err(|e| e.to_string())?;
    let out = &out[..out.find("void main()").expect("an entry point")];
    let mut kept = String::new();
    for line in out.lines() {
        let skip = line.starts_with("#") || line.starts_with("precision") || line.starts_with("layout(")
            || (line.starts_with("uniform") && line.contains("_group_"));
        if !skip { kept.push_str(line); kept.push('\n'); }
    }
    Ok(kept.replace("_group_0_binding_0_fs", "page").replace("mat4x4", "mat4").replace(&format!("{TABLE}u"), "table_at"))
}

fn spatial_shader(shape: &str, material: &str, settings: &material::MaterialSettings) -> Result<String, String> {
    let wgsl = format!("{shape}\n{MATERIAL_INTERFACE}
fn material_constant(index: u32) -> vec4<f32> {{
    let at = page_word({TABLE}u + index);
    return vec4<f32>(bitcast<f32>(page_word(at)), bitcast<f32>(page_word(at + 1u)), bitcast<f32>(page_word(at + 2u)), 0.0);
}}
fn material_sample(image: u32, sampler_index: u32, uv: vec2<f32>) -> vec4<f32> {{ return vec4<f32>(1.0); }}
{material}
@fragment fn main(@location(0) x: vec3<f32>) -> @location(0) vec4<f32> {{
    let p = placed_at(u32(x.x), u32(x.y), x.xy);
    var input: MaterialInput;
    input.world_position = p.position + vec3<f32>(p.meters, 0.0) + p.origin + p.rest + p.rest_normal + p.normal;
    let s = material(input);
    return vec4<f32>(s.base_color, s.alpha);
}}");
    let functions = godot_functions(&wgsl)?;
    let cull = match settings.faces { Faces::Front => "cull_back", Faces::Both => "cull_disabled" };
    let unlit = match settings.lighting { Lighting::Unlit => ", unshaded", _ => "" };
    let mask = match settings.alpha_mode { AlphaMode::Mask => "ALPHA = s.alpha; ALPHA_SCISSOR_THRESHOLD = s.alpha_cutoff;", _ => "" };
    let code = format!("shader_type spatial;
render_mode {cull}{unlit};
uniform usampler2D page : filter_nearest, repeat_disable;
uniform usampler2D order : filter_nearest, repeat_disable;
uniform uint table_at;
uniform uint bucket_rows;
varying vec3 v_world; varying vec3 v_rest; varying vec3 v_rest_normal; varying vec2 v_uv; varying vec2 v_meters;
varying flat vec3 v_origin; varying flat uint v_instance;
{functions}
void vertex() {{
    // Which grid this is comes from the mesh, since D3D12 leaves the first instance of a draw out of INSTANCE_ID.
    uint bucket = uint(UV2.x + 0.5);
    uint at = uint(INSTANCE_ID);
    uvec4 halves = texelFetch(order, ivec2(int(at & 4095u), int(bucket * bucket_rows + (at >> 12u))), 0);
    uvec2 record = halves.xz | (halves.yw << uvec2(16u));
    Placed p = placed_at(record.x, record.y, UV);
    VERTEX = p.position;
    NORMAL = p.normal;
    v_world = (MODEL_MATRIX * vec4(p.position, 1.0)).xyz;
    v_rest = p.rest; v_rest_normal = p.rest_normal; v_uv = UV; v_meters = p.meters;
    v_origin = (MODEL_MATRIX * vec4(p.origin, 1.0)).xyz;
    v_instance = record.x;
}}
void fragment() {{
    MaterialInput m;
    m.world_position = v_world; m.rest_position = v_rest;
    m.normal = normalize((INV_VIEW_MATRIX * vec4(NORMAL, 0.0)).xyz); m.rest_normal = normalize(v_rest_normal);
    m.surface_uv = vec3(v_uv, 0.0); m.uv_meters = vec3(v_meters, 0.0); m.part = 0.0; m.instance = v_instance; m.instance_position = v_origin;
    MaterialSurface s = material(m);
    ALBEDO = s.base_color; METALLIC = s.metallic; ROUGHNESS = s.perceptual_roughness; SPECULAR = s.reflectance;
    EMISSION = s.emissive; AO = s.occlusion; {mask}
}}
");
    Ok(rename(&code, &["instance"]))
}

fn cull_shader(shape: &str, stride: u32) -> String {
    format!("{shape}
struct Args {{ eye: vec4<f32>, rows_at: u32, rows: u32, offsets_at: u32, groups: u32, shape_at: u32, shape_len: u32, slots: u32, bucket_rows: u32 }}
@group(0) @binding(1) var order: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(2) var<storage, read_write> commands: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read> args: Args;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    if (id.x >= args.rows * args.slots) {{ return; }}
    let row_base = args.rows_at + id.x / args.slots * {row_words}u;
    let group = row_at(row_base).group;
    var start = 0u; var end = args.shape_len;
    if (args.groups > 0u) {{ start = page_word(args.offsets_at + group); end = page_word(args.offsets_at + group + 1u); }}
    let element = start + id.x % args.slots;
    if (element >= end) {{ return; }}
    let shape_base = args.shape_at + element * {stride}u;
    // How long the lines of the patch are on screen, and how much they bend.
    var points: array<vec3<f32>, 9>;
    for (var i = 0u; i < 9u; i++) {{ points[i] = placed_at(row_base, shape_base, vec2<f32>(f32(i / 3u), f32(i % 3u)) * 0.5).position; }}
    var bend = 0.0;
    for (var i = 0u; i < 3u; i++) {{
        bend = max(bend, length(points[i] - 2.0 * points[i + 3u] + points[i + 6u]));
        bend = max(bend, length(points[i * 3u] - 2.0 * points[i * 3u + 1u] + points[i * 3u + 2u]));
    }}
    bend = max(bend, length(points[0] - points[2] - points[6] + points[8]));
    let error = bend * args.eye.w / max(distance(points[4], args.eye.xyz), 0.01);
    var bucket = 0u;
    if (error > 0.5) {{ bucket = 1u; }}
    if (error > 8.0) {{ bucket = 2u; }}
    if (error > 72.0) {{ bucket = 3u; }}
    let at = atomicAdd(&commands[bucket * 5u + 1u], 1u);
    textureStore(order, vec2<u32>(at & 4095u, bucket * args.bucket_rows + (at >> 12u)), vec4<u32>(row_base & 0xffffu, row_base >> 16u, shape_base & 0xffffu, shape_base >> 16u));
}}", row_words = CopyRow::INFO.words)
}

fn grid(mesh: &mut Gd<ArrayMesh>, bucket: usize, material: &Gd<ShaderMaterial>) -> u32 {
    let n = STEPS[bucket];
    let (mut points, mut uv, mut uv2, mut indices) = (PackedVector3Array::new(), PackedVector2Array::new(), PackedVector2Array::new(), PackedInt32Array::new());
    for i in 0..=n { for j in 0..=n {
        let at = Vector2::new(i as f32 / n as f32, j as f32 / n as f32);
        points.push(Vector3::new(at.x, at.y, 0.)); uv.push(at); uv2.push(Vector2::new(bucket as f32, 0.));
    } }
    for i in 0..n { for j in 0..n {
        let a = i * (n + 1) + j; let b = a + n + 1;
        // Godot takes clockwise triangles as front.
        for k in [a, b, a + 1, a + 1, b, b + 1] { indices.push(k); }
    } }
    let mut arrays = VarArray::new();
    arrays.resize(mesh::ArrayType::MAX.ord() as usize, &Variant::nil());
    arrays.set(mesh::ArrayType::VERTEX.ord() as usize, &points.to_variant());
    arrays.set(mesh::ArrayType::TEX_UV.ord() as usize, &uv.to_variant());
    arrays.set(mesh::ArrayType::TEX_UV2.ord() as usize, &uv2.to_variant());
    arrays.set(mesh::ArrayType::INDEX.ord() as usize, &indices.to_variant());
    mesh.add_surface_from_arrays(mesh::PrimitiveType::TRIANGLES, &arrays);
    mesh.surface_set_material(bucket as i32, material);
    indices.len() as u32
}

fn texture(rd: &mut Gd<RenderingDevice>, format: DataFormat, size: (u32, u32), usage: TextureUsageBits, words: Option<&[u32]>) -> Gd<Texture2Drd> {
    let mut f = RdTextureFormat::new_gd();
    f.set_format(format); f.set_width(size.0); f.set_height(size.1);
    f.set_usage_bits(usage | TextureUsageBits::SAMPLING_BIT);
    let rid = match words {
        Some(words) => {
            let mut words = words.to_vec();
            words.resize((size.0 * size.1 * 2) as usize, 0);
            rd.texture_create_ex(&f, &RdTextureView::new_gd()).data(&array![&PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&words))]).done()
        }
        None => rd.texture_create(&f, &RdTextureView::new_gd()),
    };
    let mut t = Texture2Drd::new_gd();
    t.set_texture_rd_rid(rid);
    t
}

impl OneiroiSurfaces {
    fn show(&mut self, engine: &Engine<impl oneiroi::engine::Executor>, registry: &NodeRegistry, instance: &Instance) -> Result<(), String> {
        let mut rs = RenderingServer::singleton();
        let mut rd = rs.get_rendering_device().ok_or("no device")?;
        let scenario = self.base().get_world_3d().unwrap().get_scenario();
        let program = engine.programs().get(instance.program());
        let store = engine.store();
        for (index, output) in program.outputs.iter().enumerate() {
            let Some(drawable) = registry.drawable(&program.slot(output.slot).ty).copied() else { continue };
            if drawable.scatter.is_some() || drawable.topology != Topology::Surface { godot_print!("skipped {}", drawable.ty.name); continue; }
            let words = |key| store.words(store.get(key).unwrap()).to_vec();
            let value = words(engine.output_key_at(instance, index).unwrap());
            let identity = Similarity { offset: Default::default(), rotation: glam_identity().into(), scale: 1. };
            let one = CopyRow { transform: identity, group: 0, first: 0 };
            let (rows, elements, offsets) = match engine.prototype_keys_at(instance, index) {
                Some((shape, offsets)) => (value, words(shape), words(offsets)),
                None => (bytemuck::cast_slice::<_, u32>(&[one]).to_vec(), value, vec![]),
            };
            let shape = drawable.ty.prototype.copied().unwrap_or(drawable.ty);
            // As entities which look alike would share it: their copies in one.
            let side = (self.copies as f32).sqrt().ceil();
            let half = (side - 1.) / 2.;
            let one: Vec<CopyRow> = bytemuck::pod_collect_to_vec(&rows);
            let rows: Vec<CopyRow> = (0..self.copies).flat_map(|i| {
                let at = [(i as f32 % side - half) * self.spacing, 0., ((i as f32 / side).floor() - half) * self.spacing];
                one.iter().map(move |row| { let mut row = *row; for k in 0..3 { row.transform.offset[k] += at[k]; } row })
            }).collect();
            let rows: Vec<u32> = bytemuck::pod_collect_to_vec(&rows);
            let count = rows.len() as u32 / CopyRow::INFO.words;
            let len = elements.len() as u32 / shape.words;
            if count == 0 || len == 0 { continue; }
            let slots = if offsets.is_empty() { len } else { offsets.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0) };
            let mut page = rows;
            let offsets_at = page.len() as u32; page.extend(&offsets);
            let shape_at = page.len() as u32; page.extend(&elements);
            let (wgsl, settings, constants) = match output.material {
                Some(m) => { let m = &program.materials[m as usize]; (m.wgsl.clone(), m.settings, m.constants.to_vec()) }
                None => { let m = material::default_material(); (m.wgsl.clone(), m.settings, vec![]) }
            };
            let constants: Vec<Vec<u32>> = constants.iter().map(|c| words(engine.output_key_at(instance, *c as usize).unwrap())).collect();
            let mut at = page.len() as u32;
            for c in &constants { page.extend(c); }
            let table_at = page.len() as u32;
            for c in &constants { page.push(at); at += c.len() as u32; }

            let text = shape_wgsl(&drawable);
            let code = spatial_shader(&text, &wgsl, &settings)?;
            let capacity = count * slots;
            let bucket_rows = capacity.div_ceil(WIDTH);
            let page_tex = texture(&mut rd, DataFormat::R16G16B16A16_UINT, (WIDTH, (page.len() as u32).div_ceil(WIDTH * 2)), TextureUsageBits::CAN_UPDATE_BIT, Some(&page));
            let order = texture(&mut rd, DataFormat::R16G16B16A16_UINT, (WIDTH, bucket_rows * STEPS.len() as u32), TextureUsageBits::STORAGE_BIT, None);
            let mut shader = Shader::new_gd();
            shader.set_code(&code);
            self.shader_code = GString::from(&code);
            let mut material = ShaderMaterial::new_gd();
            material.set_shader(&shader);
            material.set_shader_parameter("page", &page_tex.to_variant());
            material.set_shader_parameter("order", &order.to_variant());
            material.set_shader_parameter("table_at", &table_at.to_variant());
            material.set_shader_parameter("bucket_rows", &bucket_rows.to_variant());
            let mut mesh = ArrayMesh::new_gd();
            let mut reset = Vec::new();
            for bucket in 0..STEPS.len() { reset.extend([grid(&mut mesh, bucket, &material), 0, 0, 0, 0]); }

            let multimesh = rs.multimesh_create();
            rs.multimesh_allocate_data_ex(multimesh, capacity as i32, MultimeshTransformFormat::TRANSFORM_3D).use_indirect(true).done();
            rs.multimesh_set_mesh(multimesh, mesh.get_rid());
            let reach = 12. + half * self.spacing;
            let row = [1f32, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
            rs.multimesh_set_buffer(multimesh, &PackedFloat32Array::from_iter(row.iter().copied().cycle().take(12 * capacity as usize)));
            rs.multimesh_set_custom_aabb(multimesh, Aabb::new(Vector3::new(-reach, -2., -reach), Vector3::new(2. * reach, 16., 2. * reach)));
            let shown = rs.instance_create2(multimesh, scenario);
            rs.instance_set_transform(shown, self.base().get_global_transform());
            let commands = rs.multimesh_get_command_buffer_rd_rid(multimesh);
            if commands.is_invalid() { return Err("no command buffer".into()); }

            let cull = compute_shader(&mut rd, &cull_shader(&text, shape.words), "main")?;
            let params = rd.storage_buffer_create(48);
            let uniforms = array![
                &uniform(UniformType::TEXTURE, 0, page_tex.get_texture_rd_rid()),
                &uniform(UniformType::IMAGE, 1, order.get_texture_rd_rid()),
                &uniform(UniformType::STORAGE_BUFFER, 2, commands),
                &uniform(UniformType::STORAGE_BUFFER, 3, params),
            ];
            let set = rd.uniform_set_create(&uniforms, cull, 0);
            godot_print!("{}: {count} copies of {len} patches, {} words, {} constants", drawable.ty.name, page.len(), constants.len());
            self.items.push(Item {
                pipeline: rd.compute_pipeline_create(cull), sets: [set], commands,
                reset: PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&reset)), params,
                groups: capacity.div_ceil(64),
                head: [0, count, offsets_at, if offsets.is_empty() { 0 } else { 1 }, shape_at, len, slots, bucket_rows],
                _material: material,
            });
            self.instances.push(shown);
            self.keep.push(mesh.to_variant()); self.keep.push(shader.to_variant());
        }
        Ok(())
    }
}

fn glam_identity() -> oneiroi::glam::Quat { oneiroi::glam::Quat::IDENTITY }

#[godot_api]
impl INode3D for OneiroiSurfaces {
    fn ready(&mut self) {
        let start = std::time::Instant::now();
        let mut registry = NodeRegistry::new();
        oneiroi::nodes::register(&mut registry);
        let mut engine = Engine::default();
        let name = self.graph.to_string();
        let program = match name.as_str() {
            "sphere" => {
                let mut b = oneiroi::program::ProgramBuilder::new("sphere");
                let radius = b.param_one_of::<f32>("radius", 1.0);
                let scale = b.constant(&[oneiroi::glam::Vec3::ONE]);
                let sphere = b.node(&oneiroi::nodes::primitive::dim3::SPHERE, &[radius, scale]).unwrap()[0];
                b.output("surface", sphere);
                engine.add_program(b.finish())
            }
            _ => crate::library(&name).program(&name, &registry, engine.programs_mut()).unwrap(),
        };
        let mut instance = engine.instantiate(program);
        engine.evaluate([&mut instance]);
        if let Err(error) = self.show(&engine, &registry, &instance) { godot_error!("{error}"); }
        godot_print!("{name} shown after {:?}", start.elapsed());
    }

    fn process(&mut self, _: f64) {
        let Some(viewport) = self.base().get_viewport() else { return };
        let Some(camera) = viewport.get_camera_3d() else { return };
        let to_local = self.base().get_global_transform().affine_inverse();
        let eye = to_local * camera.get_global_transform().origin;
        let height = viewport.get_visible_rect().size.y;
        let scale = height * 0.5 / (camera.get_fov().to_radians() * 0.5).tan();
        let mut rd = RenderingServer::singleton().get_rendering_device().unwrap();
        for item in &self.items {
            rd.buffer_update(item.commands, 0, item.reset.len() as u32, &item.reset);
            let mut args: Vec<u32> = [eye.x, eye.y, eye.z, scale].map(f32::to_bits).to_vec();
            args.extend(item.head);
            let args = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&args));
            rd.buffer_update(item.params, 0, args.len() as u32, &args);
        }
        rd.capture_timestamp("Oneiroi detail");
        let list = rd.compute_list_begin();
        for item in &self.items {
            rd.compute_list_bind_compute_pipeline(list, item.pipeline);
            rd.compute_list_bind_uniform_set(list, item.sets[0], 0);
            rd.compute_list_dispatch(list, item.groups, 1, 1);
        }
        rd.compute_list_end();
        rd.capture_timestamp("Oneiroi detail end");
    }
}

#[godot_api]
impl OneiroiSurfaces {
    /// Instances for each grid of each value. Waits, only for the test.
    #[func]
    fn drawn(&self) -> PackedInt32Array {
        let mut rd = RenderingServer::singleton().get_rendering_device().unwrap();
        self.items.iter().flat_map(|item| {
            let words: Vec<u32> = bytemuck::pod_collect_to_vec(rd.buffer_get_data(item.commands).as_slice());
            words.chunks(5).map(|c| c[1] as i32).collect::<Vec<_>>()
        }).collect()
    }
}

/// Words which mean something to Godot, called something else.
fn rename(code: &str, reserved: &[&str]) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in code.chars().chain([' ']) {
        if c.is_alphanumeric() || c == '_' { word.push(c); continue; }
        out.push_str(&word);
        if reserved.contains(&word.as_str()) { out.push('_'); }
        word.clear();
        out.push(c);
    }
    out
}
