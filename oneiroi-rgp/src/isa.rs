//! Just enough of the RDNA 3 instruction encodings to step through a
//! shader: how long each instruction is, which ones branch and where to,
//! and which token the thread trace reports for each.
//!
//! From AMD's "RDNA 3 Instruction Set Architecture" reference guide,
//! chapter "Microcode Formats".

/// The encodings, by the high bits of the first dword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Sop1,
    Sop2,
    Sopc,
    Sopk,
    Sopp,
    Vop1,
    Vop2,
    Vopc,
    Vop3,
    Vop3p,
    Vopd,
    Vinterp,
    Ldsdir,
    Smem,
    Ds,
    Mubuf,
    Mtbuf,
    Mimg,
    Flat,
    Exp,
}

pub fn format(w0: u32) -> Format {
    match w0 >> 23 {
        0x17d => return Format::Sop1,
        0x17e => return Format::Sopc,
        0x17f => return Format::Sopp,
        _ => {}
    }
    match w0 >> 24 {
        0xcc => return Format::Vop3p,
        0xcd => return Format::Vinterp,
        0xce => return Format::Ldsdir,
        _ => {}
    }
    match w0 >> 25 {
        0x3e => return Format::Vopc,
        0x3f => return Format::Vop1,
        _ => {}
    }
    if w0 >> 31 == 0 {
        return Format::Vop2;
    }
    match w0 >> 26 {
        0b110010 => Format::Vopd,
        0b110101 => Format::Vop3,
        0b110110 => Format::Ds,
        0b110111 => Format::Flat,
        0b111000 => Format::Mubuf,
        0b111010 => Format::Mtbuf,
        0b111100 => Format::Mimg,
        0b111101 => Format::Smem,
        0b111110 => Format::Exp,
        _ if w0 >> 28 == 0b1011 => Format::Sopk,
        _ => Format::Sop2,
    }
}

/// An operand field naming a 32-bit literal after the instruction.
const LITERAL: u32 = 255;
/// Operand fields naming DPP8 (233, 234) or DPP16 (250): one more dword.
fn is_dpp(src: u32) -> bool {
    matches!(src, 233 | 234 | 250)
}

/// The length in bytes of the instruction at the start of `code`, or
/// `None` if the code ends inside it.
pub fn length(code: &[u8]) -> Option<usize> {
    let word = |i: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            code.get(4 * i..4 * i + 4)?.try_into().ok()?,
        ))
    };
    let w0 = word(0)?;
    let vector_src = |src: u32| match src {
        LITERAL => 4,
        s if is_dpp(s) => 4,
        _ => 0,
    };
    let length = match format(w0) {
        Format::Sop1 => 4 + 4 * (w0 & 0xff == LITERAL) as usize,
        Format::Sop2 | Format::Sopc => {
            4 + 4 * (w0 & 0xff == LITERAL || w0 >> 8 & 0xff == LITERAL) as usize
        }
        // s_setreg_imm32_b32 carries its value as a literal.
        Format::Sopk => 4 + 4 * (w0 >> 23 & 0x1f == 19) as usize,
        Format::Sopp | Format::Ldsdir => 4,
        Format::Vop1 | Format::Vopc => 4 + vector_src(w0 & 0x1ff),
        Format::Vop2 => {
            // v_fmamk/fmaak f32 and f16 always carry a literal constant.
            let constant = matches!(w0 >> 25 & 0x3f, 0x2c | 0x2d | 0x37 | 0x38);
            4 + if constant { 4 } else { vector_src(w0 & 0x1ff) }
        }
        Format::Vop3 | Format::Vop3p => {
            let w1 = word(1)?;
            let srcs = [w1 & 0x1ff, w1 >> 9 & 0x1ff, w1 >> 18 & 0x1ff];
            8 + if srcs.contains(&LITERAL) || is_dpp(srcs[0]) {
                4
            } else {
                0
            }
        }
        Format::Vopd => {
            let w1 = word(1)?;
            // opX and opY: 1 is v_dual_fmaak, 2 v_dual_fmamk.
            let constant = matches!(w0 >> 22 & 0xf, 1 | 2) || matches!(w0 >> 17 & 0x1f, 1 | 2);
            let literal = w0 & 0x1ff == LITERAL || w1 & 0x1ff == LITERAL;
            8 + 4 * (constant || literal) as usize
        }
        // Bit 0: a dword of more registers for a non-sequential address. RDNA 2
        // counted up to three of them in bits 1 and 2.
        Format::Mimg => 8 + 4 * (w0 & 1) as usize,
        Format::Vinterp
        | Format::Smem
        | Format::Ds
        | Format::Mubuf
        | Format::Mtbuf
        | Format::Flat
        | Format::Exp => 8,
    };
    (code.len() >= length).then_some(length)
}

/// SOPP opcodes this reader needs.
pub mod sopp {
    pub const DELAY_ALU: u32 = 0x07;
    pub const WAITCNT_DEPCTR: u32 = 0x08;
    pub const WAITCNT: u32 = 0x09;
    pub const ROUND_MODE: u32 = 0x11;
    pub const DENORM_MODE: u32 = 0x12;
    pub const BRANCH: u32 = 0x20;
    /// The conditional branches run up to `CBRANCH_LAST`.
    pub const CBRANCH_FIRST: u32 = 0x21;
    pub const CBRANCH_LAST: u32 = 0x26;
}

/// SOPK opcodes this reader needs.
pub mod sopk {
    pub const VERSION: u32 = 0x01;
    pub const CALL: u32 = 0x14;
    /// `s_waitcnt_vscnt` to `s_waitcnt_lgkmcnt`.
    pub const WAITCNT_FIRST: u32 = 0x18;
    pub const WAITCNT_LAST: u32 = 0x1b;
}

/// SOP1 opcodes that set the program counter from registers.
pub mod sop1 {
    pub const SETPC: u32 = 0x48;
    pub const SWAPPC: u32 = 0x49;
    pub const RFE: u32 = 0x4a;
}

/// Which token the thread trace reports for an instruction, as
/// rocprof-trace-decoder sorts them (`source/trie.cpp`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// No token: `s_delay_alu`, and exports, whose tokens carry no wave.
    Silent,
    Salu,
    Smem,
    /// Buffer, image, global, scratch and flat memory.
    Vmem,
    /// LDS, also `lds_param_load`.
    Lds,
    Valu,
    /// `s_nop`, `s_sendmsg`, `s_barrier`, `s_endpgm` and the like.
    Immediate,
    /// `s_waitcnt` in its forms: an immediate that is always reported,
    /// so it keeps the walk in step.
    Wait,
    /// A branch: its target if taken.
    Branch {
        target: u64,
        conditional: bool,
    },
    /// Jumps to an address in registers (`s_setpc`, `s_swappc`, `s_call`).
    Indirect,
}

impl Class {
    /// A short name for the kind of instruction.
    pub fn name(self) -> &'static str {
        match self {
            Class::Wait => "wait",
            Class::Valu => "valu",
            Class::Salu => "salu",
            Class::Smem => "smem",
            Class::Vmem => "vmem",
            Class::Lds => "lds",
            Class::Branch { .. } => "branch",
            Class::Immediate => "other",
            Class::Silent | Class::Indirect => "?",
        }
    }
}

/// How the instruction of `length` bytes at the start of `code`, at byte
/// `at` of its code, shows in the trace.
pub fn class(code: &[u8], at: u64, length: usize) -> Class {
    let w0 = u32::from_le_bytes(code[..4].try_into().unwrap());
    match format(w0) {
        Format::Sopp => {
            let op = w0 >> 16 & 0x7f;
            let offset = (w0 & 0xffff) as i16 as i64;
            let target = (at as i64 + length as i64 + 4 * offset) as u64;
            match op {
                sopp::DELAY_ALU => Class::Silent,
                sopp::WAITCNT_DEPCTR | sopp::WAITCNT => Class::Wait,
                sopp::ROUND_MODE | sopp::DENORM_MODE => Class::Salu,
                sopp::BRANCH => Class::Branch {
                    target,
                    conditional: false,
                },
                sopp::CBRANCH_FIRST..=sopp::CBRANCH_LAST => Class::Branch {
                    target,
                    conditional: true,
                },
                _ => Class::Immediate,
            }
        }
        Format::Sopk => match w0 >> 23 & 0x1f {
            sopk::VERSION => Class::Immediate,
            sopk::CALL => Class::Indirect,
            sopk::WAITCNT_FIRST..=sopk::WAITCNT_LAST => Class::Wait,
            _ => Class::Salu,
        },
        Format::Sop1 => match w0 >> 8 & 0xff {
            sop1::SETPC | sop1::SWAPPC | sop1::RFE => Class::Indirect,
            _ => Class::Salu,
        },
        Format::Sop2 | Format::Sopc => Class::Salu,
        Format::Smem => Class::Smem,
        Format::Vop1
        | Format::Vop2
        | Format::Vopc
        | Format::Vop3
        | Format::Vop3p
        | Format::Vopd
        | Format::Vinterp => Class::Valu,
        Format::Ds | Format::Ldsdir => Class::Lds,
        Format::Mubuf | Format::Mtbuf | Format::Mimg | Format::Flat => Class::Vmem,
        Format::Exp => Class::Silent,
    }
}
