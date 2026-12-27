//! Occlusion culling: leaving out references which are hidden behind something else, see
//! [`DrawStage::cull_occluded`].

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_shaders::{
    Grids, OcclusionArgs, OcclusionFrame, OcclusionSight, OcclusionTest, QUAD_PIXELS,
};

use super::{
    DrawStage,
    blocks::BlockShaders,
    bound::whole,
    counts::Readback,
    cull::{CullPipelines, EachPipelines, THIN_REFERENCES},
    pipelines::Job,
    prepare::Preparing,
    references::{Referenced, ReferencesAre},
    times::PassKind,
    uniforms::{BufferRange, UniformSlot},
    view::{Draw, View},
};
use crate::background::PipelineCache;

/// How far apart the versions of the [`OcclusionFrame`] are: offsets are multiples of that on
/// every device.
const FRAME_STRIDE: u64 = 256;

const FRAME_BYTES: u64 = size_of::<OcclusionFrame>() as u64;

const TESTS: [OcclusionTest; 3] = [OcclusionTest::Off, OcclusionTest::Last, OcclusionTest::Now];

/// Occlusion culling pays once it hides so many triangles, and until it hides less than half
/// as many: culling and drawing twice takes as long as drawing about that many, see the design
/// of drawing in the book.
const PAYS: u64 = 1 << 19;

/// For how many frames it is not tried again where it did not pay.
const RESTS: u32 = 32;

/// What a frame does for occlusion culling. None waits for the device: what it counted
/// arrives some frames later, and until then things are drawn as they were before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// Nothing, for so many frames more.
    Rests(u32),
    /// Draws all, and makes the depth mips the next frame tests against. That only
    /// `tries` whether it pays, or is known to.
    Starts { tries: bool },
    /// Culls and draws twice, and counts what that hides.
    Tries,
    /// Nothing, until the count is there.
    Waits,
    /// Culls and draws twice for as long as that pays.
    Pays,
}

/// What became of the frame before.
#[derive(Debug, Clone, Copy, Default)]
struct Became {
    /// Whether it made depth mips.
    mips: bool,
    /// Whether what it hid is on its way.
    counted: bool,
    /// How many triangles were hidden, if a count arrived since.
    hidden: Option<u64>,
}

impl Gate {
    fn next(self, before: Became, pays: u64) -> Self {
        match self {
            Self::Rests(0) => Self::Starts { tries: true },
            Self::Rests(frames) => Self::Rests(frames - 1),
            Self::Starts { tries: true } if before.mips => Self::Tries,
            Self::Starts { tries: false } if before.mips => Self::Pays,
            Self::Starts { .. } => self,
            Self::Tries if before.counted => Self::Waits,
            Self::Tries if before.mips => self,
            Self::Tries => Self::Starts { tries: true },
            Self::Waits => match before.hidden {
                None => self,
                Some(hidden) if hidden >= pays => Self::Starts { tries: false },
                Some(_) => Self::Rests(RESTS),
            },
            Self::Pays => match before.hidden {
                Some(hidden) if hidden < pays / 2 => Self::Rests(RESTS),
                _ if before.mips => self,
                _ => Self::Starts { tries: false },
            },
        }
    }

    fn culls_twice(self) -> bool {
        matches!(self, Self::Tries | Self::Pays)
    }

    fn makes_mips(self) -> bool {
        self.culls_twice() || matches!(self, Self::Starts { .. })
    }
}

/// The occlusion culling of a stage.
pub(super) struct Occlusion {
    /// What the depth mips are made of.
    depth: wgpu::TextureView,
    /// Made once they are needed.
    mips: Option<DepthMips>,
    gate: Gate,
    /// See [`PAYS`].
    pays: u64,
    /// About how many times 64 triangles each view hides.
    readback: Readback,
    /// How many triangles were hidden the last time that was counted.
    hidden: Option<u64>,
    /// Whether anything of this frame could be left out, and has all it needs for that.
    wanted: bool,
    /// Whether this frame made depth mips, and whether it counted.
    made: AtomicBool,
    counted: AtomicBool,
    /// Whether this frame is an odd one.
    odd: bool,
}

/// The depth mips of one depth buffer.
struct DepthMips {
    /// An [`OcclusionFrame`] for each [`OcclusionTest`], of even frames and then of odd ones.
    /// None of them ever changes, so nothing is uploaded and no bind group made anew.
    frames: wgpu::Buffer,
    /// Those of the last frame and of this one, which take turns, a layer each. A texture, as
    /// what culls binds as many storage buffers already as devices have to offer.
    texture: wgpu::TextureView,
    size: [u32; 2],
    bind_group: wgpu::BindGroup,
}

/// What occlusion culling needs compiled, each when something needs it for the first time and
/// on another thread: until then all is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum OcclusionJob {
    DepthMips,
    /// What culls references one by one.
    Each,
    /// What culls places of a block.
    Blocks,
    /// The same for places in places.
    Outer,
}

/// See [`OcclusionJob`].
#[derive(Default)]
pub(super) struct OcclusionPipelines {
    mips: OnceLock<DepthMipsPipelines>,
    pub(super) each: OnceLock<EachPipelines>,
    pub(super) blocks: OnceLock<BlockShaders>,
    pub(super) outer: OnceLock<BlockShaders>,
}

impl CullPipelines {
    fn has(&self, job: OcclusionJob) -> bool {
        let there = &self.occlusion;
        match job {
            OcclusionJob::DepthMips => there.mips.get().is_some(),
            OcclusionJob::Each => there.each.get().is_some(),
            OcclusionJob::Blocks => there.blocks.get().is_some(),
            OcclusionJob::Outer => there.outer.get().is_some(),
        }
    }

    pub(super) fn compile(
        &self,
        device: &wgpu::Device,
        cache: Option<&PipelineCache>,
        job: OcclusionJob,
    ) {
        let there: &Arc<OcclusionPipelines> = &self.occlusion;
        match job {
            OcclusionJob::DepthMips => {
                there
                    .mips
                    .get_or_init(|| DepthMipsPipelines::new(device, cache));
            }
            OcclusionJob::Each => {
                let (each, clusters) = (&self.layout, &self.clusters_layout);
                there
                    .each
                    .get_or_init(|| EachPipelines::new(device, cache, each, clusters, true));
            }
            OcclusionJob::Blocks => {
                there
                    .blocks
                    .get_or_init(|| BlockShaders::new(device, cache, false, true));
            }
            OcclusionJob::Outer => {
                there
                    .outer
                    .get_or_init(|| BlockShaders::new(device, cache, true, true));
            }
        }
    }
}

/// What makes the depth mips.
struct DepthMipsPipelines {
    layout: wgpu::BindGroupLayout,
    first: wgpu::ComputePipeline,
    rest: wgpu::ComputePipeline,
}

/// What the bind group of the occlusion culling of a view is made of.
#[derive(PartialEq)]
pub(super) struct OcclusionKey {
    args: BufferRange,
    mips: wgpu::TextureView,
    hidden: wgpu::Buffer,
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

fn storage() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: false },
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

fn uniform(has_dynamic_offset: bool) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset,
        min_binding_size: None,
    }
}

fn texture(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

/// What shaders bind in group 2 which cull what is hidden.
pub(super) fn occlusion_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Oneiroi Occlusion"),
        entries: &[
            entry(0, uniform(false)),
            entry(1, uniform(true)),
            entry(
                2,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
            ),
            entry(3, storage()),
        ],
    })
}

impl DepthMipsPipelines {
    fn new(device: &wgpu::Device, cache: Option<&PipelineCache>) -> Self {
        let wgsl = oneiroi_shaders::depth_mips().expect("the shader is valid, a test checks it");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Oneiroi Depth Mips"),
            source: wgpu::ShaderSource::Wgsl((&*wgsl).into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Oneiroi Depth Mips"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                ),
                entry(2, uniform(true)),
                entry(
                    3,
                    wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::ReadWrite,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                    },
                ),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Oneiroi Depth Mips"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: cache.map(|cache| cache.get((&*wgsl, entry))),
            })
        };
        Self {
            first: pipeline("cs_first"),
            rest: pipeline("cs_rest"),
            layout,
        }
    }
}

impl DepthMips {
    fn new(
        device: &wgpu::Device,
        pipelines: &DepthMipsPipelines,
        depth: &wgpu::TextureView,
    ) -> Self {
        let drawn = depth.texture();
        let size = [drawn.width(), drawn.height()];
        let frames = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oneiroi Occlusion Frames"),
            size: FRAME_STRIDE * 2 * TESTS.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        for odd in [false, true] {
            for test in TESTS {
                let at = u64::from(offset_of(test, odd));
                let frame = OcclusionFrame::new(size, test, odd);
                let mut mapped = frames
                    .get_mapped_range_mut(at..at + FRAME_BYTES)
                    .expect("mapped at creation");
                mapped.copy_from_slice(bytemuck::bytes_of(&frame));
            }
        }
        frames.unmap();
        let [width, height] = OcclusionFrame::texture_size(size);
        let mips = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oneiroi Depth Mips"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mips = mips.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Oneiroi Depth Mips"),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Oneiroi Depth Mips"),
            layout: &pipelines.layout,
            entries: &[
                texture(0, depth),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                frame_range(&frames).entry(2),
                texture(3, &mips),
            ],
        });
        Self {
            frames,
            texture: mips,
            size,
            bind_group,
        }
    }
}

/// One of the versions of the [`OcclusionFrame`], whose place is given when it is bound.
fn frame_range(frames: &wgpu::Buffer) -> BufferRange {
    BufferRange {
        buffer: frames.clone(),
        offset: 0,
        size: wgpu::BufferSize::new(FRAME_BYTES),
    }
}

fn offset_of(test: OcclusionTest, odd: bool) -> u32 {
    (odd as u32 * TESTS.len() as u32 + test as u32) * FRAME_STRIDE as u32
}

impl Occlusion {
    fn new(device: &wgpu::Device, depth: &wgpu::TextureView) -> Self {
        Self {
            depth: depth.clone(),
            mips: None,
            gate: Gate::Starts { tries: true },
            pays: PAYS,
            readback: Readback::new(device, "Oneiroi Occlusion Readback", 1),
            hidden: None,
            wanted: false,
            made: AtomicBool::new(false),
            counted: AtomicBool::new(false),
            odd: false,
        }
    }

    /// Begins a frame of `views` which is drawn into `depth`.
    fn begin(&mut self, device: &wgpu::Device, depth: &wgpu::TextureView, views: usize) {
        let mut before = Became {
            mips: self.made.swap(false, Ordering::Relaxed),
            counted: self.counted.swap(false, Ordering::Relaxed),
            hidden: None,
        };
        self.readback.receive(|words| {
            let hidden = words.iter().map(|&word| u64::from(word) * 64).sum();
            before.hidden = Some(hidden);
        });
        self.hidden = before.hidden.or(self.hidden);
        self.readback
            .fit(device, views.next_power_of_two().max(1) as u64);
        // Those it made are the ones of the last frame now.
        self.odd ^= before.mips;
        if self.depth != *depth {
            self.depth = depth.clone();
            self.mips = None;
            before.mips = false;
        }
        self.gate = self.gate.next(before, self.pays);
        self.wanted = false;
    }

    /// Where the [`OcclusionFrame`] of `test` is in this frame.
    pub(super) fn offset(&self, test: OcclusionTest) -> u32 {
        offset_of(test, self.odd)
    }

    /// Makes the depth mips of what was drawn by now for this frame or the next, if one of
    /// them needs any.
    fn record_mips(&self, stage: &DrawStage, encoder: &mut wgpu::CommandEncoder) {
        const LABEL: &str = "Oneiroi Depth Mips";
        let pipelines = (stage.cull.as_ref()).and_then(|cull| cull.occlusion.mips.get());
        let (Some(mips), Some(pipelines)) = (&self.mips, pipelines) else {
            return;
        };
        if !self.wanted {
            return;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(LABEL),
            timestamp_writes: stage.compute_times(PassKind::Cull, LABEL),
        });
        pass.set_bind_group(0, &mips.bind_group, &[self.offset(OcclusionTest::Now)]);
        let dispatches = |pixels: u32| mips.size.map(|size| size.div_ceil(pixels));
        for (pipeline, pixels) in [(&pipelines.first, 64), (&pipelines.rest, 2048)] {
            let [x, y] = dispatches(pixels);
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.made.store(true, Ordering::Relaxed);
    }

    /// Hands over what the first culling of `views` counted, if the last count arrived.
    fn record_count<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        views: impl Iterator<Item = &'a View>,
    ) {
        if !self.readback.free() {
            return;
        }
        encoder.clear_buffer(&self.readback.buffer, 0, None);
        let hidden = views.filter_map(|view| view.hidden.as_ref());
        for (at, hidden) in (0..self.readback.words()).zip(hidden) {
            encoder.copy_buffer_to_buffer(hidden, 0, &self.readback.buffer, at * 4, 4);
        }
        self.readback.copied();
        self.counted.store(true, Ordering::Relaxed);
    }
}

impl DrawStage {
    /// Leaves out references which are hidden behind what is drawn into `depth`, a depth
    /// buffer of `Depth32Float` with one sample which can be bound as a texture, as long as
    /// that pays. `None` draws them all. Call it once a frame, before anything of that is
    /// prepared.
    ///
    /// Whoever draws may have to do that twice then: [`DrawStage::record_first`] and
    /// [`DrawStage::draw_in`] leave out what was hidden in the last frame, and
    /// [`DrawStage::record_again`] and [`DrawStage::draw_again_in`] draw what of that
    /// is not any more. All of `depth` has to be what is drawn into.
    pub fn cull_occluded(&mut self, device: &wgpu::Device, depth: Option<&wgpu::TextureView>) {
        let Some(depth) = depth else {
            self.occlusion = None;
            return;
        };
        let views = self.views.len();
        self.occlusion
            .get_or_insert_with(|| Occlusion::new(device, depth))
            .begin(device, depth, views);
    }

    /// About how many triangles occlusion culling left out in some frame before, the last which
    /// was counted.
    #[doc(hidden)]
    pub fn hidden_triangles(&self) -> Option<u64> {
        self.occlusion.as_ref()?.hidden
    }

    /// For tests, whose scenes are small: from how many hidden triangles on occlusion
    /// culling pays.
    #[doc(hidden)]
    pub fn occlusion_pays_from(&mut self, triangles: u64) {
        if let Some(occlusion) = &mut self.occlusion {
            occlusion.pays = triangles;
        }
    }

    /// Records the second part of a frame, see [`DrawStage::record_again`].
    pub(super) fn record_hidden(&self, encoder: &mut wgpu::CommandEncoder) -> bool {
        let Some(occlusion) = &self.occlusion else {
            return false;
        };
        occlusion.record_mips(self, encoder);
        if !self.culls_occluded() {
            return false;
        }
        let views = self.views.iter().enumerate();
        let views = views.filter(|(_, view)| view.culls_occluded());
        occlusion.record_count(encoder, views.clone().map(|(_, view)| view));
        self.record_work(encoder, views, OcclusionTest::Now);
        true
    }

    /// Whether all of `jobs` are compiled. Has it done otherwise, once nothing else is.
    fn occlusion_ready(&mut self, device: &wgpu::Device, jobs: [OcclusionJob; 2]) -> bool {
        let cull = self.cull.as_ref().expect("the view waited for it");
        let missing = jobs.into_iter().filter(|&job| !cull.has(job));
        let missing: Vec<_> = missing.map(Job::Occlusion).collect();
        let ready = missing.is_empty();
        if !ready && self.background.is_none() {
            self.queue_draws(device, missing);
        }
        ready
    }

    /// What the view binds to leave out what is hidden of `referenced`, `None` if it
    /// draws all.
    pub(super) fn occlusion_bound(
        &mut self,
        preparing: &Preparing<'_>,
        referenced: &Referenced<'_>,
        grids: Option<&Grids>,
        draw: &Draw,
    ) -> Option<wgpu::BindGroup> {
        let (index, device) = (preparing.index, preparing.device);
        let gate = self.occlusion.as_ref()?.gate;
        // Fewer take less time than all that tells which are hidden. With fixed steps there is
        // one buffer more, which some devices have no room for, and that is seldom drawn.
        let few = referenced.count < THIN_REFERENCES;
        if !gate.makes_mips() || few || self.is_shadow_view(index) || draw.is_fixed() {
            return None;
        }
        let culls = match (referenced.are, referenced.outer.is_some()) {
            (ReferencesAre::Blocks, true) => OcclusionJob::Outer,
            (ReferencesAre::Blocks, false) => OcclusionJob::Blocks,
            (ReferencesAre::Rows | ReferencesAre::Placed, _) => OcclusionJob::Each,
        };
        if !self.occlusion_ready(device, [OcclusionJob::DepthMips, culls]) {
            return None;
        }
        let cull = self.cull.as_ref().expect("the view waited for it");
        let pipelines = cull.occlusion.mips.get().expect("compiled by now");
        let occlusion = self.occlusion.as_mut()?;
        occlusion.wanted = true;
        let mips = (occlusion.mips)
            .get_or_insert_with(|| DepthMips::new(device, pipelines, &occlusion.depth));
        let (frames, mips) = (frame_range(&mips.frames), mips.texture.clone());
        let now = OcclusionSight::of(preparing.view.view_projection);
        let sights = &mut self.views[index].sights;
        sights[occlusion.odd as usize] = Some(now);
        let last = sights[!occlusion.odd as usize].unwrap_or(now);
        if !gate.culls_twice() {
            return None;
        }
        let quads = grids.is_some_and(|grids| grids.quads);
        // Of a patch. The first grid is the quads, if there are any.
        let [along, across] = grids.map_or([1, 1], |grids| grids.grids[quads as usize].steps);
        let args = OcclusionArgs {
            last,
            now,
            triangles: [2, 2 * along * across * referenced.slots],
            quad_pixels: if quads { QUAD_PIXELS } else { 0.0 },
            _padding: 0,
        };
        let args = self.set_args(index, UniformSlot::Occlusion, &args);
        let slot = &mut self.views[index];
        let hidden = slot.hidden.get_or_insert_with(|| {
            // One for each view: dispatches which write to the same buffer wait for each other.
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Hidden Triangles"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let key = OcclusionKey {
            args,
            mips,
            hidden: hidden.clone(),
        };
        Some(slot.occlusion_bound.get(key, &mut self.bind_groups, |key| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Occlusion"),
                layout: &occlusion_layout(device),
                entries: &[
                    key.args.entry(0),
                    frames.entry(1),
                    texture(2, &key.mips),
                    whole(3, &key.hidden),
                ],
            })
        }))
    }
}

const _: () = assert!(FRAME_BYTES <= FRAME_STRIDE);

#[cfg(test)]
mod tests {
    use super::*;

    /// What each of `frames` does, when a count takes three frames to arrive and `hides` says
    /// how many triangles would be hidden in a frame. Something to test is there `from` a
    /// frame on.
    fn gates(frames: usize, from: usize, hides: impl Fn(usize) -> u64) -> Vec<Gate> {
        let mut gate = Gate::Starts { tries: true };
        let mut gates = Vec::new();
        let mut on_its_way: Option<(usize, u64)> = None;
        for frame in 0..frames {
            let there = frame >= from;
            let counted = there && gate.culls_twice() && on_its_way.is_none();
            if counted {
                on_its_way = Some((frame + 3, hides(frame)));
            }
            gates.push(gate);
            let arrived = on_its_way.filter(|&(at, _)| at == frame + 1);
            on_its_way = on_its_way.filter(|_| arrived.is_none());
            let before = Became {
                mips: there && gate.makes_mips(),
                counted,
                hidden: arrived.map(|(_, hidden)| hidden),
            };
            gate = gate.next(before, 1000);
        }
        gates
    }

    /// Once it pays nothing stops it, however late the counts are, and nothing was
    /// tested before there were depth mips.
    #[test]
    fn occlusion_culling_stays_on_while_it_pays() {
        let gates = gates(60, 4, |_| 1000);
        let begins = gates.iter().position(|&gate| gate == Gate::Pays).unwrap();
        assert_eq!(gates[..5], [Gate::Starts { tries: true }; 5]);
        assert_eq!(gates[begins - 1], Gate::Starts { tries: false });
        assert!(begins < 12, "{gates:?}");
        assert!(gates[begins..].iter().all(|&gate| gate == Gate::Pays));
    }

    /// Where it does not pay, a frame culls twice only now and then.
    #[test]
    fn occlusion_culling_is_only_tried_where_it_does_not_pay() {
        let gates = gates(400, 0, |_| 999);
        let tried = gates.iter().filter(|gate| gate.culls_twice()).count();
        let mips = gates.iter().filter(|gate| gate.makes_mips()).count();
        assert!(!gates.contains(&Gate::Pays));
        assert_eq!(mips, 2 * tried);
        assert!((10..=12).contains(&tried), "{tried}");
    }

    /// Between half as many and as many it stays as it is, or it would go on and off for ever.
    #[test]
    fn occlusion_culling_does_not_go_on_and_off() {
        let gates = gates(400, 0, |frame| match frame {
            0..100 => 1000,
            100..200 => 500,
            _ => 499,
        });
        assert_eq!(gates[199], Gate::Pays);
        let last = gates.iter().rposition(|&gate| gate == Gate::Pays).unwrap();
        assert!((200..210).contains(&last), "{last}");
    }
}
