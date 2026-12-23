//! Finds the instances which show the same in different places. They are drawn as
//! copies of one, in a single view for each camera and shadow map: a view takes
//! compute passes, bind groups and draws of its own, whatever it shows.

use std::{ops::Range, sync::Arc};

use bevy::render::renderer::{RenderDevice, RenderQueue};
use oneiroi::{
    glam::{Affine3A, Quat, Vec3A},
    gpu::wgpu,
    store::Handle,
    types::{CopyRow, Similarity},
};

use crate::render::Placement;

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
    /// Where each of `order` is.
    rows: Vec<CopyRow>,
    buffer: Option<wgpu::Buffer>,
    /// What `buffer` holds.
    uploaded: Vec<CopyRow>,
}

/// Instances which show the same to the same cameras and lights.
pub struct Group(Range<usize>);

impl Copies {
    /// Sorts `instances` into those drawn together and those on their own.
    pub fn find(&mut self, instances: &[Placement]) {
        self.groups.clear();
        self.alone.clear();
        self.order.clear();
        self.rows.clear();
        for (index, instance) in instances.iter().enumerate() {
            match instance.drawn.copies {
                Some(_) => self.order.push(index),
                None => self.alone.push(index),
            }
        }
        // In the order they come otherwise, so that rows only change with
        // their instances.
        self.order.sort_by_key(|&index| {
            let instance = &instances[index];
            (Arc::as_ptr(&instance.drawn), instance.casts)
        });

        let alike = |a: &usize, b: &usize| {
            let (a, b) = (&instances[*a], &instances[*b]);
            Arc::ptr_eq(&a.drawn, &b.drawn) && a.casts == b.casts && a.layers == b.layers
        };
        let mut order = Vec::with_capacity(self.order.len());
        for run in self.order.chunk_by(alike) {
            let drawn = &instances[run[0]].drawn;
            let copies = drawn.copies.iter().flatten();
            let slots = copies.map(|copies| copies.placed.slots()).max();
            let most = (MAX_PATCHES / slots.unwrap_or(0).max(1)) as usize;
            // Each material is a view of its own for copies.
            let views = drawn.copies.as_ref().map_or(0, Vec::len);
            for run in run.chunks(most.max(1)) {
                if run.len() * drawn.views.len() <= views {
                    self.alone.extend(run);
                    continue;
                }
                let first = order.len();
                for &index in run {
                    let Some(transform) = similarity(&instances[index].world) else {
                        self.alone.push(index);
                        continue;
                    };
                    order.push(index);
                    // All of them look like the first of one, as on their own.
                    self.rows.push(CopyRow {
                        transform,
                        group: 0,
                        first: 0,
                    });
                }
                if order.len() > first {
                    self.groups.push(Group(first..order.len()));
                }
            }
        }
        self.order = order;
    }

    /// The instances of `group`.
    pub fn of(&self, group: &Group) -> &[usize] {
        &self.order[group.0.clone()]
    }

    /// Where the rows of `group` are, after [`Copies::upload`].
    pub fn rows(&self, group: &Group) -> Option<(&wgpu::Buffer, Handle)> {
        let words = |rows: usize| (rows * size_of::<CopyRow>() / 4) as u32;
        let handle = Handle {
            page: 0,
            offset: words(group.0.start),
            len: words(group.0.len()),
        };
        Some((self.buffer.as_ref()?, handle))
    }

    /// Hands the rows to the GPU, if any changed.
    pub fn upload(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        if self.rows.is_empty() || self.rows == self.uploaded {
            return;
        }
        let bytes = size_of_val(&*self.rows) as u64;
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
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.rows));
        }
        self.uploaded.clone_from(&self.rows);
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
