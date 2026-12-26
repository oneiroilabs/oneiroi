//! Finds the instances which look alike: which show shapes of the same types with
//! materials which only differ in their values. They are drawn at once, in a
//! single view for each camera and shadow map: a view takes compute passes, bind
//! groups and draws of its own, whatever it shows.

use std::{ops::Range, sync::Arc};

use bevy::render::renderer::{RenderDevice, RenderQueue};
use oneiroi::{
    gpu::{DrawSource, JoinedValues, images::ImageId, wgpu},
    material::BAKED_ORDER,
    shaders::Place,
    store::Location,
};

use crate::{
    bakes::Bakes,
    render::Placement,
    shown::{Drawn, DrawnMaterial},
    textures::ImageOf,
};

/// How many patches the entities of a view have at most. The view keeps room for
/// all of them, 40 bytes each, so more get another view.
const MAX_PATCHES: u32 = 1 << 18;

/// Which instances are drawn together this frame, and which on their own.
#[derive(Default)]
pub struct References {
    pub draw_groups: Vec<DrawGroup>,
    /// The instances drawn on their own.
    pub alone: Vec<usize>,
    /// The instances which can be drawn together, those of a group next to each other.
    order: Vec<usize>,
    /// What the views read: where each of `order` is, and then what the
    /// values of the groups are.
    words: Vec<u32>,
    buffer: Option<wgpu::Buffer>,
    /// What `buffer` holds.
    uploaded: Vec<u32>,
}

/// Instances which look alike to the same cameras and lights.
pub struct DrawGroup {
    of: Range<usize>,
    /// Whether the values which are no references themselves are drawn at once. If
    /// not, that would save no view, and they have no members.
    pub together: bool,
    /// Another view for each.
    pub members: Vec<Member>,
    /// The instances which show the same, one after the other. Each is a value of
    /// the members.
    pub runs: Vec<Range<usize>>,
}

/// One of the values all instances of a group show.
pub struct Member {
    pub values: JoinedValues,
    /// Which of [`DrawnLikeness::members`](crate::shown::DrawnLikeness::members) it is.
    pub at: usize,
    /// In the materials of the first instance.
    pub material: Option<u32>,
    /// Where the values of the material of each value are, if they are not the
    /// same for all.
    pub own_values: Vec<u32>,
    /// And its images.
    pub images: Vec<ImageOf>,
    /// Where the values are, in the words.
    table: Location,
}

const PLACE_WORDS: usize = size_of::<Place>() / 4;

impl References {
    /// Sorts `instances` into those drawn together and those on their own.
    pub fn find(&mut self, instances: &[Placement], bakes: &Bakes) {
        self.draw_groups.clear();
        self.alone.clear();
        self.order.clear();
        self.words.clear();
        let mut placed = std::mem::take(&mut self.order);
        for (index, instance) in instances.iter().enumerate() {
            match instance.drawn.likeness {
                Some(_) => placed.push(index),
                None => self.alone.push(index),
            }
        }
        let alike = |&index: &usize| {
            let instance = &instances[index];
            let likeness = instance.drawn.likeness.as_ref();
            let likeness = likeness.map(|of| match instance.baked {
                true => Arc::as_ptr(&of.baked),
                false => Arc::as_ptr(&of.likeness),
            });
            (likeness, instance.casts, &instance.layers)
        };
        // In the order they come otherwise, so that the words only change with
        // the instances.
        placed.sort_by(|a, b| {
            let shape = |&index: &usize| Arc::as_ptr(&instances[index].drawn);
            let order = alike(a).cmp(&alike(b));
            order.then_with(|| shape(a).cmp(&shape(b)))
        });

        let mut order: Vec<usize> = Vec::with_capacity(placed.len());
        for run in placed.chunk_by(|a, b| alike(a) == alike(b)) {
            let members = |index: usize| {
                let likeness = instances[index].drawn.likeness.as_ref();
                likeness.map_or(&[][..], |likeness| &likeness.members)
            };
            let room = run.iter().flat_map(|&at| members(at));
            let room = room.map(|member| member.value.room()).max().unwrap_or(0);
            let most = (MAX_PATCHES / room.max(1)) as usize;
            // Each material is a view of its own when drawn together.
            let plain = members(run[0]).iter();
            let plain = plain.filter(|member| !member.value.is_references()).count();
            let references = members(run[0]).len() - plain;
            for run in run.chunks(most.max(1)) {
                let views = run
                    .iter()
                    .map(|&at| instances[at].drawn.plain_views().count());
                let together = plain < views.sum();
                // References have shaders for this only: there is no use in having
                // them twice.
                if !together && references == 0 {
                    self.alone.extend(run);
                    continue;
                }
                let first = order.len();
                order.extend(run);
                self.draw_groups.push(DrawGroup {
                    of: first..order.len(),
                    together,
                    members: Vec::with_capacity(members(run[0]).len()),
                    runs: Vec::new(),
                });
            }
        }

        // All places first: a new value does not move them.
        let mut shown: Vec<&Drawn> = Vec::new();
        for group in &mut self.draw_groups {
            shown.clear();
            for (at, &index) in order[group.of.clone()].iter().enumerate() {
                let instance = &instances[index];
                let drawn = &*instance.drawn;
                if !shown.last().is_some_and(|last| std::ptr::eq(*last, drawn)) {
                    shown.push(drawn);
                    group.runs.push(at..at);
                }
                if let Some(run) = group.runs.last_mut() {
                    run.end = at + 1;
                }
                let place = Place::new(&instance.world, shown.len() as u32 - 1);
                let words: [u32; PLACE_WORDS] = bytemuck::cast(place);
                self.words.extend(words);
            }
            let first = shown[0]
                .likeness
                .iter()
                .flat_map(|likeness| &likeness.members);
            for (at, first) in first.enumerate() {
                if !group.together && !first.value.is_references() {
                    continue;
                }
                let likenesses = shown.iter().filter_map(|drawn| drawn.likeness.as_ref());
                let values =
                    JoinedValues::of(likenesses.map(|likeness| &likeness.members[at].value));
                let baked = instances[order[group.of.start]].baked;
                group.members.extend(values.map(|values| Member {
                    values,
                    at,
                    material: first.material,
                    own_values: own_of(&shown, at, |drawn, material, all| {
                        offsets_of(drawn, material, baked, bakes, all);
                    }),
                    images: own_of(&shown, at, |_, material, all| {
                        all.extend(images_of(material, baked));
                    }),
                    table: Location::default(),
                }));
            }
        }
        for member in self
            .draw_groups
            .iter_mut()
            .flat_map(|group| &mut group.members)
        {
            let offset = self.words.len();
            member.values.write(&mut self.words);
            member.table = Location {
                page: 0,
                offset: offset as u32,
                len: (self.words.len() - offset) as u32,
            };
        }
        self.order = order;
    }

    /// The instances of `group`.
    pub fn of(&self, group: &DrawGroup) -> &[usize] {
        &self.order[group.of.clone()]
    }

    /// What `member` is drawn from for the instances of its group in `run`, after
    /// [`References::upload`]. `own_values` and `images` are those of the member, or none for a
    /// run of one value.
    pub fn source<'a>(
        &'a self,
        group: &DrawGroup,
        member: &'a Member,
        run: Range<usize>,
        own_values: &'a [u32],
        images: &'a [ImageId],
    ) -> Option<DrawSource<'a>> {
        let places = Location {
            page: 0,
            offset: ((group.of.start + run.start) * PLACE_WORDS) as u32,
            len: (run.len() * PLACE_WORDS) as u32,
        };
        let buffer = self.buffer.as_ref()?;
        Some(
            member
                .values
                .source(buffer, places, member.table, own_values, images),
        )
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

/// What `of` says of the material of the value at `at` of each of `shown`, one after
/// the other, or nothing if it is the same for all.
fn own_of<T: PartialEq>(
    shown: &[&Drawn],
    at: usize,
    of: impl Fn(&Drawn, &DrawnMaterial, &mut Vec<T>),
) -> Vec<T> {
    let mut all = Vec::new();
    let mut each = 0;
    for (index, drawn) in shown.iter().enumerate() {
        let likeness = drawn.likeness.as_ref();
        let material = likeness.and_then(|likeness| likeness.members[at].material);
        if let Some(material) = drawn.material(material) {
            of(drawn, material, &mut all);
        }
        if index == 0 {
            each = all.len();
        }
    }
    // Every one has as many: it is the same shader.
    match all.windows(each + 1).all(|pair| pair[0] == pair[each]) {
        true => Vec::new(),
        false => all,
    }
}

/// Adds the words the values of `material` start at to `all`.
fn offsets_of(
    drawn: &Drawn,
    material: &DrawnMaterial,
    baked: bool,
    bakes: &Bakes,
    all: &mut Vec<u32>,
) {
    match baked && material.bake.is_some() {
        true => all.extend(bakes.value(material).map(|(_, at)| at.offset)),
        false => {
            let values = drawn.values[material.values.clone()].iter();
            all.extend(values.map(|(_, at)| at.offset));
        }
    }
}

/// The images `material` reads, those it is baked into if it is.
pub fn images_of(material: &DrawnMaterial, baked: bool) -> impl Iterator<Item = ImageOf> {
    let bake = material.bake.filter(|_| baked);
    let live = match bake {
        Some(_) => &[][..],
        None => &material.images,
    };
    let baked = bake.into_iter().flat_map(|bake| {
        let images = 0..BAKED_ORDER.len() as u8;
        images.map(move |at| ImageOf::Baked(bake.key, at))
    });
    live.iter().map(ImageOf::from).chain(baked)
}
