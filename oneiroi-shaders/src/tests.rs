use oneiroi_core::{
    material::{Lighting, MaterialSettings, standard_material},
    node::{Drawable, Topology},
    types::{DataType, Field, FieldType, Layout, Scalar, TypeInfo},
};

use super::*;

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

/// The first corner and index of a draw, as `cs_buckets` finds them.
fn first_of([along, across]: [u32; 2], most: u32) -> (usize, usize) {
    let (x, y) = (1 << along, 1 << across);
    let before = [x - 1 + along, y - 1 + across];
    let corner = before[0] * ((2 << most) + most) + (x + 1) * before[1];
    let index = 6 * ((x - 1) * ((2 << MAX_DETAIL_LEVEL) - 1) + x * (y - 1));
    (corner as usize, index as usize)
}

/// The triangles of every draw are of its own corners, cover each of its cells once
/// and all go around the same way.
#[test]
fn every_draw_finds_its_own_corners() {
    let (corners, indices) = (lod_corners(), lod_indices());
    let mask = (1 << LOD_CORNER_BITS) - 1;
    let covers = |draw: u32, detail_levels: [u32; 2], corner: usize, index: usize| {
        let steps = detail_levels.map(|detail_level| 1i32 << detail_level);
        let count = 6 * (steps[0] * steps[1]) as usize;
        let mut area = vec![0; (steps[0] * steps[1]) as usize];
        for triangle in indices[index..index + count].chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|at| {
                let word = corners[corner + usize::from(triangle[at])];
                assert_eq!(word >> (2 * LOD_CORNER_BITS), draw, "{detail_levels:?}");
                [word >> LOD_CORNER_BITS & mask, word & mask].map(|at| at as i32)
            });
            let least = [0, 1].map(|way| a[way].min(b[way]).min(c[way]));
            let (ab, ac) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
            assert_eq!(ab[0] * ac[1] - ab[1] * ac[0], -1, "{detail_levels:?}");
            assert!(
                least[0] < steps[0] && least[1] < steps[1],
                "{detail_levels:?}"
            );
            area[(least[0] * steps[1] + least[1]) as usize] += 1;
        }
        assert!(area.iter().all(|&halves| halves == 2), "{detail_levels:?}");
    };
    for bucket in 0..LOD_BUCKETS as u32 {
        let detail_levels = [
            bucket / (MAX_DETAIL_LEVEL + 1),
            bucket % (MAX_DETAIL_LEVEL + 1),
        ];
        let (corner, index) = first_of(detail_levels, MAX_DETAIL_LEVEL);
        covers(bucket, detail_levels, corner, index);
    }
    let (behind, _) = first_of([MAX_DETAIL_LEVEL + 1, 0], MAX_DETAIL_LEVEL);
    let (every, _) = first_of(
        [LOD_GRID_MAX_DETAIL_LEVEL + 1, 0],
        LOD_GRID_MAX_DETAIL_LEVEL,
    );
    for grid in 0..LOD_GRIDS as u32 {
        for along in 0..=LOD_GRID_MAX_DETAIL_LEVEL {
            for across in 0..=LOD_GRID_MAX_DETAIL_LEVEL - along {
                let (corner, _) = first_of([along, across], LOD_GRID_MAX_DETAIL_LEVEL);
                let (_, index) = first_of([along, across], MAX_DETAIL_LEVEL);
                let corner = behind + grid as usize * every + corner;
                covers(LOD_BUCKETS as u32 + grid, [along, across], corner, index);
            }
        }
    }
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
    detail: |_| None,
    quad: |_| None,
    split: false,
    meters: false,
    scatter: None,
    placed: false,
};

/// Checks that `$ty` has every member of the WGSL struct of the same name in
/// `$wgsl` at the same place, and nothing but padding besides.
macro_rules! assert_same_layout {
    ($wgsl:expr, $ty:ident { $($field:ident),+ $(; $($padding:ident),+)? }) => {{
        // Does not compile where a field is missing from the list.
        let $ty { $($field: _,)+ $($($padding: _),+)? } = <$ty as bytemuck::Zeroable>::zeroed();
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
    static INSTANCES: TypeInfo = TypeInfo::references("instances<particle>", &Particle::INFO);
    let material = standard_material(&MaterialSettings::default());
    let material = DrawMaterial {
        wgsl: &material.wgsl,
        values: material.values.len() as u32,
        textures: material.textures.len() as u32,
        settings: MaterialSettings::default(),
        images: Images::Slots,
        own_values: OwnValues::Same,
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
        &super::draw(&instances).unwrap().wgsl,
        ReferenceArgs {
            grids,
            grids_mirrored,
            rows_offset,
            rows,
            groups_offset,
            groups,
            elements,
            slots,
            reach,
            single_step_error,
            longest_line,
            numbered,
            places_offset,
            values_offset,
            rows_each,
            full,
            share,
            quads,
            one_sided,
            settles,
            eye,
            middle;
            _padding
        }
    );
    assert_same_layout!(
        &cull(Culled::Placed, false).unwrap(),
        CullArgs {
            view_projection,
            grid_scales,
            most_looked_at,
            finest_list,
            viewport,
            min_pixels,
            rows_offset,
            rows,
            slots,
            vertices,
            thin_pixels,
            places_offset,
            values_offset,
            rows_each,
            sight;
            _padding
        }
    );
    assert_same_layout!(
        &cull_blocks(true, false).unwrap(),
        BlockArgs {
            view_projection,
            sight,
            grid_scales,
            most_looked_at,
            finest_list,
            viewport,
            min_pixels,
            thin_pixels,
            rows_offset,
            rows,
            places_offset,
            room,
            slots,
            vertices,
            units,
            clusters,
            outer_offset,
            outer,
            inner,
            inner_units,
            inner_clusters,
            outer_list,
            outer_room,
            opened,
            opened_at,
            sections;
            _padding,
            _rest
        }
    );
    let occlusion = cull(Culled::Rows, true).unwrap();
    assert_same_layout!(&occlusion, OcclusionFrame { mips, size, test, last, now; _padding });
    assert_same_layout!(
        &occlusion,
        OcclusionSight {
            view_projection,
            lengths
        }
    );
    assert_same_layout!(&occlusion, OcclusionArgs { last, now, triangles, quad_pixels; _padding });
    assert_same_layout!(&cull(Culled::Rows, false).unwrap(), Sight { sides, lengths; _padding });
    assert_same_layout!(&scatter(&PATCH).unwrap(), ScatterArgs {
        view_projection, grid_scales, most_looked_at, finest_list, viewport, sight, fade, min_pixels, offset, elements, capacity, groups, slots,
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
            max_detail_level,
            debug,
            patches,
            capacity,
            split_capacity,
            max_split,
            slices,
            draw_batches,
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
fn host_eye() -> vec4<f32> {
    return host_tint;
}
fn host_light(base_color: vec3<f32>, metallic: f32, perceptual_roughness: f32,
    reflectance: f32, occlusion: f32, emissive: vec3<f32>, lit: bool,
    position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>,
    footprint: f32) -> vec4<f32> {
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
            values: material.values.len() as u32,
            textures: material.textures.len() as u32,
            settings,
            images,
            own_values: OwnValues::Same,
            host: Some(host),
        };
        // Validated as it is made.
        let draw = draw_with(&PATCH, Some(material)).unwrap().wgsl;
        assert_eq!(draw.matches("enable wgpu_binding_array;").count(), 1);
        let fragment = draw.split("fn fs_main").nth(1).unwrap();
        assert!(fragment.contains("host_light("));
    }
}

/// What casts shadows is as fine as the camera sees it at the same distance, whichever
/// way it looks, also where the camera is scaled as in the space of a scaled node.
#[test]
fn shadows_are_as_fine_as_what_the_camera_sees() {
    use glam::{Mat4, Vec3, Vec4};
    let eye = Vec3::new(1.0, 2.0, 3.0);
    let ahead = Vec3::new(-2.0, 1.0, 0.5).normalize();
    let view = Mat4::look_at_rh(eye, eye + ahead, Vec3::Y);
    let world = Mat4::from_scale(Vec3::splat(3.0));
    let sees = Mat4::perspective_infinite_reverse_rh(0.8, 1.5, 0.1) * view * world;
    let around = super::around_of(sees);
    // As `lod_scale` and `around_away` have it.
    let pixels = |position: Vec3| {
        let away = (position + around.w_axis.truncate()).length();
        around.y_axis.y / if around.w_axis.w > 0.0 { 1.0 } else { away }
    };
    let camera = |clip: Mat4, position: Vec3| {
        let depth = clip * position.extend(1.0);
        clip.row(1).truncate().length() / depth.w
    };
    for distance in [0.5, 4.0, 90.0] {
        let there = (eye + ahead * distance) / 3.0;
        let behind = (eye - ahead * distance) / 3.0;
        let expected = camera(sees, there);
        assert!((pixels(there) / expected - 1.0).abs() < 1e-3);
        assert!((pixels(behind) / expected - 1.0).abs() < 1e-3);
    }

    let flat = Mat4::orthographic_rh(-2.0, 2.0, -1.0, 1.0, 10.0, 0.1) * view;
    let around = super::around_of(flat);
    assert_eq!(around.w_axis, Vec4::W);
    assert!((around.y_axis.y - 1.0).abs() < 1e-6);
}

/// Each way to cull references has a shader which compiles.
#[test]
fn all_references_can_be_culled() {
    for occlusion in [false, true] {
        for culled in [Culled::Rows, Culled::Clustered, Culled::Placed] {
            cull(culled, occlusion).unwrap_or_else(|error| panic!("{culled:?}: {error}"));
        }
        for outer in [false, true] {
            cull_blocks(outer, occlusion).unwrap_or_else(|error| panic!("{outer}: {error}"));
        }
    }
    clusters().unwrap();
    depth_mips().unwrap();
    for outer in [false, true] {
        block_clusters(outer).unwrap_or_else(|error| panic!("{outer}: {error}"));
        let pieces = cull_blocks_in_pieces(outer);
        pieces.unwrap_or_else(|error| panic!("{outer}: {error}"));
    }
}

/// One reference taken for the neighbour of the block next to it would be a reference in the wrong
/// place, so the places are checked around every place a block starts at.
#[test]
fn shares_find_the_place_of_every_reference() {
    const MOST: u32 = 1 << 22;
    for rows in (1..=300).chain([2520, 4680, 65_535, 65_537, 1_398_101, MOST - 1]) {
        let share = share_of(rows);
        // As the shaders have it.
        let place = |reference: u32| ((reference as f32 + 0.5) * share) as u32;
        for first in (0..MOST).step_by(rows as usize) {
            for reference in [first, (first + rows - 1).min(MOST - 1)] {
                assert_eq!(
                    place(reference),
                    reference / rows,
                    "reference {reference} of blocks of {rows}"
                );
            }
        }
    }
}

/// A row which had no turn would be a reference no far block ever has, and one with two would
/// be drawn twice.
#[test]
fn every_row_of_a_section_has_one_turn_to_stay() {
    for rows in [1, 50, 64, 65, 810, 1680, 2048, 2049, 2520, 4681, 100_000] {
        let sections = BlockSections::of(rows);
        assert!(
            sections.rows <= BlockSections::MOST
                && sections.rows.is_multiple_of(CLUSTER_REFERENCES)
        );
        assert!(sections.count * sections.rows >= rows);
        assert!(
            (sections.count - 1) * sections.rows < rows,
            "{rows}: none is empty"
        );
        let mut turns = vec![None; sections.rows as usize];
        for row in 0..sections.rows {
            let turn = row * sections.step % sections.rows;
            assert_eq!(turns[turn as usize].replace(row), None, "{rows}");
            assert_eq!(turn * sections.step_back % sections.rows, row, "{rows}");
        }
        // Whichever part stays is from all over the section: no gap is much longer than
        // the others are.
        for part in [4, 16, 64] {
            let mut stay: Vec<_> = turns[..(sections.rows / part) as usize]
                .iter()
                .flatten()
                .collect();
            stay.sort();
            let gaps = stay.windows(2).map(|pair| pair[1] - pair[0]);
            let longest = gaps.max().unwrap_or(0);
            assert!(
                longest <= part * 3,
                "{rows}: a gap of {longest} for one of {part}"
            );
        }
    }
}
