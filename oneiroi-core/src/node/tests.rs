use super::*;
use crate::{
    store::Store,
    types::{DataType, PortDefault, Trait},
};

static PICK: NodeDef = NodeDef {
    id: "test.pick",
    version: 0,
    inputs: &[PortDecl::new::<u32>("mode").choices(&["a", "b", "c"])],
    outputs: &[PortDecl::new::<u32>("mode")],
    cpu: |inputs, outputs| outputs.set(0, &[inputs.choice(0) as u32]),
    bounds: None,
    gpu: &[],
};

#[test]
fn a_default_is_the_words_of_its_elements() {
    const END: PortDecl =
        PortDecl::new::<glam::Vec3>("end").with_default(&[glam::Vec3::new(1.0, 2.0, 3.0)]);
    let words: Vec<u32> = [1.0f32, 2.0, 3.0].map(f32::to_bits).into();
    assert_eq!(END.default.words(), words);
    assert!(END.default.fits(&glam::Vec3::INFO) && !END.default.fits(&f32::INFO));
    assert!(PortDefault::EMPTY.fits(&f32::INFO));
}

#[test]
fn a_required_input_has_no_default_and_an_optional_one_no_elements() {
    const SPINE: PortDecl = PortDecl::new::<glam::Vec3>("spine").required();
    const SCALE: PortDecl = PortDecl::new::<glam::Vec3>("scale");
    // Both hand no words to whoever wants them, and fit any port, but only
    // one of them has to be linked.
    assert!(SPINE.default.is_none() && !SCALE.default.is_none());
    assert_eq!(
        (SPINE.default.words(), SCALE.default.words()),
        (&[][..], &[][..])
    );
    assert_ne!(SPINE.default, SCALE.default);
    assert!(SPINE.default.fits(&f32::INFO));
    // A default given after makes it optional again.
    const GIVEN: PortDecl = PortDecl::new::<f32>("given")
        .required()
        .with_default(&[1.0f32]);
    assert!(!GIVEN.default.is_none());
    // A port of a trait only gets a type from a link, or from a default,
    // which is a value of one type.
    const SHAPE: crate::types::Trait = crate::types::Trait { name: "test.shape" };
    assert!(GenericPort::implementing("shape", SHAPE).is_required());
    let typed = GenericPort::implementing("shape", SHAPE).with_default(&[2.0f32]);
    assert!(!typed.is_required());
    assert_eq!(typed.default.type_name(), Some("f32"));
    assert_eq!(PortDefault::EMPTY.type_name(), None);
    assert_eq!(PortDefault::NONE.type_name(), None);
    assert!(!GenericPort::exact::<f32>("scale").is_required());
    assert!(GenericPort::exact::<f32>("spine").required().is_required());
}

#[test]
fn a_choice_starts_at_the_first_and_ends_at_the_last() {
    let port = &PICK.inputs[0];
    assert_eq!(
        (port.cardinality, port.default.words()),
        (Cardinality::One, &[0][..])
    );

    let mut store = Store::new();
    for (value, picked) in [(0, 0), (2, 2), (7, 2)] {
        let key = crate::store::ContentKey::of_data(&u32::INFO, &[value]);
        let locations = [store.insert(key, &[value])];
        let inputs = Inputs::new(&store, &PICK, &locations);
        assert_eq!(inputs.choice(0), picked);
    }
    NodeRegistry::new().register(&PICK);
}

#[test]
fn a_conversion_is_found_by_what_it_makes() {
    static TO_U32: GenericNode = GenericNode {
        id: "test.to_u32",
        inputs: &[GenericPort::exact::<f32>("values")],
        outputs: &[GenericPort::exact::<u32>("values")],
    };
    static F32_TO_U32: NodeDef = NodeDef {
        id: "test.to_u32.f32",
        version: 0,
        inputs: &[PortDecl::new::<f32>("values")],
        outputs: &[PortDecl::new::<u32>("values")],
        cpu: |_, _| {},
        bounds: None,
        gpu: &[],
    };
    let mut registry = NodeRegistry::new();
    registry.register_variant(&TO_U32, &F32_TO_U32);
    assert!(!registry.converts(&f32::INFO));
    registry.add_conversion(&TO_U32);
    registry.add_conversion(&TO_U32);

    let (conversion, to) = registry
        .conversion(&f32::INFO, |ty| *ty == u32::INFO)
        .unwrap();
    assert_eq!((conversion.id, to), ("test.to_u32", u32::INFO));
    assert!(
        registry
            .conversion(&f32::INFO, |ty| *ty == f32::INFO)
            .is_none()
    );
    assert!(registry.conversion(&u32::INFO, |_| true).is_none());
}

#[test]
#[should_panic(expected = "has to be a single `u32`")]
fn only_a_single_u32_has_choices() {
    static WRONG: NodeDef = NodeDef {
        id: "test.wrong",
        version: 0,
        inputs: &[PortDecl::new::<f32>("mode").choices(&["a"])],
        outputs: &[],
        cpu: |_, _| {},
        bounds: None,
        gpu: &[],
    };
    NodeRegistry::new().register(&WRONG);
}

#[test]
fn a_version_has_the_ports_of_its_generic_node() {
    const NUMBER: Trait = Trait { name: "number" };
    static NODE: GenericNode = GenericNode {
        id: "test.variants",
        inputs: &[
            GenericPort::implementing("a", NUMBER).with_default(&[1.0f32]),
            GenericPort::exact::<f32>("scale")
                .with_default(&[2.0f32])
                .one(),
            GenericPort::implementing("b", NUMBER).required().grouped(),
            GenericPort::exact::<u32>("mode").choices(&["one", "two"]),
        ],
        outputs: &[],
    };
    let ports = NODE.inputs_of::<4>(&[f32::INFO, u32::INFO]);
    let types: Vec<_> = ports.iter().map(|port| port.ty.name).collect();
    assert_eq!(types, ["f32", "f32", "u32", "u32"]);
    assert_eq!(ports[0].default.words(), [1.0f32.to_bits()]);
    assert_eq!(ports[1].default.words(), [2.0f32.to_bits()]);
    assert_eq!(ports[1].cardinality, Cardinality::One);
    assert!(ports[2].default.is_none());
    assert_eq!(ports[2].cardinality, Cardinality::Grouped);
    assert_eq!(ports[3].choices, ["one", "two"]);

    // The default is a float, so a variant of integers has none.
    let ports = NODE.inputs_of::<4>(&[u32::INFO, u32::INFO]);
    assert!(ports[0].default.is_empty() && !ports[0].default.is_none());
}
