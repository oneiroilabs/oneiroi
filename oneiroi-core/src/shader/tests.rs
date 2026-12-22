use super::*;
use crate::{
    material::{Lighting, MaterialSettings, standard_material},
    node::{DeviceCaps, Drawable, GpuKernel, GpuOutput, NodeDef, PortDecl, Topology},
    types::{DataType, Field, FieldType, Layout, Scalar, TypeInfo},
};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Particle {
    position: [f32; 3],
    _padding: f32,
    transform: [[f32; 4]; 4],
    id: u32,
}

impl DataType for Particle {
    const NAME: &'static str = "particle";
    const WGSL: &'static str = "Particle";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::new("position", FieldType::Vec3),
        Field::pad(1),
        Field::new("transform", FieldType::Mat4),
        Field::new("id", FieldType::U32),
    ]);
}

fn node(wgsl: &'static str) -> (NodeDef, GpuKernel) {
    const INPUTS: &[PortDecl] = &[
        PortDecl::new::<Particle>("particles"),
        PortDecl::new::<f32>("scale"),
    ];
    const OUTPUTS: &[PortDecl] = &[PortDecl::new::<Particle>("particles")];
    let node = NodeDef {
        id: "test.grow",
        inputs: INPUTS,
        outputs: OUTPUTS,
        version: 0,
        cpu: |_, _| {},
        gpu: &[],
    };
    let kernel = GpuKernel {
        wgsl,
        outputs: &[GpuOutput {
            entry: "grow",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[],
        stages: &[],
    };
    (node, kernel)
}

const GROW: &str = "
    fn grow(index: u32) -> Particle {
        var particle = in_particles(index);
        particle.position *= in_scale(0u);
        particle.id = in_particles_len();
        return particle;
    }";

#[test]
fn the_shader_around_a_kernel_compiles() {
    let (node, kernel) = node(GROW);
    let shader = compute(&node, &kernel).unwrap().wgsl;

    // The type is declared once, without its padding.
    assert_eq!(shader.matches("struct Particle {").count(), 1);
    assert!(!shader.contains("_padding"));
    // Both inputs can be read.
    assert!(shader.contains("fn in_particles(index: u32) -> Particle"));
    assert!(shader.contains("fn in_scale(index: u32) -> f32"));
    // A call names where both inputs are and where the output goes.
    assert_eq!(compute(&node, &kernel).unwrap().call_words, 9);
    assert!(shader.contains("call = group.y * 9u;"));
    // 21 words per particle: the padding is skipped when reading and
    // zeroed when writing.
    assert!(shader.contains("index * 21u"));
    assert!(shader.contains("pages[page].words[base + 3u] = 0u;"));
    assert!(shader.contains("pages[page].words[base + 20u] = value.id;"));
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Pair {
    first: Particle,
    weight: f32,
    second: Particle,
}

impl DataType for Pair {
    const NAME: &'static str = "pair";
    const WGSL: &'static str = "Pair";
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("first", Particle::INFO),
        Field::nested("weight", f32::INFO),
        Field::nested("second", Particle::INFO),
    ]);
}

#[test]
fn structs_can_be_made_of_structs() {
    const INPUTS: &[PortDecl] = &[PortDecl::new::<Pair>("pairs")];
    const OUTPUTS: &[PortDecl] = &[PortDecl::new::<Pair>("pairs")];
    let node = NodeDef {
        id: "test.swap",
        inputs: INPUTS,
        outputs: OUTPUTS,
        version: 0,
        cpu: |_, _| {},
        gpu: &[],
    };
    let kernel = GpuKernel {
        wgsl: "fn swap(index: u32) -> Pair {
            let pair = in_pairs(index);
            return Pair(pair.second, pair.weight, pair.first);
        }",
        outputs: &[GpuOutput {
            entry: "swap",
            len: |inputs| inputs.len(0),
            words: None,
        }],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[],
        stages: &[],
    };
    let shader = compute(&node, &kernel).unwrap().wgsl;

    // The inner struct is declared once and before the outer one.
    assert_eq!(shader.matches("struct Particle {").count(), 1);
    assert!(shader.find("struct Particle {") < shader.find("struct Pair {"));
    // 21 + 1 + 21 words, with the second particle behind the weight.
    assert!(shader.contains("index * 43u"));
    assert!(shader.contains("pages[page].words[base + 42u] = value.second.id;"));
    assert!(shader.contains("pages[page].words[base + 21u] = bitcast<u32>(value.weight);"));
}

#[test]
fn a_broken_kernel_is_reported_with_its_node() {
    let (node, kernel) = node("fn grow(index: u32) -> Particle { return in_nothing(index); }");
    let Err(ShaderError::Invalid { node, message }) = compute(&node, &kernel) else {
        panic!("the kernel calls a function which does not exist");
    };
    assert_eq!(node, "test.grow");
    assert!(message.contains("in_nothing"), "{message}");

    // A kernel of the wrong type does not get past the validation.
    let (node, kernel) = self::node("fn grow(index: u32) -> f32 { return 1.0; }");
    assert!(matches!(
        compute(&node, &kernel),
        Err(ShaderError::Invalid { .. })
    ));
}

#[test]
fn the_gather_shader_compiles() {
    validate_with("gather", GATHER, bindless()).unwrap();
}

#[test]
fn every_output_needs_an_entry() {
    let (mut node, kernel) = node(GROW);
    node.outputs = &[];
    assert_eq!(
        compute(&node, &kernel).unwrap_err(),
        ShaderError::Outputs {
            node: "test.grow",
            found: 1
        }
    );
}

#[test]
fn groups_can_be_read_and_made() {
    // The length of every group, as many groups as the input has.
    const INPUTS: &[PortDecl] = &[PortDecl::new::<f32>("values").grouped()];
    const OUTPUTS: &[PortDecl] = &[PortDecl::new::<u32>("lengths").grouped()];
    let node = NodeDef {
        id: "test.lengths",
        version: 0,
        inputs: INPUTS,
        outputs: OUTPUTS,
        cpu: |_, _| {},
        gpu: &[],
    };
    let kernel = GpuKernel {
        wgsl: "
            fn length_of(group: u32) -> u32 {
                return in_values_end(group) - in_values_start(group);
            }
            fn one_each(group: u32) -> u32 {
                return group + in_values_group_of(0u) * 0u;
            }",
        outputs: &[
            GpuOutput {
                entry: "length_of",
                len: |_| 0,
                words: None,
            },
            GpuOutput {
                entry: "one_each",
                len: |_| 0,
                words: None,
            },
        ],
        requires: DeviceCaps::NONE,
        reads: &[],
        accepts: None,
        examples: &[],
        stages: &[],
    };
    let shader = compute(&node, &kernel).unwrap();
    // The values and their offsets, and where the output goes.
    assert_eq!(shader.call_words, 9);
    assert!(shader.wgsl.contains("fn main_0(") && shader.wgsl.contains("fn main_1("));
    assert!(
        shader
            .wgsl
            .contains("fn in_values_group_of(index: u32) -> u32")
    );
}

#[test]
fn the_eye_is_found_from_where_the_camera_looks() {
    use glam::{Mat4, Vec3, Vec4};
    let eye = Vec3::new(3.0, -2.0, 5.0);
    let view = Mat4::look_at_lh(eye, Vec3::new(0.5, 1.0, -1.0), Vec3::Y);

    // With perspective, where the camera is.
    let perspective = Mat4::perspective_infinite_reverse_lh(0.8, 1.5, 0.1) * view;
    let found = Vec4::from_array(eye_of(perspective));
    assert!((found - eye.extend(1.0)).length() < 1e-3, "{found}");

    // Without, the way back towards it, which every point is looked at
    // from alike.
    let orthographic = Mat4::orthographic_lh(-4.0, 4.0, -3.0, 3.0, 50.0, 0.1) * view;
    let found = Vec4::from_array(eye_of(orthographic));
    let back = (eye - Vec3::new(0.5, 1.0, -1.0)).normalize().extend(0.0);
    assert!((found - back).length() < 1e-4, "{found} {back}");

    // A camera which sees nothing turns nothing away.
    assert_eq!(eye_of(Mat4::ZERO), [0.0; 4]);
}

/// Seen by a camera, a triangle which turns against the clock turns the
/// other way exactly where the camera is said to mirror.
#[test]
fn a_camera_mirrors_where_triangles_turn_the_other_way() {
    use glam::{Mat4, Vec3};
    let eye = Vec3::new(3.0, -2.0, 5.0);
    let (left, right) = (
        Mat4::look_at_lh(eye, Vec3::ZERO, Vec3::Y),
        Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y),
    );
    let flipped = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
    let cameras = [
        Mat4::perspective_infinite_reverse_lh(0.8, 1.5, 0.1) * left,
        Mat4::perspective_infinite_reverse_rh(0.8, 1.5, 0.1) * right,
        flipped * Mat4::perspective_infinite_reverse_rh(0.8, 1.5, 0.1) * right,
        Mat4::orthographic_lh(-4.0, 4.0, -3.0, 3.0, 50.0, 0.1) * left,
        Mat4::orthographic_rh(-4.0, 4.0, -3.0, 3.0, 50.0, 0.1) * right,
    ];
    // Around the way back to the camera, so its front is what is seen.
    let (x, y) = eye.normalize().any_orthonormal_pair();
    let triangle = [Vec3::ZERO, x, y];
    for (camera, mirrored) in cameras.into_iter().zip([true, false, true, true, false]) {
        let [a, b, c] = triangle.map(|corner| camera.project_point3(corner).truncate());
        assert_eq!((b - a).perp_dot(c - a) < 0.0, mirrored, "{camera}");
        assert_eq!(mirrors(camera), mirrored, "{camera}");
    }
}

/// The draw of every bucket starts where `cs_buckets` says, after all
/// buckets before it, and finds its own bucket and each of its vertices
/// there in turn.
#[test]
fn every_bucket_finds_itself_in_the_bucket_vertices() {
    let vertices = lod_bucket_vertices();
    let mut first = 0usize;
    for bucket in 0..LOD_BUCKETS as u32 {
        let count = lod_bucket_vertex_count(bucket) as usize;
        let (x, y) = (bucket / (MAX_LOD_LEVEL + 1), bucket % (MAX_LOD_LEVEL + 1));
        assert_eq!(count, 6 << (x + y), "{bucket}");
        for (vertex, &word) in vertices[first..first + count].iter().enumerate() {
            assert_eq!(word >> LOD_BUCKET_SHIFT, bucket);
            assert_eq!(word & ((1 << LOD_BUCKET_SHIFT) - 1), vertex as u32);
        }
        first += count;
    }
    assert_eq!(first, vertices.len());
}

const PATCH: Drawable = Drawable {
    ty: Particle::INFO,
    topology: Topology::Surface,
    wgsl: "
alias SurfaceRow = f32;

fn surface_row(shape: Particle, u: f32) -> f32 {
    return u;
}

fn surface_at(shape: Particle, row: f32, uv: vec2<f32>) -> SurfacePoint {
    return SurfacePoint(vec3<f32>(uv, row), vec3<f32>(0.0, 0.0, 1.0));
}
",
    bounds: |_| None,
    single_step: |_| None,
    split: false,
    meters: false,
    scatter: None,
};

/// Checks that `$ty` has every member of the WGSL struct of the same name in
/// `$wgsl` at the same place, and nothing but padding besides.
macro_rules! assert_same_layout {
    ($wgsl:expr, $ty:ident { $($field:ident),+ $(; $padding:ident)? }) => {{
        // Does not compile where a field is missing from the list.
        let $ty { $($field: _,)+ $($padding: _)? } = <$ty as bytemuck::Zeroable>::zeroed();
        let fields: Vec<(String, usize)> = vec![
            $((stringify!($field).to_owned(), std::mem::offset_of!($ty, $field)),)+
        ];
        let module = naga::front::wgsl::parse_str($wgsl).unwrap();
        let (_, found) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some(stringify!($ty)))
            .expect("the shader declares the struct");
        let naga::TypeInner::Struct { members, span } = &found.inner else {
            panic!("{} is a struct", stringify!($ty));
        };
        let members: Vec<(String, usize)> = members
            .iter()
            .map(|member| (member.name.clone().unwrap(), member.offset as usize))
            .collect();
        assert_eq!(fields, members, "{}", stringify!($ty));
        // Uniform buffers are bound in whole multiples of 16 bytes.
        assert_eq!(size_of::<$ty>(), span.next_multiple_of(16) as usize);
    }};
}

/// A field added on one side only, or in another order, would shift all
/// that is behind it without any error: the bytes are only copied.
#[test]
fn arguments_are_laid_out_as_the_shaders_read_them() {
    static INSTANCES: TypeInfo = TypeInfo::copies("instances<particle>", &Particle::INFO);
    let material = standard_material(&MaterialSettings::default());
    let material = DrawMaterial {
        wgsl: &material.wgsl,
        constants: material.constants.len() as u32,
        textures: material.textures.len() as u32,
        settings: MaterialSettings::default(),
        images: Images::Slots,
        host: None,
    };
    let instances = Drawable {
        ty: INSTANCES,
        ..PATCH
    };
    let draw = draw_with(&PATCH, Some(material)).unwrap().wgsl;
    assert_same_layout!(&draw, DrawArgs {
        view_projection, light, color, world, offset, rings, sides; _padding
    });
    assert_same_layout!(
        &draw,
        LightingArgs {
            eye,
            sun_direction,
            sun,
            environment,
            mips,
            shadowed,
            shadow_texel,
            shadow
        }
    );
    assert_same_layout!(
        &super::draw(&instances).unwrap().wgsl,
        CopyArgs {
            rows_offset,
            rows,
            groups_offset,
            groups,
            elements,
            slots,
            reach,
            single_step_error,
            longest_line,
            scattered; _padding
        }
    );
    assert_same_layout!(&cull().unwrap(), CullArgs {
        view_projection, viewport, min_pixels, rows_offset, rows, slots, vertices; _padding
    });
    assert_same_layout!(&scatter(&PATCH).unwrap(), ScatterArgs {
        view_projection, viewport, fade, min_pixels, offset, elements, capacity, groups, slots,
        vertices, reach, cells_capacity, tiles_capacity; _padding
    });
    let lod = draw_lod(&PATCH, LodMethod::VertexPulling).unwrap();
    assert_same_layout!(
        &lod.prepass,
        LodArgs {
            view_projection,
            light,
            color,
            eye,
            world,
            viewport,
            error,
            offset,
            max_level,
            debug,
            patches,
            capacity,
            split_capacity,
            max_split,
            slices,
            batches,
            mirrored;
            _padding
        }
    );
}

/// A host brings `enable` directives along, which only go in front of
/// everything else and may be among ours already.
#[test]
fn a_host_lights_what_a_material_gives_it() {
    let host = "enable wgpu_binding_array;
enable f16;
@group(2) @binding(0) var<uniform> host_tint: vec4<f32>;
fn host_light(base_color: vec3<f32>, metallic: f32, perceptual_roughness: f32,
    reflectance: f32, occlusion: f32, emissive: vec3<f32>, lit: bool,
    position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> vec4<f32> {
    return host_tint * f32(f16(metallic));
}";
    for (lighting, images) in [
        (Lighting::Lit, Images::Bindless),
        (Lighting::Lit, Images::Slots),
        (Lighting::Unlit, Images::Slots),
    ] {
        let settings = MaterialSettings {
            lighting,
            ..Default::default()
        };
        let material = standard_material(&settings);
        let material = DrawMaterial {
            wgsl: &material.wgsl,
            constants: material.constants.len() as u32,
            textures: material.textures.len() as u32,
            settings,
            images,
            host: Some(host),
        };
        // Validated as it is made.
        let draw = draw_with(&PATCH, Some(material)).unwrap().wgsl;
        assert_eq!(draw.matches("enable wgpu_binding_array;").count(), 1);
        let fragment = draw.split("fn fs_main").nth(1).unwrap();
        assert!(fragment.contains("host_light("));
        assert!(!fragment.contains("lighting_shade("));
    }
}
