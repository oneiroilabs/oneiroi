//! Values which look alike, drawn as one wherever they are.

use std::{collections::HashMap, sync::Arc};

use godot::{
    classes::{
        RenderingDevice, RenderingServer, ShaderMaterial, Texture2Drd,
        rendering_device::{DataFormat, TextureUsageBits},
        rendering_server::ShadowCastingSetting,
    },
    prelude::*,
};
use oneiroi::{
    glam::{Affine3A, Mat4, Vec3},
    material::{ColorSpace, Faces, reads_coordinates},
    node::Drawable,
    shaders::{
        BlockArgs, CullArgs, GridChoice, Grids, GridsFor, Groups, LodArgs, LodShader,
        MAX_DETAIL_LEVEL, NO_GRIDS, PIECE_GRIDS, PLACED_VALUE_WORDS, PLACES_ACROSS, Place,
        REFERENCE_CELLS, ReferenceArgs, ScatterArgs, Sight, around_of, eye_of,
        items::{DrawItem, ItemMaterial, JoinedShapes},
        share_of,
    },
    store::ContentKey,
    types::Bounds,
};

use super::{
    ERRORS, ShownId,
    blocks::Blocks,
    grid::Meshes,
    images::Images,
    own_values::OwnValues,
    scatter::{self, ROOMS, Scatter},
    shader,
    surface::{Finds, MOST_PIECES, Room, Surface},
    value::{Spread, Value, aabb, reach},
    words::{self, Words},
};

/// References smaller than this many pixels across are too small to see.
const MIN_PIXELS: f32 = 1.0;

/// References fewer pixels across are thinned out where there are many, as in all hosts.
const THIN_PIXELS: f32 = 6.0;
pub(super) const THIN_REFERENCES: u32 = 1 << 13;

/// How many pixels high a view may be for the grids of whole references to be the best ones.
const MOST_PIXELS: f32 = 4096.0;

/// What a frame is seen by.
pub(super) struct View {
    pub clip_from_world: Mat4,
    pub viewport: [f32; 2],
}

/// What has to be the same of values to be drawn as one, with the same shader first:
/// a group can only become another one of the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Likeness {
    pub shader: ShaderKey,
    scenario: Rid,
    /// The paths of the images it reads.
    images: Vec<Arc<str>>,
    /// The type references are scattered over by the surfaces themselves.
    pub source: Option<&'static str>,
    /// Whether its references are places of a block.
    pub block: bool,
    /// Every place has room for as many references and patches as the largest value has, so
    /// large ones stay among themselves: the next power of two of both.
    room: (u32, u32),
}

/// What a shader is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ShaderKey {
    pub ty: &'static str,
    /// The structure of the material.
    structure: Option<u64>,
    /// A bit for each image of which the colors are only numbers, which Godot wants to
    /// know in the shader.
    linear: u32,
    /// Whether it draws references the view makes itself.
    scattered: bool,
}

impl ShaderKey {
    pub fn of(drawable: &Drawable, material: Option<&ItemMaterial>, scattered: bool) -> Self {
        let textures = material.map_or(&[][..], |material| &material.textures);
        let linear = textures.iter().map(|texture| match texture.color {
            ColorSpace::Srgb => 0,
            ColorSpace::Linear => 1,
        });
        Self {
            ty: drawable.ty.name,
            structure: material.map(|material| material.structure),
            linear: linear.rev().fold(0, |bits, bit| bits << 1 | bit),
            scattered,
        }
    }
}

impl Likeness {
    /// `None` if there is nothing to draw.
    pub fn of(value: &Value, scenario: Rid) -> Option<Self> {
        let (rows, slots) = value.ready.as_ref()?.room();
        let material = value.material.as_ref();
        Some(Self {
            shader: ShaderKey::of(&value.drawable, material, value.item.source.is_some()),
            scenario,
            images: material.map_or(Vec::new(), |material| {
                let textures = material.textures.iter();
                textures.map(|texture| texture.path.clone()).collect()
            }),
            source: value.item.source.map(|source| source.ty.name),
            block: value.ready.as_ref()?.block.is_some(),
            room: (rows.next_power_of_two(), slots.next_power_of_two()),
        })
    }

    /// How many of them one group has at most: there is room for all of their pieces.
    pub fn most(&self) -> usize {
        // The points of each are found for where it is, and so are the places of a block
        // which are seen.
        if self.source.is_some() || self.block {
            return 1;
        }
        let each = u64::from(self.room.0) * u64::from(self.room.1);
        (MOST_PIECES / each).max(1) as usize
    }
}

/// One of the places something is shown at.
#[derive(Clone, Copy)]
pub(super) struct Member<'a> {
    /// What is shown, and which of its values.
    pub shown: (ShownId, usize),
    pub value: &'a Value,
    pub world: Transform3D,
}

/// What of a group the camera sees, see [`DrawGroup::drawn_by_camera`].
pub(super) struct Drawn {
    pub pieces: Rid,
    pub draws: Rid,
    pub places: Rid,
    /// Whether each of them is one of [`DrawGroup::shown`]. Else all are of the only one.
    pub apart: bool,
    /// Of the references the view makes itself.
    pub rows: Option<Rid>,
    pub world: Mat4,
    /// Whether the back is not drawn.
    pub front: bool,
    pub drawable: Drawable,
}

/// A buffer or an image which grows.
#[derive(Default)]
struct Kept {
    rid: Option<Rid>,
    len: u32,
}

pub(super) struct DrawGroup {
    pub likeness: Likeness,
    pub shown: Vec<(ShownId, usize)>,
    split: bool,
    /// Of all its values.
    drawable: Option<Drawable>,
    faces: Faces,
    /// What each of `surfaces` is drawn with.
    materials: [Gd<ShaderMaterial>; 2],
    /// The parameters for its images, and which image each is for.
    images: Vec<(String, usize)>,
    /// The values of its materials, and which of them each place has.
    pub own_values: OwnValues,
    own_of: Vec<u32>,
    /// What the camera sees, and what casts shadows: that is hidden from no side, and
    /// next to what the camera sees it may still cast one into it.
    surfaces: Option<[Surface; 2]>,
    /// Which value is at each place.
    values: Vec<u32>,
    /// A sphere around each value.
    bounds: Vec<Bounds>,
    shapes: JoinedShapes,
    /// The places, then the values and their groups, for the passes. The materials
    /// have the places in an image.
    table: Vec<u32>,
    buffer: Kept,
    image: Kept,
    texture: Gd<Texture2Drd>,
    /// Where Godot has it: a single one moves like any node, so that it has motion
    /// vectors, and several are at the origin.
    world: Transform3D,
    /// The words of the arena it reads, and whether the image has them already.
    ranges: Vec<(u32, u32)>,
    copied: bool,
    /// What the pieces were found for. They stay while it is the same.
    looked: Option<[LodArgs; 2]>,
    /// The elements references are scattered over, and how many are made at most for the
    /// camera and for the shadows.
    scattered: Option<(Spread, [u32; 2])>,
    /// How many references to a block have their patches looked at, by the camera and by the
    /// shadows.
    block: Option<[u32; 2]>,
    /// How many frames references are still made for, until as many are as there is room for.
    settling: u32,
}

impl DrawGroup {
    pub fn new(likeness: Likeness, materials: [Gd<ShaderMaterial>; 2]) -> Self {
        Self {
            likeness,
            shown: Vec::new(),
            split: false,
            drawable: None,
            faces: Faces::Front,
            materials,
            images: Vec::new(),
            own_values: OwnValues::default(),
            own_of: Vec::new(),
            surfaces: None,
            values: Vec::new(),
            bounds: Vec::new(),
            shapes: JoinedShapes::default(),
            table: Vec::new(),
            buffer: Kept::default(),
            image: Kept::default(),
            texture: Texture2Drd::new_gd(),
            world: Transform3D::IDENTITY,
            ranges: Vec::new(),
            copied: false,
            looked: None,
            scattered: None,
            block: None,
            settling: 0,
        }
    }

    /// Has Godot draw another frame if that may show something else without any change:
    /// its editor only does when it knows of one.
    pub fn draw_again(&self) {
        if self.settling > 0 {
            let mut server = RenderingServer::singleton();
            for surface in self.surfaces.iter().flatten() {
                server.instance_set_transform(surface.instance, self.world);
            }
        }
    }

    /// Draws `members`, all of `likeness`, in place of what it drew before.
    pub fn show(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        meshes: &Meshes,
        likeness: Likeness,
        members: &[Member<'_>],
    ) {
        self.shown = members.iter().map(|member| member.shown).collect();
        self.split = members[0].value.drawable.split;
        self.drawable = Some(members[0].value.drawable);
        self.faces = members[0].value.faces;

        // The same value in many places is there once.
        let mut known: HashMap<DrawItemKey, u32> = HashMap::new();
        let mut all = Vec::new();
        self.values.clear();
        for member in members {
            let ready = member.value.ready.as_ref().expect("only what is ready");
            let next = known.len() as u32;
            let at = *known.entry(key_of(&member.value.item)).or_insert(next);
            if at == next {
                all.push(ready);
            }
            self.values.push(at);
        }
        self.bounds = all.iter().map(|ready| ready.bounds).collect();
        self.ranges = all
            .iter()
            .flat_map(|ready| &ready.ranges)
            .copied()
            .collect();
        self.copied = false;
        let ty = members[0].value.drawable.ty;
        let words = ty.prototype.map_or(1, |shape| shape.words);
        // Those which are made have as many rows as there is room for: more for the camera.
        // Never far more than there are points, and the same while a density is dragged.
        let made = all[0].scattered.map(|spread| {
            let summary = &all[0].summary;
            let (groups, slots) = (summary.spheres.len() as u32, summary.slots);
            let points = spread.most.unwrap_or(u64::MAX).min(u64::from(ROOMS[0]));
            let rows = (points as u32 * groups).next_power_of_two();
            ROOMS.map(|room| scatter::rows(room.min(rows), groups, slots, MOST_PIECES as u32))
        });
        self.scattered = all[0].scattered.zip(made);
        let most = made.map(|[camera, _]| camera);
        let shapes = JoinedShapes::new(all.iter().map(|ready| ready.joined(most)), words);

        // Each once, however many have them.
        let mut known: HashMap<&[ContentKey], u32> = HashMap::new();
        let mut starts = Vec::new();
        self.own_of.clear();
        for member in members {
            let material = member.value.material.as_ref();
            let keys = material.map_or(&[][..], |material| &material.values);
            let next = known.len() as u32;
            let at = *known.entry(keys).or_insert(next);
            if at == next {
                let ready = member.value.ready.as_ref().expect("only what is ready");
                starts.extend(&ready.values);
            }
            self.own_of.push(at);
        }
        self.own_values.set(rd, starts);
        for material in &mut self.materials {
            let values = self.own_values.texture().to_variant();
            material.set_shader_parameter(shader::VALUES, &values);
        }
        let material = members[0].value.material.as_ref();
        self.images = material.map_or(Vec::new(), shader::images_of);

        // A grid which bends an image has to be finer.
        let laid = material.is_some_and(|material| reads_coordinates(&material.wgsl));
        let detail = shapes.detail.map(|detail| detail.drawn_with(laid));
        let elements = shapes.groups.iter().map(|[start, end]| end - start);
        let groups = Groups {
            count: shapes.groups.len() as u32,
            elements: elements.sum::<u32>() / words,
            slots: shapes.slots,
        };
        // Shadows have no side, see `shader::of`.
        let one_sided = [self.faces == Faces::Front, false];
        // Smaller ones are drawn larger, or not at all.
        let smallest = THIN_PIXELS / (2.0 * reach(&shapes.spheres)).max(f32::MIN_POSITIVE);
        // Larger ones reach so far beside what is seen that they are looked at, see
        // `visible_list`.
        let radii = shapes.spheres.iter().map(|sphere| sphere[3]);
        let least = radii
            .filter(|radius| *radius >= 0.0)
            .fold(f32::INFINITY, f32::min);
        let choice = GridChoice::Spread {
            smallest,
            largest: 0.75 * MOST_PIXELS / least,
        };
        let grids = [0, 1].map(|at| {
            let wanted = GridsFor {
                error: ERRORS[at],
                most_steps: 1 << MAX_DETAIL_LEVEL,
                most_cells: REFERENCE_CELLS,
                one_sided: one_sided[at],
                choice,
            };
            detail.and_then(|detail| Grids::new(&detail, groups, wanted))
        });

        let places = members.len() as u32;
        let references = places * shapes.rows_each;
        // Some more than there are, so that not every new one needs new buffers.
        let room = places.next_power_of_two();
        let room = |rows: u32| Room {
            scattered: made.is_some(),
            ..Room::new(
                u64::from(room) * u64::from(rows) * u64::from(shapes.slots),
                self.split,
                room * rows,
                shapes.spheres.len().next_power_of_two() as u32,
            )
        };
        let block = all[0].block;
        let looked_at = block.map(|block| {
            let groups = shapes.spheres.len().next_power_of_two() as u32;
            [0, 1].map(|at| {
                let grids = Meshes::grids(grids[at].as_ref());
                Room::of_block(&block, shapes.slots, self.split, groups, grids, at)
            })
        });
        self.block = looked_at.map(|rooms| rooms.map(|(_, looked_at)| looked_at));
        let rooms = match (looked_at, made) {
            (Some(rooms), _) => rooms.map(|(room, _)| room),
            (None, Some(rows)) => rows.map(room),
            (None, None) => [room(shapes.rows_each); 2],
        };
        let rooms = [0, 1].map(|at| Room {
            grids: Meshes::grids(grids[at].as_ref()),
            ..rooms[at]
        });
        let fits = |surfaces: &[Surface; 2]| {
            let mut both = surfaces.iter().zip(&rooms);
            both.all(|(surface, room)| surface.room.fits(room))
        };
        if self.likeness.source != likeness.source
            || self.likeness.scenario != likeness.scenario
            || !self.surfaces.as_ref().is_some_and(fits)
        {
            self.hide(rd);
            let scenario = likeness.scenario;
            let [seen, casts] = rooms;
            let surfaces = [
                (seen, ShadowCastingSetting::OFF),
                (casts, ShadowCastingSetting::SHADOWS_ONLY),
            ];
            let surfaces = surfaces
                .map(|(room, casts)| Surface::new(rd, meshes, room.grown(), scenario, casts));
            for (surface, material) in surfaces.iter().zip(&mut self.materials) {
                material.set_shader_parameter(shader::PIECES, &surface.texture().to_variant());
                if let Some(scatter) = &surface.scatter {
                    material.set_shader_parameter(shader::ROWS, &scatter.texture().to_variant());
                }
                // Those of a block are what each view finds.
                let places = surface.blocks.as_ref().map(Blocks::texture);
                let places = places.unwrap_or(&self.texture).to_variant();
                material.set_shader_parameter(shader::PLACES, &places);
                surface.set_material(material);
            }
            self.surfaces = Some(surfaces);
        }
        self.likeness = likeness;

        // What each view finds of a block is behind the values, and else all places are in
        // front of them.
        let values = (shapes.values.len() * PLACED_VALUE_WORDS + shapes.groups.len() * 2) as u32;
        let (places_offset, values_offset) = match block {
            Some(_) => (values, 0),
            None => (0, places * PLACE_WORDS),
        };
        let step = detail.and_then(|detail| detail.single_step());
        let args = ReferenceArgs {
            grids: [0; _],
            grids_mirrored: 0,
            rows_offset: 0,
            rows: references,
            groups_offset: values_offset + (shapes.values.len() * PLACED_VALUE_WORDS) as u32,
            groups: shapes.spheres.len() as u32,
            elements: 0,
            slots: shapes.slots,
            reach: reach(&shapes.spheres),
            single_step_error: step.map_or(-1.0, |step| step.error),
            longest_line: step.map_or(0.0, |step| step.longest_line),
            numbered: 0,
            places_offset,
            values_offset,
            rows_each: shapes.rows_each,
            full: 0,
            share: share_of(shapes.rows_each),
            quads: 0,
            one_sided: 0,
            settles: all.iter().any(|ready| ready.summary.is_thick()) as u32,
            _padding: 0,
            eye: [0.0; 4],
            middle: [0.0; 4],
        };
        let surfaces = self.surfaces.iter_mut().flatten().enumerate();
        for (at, surface) in surfaces {
            let args = ReferenceArgs {
                rows: match (block, made) {
                    (Some(_), _) => rooms[at].references,
                    (None, Some(made)) => made[at],
                    (None, None) => references,
                },
                ..args
            };
            surface.set_references(rd, args, grids[at], &shapes.spheres);
        }
        self.table.clear();
        self.table.resize(values_offset as usize, 0);
        shapes.write(&mut self.table);
        if let Some(block) = block {
            for (surface, room) in self.surfaces.iter_mut().flatten().zip(&rooms) {
                let (Some(blocks), Some(room)) = (&mut surface.blocks, room.block) else {
                    unreachable!("made for one");
                };
                blocks.show(rd, block, room, &self.table);
            }
        }
        self.shapes = shapes;
        let worlds: Vec<_> = members.iter().map(|member| member.world).collect();
        self.place(rd, &worlds, true);
    }

    /// Puts what it draws where `worlds` say. `anew` if the values are others as well.
    pub fn place(&mut self, rd: &mut Gd<RenderingDevice>, worlds: &[Transform3D], anew: bool) {
        let (own, single) = match worlds {
            [world] => (*world, true),
            _ => (Transform3D::IDENTITY, false),
        };
        if anew || self.world != own {
            self.world = own;
            let mut server = RenderingServer::singleton();
            for surface in self.surfaces.iter().flatten() {
                server.instance_set_transform(surface.instance, own);
            }
        }
        if single && !anew {
            return;
        }
        let mut changed = anew;
        if self.block.is_some() {
            // The table has no place for it, each surface makes its own.
            let bounds = aabb(self.bounds[0]);
            for surface in self.surfaces.iter().flatten() {
                surface.set_bounds(bounds);
            }
            self.looked = None;
            return;
        }
        let mut bounds = Bounds::EMPTY;
        let places = self.table.as_chunks_mut::<{ PLACE_WORDS as usize }>().0;
        for ((world, value), words) in worlds.iter().zip(&self.values).zip(places) {
            let world = match single {
                true => Affine3A::IDENTITY,
                false => affine(*world),
            };
            let place = Place::new(&world, *value);
            bounds = bounds.union(self.bounds[*value as usize].transformed(&world));
            let new: [u32; PLACE_WORDS as usize] = bytemuck::cast(place);
            changed |= *words != new;
            *words = new;
        }
        if !changed {
            return;
        }
        let bounds = aabb(bounds);
        for surface in self.surfaces.iter().flatten() {
            surface.set_bounds(bounds);
        }
        self.looked = None;
        self.upload(rd);
    }

    /// Writes the table to where the passes and the materials read it.
    fn upload(&mut self, rd: &mut Gd<RenderingDevice>) {
        let words = self.table.len() as u32;
        if self.buffer.len < words {
            free(rd, &mut self.buffer);
            let len = words.next_power_of_two();
            self.buffer = Kept {
                rid: Some(rd.storage_buffer_create(len * 4)),
                len,
            };
        }
        let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&self.table));
        let buffer = self.buffer.rid.expect("made before");
        rd.buffer_update(buffer, 0, words * 4, &bytes);

        let places: &[Place] =
            bytemuck::cast_slice(&self.table[..self.values.len() * PLACE_WORDS as usize]);
        let rows = (places.len() as u32).div_ceil(PLACES_ACROSS);
        if self.image.len < rows {
            self.texture.set_texture_rd_rid(Rid::Invalid);
            free(rd, &mut self.image);
            let len = rows.next_power_of_two();
            let usage = TextureUsageBits::CAN_UPDATE_BIT;
            let image = words::texture(rd, DataFormat::R32G32B32A32_SFLOAT, len, usage);
            self.texture.set_texture_rd_rid(image);
            self.image = Kept {
                rid: Some(image),
                len,
            };
            for material in &mut self.materials {
                material.set_shader_parameter(shader::PLACES, &self.texture.to_variant());
            }
        }
        let mut texels = vec![[0f32; 4]; (self.image.len * PLACES_ACROSS * 4) as usize];
        let texels_of = texels.as_chunks_mut::<4>().0.iter_mut();
        for ((texels, place), own) in texels_of.zip(places).zip(&self.own_of) {
            let [x, y, z] = place.world;
            *texels = [x, y, z, [place.growth, *own as f32, 0.0, 0.0]];
        }
        let bytes = PackedByteArray::from(bytemuck::cast_slice::<[f32; 4], u8>(&texels));
        rd.texture_update(self.image.rid.expect("made before"), 0, &bytes);
    }

    /// Reads the images which are there already. Godot has white for the others.
    pub fn set_images(&mut self, images: &Images) {
        for (parameter, at) in &self.images {
            let image = images.get(&self.likeness.images[*at]);
            for material in &mut self.materials {
                let image = image.map_or(Variant::nil(), ToGodot::to_variant);
                material.set_shader_parameter(parameter.as_str(), &image);
            }
        }
    }

    /// What the camera sees of it, to find what is under the mouse. `None` before that is
    /// known.
    pub fn drawn_by_camera(&self) -> Option<Drawn> {
        self.looked.as_ref()?;
        let [seen, _] = self.surfaces.as_ref()?;
        let (pieces, draws) = seen.drawn_pieces();
        Some(Drawn {
            pieces,
            draws,
            places: match &seen.blocks {
                Some(blocks) => blocks.image(),
                None => self.image.rid?,
            },
            apart: seen.blocks.is_none(),
            rows: seen.scatter.as_ref().map(Scatter::image),
            world: Mat4::from(affine(self.world)),
            front: self.faces == Faces::Front,
            drawable: self.drawable?,
        })
    }

    /// Asks for the words it reads to be copied into the image.
    pub fn copy_words(&mut self, words: &mut Words, anew: bool) {
        if self.copied && !anew {
            return;
        }
        self.copied = true;
        words.copy_all(&self.ranges);
    }

    /// Hands every surface whose pieces have to be found to `seen`.
    pub fn look<'a>(
        &'a mut self,
        rd: &mut Gd<RenderingDevice>,
        view: &View,
        finds: [Finds<'a>; 2],
        arena: Rid,
        mut seen: impl FnMut(Seen<'a>),
    ) {
        let Some(surfaces) = &mut self.surfaces else {
            return;
        };
        let shared = self.buffer.rid;
        let table = |surface: &Surface| {
            let own = surface.blocks.as_ref().map(Blocks::table);
            own.or(shared).expect("made with the surface")
        };
        let camera = view.clip_from_world * Mat4::from(affine(self.world));
        let eye = match self.faces == Faces::Front {
            true => eye_of(camera),
            false => [0.0; 4],
        };
        let around = around_of(camera);
        let sights = [Sight::of(camera), Sight::around(around)];
        let views = [(camera, eye, ERRORS[0]), (around, [0.0; 4], ERRORS[1])];
        let mut args = views.map(|(clip, eye, error)| LodArgs {
            view_projection: clip.to_cols_array_2d(),
            light: [0.0; 4],
            color: [0.0; 4],
            eye,
            world: [[0.0; 4]; 3],
            viewport: view.viewport,
            error,
            offset: 0,
            max_detail_level: MAX_DETAIL_LEVEL,
            debug: 0,
            patches: 0,
            capacity: 0,
            split_capacity: 0,
            max_split: match self.split {
                true => LodShader::MAX_SPLIT,
                false => 1,
            },
            slices: 0,
            draw_batches: 1,
            // No camera of Godot does, and it turns what a transform mirrors itself.
            mirrored: 0,
            _padding: [0; 3],
        });
        for (args, surface) in args.iter_mut().zip(surfaces.iter()) {
            let room = &surface.room;
            (args.patches, args.capacity) = (room.patches, room.patches);
            args.split_capacity = room.split;
        }
        let bound = |surface: &Surface| surface.is_bound(arena, table(surface));
        if self.looked != Some(args) || !surfaces.iter().all(bound) {
            self.settling = match self.scattered {
                Some(_) => scatter::SETTLING,
                None => 1,
            };
        }
        if self.settling == 0 {
            return;
        }
        self.settling -= 1;
        self.looked = Some(args);
        let shapes = &self.shapes;
        for (at, (surface, args)) in surfaces.iter_mut().zip(args).enumerate() {
            let grid_scales = surface.grids.map_or(NO_GRIDS, |grids| grids.scales());
            let cull = CullArgs {
                view_projection: args.view_projection,
                grid_scales,
                most_looked_at: u32::MAX,
                finest_list: PIECE_GRIDS,
                viewport: args.viewport,
                // A value on its own is seen however small it is.
                min_pixels: match shapes.rows_each > 1 {
                    true => MIN_PIXELS,
                    false => 0.0,
                },
                rows_offset: 0,
                rows: self.values.len() as u32 * shapes.rows_each,
                slots: shapes.slots,
                vertices: 0,
                thin_pixels: match shapes.rows_each >= THIN_REFERENCES {
                    true => THIN_PIXELS,
                    false => 0.0,
                },
                places_offset: 0,
                values_offset: self.values.len() as u32 * PLACE_WORDS,
                rows_each: shapes.rows_each,
                _padding: [0; 3],
                sight: sights[at],
            };
            surface.look(rd, &args, &cull);
            if let (Some(blocks), Some(looked_at)) = (&surface.blocks, self.block) {
                blocks.look(
                    rd,
                    BlockArgs {
                        view_projection: args.view_projection,
                        sight: sights[at],
                        grid_scales,
                        most_looked_at: match surface.grids {
                            Some(_) => looked_at[at],
                            None => u32::MAX,
                        },
                        finest_list: PIECE_GRIDS,
                        viewport: args.viewport,
                        min_pixels: MIN_PIXELS,
                        thin_pixels: THIN_PIXELS,
                        slots: shapes.slots,
                        ..bytemuck::Zeroable::zeroed()
                    },
                );
            }
            if let (Some(scatter), Some((spread, made))) = (&mut surface.scatter, self.scattered) {
                let (cells_capacity, tiles_capacity) = scatter.lists;
                scatter.look(
                    rd,
                    &ScatterArgs {
                        view_projection: args.view_projection,
                        grid_scales,
                        most_looked_at: u32::MAX,
                        finest_list: PIECE_GRIDS,
                        viewport: args.viewport,
                        fade: scatter::FADE,
                        min_pixels: MIN_PIXELS,
                        sight: sights[at],
                        offset: spread.start,
                        elements: spread.elements,
                        capacity: made[at],
                        groups: shapes.spheres.len() as u32,
                        slots: shapes.slots,
                        vertices: 0,
                        reach: reach(&shapes.spheres),
                        cells_capacity,
                        tiles_capacity,
                        _padding: 0,
                    },
                );
            }
            surface.bind(rd, finds[at], arena, table(surface));
        }
        for (at, surface) in surfaces.iter().enumerate() {
            seen(Seen {
                surface,
                finds: finds[at],
            });
        }
    }

    fn hide(&mut self, rd: &mut Gd<RenderingDevice>) {
        for surface in self.surfaces.iter_mut().flatten() {
            surface.free(rd);
        }
        self.surfaces = None;
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        self.hide(rd);
        self.texture.set_texture_rd_rid(Rid::Invalid);
        self.own_values.free(rd);
        free(rd, &mut self.buffer);
        free(rd, &mut self.image);
    }

    /// What [`Surface::drawn`] says, for the camera and for the shadows.
    #[cfg(feature = "check")]
    pub fn drawn(&self, rd: &mut Gd<RenderingDevice>) -> Vec<Vec<[u32; 2]>> {
        let surfaces = self.surfaces.iter().flatten();
        surfaces.map(|surface| surface.drawn(rd)).collect()
    }
}

/// A surface whose pieces have to be found, and what finds them.
pub(super) struct Seen<'a> {
    pub surface: &'a Surface,
    pub finds: Finds<'a>,
}

const PLACE_WORDS: u32 = oneiroi::shaders::PLACE_WORDS as u32;

/// What says which value an item shows.
type DrawItemKey = (ContentKey, Option<(ContentKey, ContentKey)>);

fn key_of(item: &DrawItem) -> DrawItemKey {
    (item.key, item.shape)
}

fn free(rd: &mut Gd<RenderingDevice>, room: &mut Kept) {
    if let Some(rid) = room.rid.take() {
        rd.free_rid(rid);
    }
    room.len = 0;
}

fn affine(transform: Transform3D) -> Affine3A {
    let basis = transform.basis;
    let axes = [
        basis.col_a(),
        basis.col_b(),
        basis.col_c(),
        transform.origin,
    ];
    let [x, y, z, at] = axes.map(|axis| Vec3::new(axis.x, axis.y, axis.z));
    Affine3A::from_cols(x.into(), y.into(), z.into(), at.into())
}
