//! Checks the shaders which draw what the nodes make. Needs no GPU: every
//! shader is validated as it is generated.

use oneiroi_core::{
    material::{
        AlphaMode, BakeImage, ColorSpace, Expr, Fineness, Generated, Lighting, MaterialSettings,
        ShadedInput, TextureDecl, ValueKind, cheap, generate,
    },
    node::{Drawable, NodeRegistry, Topology},
    wgsl::validate,
};
use oneiroi_shaders::{
    DrawMaterial, Images, LodMethod, OwnValues, PieceRows, bake, draw, draw_lines, draw_lod,
    draw_lod_with, draw_pieces, draw_with, items::placed_alone, pick_pieces, scatter,
    scatter_pieces,
};

/// Functions of a material which take what a pixel knows: where it is, and
/// which reference.
const POSITION_WGSL: &str = "
fn material_position(world: vec3<f32>, rest: vec3<f32>, space: u32) -> vec3<f32> {
    return select(world, rest, space == 1u);
}
";

const RANDOM_WGSL: &str = "
fn material_random(reference: u32, seed: u32) -> f32 {
    return fract(f32(reference ^ seed) * 0.618);
}
";

/// The registry with every node.
fn registry() -> NodeRegistry {
    let mut registry = NodeRegistry::new();
    oneiroi_nodes::register(&mut registry);
    registry
}

/// Instances of everything, each of many in places of their own.
fn placed(registry: &NodeRegistry) -> Vec<Drawable> {
    let instances = registry
        .drawables()
        .filter(|drawable| drawable.ty.prototype.is_some() && drawable.scatter.is_none());
    instances.map(|drawable| drawable.placed()).collect()
}

/// Everything which says it can be drawn can be, a surface as fine as it
/// appears both ways as well, and every surface can have points spread
/// over it where it is drawn.
#[test]
fn everything_drawable_has_its_shaders() {
    let registry = registry();
    for ty in registry.implementors(oneiroi_nodes::surface::SURFACE) {
        let drawable = registry.drawable(ty);
        assert!(drawable.is_some(), "every surface can be drawn");
        scatter(drawable.unwrap()).unwrap_or_else(|e| panic!("{e}"));
        for around in [false, true] {
            scatter_pieces(drawable.unwrap(), around).unwrap_or_else(|e| panic!("{e}"));
        }
    }
    let placed = placed(&registry);
    let (mut drawn, mut detailed) = (0, 0);
    for drawable in registry.drawables().chain(&placed) {
        draw(drawable).unwrap_or_else(|e| panic!("{e}"));
        drawn += 1;
        // A surface can also be drawn as fine as it appears, both ways.
        for method in [LodMethod::VertexPulling, LodMethod::MeshShader] {
            match (drawable.topology, draw_lod(drawable, method)) {
                (Topology::Surface, Ok(_)) => detailed += 1,
                (Topology::Surface, Err(error)) => panic!("{error}"),
                (Topology::Line, result) => assert!(result.is_err()),
            }
        }
    }
    // The 11 shapes, 9 of them surfaces, and references to each. References to each on
    // points of each of the 9 surfaces, drawn as their instances. And instances
    // which are placed.
    let expected = (11 + 11 + 9 * 11 + 11, (9 + 9 + 9 * 9 + 9) * 2);
    assert_eq!((drawn, detailed), expected);
}

/// The generator checks what it writes, so this is about every line having a shader, and
/// nothing else.
#[test]
fn every_line_can_be_drawn_without_buffers() {
    let registry = registry();
    let mut drawn = 0;
    for drawable in registry.drawables() {
        let references = match drawable.ty.prototype {
            Some(_) => Some(*drawable),
            None => placed_alone(&registry, &drawable.ty),
        };
        let references = references.expect("references to everything");
        let is_made = drawable.scatter.is_none();
        let is_line = drawable.topology == Topology::Line && is_made;
        let shader = draw_lines(&references);
        assert_eq!(shader.is_ok(), is_line, "{}: {shader:?}", drawable.ty.name);
        drawn += is_line as u32;
    }
    // A curve and a circle, and references to both.
    assert_eq!(drawn, 4);
}

/// What a material is baked with is valid WGSL around it, with an entry
/// for each of the images.
/// The generator checks what it writes, so this is about every type having them.
#[test]
fn every_surface_can_be_drawn_in_pieces() {
    let registry = registry();
    let surfaces = registry
        .drawables()
        .filter(|drawable| drawable.topology == Topology::Surface && drawable.scatter.is_none());
    let mut drawn = [0; 2];
    for drawable in surfaces {
        let references = drawable.ty.prototype.is_some();
        let placed = match references {
            true => drawable.placed(),
            false => placed_alone(&registry, &drawable.ty).expect("references to every surface"),
        };
        for rows in [PieceRows::Values, PieceRows::View] {
            let shader = draw_pieces(&placed, rows);
            shader.unwrap_or_else(|error| panic!("{}: {error}", placed.ty.name));
            let shader = pick_pieces(&placed, rows);
            shader.unwrap_or_else(|error| panic!("{}: {error}", placed.ty.name));
        }
        drawn[references as usize] += 1;
    }
    // Each surface on its own, and references to it.
    assert!(drawn[0] > 0 && drawn[0] == drawn[1]);
}

#[test]
fn bake_shaders_are_valid() {
    let generated = everything(&MaterialSettings::default());
    let source = bake(
        &generated.wgsl,
        generated.values.len() as u32,
        generated.textures.len() as u32,
    );
    validate("bake", &source).unwrap_or_else(|e| panic!("{e}"));
    for image in BakeImage::ALL {
        assert!(source.contains(&format!("fn {}(", image.entry_point())));
    }
}

/// A material which reads everything a pixel knows, and an image: its
/// shader only compiles if the draw hands all of it over.
fn everything(settings: &MaterialSettings) -> Generated {
    use ShadedInput::*;
    let exprs = vec![
        Expr::Input(RestPosition),
        Expr::Value(ValueKind::F32),
        Expr::Input(Reference),
        Expr::Literal(3),
        Expr::Call {
            name: "material_random",
            library: &[RANDOM_WGSL],
            args: [2, 3].into(),
            fineness: Fineness::unknown,
            cost: cheap,
        },
        Expr::Input(SurfaceUv),
        Expr::Field { of: 5, field: "x" },
        Expr::Input(ReferencePosition),
        Expr::Field { of: 7, field: "y" },
        Expr::Input(Normal),
        Expr::Input(WorldPosition),
        Expr::Input(Part),
        Expr::Call {
            name: "material_position",
            library: &[POSITION_WGSL],
            args: [10, 0, 3].into(),
            fineness: Fineness::unknown,
            cost: cheap,
        },
        Expr::Texture {
            texture: TextureDecl {
                path: "brick.png".into(),
                color: ColorSpace::Srgb,
            },
            sampler: 3,
            uv: 5,
        },
        Expr::Field { of: 13, field: "a" },
        Expr::Input(RestNormal),
        Expr::Call {
            name: "material_position",
            library: &[POSITION_WGSL],
            args: [9, 15, 3].into(),
            fineness: Fineness::unknown,
            cost: cheap,
        },
    ];
    // base color, alpha, cutoff, metallic, roughness, reflectance,
    // emissive, occlusion
    let fields = [12, 14, 1, 4, 6, 8, 16, 11];
    generate(&exprs, &fields, settings)
}

/// How `generated` is drawn with images got at in the way of `images`.
fn drawn(generated: &Generated, settings: MaterialSettings, images: Images) -> DrawMaterial<'_> {
    DrawMaterial {
        wgsl: &generated.wgsl,
        settings,
        values: generated.values.len() as u32,
        textures: generated.textures.len() as u32,
        images,
        own_values: OwnValues::Same,
        host: None,
    }
}

#[test]
fn every_surface_can_be_drawn_with_a_material() {
    let registry = registry();
    let settings = MaterialSettings::default();
    let generated = everything(&settings);
    assert_eq!(generated.textures.len(), 1);
    for images in [Images::Bindless, Images::Slots] {
        let material = drawn(&generated, settings, images);
        let mut drawn = 0;
        for drawable in registry.drawables() {
            if drawable.topology != Topology::Surface {
                assert!(draw_with(drawable, Some(material)).is_err());
                continue;
            }
            let fixed = draw_with(drawable, Some(material)).unwrap_or_else(|e| panic!("{e}"));
            assert!(fixed.wgsl.contains("material_table"));
            for method in [LodMethod::VertexPulling, LodMethod::MeshShader] {
                draw_lod_with(drawable, method, material).unwrap_or_else(|e| panic!("{e}"));
            }
            drawn += 1;
        }
        // The 9 surface types, references to each, and each of the 9
        // scattered over the 9 kinds of points.
        assert_eq!(drawn, 9 + 9 + 9 * 9);
        // Many values can have values of their own each, and images as well.
        let own = match images {
            Images::Bindless => &[OwnValues::Values, OwnValues::Images][..],
            Images::Slots => &[OwnValues::Values],
        };
        let all = own.iter().flat_map(|&own_values| {
            placed(&registry)
                .into_iter()
                .map(move |of| (own_values, of))
        });
        for (own_values, drawable) in all {
            let material = DrawMaterial {
                own_values,
                ..material
            };
            if drawable.topology == Topology::Surface {
                draw_with(&drawable, Some(material)).unwrap_or_else(|e| panic!("{e}"));
                for method in [LodMethod::VertexPulling, LodMethod::MeshShader] {
                    draw_lod_with(&drawable, method, material).unwrap_or_else(|e| panic!("{e}"));
                }
            }
        }
    }

    // Masked and unlit: a hole where alpha is below the cutoff, and no
    // light.
    let masked = MaterialSettings {
        alpha_mode: AlphaMode::Mask,
        lighting: Lighting::Unlit,
        ..settings
    };
    let generated_masked = everything(&masked);
    let sphere = registry
        .drawables()
        .find(|drawable| drawable.ty.name == "sphere")
        .unwrap();
    let material = drawn(&generated_masked, masked, Images::Bindless);
    let shader = draw_with(sphere, Some(material)).unwrap().wgsl;
    assert!(shader.contains("discard;"));
    assert!(!shader.contains("args.light"));
    // A mask casts shadows with holes: a depth entry of its own, which
    // the opaque one does not need.
    assert!(shader.contains("fn fs_depth("));
    let opaque = draw_with(sphere, Some(drawn(&generated, settings, Images::Bindless)))
        .unwrap()
        .wgsl;
    assert!(!opaque.contains("fn fs_depth("));
    for method in [LodMethod::VertexPulling, LodMethod::MeshShader] {
        let lod = draw_lod_with(sphere, method, material).unwrap();
        assert!(lod.contains("fn fs_depth("));
    }
}

/// The image of a material is found where the way it is bound says: in
/// the array of all of them, after the entries of its values, or in
/// a binding of the draw of its own. Its values likewise: in the
/// array of all pages, or in pages bound with the draw.
#[test]
fn images_are_read_where_they_are_bound() {
    let registry = registry();
    let settings = MaterialSettings::default();
    let generated = everything(&settings);
    let sphere = registry
        .drawables()
        .find(|drawable| drawable.ty.name == "sphere")
        .unwrap();
    let bindless = draw_with(sphere, Some(drawn(&generated, settings, Images::Bindless)))
        .unwrap()
        .wgsl;
    assert!(bindless.contains("binding_array<texture_2d<f32>>"));
    let after = generated.values.len();
    assert!(
        bindless.contains(&format!("material_table[{after}u + image].x")),
        "{bindless}"
    );
    assert!(bindless.contains("binding_array<MaterialPage>"));
    let slots = draw_with(sphere, Some(drawn(&generated, settings, Images::Slots)))
        .unwrap()
        .wgsl;
    assert!(!slots.contains("binding_array"));
    assert!(slots.contains("textureSampleGrad"));
    assert!(slots.contains("material_page_0"));
}
