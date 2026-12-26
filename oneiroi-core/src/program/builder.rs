//! Building a program by hand, node by node, the way lowering a graph does,
//! with every link checked as it is made.

use std::{
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use crate::{
    material::{BakePlan, MaterialDecl, MaterialSettings, TextureDecl, ValueKind},
    node::{Cardinality, GenericNode, Groups, Items, NodeDef, NodeRegistry, PortType},
    program::{
        Op, OpKind, OutputDecl, ParamDecl, Program, ProgramId, ProgramSet, Prototype, SlotDecl,
        SlotId, SlotSource, groups_param, prototype_param, total_param,
    },
    store::ContentKey,
    types::{DataType, TypeInfo},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    Arity {
        target: String,
        expected: usize,
        found: usize,
    },
    Type {
        target: String,
        port: String,
        expected: &'static str,
        found: &'static str,
    },
    /// A port takes a trait and the connected data type does not implement it.
    Trait {
        target: String,
        port: String,
        expected: &'static str,
        found: &'static str,
    },
    /// Every port is fine on its own, but there is no variant of the
    /// generic node for these data types together.
    Unresolved { target: String },
    /// A call for each element has to be given something to take the
    /// elements of.
    Element { target: String },
    /// A port takes a single element and is given a list.
    Cardinality { target: String, port: String },
    /// A program which gives or takes references is called for each element.
    References { target: String },
    /// A join is given nothing to join.
    JoinNothing,
    /// A join is given parts of different types. `part` counts from 0.
    JoinTypes {
        input: usize,
        expected: &'static str,
        found: &'static str,
    },
    /// A join is given references, whose shapes it can not join yet.
    JoinReferences,
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arity {
                target,
                expected,
                found,
            } => write!(f, "`{target}` takes {expected} inputs but got {found}"),
            Self::Type {
                target,
                port,
                expected,
                found,
            } => write!(
                f,
                "`{target}.{port}` expects `{expected}` but got `{found}`"
            ),
            Self::Trait {
                target,
                port,
                expected,
                found,
            } => write!(
                f,
                "`{target}.{port}` expects a `{expected}` but `{found}` is none"
            ),
            Self::Unresolved { target } => {
                write!(f, "`{target}` has no variant for these inputs")
            }
            Self::Element { target } => {
                write!(f, "`{target}` is called for each element of nothing")
            }
            Self::Cardinality { target, port } => {
                write!(
                    f,
                    "`{target}.{port}` takes a single value but is given a list"
                )
            }
            Self::References { target } => {
                write!(
                    f,
                    "`{target}` gives or takes instances and can not run for each element"
                )
            }
            Self::JoinNothing => write!(f, "a join needs at least one part"),
            Self::JoinTypes {
                input,
                expected,
                found,
            } => write!(
                f,
                "part {} of a join is a `{found}`, but the parts before it are `{expected}`",
                input + 1
            ),
            Self::JoinReferences => write!(f, "a join can not join instances yet"),
        }
    }
}

impl std::error::Error for BuildError {}

/// Assembles a [`Program`] one operation at a time.
///
/// Lowering an authored graph means walking it in dependency order and
/// calling [`ProgramBuilder::node`] or [`ProgramBuilder::call`] per node.
pub struct ProgramBuilder {
    name: String,
    slots: Vec<SlotDecl>,
    params: Vec<ParamDecl>,
    ops: Vec<Op>,
    outputs: Vec<OutputDecl>,
    /// With the slots of their constants, which become hidden outputs.
    materials: Vec<(MaterialDecl, Vec<SlotId>)>,
    hasher: DefaultHasher,
}

impl ProgramBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            slots: Vec::new(),
            params: Vec::new(),
            ops: Vec::new(),
            outputs: Vec::new(),
            materials: Vec::new(),
            hasher: DefaultHasher::new(),
        }
    }

    fn push_slot(&mut self, ty: TypeInfo, source: SlotSource) -> SlotId {
        let cardinality = match &source {
            SlotSource::Const { words, .. } if words.len() == ty.words as usize => Cardinality::One,
            _ => Cardinality::Many,
        };
        self.slots.push(SlotDecl {
            ty,
            source,
            cardinality,
            groups: None,
            prototype: None,
            total: None,
        });
        SlotId(self.slots.len() as u32 - 1)
    }

    /// How many things `slot` holds, see [`Cardinality::items`].
    pub fn items(&self, slot: SlotId) -> Items {
        let slot = self.slot(slot);
        slot.cardinality.items(&slot.ty)
    }

    fn slot_mut(&mut self, slot: SlotId) -> &mut SlotDecl {
        &mut self.slots[slot.0 as usize]
    }

    /// Offsets which say: a single group of everything.
    fn no_groups(&mut self) -> SlotId {
        self.constant_words(u32::INFO, &[])
    }

    /// A value every instance can set. This is what an exposed property or
    /// an input socket of the graph lowers to.
    pub fn param<T: DataType>(&mut self, name: impl Into<String>, default: &[T]) -> SlotId {
        self.param_words(name, T::INFO, bytemuck::cast_slice(default))
    }

    /// [`ProgramBuilder::param`] for a type which is only known by its
    /// [`TypeInfo`]. `default` has to be whole elements of it.
    pub fn param_words(
        &mut self,
        name: impl Into<String>,
        ty: TypeInfo,
        default: &[u32],
    ) -> SlotId {
        let name = name.into();
        let slot = self.push_slot(ty, SlotSource::Param(self.params.len() as u32));
        ("param", ty.name, default).hash(&mut self.hasher);
        self.params.push(ParamDecl {
            name: name.clone(),
            slot,
            default: default.into(),
            hidden: false,
        });
        // References come with their shape, in hidden parameters of its own.
        if let Some(prototype) = ty.prototype {
            let shape = prototype_param(&name);
            let elements = self.param_words(shape.clone(), *prototype, &[]);
            self.params.last_mut().unwrap().hidden = true;
            let groups = self.param_words(groups_param(&shape), u32::INFO, &[]);
            self.params.last_mut().unwrap().hidden = true;
            let total = self.param_words(total_param(&name), u32::INFO, &[0]);
            self.params.last_mut().unwrap().hidden = true;
            let decl = self.slot_mut(slot);
            decl.prototype = Some(Prototype { elements, groups });
            decl.total = Some(total);
        }
        slot
    }

    /// A parameter of a single element.
    pub fn param_one_of<T: DataType>(&mut self, name: impl Into<String>, default: T) -> SlotId {
        self.param_one(
            name,
            T::INFO,
            bytemuck::cast_slice(std::slice::from_ref(&default)),
        )
    }

    /// [`ProgramBuilder::param_words`] for a parameter of a single element.
    pub fn param_one(&mut self, name: impl Into<String>, ty: TypeInfo, default: &[u32]) -> SlotId {
        let slot = self.param_words(name, ty, default);
        self.slot_mut(slot).cardinality = Cardinality::One;
        ("one", slot).hash(&mut self.hasher);
        slot
    }

    /// [`ProgramBuilder::param_words`] for a parameter which keeps the
    /// groups of what is passed for it, in a hidden parameter of its own.
    pub fn param_grouped(
        &mut self,
        name: impl Into<String>,
        ty: TypeInfo,
        default: &[u32],
    ) -> SlotId {
        let name = name.into();
        let slot = self.param_words(name.clone(), ty, default);
        let groups = self.param_words(groups_param(&name), u32::INFO, &[]);
        self.params.last_mut().unwrap().hidden = true;
        let decl = self.slot_mut(slot);
        decl.cardinality = Cardinality::Grouped;
        decl.groups = Some(groups);
        ("grouped", slot).hash(&mut self.hasher);
        slot
    }

    /// A value which is the same for every instance. This is what a
    /// property that is not exposed lowers to.
    pub fn constant<T: DataType>(&mut self, value: &[T]) -> SlotId {
        self.constant_words(T::INFO, bytemuck::cast_slice(value))
    }

    /// [`ProgramBuilder::constant`] for a type which is only known by its
    /// [`TypeInfo`]. `words` has to be whole elements of it.
    pub fn constant_words(&mut self, ty: TypeInfo, words: &[u32]) -> SlotId {
        let key = ContentKey::of_data(&ty, words);
        ("const", key).hash(&mut self.hasher);
        self.push_slot(
            ty,
            SlotSource::Const {
                words: words.into(),
                key,
            },
        )
    }

    pub fn node(
        &mut self,
        node: &'static NodeDef,
        inputs: &[SlotId],
    ) -> Result<Vec<SlotId>, BuildError> {
        if inputs.len() != node.inputs.len() {
            return Err(BuildError::Arity {
                target: node.id.into(),
                expected: node.inputs.len(),
                found: inputs.len(),
            });
        }
        for (port, slot) in node.inputs.iter().zip(inputs) {
            self.check(node.id, port.name, port.ty, *slot)?;
            if !self.items(*slot).fits(port.cardinality.items(&port.ty)) {
                return Err(BuildError::Cardinality {
                    target: node.id.into(),
                    port: port.name.into(),
                });
            }
        }

        // The offsets of every grouped input go along, behind the others,
        // and then the shapes of references.
        let mut all = inputs.to_vec();
        for index in node.hidden_inputs() {
            let groups = match self.slot(inputs[index]).groups {
                Some(groups) => groups,
                None => self.no_groups(),
            };
            all.push(groups);
        }
        for index in node.prototype_inputs() {
            let prototype = self.prototype_of(inputs[index]);
            let total = self.total_of(inputs[index]);
            all.extend([prototype.elements, prototype.groups, total]);
        }

        ("node", node.id, node.version, &all).hash(&mut self.hasher);
        let types = node
            .outputs
            .iter()
            .map(|port| port.ty)
            .chain(node.hidden_outputs().map(|_| u32::INFO))
            .chain(node.total_outputs().map(|_| u32::INFO))
            .collect();
        let slots = self.push_op(OpKind::Node(node), all.clone(), types);

        let visible = node.outputs.len();
        let mut own = slots[visible..].iter();
        let mut totals = slots[visible + node.hidden_outputs().count()..].iter();
        for (port, slot) in node.outputs.iter().zip(&slots) {
            let groups = match (port.cardinality, port.groups) {
                (Cardinality::Grouped, Groups::Own) => own.next().copied(),
                (Cardinality::Grouped, Groups::Like(input)) => self.slot(inputs[input]).groups,
                _ => None,
            };
            let prototype = port.prototype.map(|input| self.shape_of(inputs[input]));
            let total = port.ty.prototype.and_then(|_| totals.next().copied());
            // A single thing in is a single thing out.
            let single = port.follows != 0
                && port
                    .followed()
                    .all(|input| self.items(inputs[input]) == Items::One);
            let decl = self.slot_mut(*slot);
            decl.cardinality = match (port.cardinality, groups) {
                _ if single => Cardinality::One,
                (Cardinality::Grouped, None) => Cardinality::Many,
                (cardinality, _) => cardinality,
            };
            decl.groups = groups;
            decl.prototype = prototype;
            decl.total = total;
        }
        Ok(slots[..visible].to_vec())
    }

    /// The shape of references in `slot`, or an empty one if nothing says
    /// what it is.
    fn prototype_of(&mut self, slot: SlotId) -> Prototype {
        if let Some(prototype) = self.slot(slot).prototype {
            return prototype;
        }
        let ty = self
            .slot(slot)
            .ty
            .prototype
            .expect("only references have a shape");
        let elements = self.constant_words(*ty, &[]);
        let groups = self.no_groups();
        Prototype { elements, groups }
    }

    /// The total of references in `slot`, or none at all if nothing says.
    fn total_of(&mut self, slot: SlotId) -> SlotId {
        match self.slot(slot).total {
            Some(total) => total,
            None => self.constant::<u32>(&[0]),
        }
    }

    /// The shape `slot` is or refers to: its own if it is references, else
    /// the value itself with its groups.
    fn shape_of(&mut self, slot: SlotId) -> Prototype {
        if self.slot(slot).ty.prototype.is_some() {
            return self.prototype_of(slot);
        }
        let groups = match self.slot(slot).groups {
            Some(groups) => groups,
            None => self.no_groups(),
        };
        Prototype {
            elements: slot,
            groups,
        }
    }

    /// Adds the variant of `generic` which fits the data types of `inputs`.
    pub fn generic(
        &mut self,
        registry: &NodeRegistry,
        generic: &GenericNode,
        inputs: &[SlotId],
    ) -> Result<Vec<SlotId>, BuildError> {
        if inputs.len() != generic.inputs.len() {
            return Err(BuildError::Arity {
                target: generic.id.into(),
                expected: generic.inputs.len(),
                found: inputs.len(),
            });
        }
        for (port, slot) in generic.inputs.iter().zip(inputs) {
            match port.ty {
                PortType::Exact(ty) => self.check(generic.id, port.name, ty, *slot)?,
                PortType::Trait(tr) => {
                    let found = self.slots[slot.0 as usize].ty;
                    if !registry.implements(&found, tr) {
                        return Err(BuildError::Trait {
                            target: generic.id.into(),
                            port: port.name.into(),
                            expected: tr.name,
                            found: found.name,
                        });
                    }
                }
            }
        }

        let types: Vec<TypeInfo> = inputs.iter().map(|slot| self.slot_type(*slot)).collect();
        match registry.resolve(generic, &types) {
            Some(node) => self.node(node, inputs),
            None => Err(BuildError::Unresolved {
                target: generic.id.into(),
            }),
        }
    }

    /// Calls `callee`, with an argument for every parameter which is not
    /// hidden. An argument which is `None` uses the default of the
    /// parameter it stands for.
    pub fn call(
        &mut self,
        programs: &ProgramSet,
        callee: ProgramId,
        args: &[Option<SlotId>],
    ) -> Result<Vec<SlotId>, BuildError> {
        let (inputs, types) = self.arguments(programs, callee, args)?;
        let program = programs.get(callee);
        ("call", program.hash, &inputs).hash(&mut self.hasher);
        let slots = self.push_op(OpKind::Call(callee), inputs, types);
        Ok(self.call_outputs(program, &slots, false))
    }

    /// The inputs of a call, hidden parameters included, and the types of
    /// its outputs: the outputs of the callee, and then the offsets of
    /// every grouped one of them.
    fn arguments(
        &mut self,
        programs: &ProgramSet,
        callee: ProgramId,
        args: &[Option<SlotId>],
    ) -> Result<(Vec<SlotId>, Vec<TypeInfo>), BuildError> {
        let program = programs.get(callee);
        let visible = program.visible_params().count();
        if args.len() != visible {
            return Err(BuildError::Arity {
                target: program.name.clone(),
                expected: visible,
                found: args.len(),
            });
        }

        let mut given = args.iter();
        let mut inputs = vec![None; program.params.len()];
        for (index, param) in program.params.iter().enumerate() {
            if param.hidden {
                continue;
            }
            let ty = program.slot(param.slot).ty;
            let arg = given.next().copied().flatten();
            let slot = match arg {
                Some(slot) => {
                    self.check(&program.name, &param.name, ty, slot)?;
                    if !self.items(slot).fits(program.items(param.slot)) {
                        return Err(BuildError::Cardinality {
                            target: program.name.clone(),
                            port: param.name.clone(),
                        });
                    }
                    slot
                }
                None => self.constant_words(ty, &param.default),
            };
            inputs[index] = Some(slot);
            if let Some(hidden) = program.groups_of_param(index) {
                let groups = match self.slot(slot).groups {
                    Some(groups) => groups,
                    None => self.no_groups(),
                };
                inputs[hidden] = Some(groups);
            }
            if let Some((elements, groups)) = program.prototype_of_param(index) {
                let prototype = self.prototype_of(slot);
                inputs[elements] = Some(prototype.elements);
                inputs[groups] = Some(prototype.groups);
            }
            if let Some(total) = program.total_of_param(index) {
                inputs[total] = Some(self.total_of(slot));
            }
        }
        let inputs = inputs
            .into_iter()
            .map(|slot| slot.expect("every hidden parameter belongs to one"))
            .collect();

        let types = program
            .outputs
            .iter()
            .map(|output| program.slot(output.slot).ty)
            .chain(
                program
                    .outputs
                    .iter()
                    .filter(|output| program.slot(output.slot).groups.is_some())
                    .map(|_| u32::INFO),
            )
            .chain(program.outputs.iter().flat_map(|output| {
                let prototype = program.slot(output.slot).ty.prototype;
                prototype
                    .map(|ty| [*ty, u32::INFO, u32::INFO])
                    .into_iter()
                    .flatten()
            }))
            .collect();
        Ok((inputs, types))
    }

    /// Hands the groups of the outputs of a call to the slots they are in,
    /// and returns the slots which are not offsets. Every output of a call
    /// for each element is grouped, one group per call.
    fn call_outputs(&mut self, program: &Program, slots: &[SlotId], each: bool) -> Vec<SlotId> {
        let visible = program.outputs.len();
        let mut hidden = slots[visible..].iter();
        for (output, slot) in program.outputs.iter().zip(slots) {
            let grouped = each || program.slot(output.slot).groups.is_some();
            let groups = grouped.then(|| *hidden.next().unwrap());
            let cardinality = program.slot(output.slot).cardinality;
            let decl = self.slot_mut(*slot);
            decl.groups = groups;
            decl.cardinality = match groups {
                // One shape can come with the offsets of its one group.
                Some(_) if each || cardinality != Cardinality::One => Cardinality::Grouped,
                _ => cardinality,
            };
        }
        // The shapes of references come back behind all offsets.
        for (output, slot) in program.outputs.iter().zip(slots) {
            if program.slot(output.slot).ty.prototype.is_some() {
                let elements = *hidden.next().unwrap();
                let groups = *hidden.next().unwrap();
                let total = *hidden.next().unwrap();
                let decl = self.slot_mut(*slot);
                decl.prototype = Some(Prototype { elements, groups });
                decl.total = Some(total);
            }
        }
        slots[..visible].to_vec()
    }

    /// Calls `callee` once for every element of the argument at `element`,
    /// or once for every group if it is grouped, see [`OpKind::ForEach`].
    /// The other arguments are the same for every call. An argument which
    /// is `None` uses the default of the parameter it stands for.
    ///
    /// Every output is grouped: one group for what each call gave.
    pub fn for_each(
        &mut self,
        programs: &ProgramSet,
        callee: ProgramId,
        args: &[Option<SlotId>],
        element: usize,
        max: u32,
    ) -> Result<Vec<SlotId>, BuildError> {
        let program = programs.get(callee);
        let Some(source) = args.get(element).copied().flatten() else {
            return Err(BuildError::Element {
                target: program.name.clone(),
            });
        };
        // What every run gives is put one after the other, which references
        // can not be: each run could refer to a shape of its own.
        let instances = |slot: SlotId| program.slot(slot).ty.prototype.is_some();
        if program.outputs.iter().any(|output| instances(output.slot))
            || self.slot(source).ty.prototype.is_some()
        {
            return Err(BuildError::References {
                target: program.name.clone(),
            });
        }
        let param = program
            .params
            .iter()
            .enumerate()
            .filter(|(_, param)| !param.hidden)
            .nth(element)
            .map(|(index, _)| index)
            .unwrap();

        // Only the element goes in, so a single one can be passed for a
        // parameter which takes a single one.
        let cardinality = self.slot(source).cardinality;
        self.slot_mut(source).cardinality = Cardinality::One;
        let arguments = self.arguments(programs, callee, args);
        self.slot_mut(source).cardinality = cardinality;
        let (mut inputs, mut types) = arguments?;

        // Behind the arguments: what the elements are taken in groups of.
        let groups = match self.slot(source).groups {
            Some(groups) => groups,
            None => self.no_groups(),
        };
        inputs.push(groups);
        // Every output is grouped, so it has offsets whether the callee's
        // was grouped or not.
        types.truncate(program.outputs.len());
        types.extend(program.outputs.iter().map(|_| u32::INFO));

        ("for_each", program.hash, &inputs, param, max).hash(&mut self.hasher);
        let kind = OpKind::ForEach {
            callee,
            element: param as u32,
            max,
        };
        let slots = self.push_op(kind, inputs, types);
        Ok(self.call_outputs(program, &slots, true))
    }

    /// Puts `inputs` one after the other as one value, see [`OpKind::Join`].
    /// All inputs have to be of one type.
    ///
    /// The value is grouped where its items need groups: for a type made of
    /// parts, like the segments of a curve, each input which is not grouped
    /// is one thing, and for any type a grouped input brings its groups. It
    /// is a plain list otherwise, so that the result is what a single node
    /// would have made, and nothing after it can tell.
    pub fn join(&mut self, inputs: &[SlotId]) -> Result<SlotId, BuildError> {
        self.join_inputs(inputs, false).map(|(joined, _)| joined)
    }

    /// [`ProgramBuilder::join`], and the element every input starts at and
    /// how many there are in all, a `u32` each: see [`OpKind::Join`].
    pub fn join_starts(&mut self, inputs: &[SlotId]) -> Result<(SlotId, SlotId), BuildError> {
        self.join_inputs(inputs, true)
            .map(|(joined, starts)| (joined, starts.expect("asked for")))
    }

    fn join_inputs(
        &mut self,
        inputs: &[SlotId],
        starts: bool,
    ) -> Result<(SlotId, Option<SlotId>), BuildError> {
        let first = *inputs.first().ok_or(BuildError::JoinNothing)?;
        let ty = self.slot_type(first);
        if ty.prototype.is_some() {
            return Err(BuildError::JoinReferences);
        }
        if let Some((input, found)) = inputs
            .iter()
            .map(|input| self.slot_type(*input))
            .enumerate()
            .find(|(_, found)| *found != ty)
        {
            return Err(BuildError::JoinTypes {
                input,
                expected: ty.name,
                found: found.name,
            });
        }

        let grouped = ty.composite
            || inputs
                .iter()
                .any(|input| self.slot(*input).groups.is_some());
        let mut all = inputs.to_vec();
        if grouped {
            for input in inputs {
                let groups = match self.slot(*input).groups {
                    Some(groups) => groups,
                    None => self.no_groups(),
                };
                all.push(groups);
            }
        }
        ("join", grouped, starts, &all).hash(&mut self.hasher);
        let mut types = match grouped {
            true => vec![ty, u32::INFO],
            false => vec![ty],
        };
        if starts {
            types.push(u32::INFO);
        }
        let slots = self.push_op(OpKind::Join { grouped, starts }, all, types);
        let decl = self.slot_mut(slots[0]);
        decl.cardinality = match grouped {
            true => Cardinality::Grouped,
            false => Cardinality::Many,
        };
        decl.groups = grouped.then(|| slots[1]);
        let starts = starts.then(|| slots[slots.len() - 1]);
        if let Some(starts) = starts {
            self.slot_mut(starts).cardinality = Cardinality::Many;
        }
        Ok((slots[0], starts))
    }

    /// The elements which `inputs` of a join have in `value`, by the
    /// `starts` of [`ProgramBuilder::join_starts`]: see [`OpKind::Slice`].
    pub fn slice(&mut self, value: SlotId, starts: SlotId, inputs: Range<u32>) -> SlotId {
        let ty = self.slot_type(value);
        let (first, end) = (inputs.start, inputs.end);
        ("slice", first, end, value, starts).hash(&mut self.hasher);
        let kind = OpKind::Slice { first, end };
        let slot = self.push_op(kind, vec![value, starts], vec![ty])[0];
        self.slot_mut(slot).cardinality = Cardinality::Many;
        slot
    }

    fn check(
        &self,
        target: &str,
        port: &str,
        expected: TypeInfo,
        slot: SlotId,
    ) -> Result<(), BuildError> {
        let found = self.slots[slot.0 as usize].ty;
        if found == expected {
            Ok(())
        } else {
            Err(BuildError::Type {
                target: target.into(),
                port: port.into(),
                expected: expected.name,
                found: found.name,
            })
        }
    }

    fn push_op(
        &mut self,
        kind: OpKind,
        inputs: Vec<SlotId>,
        outputs: Vec<TypeInfo>,
    ) -> Vec<SlotId> {
        let op = self.ops.len() as u32;
        let outputs: Vec<_> = outputs
            .into_iter()
            .enumerate()
            .map(|(output, ty)| {
                self.push_slot(
                    ty,
                    SlotSource::Op {
                        op,
                        output: output as u32,
                    },
                )
            })
            .collect();
        self.ops.push(Op {
            kind,
            inputs: inputs.into(),
            outputs: outputs.clone().into(),
        });
        outputs
    }

    /// Whether `slot` is worked out of a shape or a part of one, like a place
    /// on a curve. The device may have made it, so the CPU would have to wait
    /// for it. What a parameter is given is not known here.
    pub fn is_measured(&self, slot: SlotId) -> bool {
        let mut open = vec![slot];
        let mut seen = std::collections::HashSet::new();
        while let Some(slot) = open.pop() {
            if !seen.insert(slot) {
                continue;
            }
            let decl = self.slot(slot);
            if matches!(decl.ty.layout, crate::types::Layout::Struct(_)) {
                return true;
            }
            if let SlotSource::Op { op, .. } = decl.source {
                open.extend(self.ops[op as usize].inputs.iter());
            }
        }
        false
    }

    pub fn slot_type(&self, slot: SlotId) -> TypeInfo {
        self.slots[slot.0 as usize].ty
    }

    pub fn slot(&self, slot: SlotId) -> &SlotDecl {
        &self.slots[slot.0 as usize]
    }

    pub fn output(&mut self, name: impl Into<String>, slot: SlotId) {
        ("output", slot).hash(&mut self.hasher);
        self.outputs.push(OutputDecl {
            name: name.into(),
            slot,
            material: None,
            hidden: false,
        });
    }

    /// Makes `slot` an output drawn with `material`, a material of
    /// [`ProgramBuilder::material`].
    pub fn output_drawn_with(&mut self, name: impl Into<String>, slot: SlotId, material: u32) {
        ("output", slot, material).hash(&mut self.hasher);
        assert!((material as usize) < self.materials.len());
        self.outputs.push(OutputDecl {
            name: name.into(),
            slot,
            material: Some(material),
            hidden: false,
        });
    }

    /// Adds a material outputs can be drawn with, whose shader reads the
    /// values of `values`, single values of a [kind](ValueKind)
    /// each, and the images `textures`. The values become hidden
    /// outputs, behind all others.
    pub fn material(
        &mut self,
        wgsl: Arc<str>,
        structure: u64,
        settings: MaterialSettings,
        values: &[SlotId],
        textures: &[TextureDecl],
    ) -> u32 {
        ("material", structure, values, textures).hash(&mut self.hasher);
        debug_assert!(
            values
                .iter()
                .all(|slot| ValueKind::of(&self.slot_type(*slot)).is_some())
        );
        self.materials.push((
            MaterialDecl {
                wgsl,
                structure,
                settings,
                values: Box::new([]),
                textures: textures.into(),
                bake: None,
            },
            values.to_vec(),
        ));
        self.materials.len() as u32 - 1
    }

    /// Says that `material` can be baked, see
    /// [`bake_plan`](crate::material::bake_plan).
    pub fn bake(&mut self, material: u32, plan: BakePlan) {
        ("bake", material, plan).hash(&mut self.hasher);
        self.materials[material as usize].0.bake = Some(plan);
    }

    pub fn finish(mut self) -> Program {
        let mut materials = Vec::with_capacity(self.materials.len());
        for (index, (mut material, values)) in
            std::mem::take(&mut self.materials).into_iter().enumerate()
        {
            material.values = values
                .into_iter()
                .enumerate()
                .map(|(value, slot)| {
                    self.outputs.push(OutputDecl {
                        name: format!("#material{index}.{value}"),
                        slot,
                        material: None,
                        hidden: true,
                    });
                    self.outputs.len() as u32 - 1
                })
                .collect();
            materials.push(material);
        }
        Program {
            name: self.name,
            hash: self.hasher.finish(),
            slots: self.slots.into(),
            params: self.params.into(),
            ops: self.ops.into(),
            outputs: self.outputs.into(),
            materials: materials.into(),
            call_outputs: Box::default(),
            param_ops: Box::default(),
        }
        .indexed()
    }
}
