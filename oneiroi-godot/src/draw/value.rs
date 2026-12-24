//! A value of a graph which is drawn: where it is, and the surfaces Godot has for it.

use std::sync::Arc;

use godot::{
    classes::{
        ArrayMesh, RenderingDevice, RenderingServer, ShaderMaterial,
        rendering_server::ShadowCastingSetting,
    },
    prelude::*,
};
use oneiroi::{
    glam::{Mat4, Quat, Vec3},
    material::Faces,
    shaders::{
        CopyArgs, CullArgs, LodArgs, LodShader, MAX_LOD_LEVEL, around_of, eye_of,
        items::{DrawItem, ItemMaterial, ShapeSummary},
    },
    store::{ContentKey, Store},
    types::{CopyRow, DataType},
};

use super::{
    ERROR, SHADOW_ERROR, matrix,
    passes::{Passes, Steps},
    shader,
    surface::{Room, Surface},
    words::Words,
};
use crate::device::{GodotExecutor, pipelines::Pass};

/// Copies smaller than this many pixels across are too small to see.
const MIN_PIXELS: f32 = 1.0;

/// Copies fewer pixels across are thinned out where there are many, as in all hosts.
const THIN_PIXELS: f32 = 6.0;
const THIN_COPIES: u32 = 1 << 13;

/// How far something reaches of which only the device knows how large it is.
const UNKNOWN: f32 = 1000.0;

/// What a frame is seen by.
pub(super) struct View {
    pub clip_from_world: Mat4,
    pub viewport: [f32; 2],
}

/// Where in the arena a value is.
struct Place {
    /// Its elements, of its shape if it is copies.
    offset: u32,
    copies: Option<CopyArgs>,
}

pub(super) struct Value {
    item: DrawItem,
    /// The structure of the material and the constants it reads.
    material: Option<(u64, Vec<ContentKey>)>,
    faces: Faces,
    /// What each of `surfaces` is drawn with.
    looks: [Gd<ShaderMaterial>; 2],
    place: Option<Place>,
    /// What the camera sees, and what the sun does: that is hidden from no side, and
    /// next to what the camera sees it may still cast a shadow into it.
    surfaces: Option<[Surface; 2]>,
    /// Center and radius.
    bounds: (Vec3, f32),
    world: Transform3D,
    visible: bool,
    /// The words of the arena it reads, and whether the image has them already.
    ranges: Vec<(u32, u32)>,
    copied: bool,
    /// What the pieces were found for. They stay while it is the same.
    looked: Option<[LodArgs; 2]>,
    holder: Arc<()>,
}

impl Value {
    pub fn new(
        item: &DrawItem,
        material: Option<&ItemMaterial>,
        looks: [Gd<ShaderMaterial>; 2],
    ) -> Self {
        Self {
            item: *item,
            faces: material.map_or(Faces::Front, |material| material.settings.faces),
            material: material.map(|material| (material.structure, material.constants.clone())),
            looks,
            place: None,
            surfaces: None,
            bounds: (Vec3::ZERO, 0.0),
            world: Transform3D::IDENTITY,
            visible: true,
            ranges: Vec::new(),
            copied: false,
            looked: None,
            holder: Arc::new(()),
        }
    }

    pub fn ty(&self) -> &'static str {
        self.item.drawable.ty.name
    }

    /// Whether it shows `item` with `material`, or can by reading other words.
    pub fn fits(&mut self, item: &DrawItem, material: Option<&ItemMaterial>) -> bool {
        let structure = self.material.as_ref().map(|(structure, _)| *structure);
        if self.ty() != item.drawable.ty.name
            || structure != material.map(|material| material.structure)
        {
            return false;
        }
        let constants = material.map(|material| (material.structure, material.constants.clone()));
        if self.item != *item || self.material != constants {
            self.item = *item;
            self.material = constants;
            self.place = None;
        }
        true
    }

    pub fn set_world(&mut self, world: Transform3D, visible: bool) {
        (self.world, self.visible) = (world, visible);
        let mut server = RenderingServer::singleton();
        for surface in self.surfaces.iter().flatten() {
            server.instance_set_transform(surface.instance, world);
            server.instance_set_visible(surface.instance, visible);
        }
    }

    /// Finds where in the arena it is, and makes room for it. Nothing is read back
    /// for it: what only the device knows is not culled as a whole, but patch by
    /// patch as ever.
    pub fn place(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        store: &mut Store,
        executor: &GodotExecutor,
        grids: &Gd<ArrayMesh>,
        scenario: Rid,
    ) {
        if self.place.is_some() {
            return;
        }
        let holder = Arc::new(());
        let constants = self.material.iter().flat_map(|(_, constants)| constants);
        let shape = self.item.shape.into_iter().flat_map(|(a, b)| [a, b]);
        let keys: Vec<ContentKey> = std::iter::once(self.item.key)
            .chain(shape)
            .chain(constants.copied())
            .collect();
        store.hold_all(keys.iter().copied(), &holder);
        self.holder = holder;

        self.ranges.clear();
        self.copied = false;
        self.looked = None;
        let mut starts = Vec::new();
        for key in &keys {
            let handle = store.get(*key);
            let start = handle.and_then(|handle| match handle.len {
                // What is empty may be in no page.
                0 => Some((0, 0)),
                len => Some((executor.place(&handle)?, len)),
            });
            let Some(start) = start else {
                // There was no room for it on the device.
                self.hide(rd);
                return;
            };
            self.ranges.push(start);
            starts.push(start);
        }
        let drawable = &self.item.drawable;
        let own = store.read::<u32>(self.item.key);
        let (value, len) = starts[0];
        let (offset, patches, copies, spheres);
        match self.item.shape {
            None => {
                offset = value;
                patches = u64::from(len / drawable.ty.words);
                copies = None;
                spheres = Vec::new();
                let known = own.and_then(|words| (drawable.bounds)(words));
                self.bounds = known.unwrap_or((Vec3::ZERO, UNKNOWN));
            }
            Some(key) => {
                let shape = drawable.ty.prototype.expect("copies of something");
                let (elements, offsets) = (starts[1], starts[2]);
                let words = store.read::<u32>(key.0).zip(store.read::<u32>(key.1));
                let summary = words
                    .and_then(|(words, offsets)| ShapeSummary::new(drawable, key, words, offsets));
                let count = len / drawable.ty.words;
                let elements_len = elements.1 / shape.words;
                let slots = summary
                    .as_ref()
                    .map_or(elements_len, |summary| summary.slots);
                let detail = summary.as_ref().and_then(|summary| summary.detail);
                let single = detail.and_then(|detail| detail.single_step());
                spheres = match &summary {
                    Some(summary) => summary.spheres.clone(),
                    None => {
                        let groups = offsets.1.max(2) - 1;
                        vec![[0.0, 0.0, 0.0, 1e18]; groups as usize]
                    }
                };
                offset = elements.0;
                patches = u64::from(count) * u64::from(slots);
                let reach = |[x, y, z, radius]: &[f32; 4]| Vec3::new(*x, *y, *z).length() + radius;
                let present = spheres.iter().filter(|sphere| sphere[3] >= 0.0);
                copies = Some(CopyArgs {
                    grids: [0; _],
                    grids_mirrored: 0,
                    rows_offset: value,
                    rows: count,
                    groups_offset: offsets.0,
                    groups: offsets.1,
                    elements: elements_len,
                    slots,
                    reach: present.map(reach).fold(0.0, f32::max),
                    single_step_error: single.map_or(-1.0, |step| step.error),
                    longest_line: single.map_or(0.0, |step| step.longest_line),
                    numbered: 0,
                    places_offset: 0,
                    values_offset: 0,
                    rows_each: 0,
                    full: 0,
                    _padding: [0; 2],
                });
                let rows = summary.as_ref().and(own);
                self.bounds = rows
                    .and_then(|rows| around(rows, &spheres))
                    .unwrap_or((Vec3::ZERO, UNKNOWN));
            }
        }
        if patches == 0 {
            self.hide(rd);
            return;
        }
        let room = Room::new(
            patches,
            drawable.split,
            copies.map_or(0, |copies| copies.rows),
            spheres.len() as u32,
        );
        if self
            .surfaces
            .as_ref()
            .is_none_or(|[surface, _]| surface.room != room)
        {
            self.hide(rd);
            let casts = [
                ShadowCastingSetting::OFF,
                ShadowCastingSetting::SHADOWS_ONLY,
            ];
            self.surfaces = Some(casts.map(|casts| Surface::new(rd, grids, room, scenario, casts)));
        }
        let first = 1 + 2 * self.item.shape.is_some() as usize;
        let at: PackedInt32Array = starts[first..].iter().map(|(at, _)| *at as i32).collect();
        if !at.is_empty() {
            for look in &mut self.looks {
                look.set_shader_parameter(shader::CONSTANTS, &at.to_variant());
            }
        }
        let (center, radius) = self.bounds;
        let corner = center - Vec3::splat(radius);
        let bounds = Aabb::new(
            Vector3::new(corner.x, corner.y, corner.z),
            Vector3::splat(2.0 * radius.max(1e-3)),
        );
        let surfaces = self.surfaces.iter().flatten();
        for (surface, look) in surfaces.zip(&mut self.looks) {
            look.set_shader_parameter(shader::PIECES, &surface.texture().to_variant());
            surface.set_material(look);
            surface.set_bounds(bounds);
            if let Some(copies) = &copies {
                surface.set_copies(rd, copies, &spheres);
            }
        }
        self.place = Some(Place { offset, copies });
    }

    /// Asks for the words it reads to be copied into the image.
    pub fn copy_words(&mut self, words: &mut Words, anew: bool) {
        if self.place.is_none() || (self.copied && !anew) {
            return;
        }
        self.copied = true;
        for (start, len) in &self.ranges {
            if !words.copy(*start, *len) {
                godot_error!("oneiroi: no room for the image of a value");
            }
        }
    }

    /// Hands every surface whose pieces have to be found to `seen`.
    pub fn look<'a>(
        &'a mut self,
        rd: &mut Gd<RenderingDevice>,
        view: &View,
        passes: &'a Passes,
        culls: &'a [Pass; 2],
        arena: Rid,
        mut seen: impl FnMut(&'a Surface, &'a Steps, &'a Pass),
    ) {
        let (Some(place), Some(surfaces)) = (&self.place, &mut self.surfaces) else {
            return;
        };
        if !self.visible {
            return;
        }
        let camera = view.clip_from_world * matrix(self.world);
        let one_sided = self.faces == Faces::Front;
        let room = surfaces[0].room;
        let eye = match one_sided {
            true => eye_of(camera),
            false => [0.0; 4],
        };
        let views = [
            (camera, eye, ERROR),
            (around_of(camera), [0.0; 4], SHADOW_ERROR),
        ];
        let args = views.map(|(clip, eye, error)| LodArgs {
            view_projection: clip.to_cols_array_2d(),
            light: [0.0; 4],
            color: [0.0; 4],
            eye,
            world: [[0.0; 4]; 3],
            viewport: view.viewport,
            error,
            offset: place.offset,
            max_level: MAX_LOD_LEVEL,
            debug: 0,
            patches: room.patches,
            capacity: room.patches,
            split_capacity: room.split,
            max_split: match self.item.drawable.split {
                true => LodShader::MAX_SPLIT,
                false => 1,
            },
            slices: 0,
            batches: 1,
            // No camera of Godot does, and it turns what a transform mirrors itself.
            mirrored: 0,
            _padding: [0; 3],
        });
        if self.looked == Some(args) && surfaces.iter().all(|surface| surface.is_bound(arena)) {
            return;
        }
        self.looked = Some(args);
        let steps = [&passes.camera, &passes.shadows];
        for (at, (surface, args)) in surfaces.iter_mut().zip(args).enumerate() {
            let copies = place.copies.as_ref();
            let rows = copies.map_or(0, |copies| copies.rows);
            surface.look(
                rd,
                &args,
                &CullArgs {
                    view_projection: args.view_projection,
                    // Small copies are looked at like all others: their pieces go to
                    // Godot in an image, so a grid for a whole copy saves little.
                    grid_scales: [-1.0; _],
                    most_looked_at: u32::MAX,
                    viewport: args.viewport,
                    min_pixels: MIN_PIXELS,
                    rows_offset: copies.map_or(0, |copies| copies.rows_offset),
                    rows,
                    slots: copies.map_or(0, |copies| copies.slots),
                    vertices: 0,
                    thin_pixels: match rows >= THIN_COPIES {
                        true => THIN_PIXELS,
                        false => 0.0,
                    },
                    places_offset: 0,
                    values_offset: 0,
                    rows_each: 0,
                    _padding: 0,
                },
            );
            surface.bind(rd, steps[at], &culls[at], arena);
        }
        for (at, surface) in surfaces.iter().enumerate() {
            seen(surface, steps[at], &culls[at]);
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
    }

    #[cfg(feature = "check")]
    pub fn drawn(&self, rd: &mut Gd<RenderingDevice>) -> Vec<Vec<u32>> {
        let surfaces = self.surfaces.iter().flatten();
        surfaces.map(|surface| surface.drawn(rd)).collect()
    }
}

/// A sphere around all copies `rows` make of groups within `spheres`.
fn around(rows: &[u32], spheres: &[[f32; 4]]) -> Option<(Vec3, f32)> {
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for row in rows.as_chunks::<{ CopyRow::INFO.words as usize }>().0 {
        let row: CopyRow = bytemuck::pod_read_unaligned(bytemuck::cast_slice(row));
        let [x, y, z, radius] = *spheres.get(row.group as usize)?;
        if radius < 0.0 {
            continue;
        }
        let transform = row.transform;
        let turn = Quat::from_array(transform.rotation);
        let offset = transform.offset;
        let center = turn * Vec3::new(x, y, z) * transform.scale + offset;
        let reach = Vec3::splat(radius * transform.scale.abs());
        low = low.min(center - reach);
        high = high.max(center + reach);
    }
    (low.x <= high.x).then(|| ((low + high) * 0.5, (high - low).length() * 0.5))
}
