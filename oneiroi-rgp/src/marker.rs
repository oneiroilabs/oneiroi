//! The markers the driver writes for RGP: each API event (draw, dispatch,
//! copy...), debug labels pushed and popped, barriers, pipeline binds. They
//! are written as dwords into `SQ_THREAD_TRACE_USERDATA_2/3` and reach the
//! thread trace as register tokens, at the time the command processor gets
//! to them. Layouts from Mesa's `src/amd/common/ac_sqtt.h` (MIT).

use serde::{Deserialize, Serialize};

/// The registers the markers are written into.
pub const USERDATA_2: u32 = 0xc342;
pub const USERDATA_3: u32 = 0xc343;

/// What the API asked for, as the event marker names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Api(pub u32);

impl Api {
    pub const DRAW_MESH_TASKS: Api = Api(41);
    pub const DISPATCH: Api = Api(6);
    pub const DISPATCH_INDIRECT: Api = Api(7);

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "Draw",
            1 => "DrawIndexed",
            2 => "DrawIndirect",
            3 => "DrawIndexedIndirect",
            4 => "DrawIndirectCountAMD",
            5 => "DrawIndexedIndirectCountAMD",
            6 => "Dispatch",
            7 => "DispatchIndirect",
            8 => "CopyBuffer",
            9 => "CopyImage",
            10 => "BlitImage",
            11 => "CopyBufferToImage",
            12 => "CopyImageToBuffer",
            13 => "UpdateBuffer",
            14 => "FillBuffer",
            15 => "ClearColorImage",
            16 => "ClearDepthStencilImage",
            17 => "ClearAttachments",
            18 => "ResolveImage",
            19 => "WaitEvents",
            20 => "PipelineBarrier",
            21 => "ResetQueryPool",
            22 => "CopyQueryPoolResults",
            23 => "RenderPassColorClear",
            24 => "RenderPassDepthStencilClear",
            25 => "RenderPassResolve",
            26 => "InternalUnknown",
            27 => "DrawIndirectCount",
            28 => "DrawIndexedIndirectCount",
            30 => "TraceRays",
            31 => "TraceRaysIndirect",
            32 => "BuildAccelerationStructures",
            33 => "BuildAccelerationStructuresIndirect",
            34 => "CopyAccelerationStructure",
            35 => "CopyAccelerationStructureToMemory",
            36 => "CopyMemoryToAccelerationStructure",
            41 => "DrawMeshTasks",
            42 => "DrawMeshTasksIndirectCount",
            43 => "DrawMeshTasksIndirect",
            _ => "Unknown",
        }
    }

    pub fn is_draw(self) -> bool {
        matches!(self.0, 0..=5 | 27 | 28 | 41..=43)
    }

    pub fn is_mesh_draw(self) -> bool {
        matches!(self.0, 41..=43)
    }

    pub fn is_dispatch(self) -> bool {
        matches!(self.0, 6 | 7 | 30 | 31)
    }

    /// Events which run no waves of their own.
    pub fn is_bookkeeping(self) -> bool {
        matches!(self.0, 19..=22)
    }
}

/// A marker, at the clock of the shader engine whose stream it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub clock: u64,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Event {
        api: Api,
        command_buffer: u32,
        command: u32,
        threads: Option<[u32; 3]>,
    },
    CommandBufferStart,
    CommandBufferEnd,
    BarrierStart {
        reason: Reason,
    },
    BarrierEnd {
        waits: Waits,
        caches: Caches,
        /// The layout transitions it made.
        transitions: u32,
    },
    /// A debug label pushed (a pass or debug group of wgpu).
    Push(String),
    Pop,
    /// A label for one point in time.
    Trigger(String),
    ObjectName(String),
    GeneralApi,
    LayoutTransition {
        /// Whether it reads and writes the image to change how it is
        /// compressed, instead of only noting the new layout.
        rewrites: bool,
    },
    /// A pipeline bound: compute or graphics, and the API's hash of it.
    Bind {
        compute: bool,
        hash: u64,
    },
    /// An identifier this reader doesn't know: its size is unknown, so the
    /// markers after it may be wrong.
    Unknown(u32),
}

/// Who asked for a barrier. The file has a range of numbers for each.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    Unknown = 0,
    /// The program, or wgpu for it.
    Program = 1,
    /// The driver, for something else it was asked to do.
    Driver = 2,
}

impl Reason {
    /// The ranges are in Mesa's `radv_sqtt.h` (`rgp_barrier_reason`).
    fn from_word(word: u32) -> Self {
        match word {
            1..=0x7fff_ffff => Reason::Program,
            0xc000_0000..=0xffff_fffe => Reason::Driver,
            _ => Reason::Unknown,
        }
    }
}

/// What a barrier waited for to finish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waits {
    pub vertex: bool,
    pub pixel: bool,
    pub compute: bool,
    /// All work, down to what it writes at the end of the pipe.
    pub everything: bool,
}

/// What a barrier did to caches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caches {
    /// Wrote back the L2 cache, or that of colour or depth.
    pub flushed: bool,
    /// Dropped what a cache held, so it has to be read again.
    pub invalidated: bool,
}

/// Reads the markers of one queue from its dwords in stream order, each
/// with the clock it arrived at.
pub fn parse(dwords: &[(u64, u32)]) -> Vec<Marker> {
    let at = |i: usize| dwords.get(i).map_or(0, |&(_, value)| value);
    let mut out = Vec::new();
    let mut i = 0;
    while i < dwords.len() {
        let (clock, first) = dwords[i];
        let identifier = first & 0xf;
        let extra = (first >> 4 & 7) as usize;
        let (kind, size) = match identifier {
            0 => {
                let dims = first >> 31 == 1;
                let threads = dims.then(|| [at(i + 3), at(i + 4), at(i + 5)]);
                let kind = Kind::Event {
                    api: Api(first >> 7 & 0xff_ffff),
                    command_buffer: at(i + 1) & 0xf_ffff,
                    command: at(i + 2),
                    threads,
                };
                (kind, 3 + if dims { 3 } else { 0 } + extra)
            }
            1 => (Kind::CommandBufferStart, 4 + extra),
            2 => (Kind::CommandBufferEnd, 3 + extra),
            3 => (
                Kind::BarrierStart {
                    reason: Reason::from_word(at(i + 1)),
                },
                2 + extra,
            ),
            4 => {
                let second = at(i + 1);
                let any = |word: u32, bits: &[u32]| bits.iter().any(|bit| word >> bit & 1 == 1);
                // Bits of `rgp_sqtt_marker_barrier_end`.
                let kind = Kind::BarrierEnd {
                    waits: Waits {
                        vertex: any(first, &[28]),
                        pixel: any(first, &[29]) || any(second, &[29]),
                        compute: any(first, &[30]) || any(second, &[30]),
                        everything: any(first, &[27]) || any(second, &[28]),
                    },
                    caches: Caches {
                        flushed: any(second, &[4, 6, 8]),
                        invalidated: any(second, &[1, 2, 3, 5, 7, 9, 26]),
                    },
                    transitions: second >> 10 & 0xffff,
                };
                (kind, 2 + extra)
            }
            5 => {
                let data_type = first >> 12 & 0xff;
                if data_type == 1 {
                    (Kind::Pop, 1)
                } else {
                    let length = at(i + 1) as usize;
                    let words = length.div_ceil(4);
                    let bytes: Vec<u8> = (0..words)
                        .flat_map(|w| at(i + 2 + w).to_le_bytes())
                        .take(length)
                        .collect();
                    let text = String::from_utf8_lossy(&bytes)
                        .trim_end_matches('\0')
                        .to_string();
                    let kind = match data_type {
                        0 => Kind::Trigger(text),
                        2 => Kind::Push(text),
                        _ => Kind::ObjectName(text),
                    };
                    (kind, 2 + words)
                }
            }
            6 => (Kind::GeneralApi, 1 + extra),
            // Bits 7 to 13 of `rgp_sqtt_marker_layout_transition`; the one
            // after them only clears the mask of a new image.
            9 => (
                Kind::LayoutTransition {
                    rewrites: first >> 7 & 0x7f != 0,
                },
                2 + extra,
            ),
            0xc => (
                Kind::Bind {
                    compute: first >> 7 & 1 == 1,
                    hash: at(i + 1) as u64 | (at(i + 2) as u64) << 32,
                },
                3 + extra,
            ),
            other => (Kind::Unknown(other), 1),
        };
        out.push(Marker { clock, kind });
        i += size;
    }
    out
}
