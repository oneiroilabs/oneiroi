//! Every node and type an application knows, generic nodes which are made
//! for each type they are used with, and how types are drawn.

use std::collections::HashMap;

use crate::{
    material::ShaderOp,
    node::{Cardinality, NodeDef, PortDecl},
    types::{DataType, PortDefault, Trait, TypeInfo},
};

/// What a port of a [`GenericNode`] accepts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PortType {
    /// Exactly this data type.
    Exact(TypeInfo),
    /// Any data type which implements the trait.
    Trait(Trait),
}

#[derive(Debug, Clone, Copy)]
pub struct GenericPort {
    pub name: &'static str,
    pub ty: PortType,
    /// Only meaningful for inputs with an exact type.
    pub default: PortDefault,
    /// Every variant has the same. Where the groups of an output come
    /// from can differ between the variants.
    pub cardinality: Cardinality,
    /// See [`PortDecl::choices`]. Every variant has the same.
    pub choices: &'static [&'static str],
}

impl GenericPort {
    pub const fn exact<T: DataType>(name: &'static str) -> Self {
        Self {
            name,
            ty: PortType::Exact(T::INFO),
            default: PortDefault::EMPTY,
            cardinality: Cardinality::Many,
            choices: &[],
        }
    }

    /// A port of exactly the type `ty`, which is only known by its
    /// [`TypeInfo`].
    pub const fn exact_info(name: &'static str, ty: TypeInfo) -> Self {
        Self {
            name,
            ty: PortType::Exact(ty),
            default: PortDefault::EMPTY,
            cardinality: Cardinality::Many,
            choices: &[],
        }
    }

    pub const fn implementing(name: &'static str, tr: Trait) -> Self {
        Self {
            name,
            ty: PortType::Trait(tr),
            default: PortDefault::EMPTY,
            cardinality: Cardinality::Many,
            choices: &[],
        }
    }

    /// See [`PortDecl::with_default`]. A port of a trait takes a default
    /// of any type: what it has while nothing is linked to it, as a value
    /// of that type, which picks the variant for it.
    pub const fn with_default<T: DataType>(mut self, values: &'static [T]) -> Self {
        self.default = PortDefault::of(values);
        if let PortType::Exact(ty) = &self.ty {
            assert!(
                self.default.fits(ty),
                "a default must be of the type of its port"
            );
        }
        self
    }

    /// See [`PortDecl::required`]. A port of a trait without a default
    /// is always required, as only a link tells its type.
    pub const fn required(mut self) -> Self {
        self.default = PortDefault::NONE;
        self
    }

    /// Whether lowering fails while nothing is linked to the input.
    pub const fn is_required(&self) -> bool {
        self.default.is_none() || (matches!(self.ty, PortType::Trait(_)) && self.default.is_empty())
    }

    pub const fn one(mut self) -> Self {
        self.cardinality = Cardinality::One;
        self
    }

    pub const fn grouped(mut self) -> Self {
        self.cardinality = Cardinality::Grouped;
        self
    }

    /// See [`PortDecl::choices`].
    pub const fn choices(mut self, choices: &'static [&'static str]) -> Self {
        self.cardinality = Cardinality::One;
        self.choices = choices;
        if self.default.is_empty() {
            self.default = PortDefault::of::<u32>(&[0]);
        }
        self
    }

    /// The port of a variant which has `ty` for the trait. It only has the
    /// default if that is of its type.
    const fn variant(&self, ty: TypeInfo) -> PortDecl {
        let mut port = PortDecl::of(self.name, ty);
        if self.default.fits(&ty) {
            port.default = self.default;
        }
        port.cardinality = self.cardinality;
        port.choices = self.choices;
        port
    }
}

/// A node as its author sees it: some of its ports take a [`Trait`]
/// instead of one data type.
///
/// It has no kernels of its own. Behind it stands one ordinary [`NodeDef`]
/// per combination of data types it supports, and lowering a graph picks
/// the one that fits what is connected. Nothing is decided at runtime.
#[derive(Debug)]
pub struct GenericNode {
    pub id: &'static str,
    pub inputs: &'static [GenericPort],
    pub outputs: &'static [GenericPort],
}

impl GenericNode {
    /// The `N` inputs of the variant which has `types` for the ports which
    /// take a trait, one for each of them in turn. Everything else about
    /// them is only said here.
    pub const fn inputs_of<const N: usize>(&self, types: &[TypeInfo]) -> [PortDecl; N] {
        assert!(self.inputs.len() == N, "a variant has as many inputs");
        let mut ports = [PortDecl::new::<u32>(""); N];
        let (mut index, mut next) = (0, 0);
        while index < N {
            let port = &self.inputs[index];
            let ty = match port.ty {
                PortType::Exact(ty) => ty,
                PortType::Trait(_) => {
                    next += 1;
                    types[next - 1]
                }
            };
            ports[index] = port.variant(ty);
            index += 1;
        }
        assert!(next == types.len(), "a type for every port of a trait");
        ports
    }
}

/// How the elements of a [`Drawable`] type turn into something visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    /// Every element is a patch of a surface: a point for every `uv` in
    /// the unit square.
    Surface,
    /// Every element is a piece of a line: a point for every `u` in `0..=1`.
    Line,
}

/// How finely the patches of a shape have to be drawn, whichever of them it is
/// and wherever it is, see [`Drawable::detail`]. The worst of all patches, so
/// that all of them can get the same steps without looking at any. Every pair is
/// along and across a patch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatchDetail {
    /// How far a patch is off with a single step that way, for how its lines
    /// bend: with `n` steps it is an `n * n`th of that.
    pub bend: [f32; 2],
    /// How far it is off with a single step both ways for how it is twisted:
    /// with `n` by `m` steps an `n * m`th of that. A flat patch is not, however it
    /// is twisted within its plane.
    pub twist: f32,
    /// How far what is laid along it is off for that, like an image: that is bent
    /// within the plane of a flat patch as well, like of the fans of a cap.
    pub laid_twist: f32,
    /// How long the longest of its lines is.
    pub longest_line: [f32; 2],
    /// The fewest steps which leave anything of every patch: more than one where
    /// it goes around something, or from one point to another.
    pub least: [u32; 2],
    /// Whether some patch has an edge which runs along it where another one has
    /// it running across. Without a gap between them only with the same steps
    /// both ways.
    pub crossed: bool,
    /// Whether the normals point to where the triangles of a patch go around the
    /// other way than its grid does. `None` where the patches do not agree.
    pub mirrored: Option<bool>,
}

impl PatchDetail {
    /// What it is with a material on it, which `reads_coordinates` along the surface or
    /// not, see [`reads_coordinates`](crate::material::reads_coordinates).
    pub fn drawn_with(self, reads_coordinates: bool) -> Self {
        Self {
            twist: match reads_coordinates {
                true => self.laid_twist,
                false => self.twist,
            },
            ..self
        }
    }

    /// How far off everything is with a single step both ways. `None` if there
    /// would be nothing left of some patch.
    pub fn single_step(&self) -> Option<SingleStep> {
        (self.least == [1, 1]).then(|| SingleStep {
            error: self.bend[0].max(self.bend[1]).max(self.twist),
            longest_line: self.longest_line[0].max(self.longest_line[1]),
        })
    }

    /// What holds for the patches of both.
    pub fn and(&self, other: &Self) -> Self {
        let worst = |a: [f32; 2], b: [f32; 2]| [a[0].max(b[0]), a[1].max(b[1])];
        Self {
            bend: worst(self.bend, other.bend),
            twist: self.twist.max(other.twist),
            laid_twist: self.laid_twist.max(other.laid_twist),
            longest_line: worst(self.longest_line, other.longest_line),
            least: [
                self.least[0].max(other.least[0]),
                self.least[1].max(other.least[1]),
            ],
            crossed: self.crossed || other.crossed,
            mirrored: self.mirrored.filter(|_| self.mirrored == other.mirrored),
        }
    }
}

/// How many points of a shape stand for all of it, see [`ShapeQuad::points`].
pub const QUAD_POINTS: usize = 16;

/// How many directions there are each way in [`ShapeQuad::seen`].
pub const QUAD_VIEWS: usize = 9;

/// How many vectors [`ShapeQuad::seen`] is.
const QUAD_SEEN: usize = (QUAD_VIEWS * QUAD_VIEWS).div_ceil(4);

/// A shape as a single quad, which stands for a reference to a few pixels: `quad.wgsl` of
/// the shaders reads it as it is. Its length is the one of the shape, its width what
/// it takes to cover as much, and its colour the one of a point of the shape, another
/// one for each reference.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ShapeQuad {
    /// The middle of the shape, and half its length.
    pub center: [f32; 4],
    /// The way it is longest, and how much of its area each of `points` stands for.
    pub axis: [f32; 4],
    /// The way it is widest across `axis`, as long as the shape reaches there. Then how
    /// far it may be in front of the plane of the point it is seen by: not at all if it is
    /// flat, and further the closer it is to being as thick as wide.
    pub across: [f32; 4],
    /// The way across both, as long as the shape reaches there: `w` is not used.
    pub through: [f32; 4],
    /// Points spread evenly over its area: the bits of the normal, then the number of
    /// the patch in the upper half, and `u` and `v` on it in 256ths.
    pub points: [[u32; 4]; QUAD_POINTS],
    /// Where each of `points` is, and how far its plane is from `center`, the way its normal
    /// points.
    pub positions: [[f32; 4]; QUAD_POINTS],
    /// What is seen of it from [`QUAD_VIEWS`] by as many directions, a word for each,
    /// see [`Self::seen_from`].
    pub seen: [[u32; 4]; QUAD_SEEN],
}

impl ShapeQuad {
    /// [`Self::seen`] of what [`Self::seen_from`] says for each direction.
    pub fn pack(seen: &[(u16, f32); QUAD_VIEWS * QUAD_VIEWS]) -> [[u32; 4]; QUAD_SEEN] {
        let mut packed = [[0; 4]; QUAD_SEEN];
        for (node, (points, part)) in seen.iter().enumerate() {
            let part = (part * f32::from(u16::MAX)).round() as u32;
            packed[node / 4][node % 4] = u32::from(*points) | part << 16;
        }
        packed
    }

    /// How thick the shape is against its length: 1 for a ball or a cube, 0 for a sheet.
    pub fn thickness(&self) -> f32 {
        let [across, through] =
            [self.across, self.through].map(|[x, y, z, _]| glam::Vec3::new(x, y, z).length());
        across.min(through) / self.center[3]
    }

    /// From direction `node`: which of the points are not behind another part of the
    /// shape, a bit for each. Then how much of the area which faces there is not.
    pub fn seen_from(&self, node: usize) -> (u16, f32) {
        let seen = self.seen[node / 4][node % 4];
        (seen as u16, (seen >> 16) as f32 / f32::from(u16::MAX))
    }
}

/// How patches look with a single step both ways, see
/// [`PatchDetail::single_step`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SingleStep {
    /// How far one is off at most: 0 where all are flat.
    pub error: f32,
    /// How long the longest of the lines is along which the detail of a
    /// patch is found.
    pub longest_line: f32,
}

/// A data type a backend can draw as it is, without a mesh of it.
///
/// `wgsl` holds the functions which say where the points of an element
/// are. For a [`Topology::Surface`] that is a type `SurfaceRow` of what
/// all points at one `u` share (a struct or an alias),
/// `fn surface_row(shape: Type, u: f32) -> SurfaceRow` and
/// `fn surface_at(shape: Type, row: SurfaceRow, uv: vec2<f32>) -> SurfacePoint`,
/// which only gets rows of the same `u` as `uv`. For a
/// [`Topology::Line`] it is `fn line_point(shape: Type, u: f32) -> vec3<f32>`.
/// See `draw` of oneiroi-shaders.
#[derive(Debug, Clone, Copy)]
pub struct Drawable {
    pub ty: TypeInfo,
    pub topology: Topology,
    pub wgsl: &'static str,
    /// Center and radius of a sphere around all of `words`, which are
    /// elements of the type. `None` if there is nothing to be around.
    pub bounds: fn(words: &[u32]) -> Option<(glam::Vec3, f32)>,
    /// How finely the patches in `words` have to be drawn, found the way
    /// `draw_lod` of oneiroi-shaders finds it for a single one. `None`
    /// where there is nothing to find.
    pub detail: fn(words: &[u32]) -> Option<PatchDetail>,
    /// How a reference to all of `words` is drawn where it is a few pixels large. `None`
    /// where it has to be drawn as it is.
    pub quad: fn(words: &[u32]) -> Option<ShapeQuad>,
    /// Whether a patch of a surface may be drawn as several, as many as
    /// it looks like it needs where it is drawn: one far away, more up
    /// close. Its WGSL then has
    /// `fn surface_split_from(shape: Type) -> Type`, the patch whose size
    /// on screen says into how many it is cut: patches which share an edge
    /// have to return the same one, so that they are cut alike along it.
    /// See `draw_lod` of oneiroi-shaders.
    pub split: bool,
    /// Whether its WGSL has `fn surface_meters(shape: Type, uv: vec2<f32>)
    /// -> vec2<f32>`: where on the surface a point is, in meters along it,
    /// for images laid on in meters. Without, it is the surface UV.
    pub meters: bool,
    /// For references to a shape on points spread over another, which a view
    /// makes for itself where it draws them: the types it needs for that.
    /// `ty` is then the type of the points with their references, whose
    /// prototype is the shape, and the rest of this is how to draw the
    /// shape.
    pub scatter: Option<ScatterTypes>,
    /// Whether references are of many values at once, each in places of its own, see
    /// [`Drawable::placed`].
    pub placed: bool,
}

impl Drawable {
    /// What is drawn in the end: for scattered points the references to the
    /// shape a view makes of them, else itself.
    pub fn drawn(&self) -> Drawable {
        match self.scatter {
            Some(types) => Drawable {
                ty: types.references,
                scatter: None,
                ..*self
            },
            None => *self,
        }
    }

    /// The same references, but of many values at once, each in places of its own a
    /// host has for it: like the entities of a game. A value is the prototype
    /// itself, or references to it. Never registered: whoever draws asks for it.
    pub fn placed(&self) -> Drawable {
        Drawable {
            placed: true,
            ..*self
        }
    }
}

/// What [`Drawable::scatter`] says: the type of the shape the points are
/// spread over, whose drawable says how to evaluate it, and the type of
/// references to the shape put on them, which are drawn like any.
#[derive(Debug, Clone, Copy)]
pub struct ScatterTypes {
    pub source: TypeInfo,
    pub references: TypeInfo,
}

#[derive(Clone)]
struct Generic {
    node: &'static GenericNode,
    variants: Vec<&'static NodeDef>,
}

/// All nodes known to an application, by id.
#[derive(Clone, Default)]
pub struct NodeRegistry {
    nodes: HashMap<&'static str, &'static NodeDef>,
    generics: HashMap<&'static str, Generic>,
    /// The data types of the ports of all nodes, by name.
    types: HashMap<&'static str, TypeInfo>,
    /// The data types which implement a trait, by the name of the trait.
    /// Lowering asks for every link, so they are not looked for each time.
    implementors: HashMap<&'static str, Vec<TypeInfo>>,
    /// By the name of the data type.
    drawables: HashMap<&'static str, Drawable>,
    /// What the variants of material nodes which work per pixel are to
    /// lowering, by the id of the variant.
    shaders: HashMap<&'static str, ShaderOp>,
    /// Nodes which are never placed by hand, by id.
    hidden: std::collections::HashSet<&'static str>,
    /// What turns a value into one of another type where only that one is
    /// taken, in the order they were added. See [`NodeRegistry::add_conversion`].
    conversions: Vec<&'static GenericNode>,
    /// See [`NodeRegistry::with_places`].
    places: bool,
}

impl NodeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// One for whoever can draw references which are kept as places of blocks, see
    /// [`ReferenceTotal::places`](crate::types::ReferenceTotal::places). Without, every reference has a
    /// row of its own, however many there are.
    pub fn with_places() -> Self {
        Self {
            places: true,
            ..Self::default()
        }
    }

    /// Whether nodes may keep references as places of blocks. Asked while they are
    /// registered.
    pub fn has_places(&self) -> bool {
        self.places
    }

    /// Panics when a different node is already registered under the same id.
    pub fn register(&mut self, node: &'static NodeDef) {
        for port in node.inputs.iter().filter(|port| !port.choices.is_empty()) {
            assert!(
                port.ty == u32::INFO && port.cardinality == Cardinality::One,
                "`{}` of `{}` has choices, so it has to be a single `u32`",
                port.name,
                node.id
            );
        }
        if let Some(existing) = self.nodes.insert(node.id, node) {
            assert!(
                std::ptr::eq(existing, node),
                "two nodes share the id `{}`",
                node.id
            );
        }
        for port in node.inputs.iter().chain(node.outputs) {
            self.types.entry(port.ty.name).or_insert(port.ty);
        }
    }

    /// Registers `node` as the variant of `generic` for the data types of
    /// its ports. Those types implement the traits of the ports from now on.
    ///
    /// Panics when the ports of the two do not line up.
    pub fn register_variant(&mut self, generic: &'static GenericNode, node: &'static NodeDef) {
        let lines_up = |generic: &[GenericPort], node: &[PortDecl]| {
            generic.len() == node.len()
                && generic.iter().zip(node).all(|(generic, port)| {
                    generic.name == port.name
                        && generic.cardinality == port.cardinality
                        && generic.choices == port.choices
                        && match generic.ty {
                            PortType::Exact(ty) => ty == port.ty,
                            PortType::Trait(_) => true,
                        }
                })
        };
        assert!(
            lines_up(generic.inputs, node.inputs) && lines_up(generic.outputs, node.outputs),
            "`{}` is not a variant of `{}`",
            node.id,
            generic.id
        );

        self.register(node);
        let inputs = generic.inputs.iter().zip(node.inputs);
        for (port, variant) in inputs.chain(generic.outputs.iter().zip(node.outputs)) {
            if let PortType::Trait(tr) = port.ty {
                let types = self.implementors.entry(tr.name).or_default();
                if !types.contains(&variant.ty) {
                    types.push(variant.ty);
                }
            }
        }
        let entry = self.generics.entry(generic.id).or_insert(Generic {
            node: generic,
            variants: Vec::new(),
        });
        assert!(
            std::ptr::eq(entry.node, generic),
            "two generic nodes share the id `{}`",
            generic.id
        );
        if !entry
            .variants
            .iter()
            .any(|known| std::ptr::eq(*known, node))
        {
            entry.variants.push(node);
        }
    }

    /// Registers `node`, a node which works per pixel, as `op`: lowering
    /// puts it into the shader of a material instead of running it, so its
    /// kernels are never called. A variant of a generic node is registered
    /// as one with [`NodeRegistry::register_variant`] too.
    pub fn register_shader(&mut self, node: &'static NodeDef, op: ShaderOp) {
        self.register(node);
        self.shaders.insert(node.id, op);
    }

    /// What `node` is to a material, if it is a variant which works per
    /// pixel.
    pub fn shader(&self, node: &NodeDef) -> Option<ShaderOp> {
        self.shaders.get(node.id).copied()
    }

    /// The variant of `generic` whose inputs are of the types `inputs`.
    pub fn resolve(&self, generic: &GenericNode, inputs: &[TypeInfo]) -> Option<&'static NodeDef> {
        self.variants(generic)
            .iter()
            .find(|node| {
                node.inputs.len() == inputs.len()
                    && node
                        .inputs
                        .iter()
                        .zip(inputs)
                        .all(|(port, ty)| port.ty == *ty)
            })
            .copied()
    }

    /// Lets `conversion` turn values into others implicitly: a value
    /// linked to a port which does not take it goes through the variant of
    /// `conversion` whose input is its type and whose output the port takes.
    /// Realizing references is one, making a curve of a circle another.
    ///
    /// Panics unless `conversion` has a single input and a single output.
    pub fn add_conversion(&mut self, conversion: &'static GenericNode) {
        assert!(
            conversion.inputs.len() == 1 && conversion.outputs.len() == 1,
            "`{}` takes one value and makes one, or it is no conversion",
            conversion.id
        );
        if !self
            .conversions
            .iter()
            .any(|known| std::ptr::eq(*known, conversion))
        {
            self.conversions.push(conversion);
        }
    }

    /// The conversion of values of `from` into a type `takes` says yes to,
    /// the first one there is, and that type.
    pub fn conversion(
        &self,
        from: &TypeInfo,
        takes: impl Fn(&TypeInfo) -> bool,
    ) -> Option<(&'static GenericNode, TypeInfo)> {
        self.conversions.iter().find_map(|conversion| {
            self.variants(conversion)
                .iter()
                .find(|node| node.inputs[0].ty == *from && takes(&node.outputs[0].ty))
                .map(|node| (*conversion, node.outputs[0].ty))
        })
    }

    /// Whether values of `ty` can be turned into anything else.
    pub fn converts(&self, ty: &TypeInfo) -> bool {
        self.conversion(ty, |_| true).is_some()
    }

    /// The data type called `name`, if any port of a registered node has
    /// it.
    pub fn type_named(&self, name: &str) -> Option<TypeInfo> {
        self.types.get(name).copied()
    }

    /// Says how values of a data type can be drawn.
    pub fn register_drawable(&mut self, drawable: Drawable) {
        self.drawables.insert(drawable.ty.name, drawable);
    }

    /// Every data type which can be drawn as it is.
    pub fn drawables(&self) -> impl Iterator<Item = &Drawable> {
        self.drawables.values()
    }

    /// How values of `ty` can be drawn, if they can.
    pub fn drawable(&self, ty: &TypeInfo) -> Option<&Drawable> {
        self.drawables
            .get(ty.name)
            .filter(|drawable| drawable.ty == *ty)
    }

    pub fn get(&self, id: &str) -> Option<&'static NodeDef> {
        self.nodes.get(id).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static NodeDef> {
        self.nodes.values().copied()
    }

    pub fn generic(&self, id: &str) -> Option<&'static GenericNode> {
        self.generics.get(id).map(|generic| generic.node)
    }

    pub fn generics(&self) -> impl Iterator<Item = &'static GenericNode> {
        self.generics.values().map(|generic| generic.node)
    }

    /// Keeps the node or generic node with this id out of the
    /// [palette](NodeRegistry::palette). It can still be used, by lowering
    /// or by a host which inserts it where it is needed, and it is still
    /// found by its id when a file names it.
    pub fn hide(&mut self, id: &'static str) {
        self.hidden.insert(id);
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden.contains(id)
    }

    /// The ids of everything an artist places by hand, sorted: the generic
    /// nodes, and the nodes which are no variant of one, unless hidden.
    pub fn palette(&self) -> Vec<&'static str> {
        let variants: std::collections::HashSet<_> = self
            .generics
            .values()
            .flat_map(|generic| generic.variants.iter().map(|node| node.id))
            .collect();
        let generics = self.generics.keys().copied();
        let plain = self
            .nodes
            .keys()
            .copied()
            .filter(|id| !variants.contains(id));
        let mut ids: Vec<_> = generics
            .chain(plain)
            .filter(|id| !self.is_hidden(id))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Every registered variant of a generic node.
    pub fn variants(&self, generic: &GenericNode) -> &[&'static NodeDef] {
        self.generics
            .get(generic.id)
            .map_or(&[], |generic| generic.variants.as_slice())
    }

    /// Every data type that implements `tr`, in the order they came.
    pub fn implementors(&self, tr: Trait) -> &[TypeInfo] {
        self.implementors.get(tr.name).map_or(&[], Vec::as_slice)
    }

    pub fn implements(&self, ty: &TypeInfo, tr: Trait) -> bool {
        self.implementors(tr).contains(ty)
    }
}
