//! The arena once more, as an image: a material of Godot reads no buffers.

use godot::{
    classes::{
        RdTextureFormat, RdTextureView, RenderingDevice, Texture2Drd,
        rendering_device::{DataFormat, TextureUsageBits, UniformType},
    },
    prelude::*,
};
use oneiroi::{
    shaders::{PIECE_WIDTH, WORKGROUPS_PER_ROW},
    wgsl::ShaderError,
};

use crate::device::{
    pipelines::{self, Pass},
    uniform,
};

/// The most rows an image has on every device with Vulkan 1.3 or D3D12.
const MOST_ROWS: u32 = 16384;

const COPY: &str = "
struct Copy {
    first: u32,
    texels: u32,
    _a: u32,
    _b: u32,
}
var<immediate> copy: Copy;
@group(0) @binding(0) var<storage, read> arena: array<u32>;
@group(0) @binding(1) var words: texture_storage_2d<rgba16uint, write>;

@compute @workgroup_size(64)
fn cs_copy(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let at = (group.x + group.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    if (at >= copy.texels) {
        return;
    }
    let texel = copy.first + at;
    let pair = vec2<u32>(arena[texel * 2u], arena[texel * 2u + 1u]);
    textureStore(
        words,
        vec2<u32>(texel % WIDTH, texel / WIDTH),
        vec4<u32>(pair.x & 0xffffu, pair.x >> 16u, pair.y & 0xffffu, pair.y >> 16u),
    );
}
";

/// An image of words, two in a texel, see [`PieceShader`](oneiroi::shaders::PieceShader).
pub(super) fn image(rd: &mut Gd<RenderingDevice>, rows: u32) -> Rid {
    let usage = TextureUsageBits::STORAGE_BIT;
    texture(rd, DataFormat::R16G16B16A16_UINT, rows, usage)
}

/// An image of [`PIECE_WIDTH`] a material reads.
pub(super) fn texture(
    rd: &mut Gd<RenderingDevice>,
    data: DataFormat,
    rows: u32,
    usage: TextureUsageBits,
) -> Rid {
    let mut format = RdTextureFormat::new_gd();
    format.set_format(data);
    format.set_width(PIECE_WIDTH);
    format.set_height(rows);
    format.set_usage_bits(TextureUsageBits::SAMPLING_BIT | usage);
    rd.texture_create(&format, &RdTextureView::new_gd())
}

pub(super) struct Words {
    copy: Pass,
    image: Rid,
    rows: u32,
    texture: Gd<Texture2Drd>,
    /// The arena it is copied from, and what binds both.
    arena: Rid,
    set: Rid,
    /// The words to copy next: where each value starts and ends.
    ranges: Vec<(u32, u32)>,
}

impl Words {
    pub fn new(rd: &mut Gd<RenderingDevice>) -> Result<Self, ShaderError> {
        let wgsl = format!(
            "const WIDTH: u32 = {PIECE_WIDTH}u;\nconst WORKGROUPS_PER_ROW: u32 = {WORKGROUPS_PER_ROW}u;\n{COPY}"
        );
        let [copy] = pipelines::entries(rd, "words", &wgsl, ["cs_copy"])?;
        Ok(Self {
            copy,
            image: Rid::Invalid,
            rows: 0,
            texture: Texture2Drd::new_gd(),
            arena: Rid::Invalid,
            set: Rid::Invalid,
            ranges: Vec::new(),
        })
    }

    /// What materials read. It stays the same when the image has to grow.
    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    pub fn image(&self) -> Rid {
        self.image
    }

    /// Makes room for `words` of the `arena`. Returns whether the image is a new one,
    /// into which all has to be copied again.
    pub fn fit(&mut self, rd: &mut Gd<RenderingDevice>, arena: Rid, words: u64) -> bool {
        let rows = words.div_ceil(u64::from(PIECE_WIDTH) * 2).max(1);
        let rows = (rows as u32).min(MOST_ROWS);
        let grows = rows > self.rows;
        if grows {
            let new = image(rd, rows);
            self.texture.set_texture_rd_rid(new);
            if self.image.is_valid() {
                rd.free_rid(self.image);
            }
            (self.image, self.rows) = (new, rows);
        }
        if grows || arena != self.arena {
            // Godot freed the last one with the image or the arena.
            self.set = rd.uniform_set_create(
                &array![
                    &uniform(UniformType::STORAGE_BUFFER, 0, arena),
                    &uniform(UniformType::IMAGE, 1, self.image),
                ],
                self.copy.shader,
                0,
            );
            self.arena = arena;
        }
        grows
    }

    /// Whether a value of `len` words at `start` has room, and is copied with the
    /// next [`record`](Self::record).
    pub fn copy(&mut self, start: u32, len: u32) -> bool {
        let end = u64::from(start) + u64::from(len);
        let fits = end <= u64::from(self.rows) * u64::from(PIECE_WIDTH) * 2;
        if fits && len > 0 {
            self.ranges.push((start, end as u32));
        }
        fits
    }

    /// [Copies](Self::copy) all of `ranges`, or says that there is no room.
    pub fn copy_all(&mut self, ranges: &[(u32, u32)]) {
        for (start, len) in ranges {
            if !self.copy(*start, *len) {
                godot_error!("oneiroi: no room for the image of a value");
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Records the copies into `list`. They write each texel at most twice, with the
    /// same.
    pub fn record(&mut self, rd: &mut Gd<RenderingDevice>, list: i64) {
        if self.ranges.is_empty() {
            return;
        }
        rd.compute_list_bind_compute_pipeline(list, self.copy.pipeline);
        rd.compute_list_bind_uniform_set(list, self.set, 0);
        for (start, end) in self.ranges.drain(..) {
            let first = start / 2;
            let texels = end.div_ceil(2) - first;
            let words = [first, texels, 0, 0];
            let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&words));
            rd.compute_list_set_push_constant(list, &bytes, bytes.len() as u32);
            let groups = texels.div_ceil(64);
            rd.compute_list_dispatch(
                list,
                groups.min(WORKGROUPS_PER_ROW),
                groups.div_ceil(WORKGROUPS_PER_ROW),
                1,
            );
        }
        rd.compute_list_add_barrier(list);
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        self.texture.set_texture_rd_rid(Rid::Invalid);
        for rid in [self.image, self.copy.shader] {
            if rid.is_valid() {
                rd.free_rid(rid);
            }
        }
    }
}
