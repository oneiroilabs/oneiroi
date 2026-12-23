//! Finds the instances which look alike: which show shapes of the same types with
//! materials which only differ in their values. They are drawn as copies, in a single view for each camera
//! and shadow map: a view takes compute passes, bind groups and draws of its own,
//! whatever it shows.

use std::{ops::Range, sync::Arc};

use bevy::render::renderer::{RenderDevice, RenderQueue};
use oneiroi::{
    glam::{Affine3A, Quat, Vec3A},
    gpu::{DrawSource, JoinedCopies, wgpu},
    store::Handle,
    types::{CopyRow, Similarity},
};

use crate::{render::Placement, shown::Drawn};

/// How many patches the copies of a view have at most. The view keeps room for
/// all of them, 40 bytes each, so more get another view.
const MAX_PATCHES: u32 = 1 << 18;

/// How far a transform may be off turning, scaling evenly and moving, for its
/// size.
const SKEW: f32 = 1e-4;

/// Which instances are drawn together this frame, and which on their own.
#[derive(Default)]
pub struct Copies {
    pub groups: Vec<Group>,
    /// The instances drawn on their own.
    pub alone: Vec<usize>,
    /// The instances which can be copied, those of a group next to each other.
    order: Vec<usize>,
    /// What the views read: where each of `order` is, and then where the shapes
    /// of the groups are.
    words: Vec<u32>,
    buffer: Option<wgpu::Buffer>,
    /// What `buffer` holds.
    uploaded: Vec<u32>,
}

/// Instances which look alike to the same cameras and lights.
pub struct Group {
    of: Range<usize>,
    /// Another view for each.
    pub parts: Vec<Part>,
}

/// One of the values all instances of a group show.
pub struct Part {
    pub copies: JoinedCopies,
    /// In the materials of the first instance.
    pub material: Option<u32>,
    /// Where the constants of the material of each shape are, if they are not the
    /// same for all.
    looks: Vec<u32>,
    /// Where the shapes are, in the words.
    shapes: Handle,
}

const ROW_WORDS: usize = size_of::<CopyRow>() / 4;

impl Copies {
    /// Sorts `instances` into those drawn together and those on their own.
    pub fn find(&mut self, instances: &[Placement]) {
        self.groups.clear();
        self.alone.clear();
        self.order.clear();
        self.words.clear();
        let mut copied = std::mem::take(&mut self.order);
        for (index, instance) in instances.iter().enumerate() {
            // What a row has no room for: it is on its own.
            let can = instance.drawn.look.is_some() && similarity(&instance.world).is_some();
            match can {
                true => copied.push(index),
                false => self.alone.push(index),
            }
        }
        let alike = |&index: &usize| {
            let instance = &instances[index];
            let look = instance.drawn.look.as_ref();
            let look = look.map(|of| Arc::as_ptr(&of.look));
            (look, instance.casts, &instance.layers)
        };
        // In the order they come otherwise, so that the words only change with
        // the instances.
        copied.sort_by(|a, b| {
            let shape = |&index: &usize| Arc::as_ptr(&instances[index].drawn);
            let order = alike(a).cmp(&alike(b));
            order.then_with(|| shape(a).cmp(&shape(b)))
        });

        let mut order: Vec<usize> = Vec::with_capacity(copied.len());
        for run in copied.chunk_by(|a, b| alike(a) == alike(b)) {
            let copies = || {
                let looks = run
                    .iter()
                    .filter_map(|&at| instances[at].drawn.look.as_ref());
                looks.map(|look| &look.copies)
            };
            let slots = copies().flatten().map(|copies| copies.placed.slots());
            let most = (MAX_PATCHES / slots.max().unwrap_or(0).max(1)) as usize;
            // Each material is a view of its own for copies.
            let parts = copies().next().map_or(0, Vec::len);
            for run in run.chunks(most.max(1)) {
                let alone = run.iter().map(|&at| instances[at].drawn.views.len());
                if alone.sum::<usize>() <= parts {
                    self.alone.extend(run);
                    continue;
                }
                let first = order.len();
                order.extend(run);
                self.groups.push(Group {
                    of: first..order.len(),
                    parts: Vec::with_capacity(parts),
                });
            }
        }

        // All rows first: a new shape does not move them.
        let mut shapes: Vec<&Drawn> = Vec::new();
        for group in &mut self.groups {
            shapes.clear();
            for &index in &order[group.of.clone()] {
                let instance = &instances[index];
                let drawn = &*instance.drawn;
                if !shapes.last().is_some_and(|last| std::ptr::eq(*last, drawn)) {
                    shapes.push(drawn);
                }
                let transform = similarity(&instance.world).expect("the others are alone");
                self.words
                    .extend(bytemuck::cast::<_, [u32; ROW_WORDS]>(CopyRow {
                        transform,
                        group: shapes.len() as u32 - 1,
                        // To a material all of them are the first of one, as on
                        // their own.
                        first: 0,
                    }));
            }
            let first = shapes[0].look.iter().flat_map(|look| &look.copies);
            for (at, first) in first.enumerate() {
                let looks = shapes.iter().filter_map(|drawn| drawn.look.as_ref());
                let placed = looks.map(|look| &look.copies[at].placed);
                group
                    .parts
                    .extend(JoinedCopies::of(placed).map(|copies| Part {
                        copies,
                        material: first.material,
                        looks: looks_of(&shapes, at),
                        shapes: Handle::default(),
                    }));
            }
        }
        for part in self.groups.iter_mut().flat_map(|group| &mut group.parts) {
            let words = part.copies.groups();
            part.shapes = Handle {
                page: 0,
                offset: self.words.len() as u32,
                len: words.len() as u32,
            };
            self.words.extend(words);
        }
        self.order = order;
    }

    /// The instances of `group`.
    pub fn of(&self, group: &Group) -> &[usize] {
        &self.order[group.of.clone()]
    }

    /// What `part` of `group` is drawn from, after [`Copies::upload`].
    pub fn source<'a>(&'a self, group: &Group, part: &'a Part) -> Option<DrawSource<'a>> {
        let rows = Handle {
            page: 0,
            offset: (group.of.start * ROW_WORDS) as u32,
            len: (group.of.len() * ROW_WORDS) as u32,
        };
        let buffer = self.buffer.as_ref()?;
        Some(part.copies.source(buffer, rows, part.shapes, &part.looks))
    }

    /// Hands the words to the GPU, if any changed.
    pub fn upload(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        if self.words.is_empty() || self.words == self.uploaded {
            return;
        }
        let bytes = size_of_val(&*self.words) as u64;
        let fits = |buffer: &wgpu::Buffer| buffer.size() >= bytes;
        if !self.buffer.as_ref().is_some_and(fits) {
            let buffer = wgpu::BufferDescriptor {
                label: Some("Oneiroi Entities"),
                size: bytes.next_power_of_two(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            };
            self.buffer = Some(device.wgpu_device().create_buffer(&buffer));
        }
        if let Some(buffer) = &self.buffer {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.words));
        }
        self.uploaded.clone_from(&self.words);
    }
}

/// Where the constants of the material of the value at `at` are in each of
/// `shapes`, or nothing if all have the same.
fn looks_of(shapes: &[&Drawn], at: usize) -> Vec<u32> {
    let constants = |drawn: &&Drawn| -> Vec<u32> {
        let look = drawn.look.as_ref();
        let material = look.and_then(|look| look.copies[at].material);
        let constants = drawn.constants_of(material).iter();
        constants.map(|(_, at)| at.offset).collect()
    };
    let all: Vec<Vec<u32>> = shapes.iter().map(constants).collect();
    match all.windows(2).all(|pair| pair[0] == pair[1]) {
        true => Vec::new(),
        false => all.concat(),
    }
}

/// `transform` as what copies have, which every surface stays a surface of its
/// kind under. `None` if it stretches, shears or mirrors.
fn similarity(transform: &Affine3A) -> Option<Similarity> {
    let matrix = transform.matrix3;
    let (x, y, z) = (matrix.x_axis, matrix.y_axis, matrix.z_axis);
    let squared = x.length_squared();
    let off = |a: f32| a.abs() > SKEW * squared;
    let skewed = off(y.length_squared() - squared)
        || off(z.length_squared() - squared)
        || off(x.dot(y))
        || off(y.dot(z))
        || off(z.dot(x));
    let turns: Vec3A = x.cross(y);
    if skewed || !(squared > 0.0 && squared.is_finite()) || turns.dot(z) <= 0.0 {
        return None;
    }
    let scale = squared.sqrt();
    let rotation = Quat::from_mat3a(&(matrix * scale.recip()));
    Some(Similarity::new(
        rotation,
        scale,
        transform.translation.into(),
    ))
}
