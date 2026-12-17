//! The thread trace (SQTT) of one shader engine, as RDNA 3 (gfx11) writes
//! it: a stream of tokens of 4 to 64 bits, read from the lowest bit up in
//! steps of 4 bits. The low 8 bits of what is left say which token comes
//! next; every token but a few carries a delta which moves the clock of the
//! shader engine on.
//!
//! The encodings are AMD's, from the MIT licensed rocprof-trace-decoder
//! (<https://github.com/ROCm/rocm-systems>, gfx10 tokens with the gfx11
//! changes), and agree with tinygrad's decoder
//! (`tinygrad/renderer/amd/sqtt.py`), which also has the two tokens of
//! instruction tracing (`AluExec`, `VmemExec`) the public table leaves out.

/// The kinds of token. Names follow rocprof-trace-decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Token {
    /// A pattern no encoding has: the rest of the stream can't be read.
    Unknown,
    Nop,
    Inst,
    ValuInst,
    ImmOne,
    Immediate,
    WaveReady,
    NewPc,
    WaveStart,
    WaveStartExt,
    WaveAlloc,
    WaveEnd,
    ShaderData,
    ShaderDataShort,
    UtilCounter,
    /// A short step of the clock.
    Time,
    Misc,
    Event,
    EventSync,
    /// A register written, by the command processor or the SPI.
    Reg,
    /// A register state captured, such as a dispatch initiator.
    RegInit,
    /// A long step of the clock, or a sample of the 100 MHz GPU timestamp.
    Timestamp,
    Header,
    AluExec,
    VmemExec,
}

/// How a token is laid out: its pattern in the low bits, its length, and
/// the bits of its clock delta.
#[derive(Clone, Copy)]
struct Encoding {
    token: Token,
    pattern: u8,
    pattern_bits: u8,
    bits: u8,
    delta_lo: u8,
    delta_bits: u8,
}

const fn encoding(
    token: Token,
    pattern: u8,
    pattern_bits: u8,
    bits: u8,
    delta: (u8, u8),
) -> Encoding {
    Encoding {
        token,
        pattern,
        pattern_bits,
        bits,
        delta_lo: delta.0,
        delta_bits: delta.1 - delta.0,
    }
}

/// The gfx11 encodings. No pattern is the start of another, so their order
/// doesn't matter.
const ENCODINGS: [Encoding; 24] = [
    encoding(Token::Inst, 0b010, 3, 20, (4, 7)),
    encoding(Token::ValuInst, 0b011, 3, 12, (3, 6)),
    encoding(Token::ImmOne, 0b1101, 4, 12, (4, 7)),
    encoding(Token::Immediate, 0b00100, 5, 24, (5, 8)),
    encoding(Token::WaveReady, 0b10100, 5, 24, (5, 8)),
    encoding(Token::NewPc, 0b0100001, 7, 64, (8, 11)),
    encoding(Token::WaveStart, 0b01100, 5, 32, (5, 7)),
    encoding(Token::WaveStartExt, 0b11100, 5, 48, (5, 7)),
    encoding(Token::WaveAlloc, 0b00101, 5, 20, (5, 8)),
    encoding(Token::WaveEnd, 0b10101, 5, 20, (5, 8)),
    encoding(Token::ShaderData, 0b00110, 5, 52, (5, 8)),
    encoding(Token::ShaderDataShort, 0b10110, 5, 28, (5, 8)),
    encoding(Token::UtilCounter, 0b0110001, 7, 48, (7, 9)),
    encoding(Token::Time, 0b1000, 4, 8, (4, 8)),
    encoding(Token::Nop, 0b0000, 4, 4, (0, 0)),
    encoding(Token::Misc, 0b1010001, 7, 24, (7, 16)),
    encoding(Token::Event, 0b01100001, 8, 24, (8, 11)),
    encoding(Token::EventSync, 0b11100001, 8, 32, (8, 11)),
    encoding(Token::Reg, 0b1001, 4, 64, (4, 7)),
    encoding(Token::RegInit, 0b1110001, 7, 64, (7, 10)),
    encoding(Token::Timestamp, 0b0000001, 7, 48, (12, 48)),
    encoding(Token::Header, 0b0010001, 7, 64, (0, 0)),
    encoding(Token::AluExec, 0b1110, 4, 8, (4, 6)),
    encoding(Token::VmemExec, 0b1111, 4, 8, (4, 6)),
];

const UNKNOWN: Encoding = encoding(Token::Unknown, 0, 0, 4, (0, 0));

/// The encoding for each value of the low 8 bits.
const TABLE: [Encoding; 256] = {
    let mut table = [UNKNOWN; 256];
    let mut e = 0;
    while e < ENCODINGS.len() {
        let encoding = ENCODINGS[e];
        let mut byte = encoding.pattern as usize;
        while byte < 256 {
            table[byte] = encoding;
            byte += 1 << encoding.pattern_bits;
        }
        e += 1;
    }
    table
};

/// One token: its kind, the shader engine's clock after it, and its bits
/// (only the low `bits` of the token are set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub token: Token,
    pub clock: u64,
    pub bits: u64,
}

impl Packet {
    /// For a [`Token::Timestamp`]: the GPU timestamp it samples, if it is
    /// one (`rt` set, `pl` clear) rather than a step of the clock.
    pub fn realtime(&self) -> Option<u64> {
        (self.token == Token::Timestamp && self.rt() && !self.pl())
            .then_some(self.bits >> 12 & 0xf_ffff_ffff)
    }

    /// For a [`Token::Timestamp`]: whether the trace lost packets here,
    /// as its buffer filled faster than it was written out.
    pub fn lost(&self) -> bool {
        self.token == Token::Timestamp && !self.rt() && self.pl()
    }

    fn rt(&self) -> bool {
        self.bits >> 9 & 1 == 1
    }

    fn pl(&self) -> bool {
        self.bits >> 8 & 1 == 1
    }
}

/// The tokens of a stream, in order. Stops at its end or at the first
/// [`Token::Unknown`], which it yields.
pub struct Tokens {
    bytes: Vec<u8>,
    bit: usize,
    end: usize,
    clock: u64,
    done: bool,
}

impl Tokens {
    pub fn new(stream: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(stream.len() + 16);
        bytes.extend_from_slice(stream);
        bytes.resize(stream.len() + 16, 0);
        Self {
            bytes,
            bit: 0,
            end: stream.len() * 8,
            clock: 0,
            done: false,
        }
    }

    /// The 64 bits from `self.bit` up.
    fn window(&self) -> u64 {
        let at = self.bit >> 3;
        let shift = self.bit & 7;
        let lo = u64::from_le_bytes(self.bytes[at..at + 8].try_into().unwrap());
        let hi = u64::from_le_bytes(self.bytes[at + 8..at + 16].try_into().unwrap());
        match shift {
            0 => lo,
            _ => lo >> shift | hi << (64 - shift),
        }
    }
}

impl Tokens {
    /// The bit the next token starts at.
    pub fn position(&self) -> usize {
        self.bit
    }
}

impl Iterator for Tokens {
    type Item = Packet;

    fn next(&mut self) -> Option<Packet> {
        while !self.done && self.bit < self.end {
            let window = self.window();
            let encoding = TABLE[(window & 0xff) as usize];
            self.bit += encoding.bits as usize;
            let bits = match encoding.bits {
                64 => window,
                n => window & ((1 << n) - 1),
            };
            let delta = bits >> encoding.delta_lo & ((1 << encoding.delta_bits) - 1);
            match encoding.token {
                Token::Nop => continue,
                Token::Unknown => self.done = true,
                Token::Time => self.clock += delta + 4,
                Token::Timestamp => {
                    let packet = Packet {
                        token: Token::Timestamp,
                        clock: self.clock,
                        bits,
                    };
                    if !packet.rt() {
                        self.clock += delta;
                    }
                }
                _ => self.clock += delta,
            }
            return Some(Packet {
                token: encoding.token,
                clock: self.clock,
                bits,
            });
        }
        None
    }
}

/// The fields of the tokens this reader uses, as rocprof-trace-decoder
/// lays them out (`gfx10token.h`).
pub mod field {
    /// Where a wave runs, packed the same way for its start and its end:
    /// shader array, SIMD, WGP and wave slot.
    pub fn wave_start_slot(bits: u64) -> u32 {
        (bits >> 7 & 0x7ff) as u32
    }

    pub fn wave_end_slot(bits: u64) -> u32 {
        let sa = bits >> 8 & 1;
        let simd = bits >> 9 & 3;
        let wgp = bits >> 11 & 7;
        let wave = bits >> 15 & 31;
        (sa | simd << 1 | wgp << 3 | wave << 6) as u32
    }

    /// For a wave of the graphics micro engine, its `queue` and `pipe`
    /// fields together: which hardware stage runs it (6 is compute, 2 the
    /// geometry stage which also runs mesh shaders).
    pub fn wave_start_stage(bits: u64) -> u32 {
        (bits >> 18 & 0xf) as u32
    }

    /// For a wave of a compute micro engine, its pipe.
    pub fn wave_start_pipe(bits: u64) -> u8 {
        (bits >> 21 & 3) as u8
    }

    /// Whether a starting wave is from a compute micro engine (async
    /// compute) rather than the graphics one.
    pub fn wave_start_async(bits: u64) -> bool {
        bits >> 23 & 1 == 1
    }

    /// A register write: (queue as micro engine and pipe, whether it is a
    /// compute register, the register, the value). Compute registers are
    /// numbered from `COMPUTE_DISPATCH_INITIATOR` (0).
    pub fn reg(bits: u64) -> ((u8, u8), bool, u32, u32) {
        let queue = ((bits >> 9 & 3) as u8, (bits >> 7 & 3) as u8);
        let compute = bits >> 15 & 1 == 1;
        let register = (bits >> 16 & 0xffff) as u32;
        (queue, compute, register, (bits >> 32) as u32)
    }

    /// A captured dispatch initiator which starts a compute dispatch: its
    /// queue and value. The command processor records it as it issues the
    /// dispatch.
    pub fn dispatch_initiator(bits: u64) -> Option<((u8, u8), u32)> {
        let kind = bits >> 18 & 3;
        let data = (bits >> 20 & 0xffff_ffff) as u32;
        (kind == 2 && data & 1 == 1).then(|| {
            let queue = ((bits >> 16 & 3) as u8, (bits >> 14 & 3) as u8);
            (queue, data)
        })
    }

    /// The unit of a [`Token::Header`] whose instructions are traced, as
    /// [`slot_unit`] gives it for a wave.
    pub fn traced_unit(bits: u64) -> u32 {
        let simd = bits >> 13 & 3;
        let wgp = bits >> 15 & 7;
        let sa = bits >> 19 & 1;
        (sa | simd << 1 | wgp << 3) as u32
    }

    /// The shader array, SIMD and WGP of a wave slot, without the wave.
    pub fn slot_unit(slot: u32) -> u32 {
        slot & 0x3f
    }

    /// `Inst`: the wave slot and what kind of instruction.
    pub fn inst(bits: u64) -> (u32, u32) {
        ((bits >> 8 & 0x1f) as u32, (bits >> 13 & 0x7f) as u32)
    }

    /// `ValuInst` and `ImmOne`: the wave slot.
    pub fn inst_wave(bits: u64) -> u32 {
        (bits >> 7 & 0x1f) as u32
    }

    /// `Immediate`: the wave slots which each issued an instruction.
    pub fn immediate_mask(bits: u64) -> u32 {
        (bits >> 8 & 0xffff) as u32
    }
}

/// What a traced wave's instruction token says it issued, after
/// rocprof-trace-decoder's `gfx11wave.cpp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Issued {
    Salu,
    Smem,
    /// Vector memory, also flat (they report alike).
    Vmem,
    Lds,
    Valu,
    /// A branch taken.
    Taken,
    NotTaken,
    /// `ImmOne` and `Immediate` tokens, barriers and messages.
    Immediate,
}

impl Issued {
    /// The kind an `Inst` token's operation code reports, or `None` for
    /// those that name no instruction of the wave: export requests,
    /// traps, and memory instructions of other SIMDs.
    pub fn of_inst(op: u32) -> Option<Issued> {
        Some(match op {
            // salu, s_branch ("jump"), salu without exec
            0x00 | 0x05 | 0x07 => Issued::Salu,
            0x01 | 0x02 => Issued::Smem,
            0x03 => Issued::Taken,
            0x04 => Issued::NotTaken,
            // message, barrier
            0x09 | 0x13 => Issued::Immediate,
            // valu kinds, interpolation
            0x0a..=0x12 => Issued::Valu,
            // flat, global, buffer, image, ray tracing
            0x1c..=0x28 | 0x2f..=0x42 | 0x44..=0x4e | 0x67..=0x6a => Issued::Vmem,
            0x29..=0x2e | 0x6e | 0x6f | 0x76 => Issued::Lds,
            // wmma; v_cmpx and other VALU writing exec
            0x6c | 0x6d | 0x73 | 0x74 => Issued::Valu,
            // subvector loops, s_*_saveexec, s_rfe
            0x70 | 0x71 | 0x72 | 0x75 => Issued::Salu,
            _ => return None,
        })
    }
}
