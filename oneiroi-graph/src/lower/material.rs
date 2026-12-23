//! Lowering what has to do with materials: nodes which work per pixel
//! become expressions instead of operations, Material Output writes the
//! shader of a material, and Set Material binds one to shapes, which
//! adds nothing to the program. See [`oneiroi_core::material`].

use std::sync::Arc;

use glam::Vec3;

use oneiroi_core::{
    cost::Prices,
    material::{
        AlphaMode, BakePlan, Baking, ColorSpace, ConstantKind, Expr, Faces, Fineness, Lighting,
        MATERIAL, MAX_MATERIAL_TEXTURES, MaterialDecl, MaterialSettings, OutputInput,
        STANDARD_INPUTS, STANDARD_WGSL, SURFACE_FIELDS, Shaded, ShadedInput, ShaderOp,
        TRIPLANAR_WGSL, TextureDecl, TextureFilter, TextureInput, TextureWrap, TriplanarInput,
        bake_plan, cheap, generate, sampler,
    },
    node::{GenericNode, Items, NodeDef, PortDecl},
    program::{BuildError, Program, ProgramId, SlotId, SlotSource},
    types::TypeInfo,
};

use super::{Arg, LowerErrorKind, Lowerer};

/// An index into [`Lowerer::materials`].
pub(super) type MaterialId = usize;

/// A material, with the slots of its constants.
pub(super) struct Lowered {
    wgsl: Arc<str>,
    structure: u64,
    settings: MaterialSettings,
    /// The values the shader reads, by the index it reads them at.
    constants: Vec<SlotId>,
    /// The images it reads, see
    /// [`Generated::textures`](oneiroi_core::material::Generated::textures).
    textures: Box<[TextureDecl]>,
    bake: Option<BakePlan>,
}

/// What went wrong, and at which input if at one.
pub(super) type Failed = (Option<String>, LowerErrorKind);

/// `error` of the builder, at the input it names if it names one.
fn built(error: BuildError) -> Failed {
    let port = match &error {
        BuildError::Type { port, .. }
        | BuildError::Trait { port, .. }
        | BuildError::Cardinality { port, .. } => Some(port.clone()),
        _ => None,
    };
    (port, LowerErrorKind::Build(error))
}

/// The shape a value is of: its own type, or for instances the type of
/// the shape they refer to. A material set on a shape stays with
/// everything of the same shape made of it.
fn shape(ty: &TypeInfo) -> &'static str {
    ty.prototype.map_or(ty.name, |prototype| prototype.name)
}

impl Lowerer<'_> {
    pub(super) fn arg_type(&self, arg: Arg) -> TypeInfo {
        match arg {
            Arg::Slot(slot, _) | Arg::Slices(slot, _) => self.builder.slot_type(slot),
            Arg::Shaded(_, shaded) => shaded.info(),
            Arg::Material(_) => MATERIAL,
        }
    }

    /// Whether `arg` is what an input which takes a value per pixel gets
    /// while nothing is linked to it: an empty slot of that type, which no
    /// value ever has, as those are never stored.
    fn unlinked(&self, arg: Arg) -> bool {
        arg.slot()
            .is_some_and(|slot| Shaded::of(&self.builder.slot_type(slot)).is_some())
    }

    /// Whether `arg` is a single value which is the same for every pixel
    /// where a value per pixel of its type is taken.
    fn liftable(&self, arg: Arg) -> bool {
        match arg {
            Arg::Slot(slot, None) => {
                Shaded::lifted(&self.builder.slot_type(slot)).is_some()
                    && self.builder.items(slot) == Items::One
            }
            Arg::Slot(_, Some(_)) | Arg::Slices(..) | Arg::Shaded(..) | Arg::Material(_) => false,
        }
    }

    /// `material` if a value made of one of type `from` is still of the
    /// same shape, like instances of it or the shape copied out of them.
    pub(super) fn kept(
        &self,
        material: Option<MaterialId>,
        from: &TypeInfo,
        made: &SlotId,
    ) -> Option<MaterialId> {
        material.filter(|_| shape(from) == shape(&self.builder.slot_type(*made)))
    }

    /// The material `made` keeps of the first of `args` of its shape
    /// which has one.
    fn inherited(&self, args: impl IntoIterator<Item = Arg>, made: SlotId) -> Option<MaterialId> {
        args.into_iter().find_map(|arg| match arg {
            Arg::Slot(slot, material) => self.kept(material, &self.builder.slot_type(slot), &made),
            Arg::Slices(..) | Arg::Shaded(..) | Arg::Material(_) => None,
        })
    }

    /// The variant of `generic` which takes `args`: one of their types,
    /// or else one which takes values per pixel where single values are
    /// given, which are the same for every pixel then.
    pub(super) fn generic(
        &mut self,
        generic: &'static GenericNode,
        args: &[Arg],
    ) -> Result<Vec<Arg>, Failed> {
        let registry = self.context.registry;
        let fits = |node: &NodeDef, lift: bool| {
            node.inputs.len() == args.len()
                && node.inputs.iter().zip(args).all(|(port, arg)| {
                    let ty = self.arg_type(*arg);
                    port.ty == ty
                        || (lift
                            && self.liftable(*arg)
                            && Shaded::of(&port.ty).is_some_and(|shaded| shaded.uniform() == ty))
                })
        };
        let variants = registry.variants(generic);
        let variant = variants.iter().find(|node| fits(node, false)).or_else(|| {
            variants
                .iter()
                .find(|node| registry.shader(node).is_some() && fits(node, true))
        });
        if let Some(node) = variant {
            return self.apply(node, args);
        }

        // Each input takes its type, but no variant takes them together, like copies
        // put on points spread over a shape: one of them may still go
        // through a conversion.
        let types: Vec<TypeInfo> = args.iter().map(|arg| self.arg_type(*arg)).collect();
        for (index, arg) in args.iter().enumerate() {
            let Arg::Slot(slot, material) = *arg else {
                continue;
            };
            let taken = |to: &TypeInfo| {
                let mut types = types.clone();
                types[index] = *to;
                registry.resolve(generic, &types).is_some()
            };
            if let Some((conversion, _)) = registry.conversion(&types[index], taken) {
                let mut args = args.to_vec();
                args[index] = self
                    .converted(conversion, slot, material)
                    .map_err(|kind| (Some(generic.inputs[index].name.into()), kind))?;
                return self.generic(generic, &args);
            }
        }

        // A value per pixel or a material where neither is taken.
        if !variants.iter().any(|node| registry.shader(node).is_some())
            && let Some((port, _)) = generic
                .inputs
                .iter()
                .zip(args)
                .find(|(_, arg)| arg.slot().is_none())
        {
            return Err((Some(port.name.into()), LowerErrorKind::NotStored));
        }
        // A list given with values per pixel: that list is what is wrong.
        if args.iter().any(|arg| matches!(arg, Arg::Shaded(..))) {
            for (port, arg) in generic.inputs.iter().zip(args) {
                if let Arg::Slot(slot, _) = arg
                    && Shaded::lifted(&self.builder.slot_type(*slot)).is_some()
                    && self.builder.items(*slot) != Items::One
                {
                    return Err((Some(port.name.into()), LowerErrorKind::ListPerPixel));
                }
            }
        }
        // Else the builder says best which input does not fit.
        let slots: Option<Vec<SlotId>> = args.iter().map(|arg| arg.slot()).collect();
        match slots {
            Some(slots) => self
                .builder
                .generic(registry, generic, &slots)
                .map_err(built)
                .map(|_| unreachable!("no variant fits, so the builder finds none")),
            None => Err((
                None,
                LowerErrorKind::Build(BuildError::Unresolved {
                    target: generic.id.into(),
                }),
            )),
        }
    }

    /// `node` of `args`: an operation, or for a node which works per pixel
    /// what it is to a material.
    pub(super) fn apply(
        &mut self,
        node: &'static NodeDef,
        args: &[Arg],
    ) -> Result<Vec<Arg>, Failed> {
        if let Some(op) = self.context.registry.shader(node) {
            return self.shader(node, op, args);
        }
        let mut slots = Vec::with_capacity(args.len());
        let mut sliced = None;
        for (index, (port, arg)) in node.inputs.iter().zip(args).enumerate() {
            match arg {
                Arg::Slot(slot, _) => slots.push(*slot),
                Arg::Slices(slot, _) => {
                    sliced = Some(index);
                    slots.push(*slot);
                }
                Arg::Shaded(..) | Arg::Material(_) => {
                    return Err(self.mismatch(node, port, *arg));
                }
            }
        }
        let made = self.builder.node(node, &slots).map_err(built)?;
        if let Some(at) = sliced {
            return Ok(self.kept_slices(node, args, at, &made));
        }
        Ok(made
            .into_iter()
            .map(|slot| Arg::Slot(slot, self.inherited(args.iter().copied(), slot)))
            .collect())
    }

    /// A call of the graph `program`, which runs for each element of
    /// input `each` if it is given. Its outputs are drawn with the
    /// materials it sets, or else keep those of what goes in.
    pub(super) fn call(
        &mut self,
        callee: ProgramId,
        program: &Program,
        args: &[Option<Arg>],
        each: Option<usize>,
    ) -> Result<Vec<Arg>, Failed> {
        let mut slots = Vec::with_capacity(args.len());
        for (param, arg) in program.visible_params().zip(args) {
            match arg {
                None => slots.push(None),
                Some(Arg::Slot(slot, _)) => slots.push(Some(*slot)),
                Some(Arg::Slices(..)) => unreachable!("a graph gets the inputs of a join"),
                Some(Arg::Shaded(..) | Arg::Material(_)) => {
                    return Err((Some(param.name.clone()), LowerErrorKind::NotStored));
                }
            }
        }
        let programs = self.context.programs;
        let outputs = match each {
            Some(element) => {
                self.builder
                    .for_each(programs, callee, &slots, element, crate::MAX_ELEMENTS)
            }
            None => self.builder.call(programs, callee, &slots),
        }
        .map_err(built)?;

        let mut made = Vec::new();
        // Outputs of one material are still drawn with one here.
        let mut imported: Vec<(&MaterialDecl, MaterialId)> = Vec::new();
        for (index, output) in program.outputs.iter().enumerate() {
            if output.hidden {
                continue;
            }
            let slot = outputs[index];
            let material = match program.material(index) {
                Some(_) if each.is_some() => return Err((None, LowerErrorKind::MaterialForEach)),
                Some(material) => {
                    let known = imported
                        .iter()
                        .find(|(known, _)| std::ptr::eq(*known, material))
                        .map(|(_, id)| *id);
                    Some(known.unwrap_or_else(|| {
                        let id = self.imported(material, &outputs);
                        imported.push((material, id));
                        id
                    }))
                }
                None => self.inherited(args.iter().flatten().copied(), slot),
            };
            made.push(Arg::Slot(slot, material));
        }
        Ok(made)
    }

    /// A material of a graph this one calls, with its constants out of
    /// `outputs`, what the call gives.
    fn imported(&mut self, material: &MaterialDecl, outputs: &[SlotId]) -> MaterialId {
        self.materials.push(Lowered {
            wgsl: material.wgsl.clone(),
            structure: material.structure,
            settings: material.settings,
            constants: material
                .constants
                .iter()
                .map(|output| outputs[*output as usize])
                .collect(),
            textures: material.textures.clone(),
            bake: material.bake,
        });
        self.materials.len() - 1
    }

    /// The index of `material` among the materials of the program.
    pub(super) fn program_material(&mut self, material: MaterialId) -> u32 {
        if let Some(index) = self.program_materials.get(&material) {
            return *index;
        }
        let lowered = &self.materials[material];
        let index = self.builder.material(
            lowered.wgsl.clone(),
            lowered.structure,
            lowered.settings,
            &lowered.constants.clone(),
            &lowered.textures.clone(),
        );
        if let Some(plan) = lowered.bake {
            self.builder.bake(index, plan);
        }
        self.program_materials.insert(material, index);
        index
    }

    fn push(&mut self, expr: Expr) -> u32 {
        self.exprs.push(expr);
        self.exprs.len() as u32 - 1
    }

    /// The expression which reads `input`: the same one wherever it is read,
    /// so that how often a graph names an input is no part of the shader.
    fn read_input(&mut self, input: ShadedInput) -> u32 {
        let read = |expr: &Expr| matches!(expr, Expr::Input(other) if *other == input);
        match self.exprs.iter().position(read) {
            Some(index) => index as u32,
            None => self.push(Expr::Input(input)),
        }
    }

    fn mismatch(&self, node: &NodeDef, port: &PortDecl, arg: Arg) -> Failed {
        built(BuildError::Type {
            target: node.id.into(),
            port: port.name.into(),
            expected: port.ty.name,
            found: self.arg_type(arg).name,
        })
    }

    /// What `node`, which works per pixel, makes of `args`.
    fn shader(
        &mut self,
        node: &'static NodeDef,
        op: ShaderOp,
        args: &[Arg],
    ) -> Result<Vec<Arg>, Failed> {
        let per_pixel = |port: &PortDecl| {
            Shaded::of(&port.ty).expect("a node which works per pixel gives values per pixel")
        };
        match op {
            ShaderOp::Input(input) => {
                let expr = self.read_input(input);
                Ok(vec![Arg::Shaded(expr, per_pixel(&node.outputs[0]))])
            }
            ShaderOp::Function {
                name,
                library,
                inputs,
                fineness,
                cost,
            } => {
                let mut call: Vec<u32> =
                    inputs.iter().map(|input| self.read_input(*input)).collect();
                for (port, arg) in node.inputs.iter().zip(args) {
                    call.push(self.expr(node, port, *arg)?);
                }
                let call = self.push(Expr::Call {
                    name,
                    library,
                    args: call.into(),
                    fineness,
                    cost,
                });
                Ok(match node.outputs {
                    [one] => vec![Arg::Shaded(call, per_pixel(one))],
                    several => several
                        .iter()
                        .map(|port| {
                            let field = self.push(Expr::Field {
                                of: call,
                                field: port.name,
                            });
                            Arg::Shaded(field, per_pixel(port))
                        })
                        .collect(),
                })
            }
            ShaderOp::Output => {
                let mut fields = Vec::with_capacity(SURFACE_FIELDS.len());
                for (port, arg) in node.inputs.iter().zip(args).take(SURFACE_FIELDS.len()) {
                    fields.push(self.expr(node, port, *arg)?);
                }
                let choice = |input: OutputInput| {
                    let index = input as usize;
                    self.literal(&node.inputs[index], args[index])
                };
                let settings = MaterialSettings {
                    alpha_mode: AlphaMode::of_choice(choice(OutputInput::AlphaMode)?),
                    faces: Faces::of_choice(choice(OutputInput::Faces)?),
                    lighting: Lighting::of_choice(choice(OutputInput::Lighting)?),
                };
                let baking = Baking::of_choice(choice(OutputInput::Baking)?);
                Ok(vec![Arg::Material(
                    self.material(&fields, settings, baking)?,
                )])
            }
            ShaderOp::Standard => {
                let settings_at = node.inputs.len() - 3;
                let mut call: Vec<u32> = STANDARD_INPUTS
                    .iter()
                    .map(|input| self.read_input(*input))
                    .collect();
                for (port, arg) in node.inputs.iter().zip(args).take(settings_at) {
                    call.push(self.standard_constant(node, port, *arg)?);
                }
                let call = self.push(Expr::Call {
                    name: "standard_material",
                    library: &[STANDARD_WGSL],
                    args: call.into(),
                    fineness: Fineness::unknown,
                    cost: cheap,
                });
                let fields: Vec<u32> = SURFACE_FIELDS
                    .iter()
                    .map(|(field, _)| self.push(Expr::Field { of: call, field }))
                    .collect();
                let choice = |at: usize| self.literal(&node.inputs[at], args[at]);
                let settings = MaterialSettings {
                    alpha_mode: AlphaMode::of_choice(choice(settings_at)?),
                    faces: Faces::of_choice(choice(settings_at + 1)?),
                    lighting: Lighting::of_choice(choice(settings_at + 2)?),
                };
                Ok(vec![Arg::Material(self.material(
                    &fields,
                    settings,
                    Baking::Auto,
                )?)])
            }
            ShaderOp::Texture => {
                let input =
                    |input: TextureInput| (&node.inputs[input as usize], args[input as usize]);
                let (port, arg) = input(TextureInput::Image);
                let path = self.image(port, arg)?;
                let (port, arg) = input(TextureInput::Uv);
                let uv = match self.unlinked(arg) {
                    true => self.read_input(ShadedInput::SurfaceUv),
                    false => self.expr(node, port, arg)?,
                };
                let choice = |input: TextureInput| {
                    let (port, arg) = (&node.inputs[input as usize], args[input as usize]);
                    self.literal(port, arg)
                };
                let wrap = TextureWrap::of_choice(choice(TextureInput::Wrap)?);
                let filter = TextureFilter::of_choice(choice(TextureInput::Filter)?);
                let color = ColorSpace::of_choice(choice(TextureInput::Color)?);
                let sample = self.push(Expr::Texture {
                    texture: TextureDecl { path, color },
                    sampler: sampler(wrap, filter),
                    uv,
                });
                let rgb = self.push(Expr::Field {
                    of: sample,
                    field: "rgb",
                });
                let alpha = self.push(Expr::Field {
                    of: sample,
                    field: "a",
                });
                Ok(vec![
                    Arg::Shaded(rgb, Shaded::Vec3),
                    Arg::Shaded(alpha, Shaded::F32),
                ])
            }
            ShaderOp::Triplanar => {
                let input =
                    |input: TriplanarInput| (&node.inputs[input as usize], args[input as usize]);
                let (port, arg) = input(TriplanarInput::Image);
                let path = self.image(port, arg)?;
                let (port, arg) = input(TriplanarInput::Size);
                let size = self.expr(node, port, arg)?;
                let (port, arg) = input(TriplanarInput::Sharpness);
                let sharpness = self.expr(node, port, arg)?;
                let choice = |input: TriplanarInput| {
                    let (port, arg) = (&node.inputs[input as usize], args[input as usize]);
                    self.literal(port, arg)
                };
                let picked = choice(TriplanarInput::Space)?;
                let filter = TextureFilter::of_choice(choice(TriplanarInput::Filter)?);
                let color = ColorSpace::of_choice(choice(TriplanarInput::Color)?);
                let space = self.push(Expr::Literal(picked));
                let call = |lowerer: &mut Self, name, args: &[u32]| {
                    lowerer.push(Expr::Call {
                        name,
                        library: &[TRIPLANAR_WGSL],
                        args: args.into(),
                        fineness: Fineness::unknown,
                        cost: cheap,
                    })
                };
                let world = self.read_input(ShadedInput::WorldPosition);
                let rest = self.read_input(ShadedInput::RestPosition);
                let position = call(self, "triplanar_space", &[world, rest, space]);
                let world = self.read_input(ShadedInput::Normal);
                let rest = self.read_input(ShadedInput::RestNormal);
                let normal = call(self, "triplanar_space", &[world, rest, space]);
                let texture = TextureDecl { path, color };
                let sampler_index = sampler(TextureWrap::Repeat, filter);
                let mut samples = [0; 3];
                for (sample, name) in
                    samples
                        .iter_mut()
                        .zip(["triplanar_uv_x", "triplanar_uv_y", "triplanar_uv_z"])
                {
                    let uv = call(self, name, &[position, size]);
                    *sample = self.push(Expr::Texture {
                        texture: texture.clone(),
                        sampler: sampler_index,
                        uv,
                    });
                }
                let weights = call(self, "triplanar_weights", &[normal, sharpness]);
                let [x, y, z] = samples;
                let blend = call(self, "triplanar_blend", &[x, y, z, weights]);
                let rgb = self.push(Expr::Field {
                    of: blend,
                    field: "rgb",
                });
                let alpha = self.push(Expr::Field {
                    of: blend,
                    field: "a",
                });
                Ok(vec![
                    Arg::Shaded(rgb, Shaded::Vec3),
                    Arg::Shaded(alpha, Shaded::F32),
                ])
            }
            ShaderOp::Bind => match (args[0], args[1]) {
                (Arg::Slot(shape, _) | Arg::Slices(shape, _), Arg::Material(material)) => {
                    Ok(vec![Arg::Slot(shape, Some(material))])
                }
                (Arg::Slot(..), other) => Err(self.mismatch(node, &node.inputs[1], other)),
                (other, _) => Err(self.mismatch(node, &node.inputs[0], other)),
            },
        }
    }

    /// A material of `fields`, expressions of the [`SURFACE_FIELDS`],
    /// baked as `baking` says where it can be.
    fn material(
        &mut self,
        fields: &[u32],
        settings: MaterialSettings,
        baking: Baking,
    ) -> Result<MaterialId, Failed> {
        let generated = generate(&self.exprs, fields, &settings);
        if generated.textures.len() > MAX_MATERIAL_TEXTURES {
            return Err((None, LowerErrorKind::TooManyImages));
        }
        let constants = generated
            .constants
            .iter()
            .map(|expr| self.constants[expr])
            .collect();
        self.materials.push(Lowered {
            wgsl: generated.wgsl,
            structure: generated.structure,
            settings,
            constants,
            textures: generated.textures.into(),
            bake: match baking {
                Baking::Auto => bake_plan(&self.exprs, fields, |expr| self.known(expr))
                    .filter(|plan| plan.is_worth_it(&Prices::DESKTOP)),
                Baking::Live => None,
                Baking::Bake => {
                    bake_plan(&self.exprs, fields, |expr| self.known(expr)).map(|plan| BakePlan {
                        forced: true,
                        ..plan
                    })
                }
            },
        });
        Ok(self.materials.len() - 1)
    }

    /// The constant `arg` is at input `port` of Standard Material: a single
    /// value, also where it is a choice, so that it never changes the
    /// shader.
    fn standard_constant(
        &mut self,
        node: &NodeDef,
        port: &PortDecl,
        arg: Arg,
    ) -> Result<u32, Failed> {
        match arg {
            Arg::Slot(slot, None)
                if ConstantKind::of(&self.builder.slot_type(slot)).is_some()
                    && self.builder.slot_type(slot) == port.ty =>
            {
                match self.builder.items(slot) {
                    Items::One => Ok(self.constant(slot)),
                    Items::Many | Items::Nested => {
                        Err((Some(port.name.to_string()), LowerErrorKind::ListPerPixel))
                    }
                }
            }
            _ => Err(self.mismatch(node, port, arg)),
        }
    }

    /// The expression `arg` is at input `port` of `node`, which works per
    /// pixel: a value per pixel as it is, a choice as its number, and any
    /// other single value as a constant.
    fn expr(&mut self, node: &NodeDef, port: &PortDecl, arg: Arg) -> Result<u32, Failed> {
        let at = |kind| (Some(port.name.to_string()), kind);
        if let Some(shaded) = Shaded::of(&port.ty) {
            return match arg {
                Arg::Shaded(expr, given) if given == shaded => Ok(expr),
                Arg::Slot(slot, None) if self.builder.slot_type(slot) == shaded.uniform() => {
                    match self.builder.items(slot) {
                        Items::One => Ok(self.constant(slot)),
                        Items::Many | Items::Nested => Err(at(LowerErrorKind::ListPerPixel)),
                    }
                }
                _ => Err(self.mismatch(node, port, arg)),
            };
        }
        if !port.choices.is_empty() {
            let value = self.literal(port, arg)?;
            return Ok(self.push(Expr::Literal(value)));
        }
        match arg {
            Arg::Slot(slot, None)
                if ConstantKind::of(&self.builder.slot_type(slot)).is_some()
                    && self.builder.slot_type(slot) == port.ty =>
            {
                match self.builder.items(slot) {
                    Items::One => Ok(self.constant(slot)),
                    Items::Many | Items::Nested => Err(at(LowerErrorKind::ListPerPixel)),
                }
            }
            _ => Err(self.mismatch(node, port, arg)),
        }
    }

    /// A constant of a material, whose value is in `slot`. Every one is an
    /// expression of its own, so that the shader is the same whatever the
    /// values are.
    fn constant(&mut self, slot: SlotId) -> u32 {
        let kind = ConstantKind::of(&self.builder.slot_type(slot))
            .expect("only single numbers and vectors are constants");
        let expr = self.push(Expr::Constant(kind));
        self.constants.insert(expr, slot);
        expr
    }

    /// The value of the constant expression `expr` where it is baked into
    /// the program, as a vector: a number in `x`.
    fn known(&self, expr: u32) -> Option<Vec3> {
        let slot = *self.constants.get(&expr)?;
        let SlotSource::Const { words, .. } = &self.builder.slot(slot).source else {
            return None;
        };
        let word = |at: usize| words.get(at).map(|word| f32::from_bits(*word));
        match ConstantKind::of(&self.builder.slot_type(slot))? {
            ConstantKind::F32 => Some(Vec3::new(word(0)?, 0.0, 0.0)),
            ConstantKind::Vec3 => Some(Vec3::new(word(0)?, word(1)?, word(2)?)),
            ConstantKind::U32 => Some(Vec3::new(*words.first()? as f32, 0.0, 0.0)),
        }
    }

    /// The path of the image named at `port`: an empty one where none is
    /// named yet, which the host shows as a checker.
    fn image(&self, port: &PortDecl, arg: Arg) -> Result<Arc<str>, Failed> {
        let word = arg
            .slot()
            .and_then(|slot| match &self.builder.slot(slot).source {
                SlotSource::Const { words, .. } => Some(words.first().copied().unwrap_or(0)),
                SlotSource::Param(_) | SlotSource::Op { .. } => None,
            })
            .ok_or_else(|| (Some(port.name.to_string()), LowerErrorKind::LinkedImage))?;
        Ok(self
            .texts
            .get(word as usize)
            .cloned()
            .unwrap_or_else(|| "".into()))
    }

    /// The word an image named `text` is in a program: `0` for none, and
    /// above for each name of the graph, the same for the same name.
    pub(super) fn text(&mut self, text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        if self.texts.is_empty() {
            self.texts.push("".into());
        }
        match self.texts.iter().position(|known| &**known == text) {
            Some(index) => index as u32,
            None => {
                self.texts.push(text.into());
                self.texts.len() as u32 - 1
            }
        }
    }

    /// The number picked at `port`, a choice which is part of a shader.
    fn literal(&self, port: &PortDecl, arg: Arg) -> Result<u32, Failed> {
        let picked = arg
            .slot()
            .and_then(|slot| match &self.builder.slot(slot).source {
                SlotSource::Const { words, .. } => words.first().copied(),
                SlotSource::Param(_) | SlotSource::Op { .. } => None,
            });
        picked.ok_or_else(|| (Some(port.name.to_string()), LowerErrorKind::LinkedChoice))
    }
}
