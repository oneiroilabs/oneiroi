//! Versions of generic nodes which are made when a type registers itself.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use oneiroi_core::{
    node::{GenericNode, NodeDef, NodeRegistry, PortType},
    program::{BuildError, ProgramBuilder, SlotId},
};

/// The variant of `generic` for the type called `ty`, made by `make` from
/// its id the first time it is asked for.
///
/// A variant lives as long as the program does, like the nodes which are
/// written out as statics, and there is only ever one per id.
pub(crate) fn variant(
    generic: &GenericNode,
    ty: &str,
    make: impl FnOnce(&'static str) -> NodeDef,
) -> &'static NodeDef {
    variant_with(generic, ty, false, make)
}

/// [`variant`] of a node which works differently with
/// [`places`](NodeRegistry::has_places): one for each.
pub(crate) fn variant_with(
    generic: &GenericNode,
    ty: &str,
    places: bool,
    make: impl FnOnce(&'static str) -> NodeDef,
) -> &'static NodeDef {
    type Variants = HashMap<(String, bool), &'static NodeDef>;
    static VARIANTS: LazyLock<Mutex<Variants>> = LazyLock::new(Mutex::default);

    let id = format!("{}<{ty}>", generic.id);
    let mut variants = VARIANTS.lock().unwrap();
    variants
        .entry((id.clone(), places))
        .or_insert_with(|| Box::leak(Box::new(make(id.leak()))))
}

/// `generic` of `given` and, for every input behind them, its default: what
/// a program written by hand calls, which only cares about the first few.
/// Every input left out has to be of one type, and optional.
pub fn with_defaults(
    builder: &mut ProgramBuilder,
    registry: &NodeRegistry,
    generic: &GenericNode,
    given: &[SlotId],
) -> Result<Vec<SlotId>, BuildError> {
    let mut inputs = given.to_vec();
    for port in generic.inputs.iter().skip(given.len()) {
        let PortType::Exact(ty) = port.ty else {
            panic!(
                "`{}` of `{}` takes a trait, so it has no default",
                port.name, generic.id
            );
        };
        assert!(
            !port.default.is_none(),
            "`{}` of `{}` is required, so it has no default",
            port.name,
            generic.id
        );
        inputs.push(builder.constant_words(ty, port.default.words()));
    }
    builder.generic(registry, generic, &inputs)
}
