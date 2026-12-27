//! Leaving out what is hidden behind something else, see `wgsl/occlusion.wgsl`.

use std::fmt::Write;

use oneiroi_core::wgsl::{ShaderError, validate};

/// How many depth mips there are: the first says how far away what is drawn is at most in
/// squares of 4 pixels, the last in ones of 1024.
pub const DEPTH_MIPS: usize = 9;

/// The depth mips are only made while about that many references are hidden. On an RX 7800 XT
/// making them and culling a second time take about as long as drawing so many.
pub const OCCLUSION_PAYS: u32 = 1 << 14;

/// For how many frames nothing is tested after fewer than that were hidden.
pub const OCCLUSION_RESTS: u32 = 16;

/// How many words the state has that the GPU keeps from frame to frame. All are 0 at first.
pub const OCCLUSION_STATE_WORDS: u64 = 4;

/// What a culling tests references against.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcclusionTest {
    /// Nothing: whoever draws does it once.
    Off = 0,
    /// The depth mips of the last frame.
    Last = 1,
    /// Those of this frame, only what the ones of the last frame hid.
    Now = 2,
}

/// The uniform all shaders which know of depth mips read.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OcclusionFrame {
    /// The first texel of each mip. All are in one level of a texture: a shader can write to
    /// all of them that way with a single binding, and devices have few for that.
    pub mips: [[u32; 4]; DEPTH_MIPS],
    /// The size of the depth buffer in pixels.
    pub size: [u32; 2],
    /// An [`OcclusionTest`].
    pub test: u32,
    /// Which layer has those of the last frame, and which those of this one.
    pub last: u32,
    pub now: u32,
    pub _padding: [u32; 3],
}

impl OcclusionFrame {
    /// Of a depth buffer of `size`, in a frame which is an `odd` one.
    pub fn new(size: [u32; 2], test: OcclusionTest, odd: bool) -> Self {
        // The first on the left, and all others on the right of it, one below the other.
        let mut below = 0;
        let mips = std::array::from_fn(|mip| match mip {
            0 => [0; 4],
            _ => {
                let y = below;
                below += Self::mip_size(size, mip)[1];
                [Self::mip_size(size, 0)[0], y, 0, 0]
            }
        });
        Self {
            mips,
            size,
            test: test as u32,
            last: !odd as u32,
            now: odd as u32,
            _padding: [0; 3],
        }
    }

    fn mip_size(size: [u32; 2], mip: usize) -> [u32; 2] {
        size.map(|pixels| pixels.div_ceil(4 << mip))
    }

    /// How large the texture is which has the depth mips of a depth buffer of `size`.
    pub fn texture_size(size: [u32; 2]) -> [u32; 2] {
        let [width, height] = Self::mip_size(size, 0);
        let below = (1..DEPTH_MIPS).map(|mip| Self::mip_size(size, mip)[1]);
        [width + Self::mip_size(size, 1)[0], height.max(below.sum())]
    }
}

/// A camera, as the test needs it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OcclusionSight {
    /// Column-major, as WGSL wants it.
    pub view_projection: [[f32; 4]; 4],
    /// How long the rows for x, y, z and w are.
    pub lengths: [f32; 4],
}

impl OcclusionSight {
    pub fn of(view_projection: glam::Mat4) -> Self {
        Self {
            view_projection: view_projection.to_cols_array_2d(),
            lengths: [0, 1, 2, 3].map(|row| view_projection.row(row).truncate().length()),
        }
    }
}

/// The uniform of a view: where it was seen from in the last frame, and in this one.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OcclusionArgs {
    pub last: OcclusionSight,
    pub now: OcclusionSight,
}

/// What both the test and the shader of the depth mips know.
fn frame() -> String {
    format!(
        "const DEPTH_MIPS: u32 = {DEPTH_MIPS}u;
const OCCLUSION_PAYS: u32 = {OCCLUSION_PAYS}u;
const OCCLUSION_RESTS: u32 = {OCCLUSION_RESTS}u;
const TEST_LAST: u32 = {last}u;
const TEST_NOW: u32 = {now}u;

struct OcclusionFrame {{
    mips: array<vec4<u32>, DEPTH_MIPS>,
    size: vec2<u32>,
    test: u32,
    last: u32,
    now: u32,
}}

struct OcclusionState {{
    // Whether there are depth mips to test against, of either of the two frames.
    there: array<u32, 2>,
    // For how many frames there will be none.
    rests: u32,
    // About how many references were hidden.
    hidden: atomic<u32>,
}}
",
        last = OcclusionTest::Last as u32,
        now = OcclusionTest::Now as u32,
    )
}

/// What culling asks to leave out what is hidden. Group 2 is bound for it: at 0
/// [`OcclusionArgs`], at 1 [`OcclusionFrame`], at 2 the depth mips
/// (`r32float`, a layer for each of two frames), at 3 the state.
pub(super) fn occlusion() -> String {
    format!("{}\n{}", frame(), include_str!("wgsl/occlusion.wgsl"))
}

/// The shader which makes the depth mips.
///
/// Bound in group 0: binding 0 the depth, 1 a sampler which does not filter, 2 an
/// [`OcclusionFrame`] and 3 the depth mips. In group 1 at 0 the state, and at 1 the arguments
/// of two dispatches.
///
/// Entry points: `cs_decide`, a single workgroup which needs no more than group 1 and the
/// frame, then `cs_first` and `cs_rest` by the arguments that wrote, which need no more
/// than group 0.
pub fn depth_mips() -> Result<String, ShaderError> {
    let mut wgsl = frame();
    let _ = writeln!(wgsl, "{}", include_str!("wgsl/depth_mips.wgsl"));
    validate("depth mips", &wgsl)?;
    Ok(wgsl)
}
