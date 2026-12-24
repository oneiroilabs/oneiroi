//! The constants of the materials of values which are drawn as one, as an image: a
//! material of Godot reads no buffers.

use godot::{
    classes::{
        RenderingDevice, Texture2Drd,
        rendering_device::{DataFormat, TextureUsageBits, UniformType},
    },
    prelude::*,
};
use oneiroi::{
    shaders::{PIECE_WIDTH, WORKGROUPS_PER_ROW},
    wgsl::ShaderError,
};

use super::words;
use crate::device::{
    pipelines::{self, Pass},
    uniform,
};

/// Every constant is four words, two in each texel, one constant behind the other. So a
/// pixel reads two texels for each, and nothing says where they are.
const GATHER: &str = "
struct Gather {
    count: u32,
    // How many words the arena has.
    end: u32,
    _a: u32,
    _b: u32,
}
var<immediate> gather: Gather;
@group(0) @binding(0) var<storage, read> arena: array<u32>;
// The word each constant starts at.
@group(0) @binding(1) var<storage, read> starts: array<u32>;
@group(0) @binding(2) var constants: texture_storage_2d<rgba16uint, write>;

fn store(texel: u32, first: u32) {
    // The last value of the arena may end before the four words do.
    let end = gather.end;
    let pair = vec2<u32>(
        select(0u, arena[min(first, end - 1u)], first < end),
        select(0u, arena[min(first + 1u, end - 1u)], first + 1u < end),
    );
    textureStore(
        constants,
        vec2<u32>(texel % WIDTH, texel / WIDTH),
        vec4<u32>(pair.x & 0xffffu, pair.x >> 16u, pair.y & 0xffffu, pair.y >> 16u),
    );
}

@compute @workgroup_size(64)
fn cs_gather(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let at = (group.x + group.y * WORKGROUPS_PER_ROW) * 64u + local.x;
    if (at >= gather.count) {
        return;
    }
    let start = starts[at];
    store(at * 2u, start);
    store(at * 2u + 1u, start + 2u);
}
";

/// Makes the pass which copies constants, for all [`Looks`].
pub(super) fn gather(rd: &mut Gd<RenderingDevice>) -> Result<Pass, ShaderError> {
    let wgsl = format!(
        "const WIDTH: u32 = {PIECE_WIDTH}u;\nconst WORKGROUPS_PER_ROW: u32 = {WORKGROUPS_PER_ROW}u;\n{GATHER}"
    );
    let [gather] = pipelines::entries(rd, "constants", &wgsl, ["cs_gather"])?;
    Ok(gather)
}

/// The constants of the looks of a group, one look after the other. They are copied on
/// the device whenever they change, and never come from the CPU.
#[derive(Default)]
pub(super) struct Looks {
    /// How many constants there is room for.
    room: u32,
    buffers: Option<(Rid, Rid)>,
    texture: Gd<Texture2Drd>,
    /// The arena it was bound with. Godot frees it with any of what is bound.
    set: Option<(Rid, Rid)>,
    starts: Vec<u32>,
    due: bool,
}

impl Looks {
    pub fn texture(&self) -> &Gd<Texture2Drd> {
        &self.texture
    }

    /// Says where all constants start, to be copied with the next frame.
    pub fn set(&mut self, rd: &mut Gd<RenderingDevice>, starts: Vec<u32>) {
        self.due = !starts.is_empty();
        let count = starts.len() as u32;
        if self.room < count {
            self.free(rd);
            self.room = count.next_power_of_two();
            let image = words::texture(
                rd,
                DataFormat::R16G16B16A16_UINT,
                (self.room * 2).div_ceil(PIECE_WIDTH),
                TextureUsageBits::STORAGE_BIT,
            );
            self.texture.set_texture_rd_rid(image);
            self.buffers = Some((rd.storage_buffer_create(self.room * 4), image));
        }
        if let (true, Some((table, _))) = (self.due && self.starts != starts, self.buffers) {
            let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&starts));
            rd.buffer_update(table, 0, bytes.len() as u32, &bytes);
        }
        self.starts = starts;
    }

    pub fn is_due(&self) -> bool {
        self.due
    }

    /// Records the copy into `list`, if there is something to copy. Only draws read it.
    pub fn record(
        &mut self,
        rd: &mut Gd<RenderingDevice>,
        list: i64,
        gather: &Pass,
        arena: Rid,
        words: u64,
    ) {
        let Some((table, image)) = self.buffers.filter(|_| self.due) else {
            return;
        };
        self.due = false;
        let set = match self.set {
            Some((bound, set)) if bound == arena => set,
            _ => rd.uniform_set_create(
                &array![
                    &uniform(UniformType::STORAGE_BUFFER, 0, arena),
                    &uniform(UniformType::STORAGE_BUFFER, 1, table),
                    &uniform(UniformType::IMAGE, 2, image),
                ],
                gather.shader,
                0,
            ),
        };
        self.set = Some((arena, set));
        let count = self.starts.len() as u32;
        rd.compute_list_bind_compute_pipeline(list, gather.pipeline);
        rd.compute_list_bind_uniform_set(list, set, 0);
        let bytes = PackedByteArray::from(bytemuck::cast_slice::<u32, u8>(&[
            count,
            words as u32,
            0,
            0,
        ]));
        rd.compute_list_set_push_constant(list, &bytes, bytes.len() as u32);
        let groups = count.div_ceil(64);
        rd.compute_list_dispatch(
            list,
            groups.min(WORKGROUPS_PER_ROW),
            groups.div_ceil(WORKGROUPS_PER_ROW),
            1,
        );
    }

    pub fn free(&mut self, rd: &mut Gd<RenderingDevice>) {
        self.texture.set_texture_rd_rid(Rid::Invalid);
        self.set = None;
        self.starts.clear();
        self.room = 0;
        if let Some((table, image)) = self.buffers.take() {
            rd.free_rid(table);
            rd.free_rid(image);
        }
    }
}
