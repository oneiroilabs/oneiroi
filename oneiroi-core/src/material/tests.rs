use super::*;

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
        },
        Expr::Call {
            name: "length_of",
            library: &[LENGTH, SCALE],
            args: [2].into(),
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
