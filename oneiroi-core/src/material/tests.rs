use super::*;
use crate::cost::{PixelWork, Prices};

const SCALE: &str = "fn scale_it(v: vec3<f32>, by: f32) -> vec3<f32> { return v * by; }";
const LENGTH: &str = "fn length_of(v: vec3<f32>) -> f32 { return length(v); }";

/// A material whose base color is the surface uv scaled by a constant,
/// whose roughness is the length of that, and whose other fields are
/// constants. Expression 9 is read by nothing.
fn exprs() -> (Vec<Expr>, Vec<ExprId>) {
    let exprs = vec![
        Expr::Input(ShadedInput::SurfaceUv),
        Expr::Constant(ConstantKind::F32),
        Expr::Call {
            name: "scale_it",
            library: &[SCALE],
            args: [0, 1].into(),
            fineness: Fineness::unknown,
            cost: cheap,
        },
        Expr::Call {
            name: "length_of",
            library: &[LENGTH, SCALE],
            args: [2].into(),
            fineness: Fineness::unknown,
            cost: cheap,
        },
        Expr::Constant(ConstantKind::F32),
        Expr::Constant(ConstantKind::F32),
        Expr::Constant(ConstantKind::Vec3),
        Expr::Constant(ConstantKind::F32),
        Expr::Constant(ConstantKind::F32),
        Expr::Input(ShadedInput::Normal),
    ];
    // base color, alpha, alpha cutoff, metallic, roughness, reflectance,
    // emissive, occlusion
    let fields = vec![2, 4, 5, 5, 3, 7, 6, 8];
    (exprs, fields)
}

#[test]
fn a_material_is_written_once_per_expression_in_the_order_it_is_read() {
    let (exprs, fields) = exprs();
    let generated = generate(&exprs, &fields, &MaterialSettings::default());
    let wgsl = &*generated.wgsl;
    // The scaled uv is read by the base color and the length, and written
    // once.
    assert_eq!(wgsl.matches("scale_it(").count(), 2, "{wgsl}");
    assert_eq!(
        wgsl.matches("let v2 = scale_it(v0, v1);").count(),
        1,
        "{wgsl}"
    );
    // Libraries are written once each, however many calls bring them.
    assert_eq!(wgsl.matches("fn scale_it").count(), 1, "{wgsl}");
    assert_eq!(wgsl.matches("fn length_of").count(), 1, "{wgsl}");
    // What no field reads is not written.
    assert!(!wgsl.contains("input.normal"), "{wgsl}");
    // The uv is, so what is drawn with it has something laid along it.
    assert!(reads_coordinates(wgsl));
    let mut elsewhere = exprs.clone();
    elsewhere[0] = Expr::Input(ShadedInput::RestPosition);
    let elsewhere = generate(&elsewhere, &fields, &MaterialSettings::default());
    assert!(!reads_coordinates(&elsewhere.wgsl));
    // Constants are read at the index they are first read at, and once
    // however many fields read them.
    assert_eq!(generated.constants, [1, 4, 5, 7, 6, 8]);
    assert_eq!(wgsl.matches("material_constant(2u)").count(), 1, "{wgsl}");
    assert!(wgsl.contains("material_constant(4u).xyz"), "{wgsl}");
    assert!(wgsl.contains("surface.emissive = v"), "{wgsl}");
    validate(wgsl).unwrap();
}

#[test]
fn the_structure_changes_with_the_shader_and_the_settings_only() {
    let (exprs, fields) = exprs();
    let settings = MaterialSettings::default();
    let first = generate(&exprs, &fields, &settings);
    assert_eq!(first, generate(&exprs, &fields, &settings));

    let masked = MaterialSettings {
        alpha_mode: AlphaMode::Mask,
        ..settings
    };
    let both = MaterialSettings {
        faces: Faces::Both,
        ..settings
    };
    let unlit = MaterialSettings {
        lighting: Lighting::Unlit,
        ..settings
    };
    for other in [masked, both, unlit] {
        let other = generate(&exprs, &fields, &other);
        assert_eq!(other.wgsl, first.wgsl);
        assert_ne!(other.structure, first.structure);
    }

    // The roughness read from the normal instead: another shader.
    let mut exprs_changed = exprs.clone();
    exprs_changed.push(Expr::Call {
        name: "length_of",
        library: &[LENGTH],
        args: [9].into(),
        fineness: Fineness::unknown,
        cost: cheap,
    });
    let mut changed = fields.clone();
    changed[4] = 10;
    let other = generate(&exprs_changed, &changed, &settings);
    assert_ne!(other.structure, first.structure);
    validate(&other.wgsl).unwrap();
}

#[test]
fn a_broken_material_does_not_validate() {
    let wrong = "fn material(input: MaterialInput) -> MaterialSurface {
    var surface: MaterialSurface;
    surface.base_color = input.part;
    return surface;
}";
    assert!(validate(wrong).is_err());
    let missing = "fn material(input: MaterialInput) -> MaterialSurface {
    return undefined_function(input);
}";
    assert!(validate(missing).is_err());
}

#[test]
fn shaded_types_turn_into_their_uniform_twins_and_back() {
    use crate::types::DataType;
    for shaded in Shaded::ALL {
        assert_eq!(Shaded::of(&shaded.info()), Some(shaded));
        assert_eq!(Shaded::lifted(&shaded.uniform()), Some(shaded));
        assert_eq!(shaded.info().wgsl, shaded.wgsl());
    }
    assert_eq!(Shaded::lifted(&f32::INFO), Some(Shaded::F32));
    assert_eq!(Shaded::lifted(&u32::INFO), None);
    assert_eq!(Shaded::of(&f32::INFO), None);
    assert_eq!(Shaded::of(&MATERIAL), None);
}

/// The default material is a material like any other, of the defaults of
/// Material Output.
#[test]
fn the_default_material_is_valid() {
    let default = default_material();
    validate(&default.wgsl).unwrap();
    assert_eq!(
        default.structure,
        structure(&default.wgsl, &default.settings)
    );
    assert!(default.wgsl.contains("vec3<f32>(0.8, 0.8, 0.8)"));
}

/// A material is baked when its fields read nothing of the pixel but its
/// surface UV: each image as large as a bake where one of its fields
/// reads it, a texel where all are single values. Reading anything else
/// of the pixel, even through a field of an expression, keeps it live.
#[test]
fn only_a_material_of_its_surface_uv_is_baked() {
    let (exprs, fields) = exprs();
    let plan = bake_plan(&exprs, &fields, |_| None).unwrap();
    // The base colour and the roughness read the uv, the glow does not.
    assert_eq!(plan.sizes, [BAKE_SIZE, BAKE_SIZE, 1]);

    let constant = vec![1, 4, 5, 5, 7, 7, 6, 8];
    assert_eq!(
        bake_plan(&exprs, &constant, |_| None).unwrap().sizes,
        [1, 1, 1]
    );

    let mut normal = exprs.clone();
    normal.push(Expr::Field { of: 9, field: "x" });
    let mut reads = fields.clone();
    reads[7] = 10;
    assert_eq!(bake_plan(&normal, &reads, |_| None), None);

    // Through an image read at a place made of the normal too.
    let mut image = exprs.clone();
    image.push(Expr::Texture {
        texture: TextureDecl {
            path: "a.png".into(),
            color: ColorSpace::Srgb,
        },
        sampler: 0,
        uv: 9,
    });
    image.push(Expr::Field {
        of: 10,
        field: "rgb",
    });
    let mut reads = fields.clone();
    reads[6] = 11;
    assert_eq!(bake_plan(&image, &reads, |_| None), None);
    let mut uv = image.clone();
    if let Expr::Texture { uv, .. } = &mut uv[10] {
        *uv = 0;
    }
    assert_eq!(
        bake_plan(&uv, &reads, |_| None).unwrap().sizes,
        [BAKE_SIZE; 3]
    );
}

/// A material costs what its fields read and what differs from pixel to
/// pixel, once however often it is read. It is only baked by itself where
/// that takes much longer than reading the images of a bake.
#[test]
fn only_an_expensive_material_is_worth_a_bake() {
    let (mut exprs, mut fields) = exprs();
    let costs: [CostOf; 2] = [
        |_| PixelWork::instructions(100_000),
        |_| PixelWork::instructions(1_000_000),
    ];
    for (at, of) in [(2, costs[0]), (3, costs[1])] {
        if let Expr::Call { cost, .. } = &mut exprs[at] {
            *cost = of;
        }
    }
    let plan = |exprs: &[Expr], fields: &[ExprId]| bake_plan(exprs, fields, |_| None).unwrap();
    let both = plan(&exprs, &fields);
    // The scaled uv is read by the colour and by the length.
    assert_eq!(both.cost, PixelWork::instructions(1_100_000));
    assert!(both.is_worth_it(&Prices::DESKTOP));
    fields[4] = 4;
    assert_eq!(plan(&exprs, &fields).cost, PixelWork::instructions(100_000));

    // Of a single value it is the same everywhere.
    let mut single = exprs.clone();
    single[0] = Expr::Constant(ConstantKind::Vec3);
    let single = plan(&single, &fields);
    assert_eq!(single.cost, PixelWork::NONE);
    assert!(!single.is_worth_it(&Prices::DESKTOP));

    // An image instead of the scaled uv is one read, and a bake three.
    exprs[2] = Expr::Texture {
        texture: TextureDecl {
            path: "a.png".into(),
            color: ColorSpace::Srgb,
        },
        sampler: 0,
        uv: 0,
    };
    let image = plan(&exprs, &fields);
    assert_eq!((image.cost.instructions, image.cost.image_reads), (0, 1));
    assert!(image.saved(&Prices::DESKTOP) < 0.0);
}

/// A pattern of the uv as many texels fine as the constant it is
/// scaled by, where that is known.
fn as_fine_as_its_scale(args: &[Fineness]) -> Fineness {
    match args[1].value() {
        Some(scale) => Fineness {
            rate: args[0].rate * scale.x,
            texels: args[0].rate * scale.x,
            known: Known::No,
            period: f32::INFINITY,
            step: f32::INFINITY,
        },
        None => Fineness::UNKNOWN,
    }
}

/// Each image of a bake is as large as the finest of its fields needs,
/// rounded up to a power of two between the smallest and the largest
/// bake; where lowering does not know how fine a field is, as large as a
/// bake is by default. The uv itself is drawn by the filter as it is.
#[test]
fn a_bake_is_as_large_as_its_finest_field_needs() {
    let (mut exprs, mut fields) = exprs();
    if let Expr::Call { fineness, .. } = &mut exprs[2] {
        *fineness = as_fine_as_its_scale;
    }
    // The roughness is the uv, the base colour the scaled pattern.
    fields[4] = 0;
    let scaled = |fields: &[ExprId], scale: Option<f32>| {
        bake_plan(&exprs, fields, |expr| {
            (expr == 1).then_some(glam::Vec3::splat(scale?))
        })
        .unwrap()
        .sizes
    };
    assert_eq!(scaled(&fields, Some(300.0)), [512, BAKE_MIN_SIZE, 1]);
    assert_eq!(
        scaled(&fields, Some(0.5)),
        [BAKE_MIN_SIZE, BAKE_MIN_SIZE, 1]
    );
    assert_eq!(
        scaled(&fields, Some(1e6)),
        [BAKE_MAX_SIZE, BAKE_MIN_SIZE, 1]
    );
    assert_eq!(scaled(&fields, None), [BAKE_SIZE, BAKE_MIN_SIZE, 1]);
    // The alpha shares the image of the base colour: the finer one wins.
    fields[1] = 2;
    fields[0] = 0;
    assert_eq!(scaled(&fields, Some(300.0)), [512, BAKE_MIN_SIZE, 1]);
}

/// A pattern which repeats every `x` of the first constant, at 4000
/// texels per unit.
fn repeating(args: &[Fineness]) -> Fineness {
    match args[1].value() {
        Some(period) => Fineness {
            rate: 1.0,
            texels: 4000.0,
            known: Known::No,
            period: period.x,
            step: f32::INFINITY,
        },
        None => Fineness::UNKNOWN,
    }
}

/// A material of its UV in meters is baked where every field repeats, as
/// one tile of the period all of them fit whole, its images as large as
/// the tile needs; one of the meters which never repeats, or of meters
/// and surface UV together, or of periods which never meet, is not.
#[test]
fn a_material_of_meters_is_baked_as_one_tile() {
    const REPEAT: &str = "fn repeat_it(v: vec3<f32>, p: f32) -> f32 { return fract(v.x / p); }";
    let exprs = vec![
        Expr::Input(ShadedInput::UvMeters),
        Expr::Constant(ConstantKind::F32),
        Expr::Call {
            name: "repeat_it",
            library: &[REPEAT],
            args: [0, 1].into(),
            fineness: repeating,
            cost: cheap,
        },
        Expr::Constant(ConstantKind::F32),
        Expr::Call {
            name: "repeat_it",
            library: &[REPEAT],
            args: [0, 3].into(),
            fineness: repeating,
            cost: cheap,
        },
        Expr::Input(ShadedInput::SurfaceUv),
        Expr::Constant(ConstantKind::Vec3),
    ];
    let plan = |fields: &[ExprId], periods: [Option<f32>; 2]| {
        bake_plan(&exprs, fields, |expr| match expr {
            1 => periods[0].map(glam::Vec3::splat),
            3 => periods[1].map(glam::Vec3::splat),
            _ => None,
        })
    };
    // The roughness repeats every quarter meter: 1000 texels a tile.
    let mut fields = [6, 1, 1, 1, 2, 1, 6, 1];
    let tile = plan(&fields, [Some(0.25), None]).unwrap();
    assert_eq!(tile.domain, BakeDomain::Meters);
    assert_eq!(tile.period, 0.25);
    assert_eq!(tile.sizes, [1, 1024, 1]);
    // The colour repeats every half meter: a tile of half a meter holds
    // both, at 2000 texels.
    fields[0] = 4;
    let both = plan(&fields, [Some(0.25), Some(0.5)]).unwrap();
    assert_eq!(both.period, 0.5);
    assert_eq!(both.sizes, [2048, 2048, 1]);
    assert_eq!(plan(&fields, [Some(0.25), Some(0.3)]), None);
    assert_eq!(plan(&fields, [Some(0.25), None]), None);
    // The meters themselves never repeat.
    fields[0] = 0;
    assert_eq!(plan(&fields, [Some(0.25), None]), None);
    // Nor are meters and surface UV baked together.
    fields[0] = 5;
    assert_eq!(plan(&fields, [Some(0.25), None]), None);
    // Of the surface UV alone, the bake covers the patch once.
    fields[4] = 5;
    let uv = plan(&fields, [None, None]).unwrap();
    assert_eq!((uv.domain, uv.period), (BakeDomain::SurfaceUv, 1.0));
}

/// Every baked material of the same settings shares one shader whatever
/// it was made of, which reads its three images.
#[test]
fn baked_materials_share_a_shader() {
    let settings = MaterialSettings::default();
    let baked = baked_material(&settings, BakeDomain::SurfaceUv);
    assert_eq!(baked.textures.len(), 3);
    assert!(baked.constants.is_empty());
    assert_eq!(baked, *default_baked_material());
    validate(&baked.wgsl).unwrap();
    let masked = MaterialSettings {
        alpha_mode: AlphaMode::Mask,
        ..settings
    };
    assert_ne!(
        baked_material(&masked, BakeDomain::SurfaceUv).structure,
        baked.structure
    );
}

/// The host gives a baked material its images in the order it reads them.
#[test]
fn a_baked_material_reads_its_images_in_their_order() {
    let baked = baked_material(&MaterialSettings::default(), BakeDomain::SurfaceUv);
    let names = baked_textures();
    let order: Vec<_> = baked
        .textures
        .iter()
        .map(|texture| BakeImage::ALL[names.iter().position(|name| name == texture).unwrap()])
        .collect();
    assert_eq!(order, BAKED_ORDER);
}
