//! The pipelines of a capture: what each hardware stage of a shader uses
//! (registers, LDS, scratch), read from the metadata of its code object,
//! and how many waves of it fit on a SIMD.
//!
//! The driver's bind markers name a pipeline by the API's hash of it. The
//! `PsoCorrelation` chunk maps that to the internal hash which keys the
//! `CodeObject` chunks. A code object is an ELF whose `AMDGPU` note holds
//! the PAL metadata as MessagePack.

use serde::{Deserialize, Serialize};

use crate::rdf::{self, u32_at, u64_at};

#[derive(Clone, Debug, Serialize)]
pub struct Pipeline {
    /// The API's hash of it, as bind markers name it.
    pub api_hash: u64,
    /// One entry per hardware stage it runs on.
    pub stages: Vec<Stage>,
    /// Entry points in its code: (symbol, offset in `.text`).
    #[serde(skip)]
    pub entries: Vec<(String, u64)>,
    /// The machine code, for instruction timing.
    #[serde(skip)]
    pub text: Vec<u8>,
    /// The code object, to disassemble.
    #[serde(skip)]
    pub elf: Vec<u8>,
}

impl Pipeline {
    /// The GPU the code is for, such as `gfx1101`.
    pub fn target(&self) -> Option<String> {
        // `amdgcn-amd-amdpal--gfx1101`, or `amdgcn-unknown-amdpal-unknown-gfx1101`
        // from newer drivers.
        let at = self
            .elf
            .windows(5)
            .position(|w| w == b"-gfx1" || w == b"-gfx9")?
            + 1;
        let tail = &self.elf[at..];
        let end = tail.iter().position(|b| !b.is_ascii_alphanumeric())?;
        Some(String::from_utf8_lossy(&tail[..end]).into_owned())
    }

    /// The text of each instruction by offset, from `llvm-objdump` (or the
    /// one `ONEIROI_OBJDUMP` names, such as the one RGA ships in
    /// `utils\lc\opencl\bin`). Empty if it can't be run.
    pub fn disassemble(&self) -> std::collections::HashMap<u64, String> {
        let mut out = std::collections::HashMap::new();
        let Some(target) = self.target() else {
            return out;
        };
        let path = std::env::temp_dir().join(format!("oneiroi-rgp-{:016x}.elf", self.api_hash));
        if std::fs::write(&path, &self.elf).is_err() {
            return out;
        }
        let objdump = std::env::var("ONEIROI_OBJDUMP").unwrap_or_else(|_| "llvm-objdump".into());
        let output = std::process::Command::new(objdump)
            .arg("-d")
            .arg(format!("--mcpu={target}"))
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(&path);
        let Ok(output) = output else {
            return out;
        };
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            // `\tv_add_f32 v0, v1, v2   // 000000000010: 06000501`
            let Some((text, comment)) = line.rsplit_once("// ") else {
                continue;
            };
            let Some((offset, _)) = comment.split_once(':') else {
                continue;
            };
            if let Ok(offset) = u64::from_str_radix(offset.trim(), 16) {
                out.insert(offset, text.trim().to_string());
            }
        }
        out
    }

    /// Where the code of hardware stage `stage` starts.
    pub fn entry(&self, stage: &str) -> Option<u64> {
        let symbol = format!("_amdgpu_{stage}_main");
        match self.entries.as_slice() {
            [(_, only)] => Some(*only),
            many => many.iter().find(|(n, _)| *n == symbol).map(|&(_, at)| at),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    /// The hardware stage: `cs`, `gs` (also mesh shaders), `ps`...
    pub name: String,
    pub vgprs: u32,
    pub sgprs: u32,
    /// LDS bytes per workgroup.
    pub lds: u32,
    /// Scratch bytes per thread: registers spilled to memory.
    pub scratch: u32,
    pub wave_size: u32,
    pub wgp_mode: bool,
    /// Threads per workgroup, for compute.
    pub threads: Option<[u32; 3]>,
}

/// What occupancy depends on, from the `AsicInfo` chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub vgprs_per_simd: u32,
    pub waves_per_simd: u32,
    pub simds_per_cu: u32,
    pub cus_per_engine: u32,
    pub vgpr_granule: u32,
    pub min_vgprs: u32,
    pub lds_per_cu: u32,
}

impl Default for Limits {
    /// RDNA 3 with the large register file (Navi 31/32).
    fn default() -> Self {
        Self {
            vgprs_per_simd: 1536,
            waves_per_simd: 16,
            simds_per_cu: 2,
            cus_per_engine: 20,
            vgpr_granule: 24,
            min_vgprs: 24,
            lds_per_cu: 64 * 1024,
        }
    }
}

impl Limits {
    /// Reads `AsicInfo` as RDF captures lay it out: four u64 clocks, then
    /// i32 fields from byte 48 (device, revision, VGPRs per SIMD, SGPRs per
    /// SIMD, shader engines, CUs per engine, SIMDs per CU, waves per SIMD,
    /// minimum VGPR allocation, VGPR granule).
    pub fn read(asic: &[u8]) -> Self {
        let mut limits = Self::default();
        if asic.len() >= 48 + 40 {
            let at = |i: usize| u32_at(asic, 48 + 4 * i);
            limits.vgprs_per_simd = at(2);
            limits.cus_per_engine = at(5);
            limits.simds_per_cu = at(6);
            limits.waves_per_simd = at(7);
            limits.min_vgprs = at(8);
            limits.vgpr_granule = at(9);
        }
        limits
    }
}

impl Stage {
    /// How many waves of this stage fit on one SIMD at once, limited by
    /// VGPRs and LDS. An estimate in the way of RGP's theoretical
    /// occupancy, not a measurement.
    pub fn occupancy(&self, limits: &Limits) -> u32 {
        let granule = limits.vgpr_granule.max(1);
        // A wave of 64 takes two lanes' worth of each register. Both sizes
        // are allocated in the same steps, so 12 registers at a time.
        let vgprs = self.vgprs * if self.wave_size == 64 { 2 } else { 1 };
        let per_wave = vgprs.max(limits.min_vgprs).div_ceil(granule) * granule;
        let mut waves = limits
            .waves_per_simd
            .min(limits.vgprs_per_simd / per_wave.max(1));
        if let (Some(threads), true) = (self.threads, self.lds > 0) {
            let lds_per = if self.wgp_mode { 2 } else { 1 } * limits.lds_per_cu;
            let simds = if self.wgp_mode { 2 } else { 1 } * limits.simds_per_cu;
            let groups = lds_per / self.lds;
            let waves_per_group = (threads[0] * threads[1] * threads[2]).div_ceil(self.wave_size);
            waves = waves.min(groups * waves_per_group / simds.max(1));
        }
        waves
    }

    /// A short line: `cs v84 s47 lds2048 scratch64 w64 occ4`.
    pub fn describe(&self, limits: &Limits) -> String {
        let mut out = format!("{} v{} s{}", self.name, self.vgprs, self.sgprs);
        if self.lds > 0 {
            out += &format!(" lds{}", self.lds);
        }
        if self.scratch > 0 {
            out += &format!(" scratch{}", self.scratch);
        }
        out + &format!(" w{} occ{}", self.wave_size, self.occupancy(limits))
    }
}

/// The pipelines of a capture which has code objects for them.
pub fn read_all(file: &[u8], chunks: &[rdf::Chunk]) -> Vec<Pipeline> {
    // API hash -> internal hash, 96 byte records.
    let mut correlation: Vec<(u64, [u8; 16])> = Vec::new();
    for chunk in chunks.iter().filter(|c| c.id == "PsoCorrelation") {
        let data = &file[chunk.data.clone()];
        for record in data.as_chunks::<96>().0 {
            correlation.push((u64_at(record, 8), record[16..32].try_into().unwrap()));
        }
    }
    let mut out = Vec::new();
    for chunk in chunks
        .iter()
        .filter(|c| c.id == "CodeObject" && c.header.len() >= 24)
    {
        let hash: [u8; 16] = file[chunk.header.start + 8..chunk.header.start + 24]
            .try_into()
            .unwrap();
        let Some(&(api_hash, _)) = correlation.iter().find(|(_, h)| *h == hash) else {
            continue;
        };
        if let Some(mut pipeline) = read_code_object(&file[chunk.data.clone()]) {
            pipeline.api_hash = api_hash;
            out.push(pipeline);
        }
    }
    out
}

/// Reads an ELF code object: its stages from the metadata note, its entry
/// symbols and its `.text`.
pub fn read_code_object(elf: &[u8]) -> Option<Pipeline> {
    let sections = elf_sections(elf)?;
    let mut stages = Vec::new();
    let mut entries = Vec::new();
    let mut text = Vec::new();
    let names = sections.get(u16_at(elf, 0x3e)? as usize)?;
    let name_of = |s: &Section| -> Option<String> {
        let at = names.offset + s.name as usize;
        let bytes = elf.get(at..)?;
        let end = bytes.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    };
    for section in &sections {
        let bytes = elf.get(section.offset..section.offset + section.size)?;
        match (section.kind, name_of(section).as_deref()) {
            (7, _) => {
                for (name, kind, desc) in notes(bytes) {
                    if name == b"AMDGPU" && kind == 32 {
                        stages = stages_from_metadata(&msgpack::read(desc)?);
                    }
                }
            }
            (_, Some(".text")) => text = bytes.to_vec(),
            (2, _) => {
                // A symbol table: its strings are in the section it links.
                let strings = sections.get(section.link as usize)?;
                for symbol in bytes.as_chunks::<24>().0 {
                    let name_at = strings.offset + u32_at(symbol, 0) as usize;
                    let tail = elf.get(name_at..)?;
                    let end = tail.iter().position(|&b| b == 0)?;
                    let name = String::from_utf8_lossy(&tail[..end]).into_owned();
                    if symbol[4] & 0xf == 2 {
                        entries.push((name, u64_at(symbol, 8)));
                    }
                }
            }
            _ => {}
        }
    }
    Some(Pipeline {
        api_hash: 0,
        stages,
        entries,
        text,
        elf: elf.to_vec(),
    })
}

struct Section {
    name: u32,
    kind: u32,
    link: u32,
    offset: usize,
    size: usize,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn elf_sections(elf: &[u8]) -> Option<Vec<Section>> {
    if elf.get(..4)? != b"\x7fELF" || elf[4] != 2 {
        return None;
    }
    let table = u64_at(elf.get(..0x30)?, 0x28) as usize;
    let size = u16_at(elf, 0x3a)? as usize;
    let count = u16_at(elf, 0x3c)? as usize;
    (0..count)
        .map(|i| {
            let s = elf.get(table + i * size..table + (i + 1) * size)?;
            Some(Section {
                name: u32_at(s, 0),
                kind: u32_at(s, 4),
                offset: u64_at(s, 0x18) as usize,
                size: u64_at(s, 0x20) as usize,
                link: u32_at(s, 0x28),
            })
        })
        .collect()
}

/// The notes of a note section: (name, type, description).
fn notes(mut bytes: &[u8]) -> Vec<(&[u8], u32, &[u8])> {
    let mut out = Vec::new();
    while bytes.len() >= 12 {
        let name_size = u32_at(bytes, 0) as usize;
        let desc_size = u32_at(bytes, 4) as usize;
        let kind = u32_at(bytes, 8);
        let name_end = 12 + name_size.next_multiple_of(4);
        let desc_end = name_end + desc_size.next_multiple_of(4);
        let (Some(name), Some(desc)) = (
            bytes.get(12..12 + name_size),
            bytes.get(name_end..name_end + desc_size),
        ) else {
            break;
        };
        out.push((name.strip_suffix(&[0]).unwrap_or(name), kind, desc));
        bytes = bytes.get(desc_end..).unwrap_or(&[]);
    }
    out
}

pub(crate) fn stages_from_metadata(metadata: &msgpack::Value) -> Vec<Stage> {
    let Some(pipeline) = metadata
        .get("amdpal.pipelines")
        .and_then(|p| p.array())
        .and_then(|p| p.first())
    else {
        return Vec::new();
    };
    let Some(stages) = pipeline.get(".hardware_stages").and_then(|s| s.map()) else {
        return Vec::new();
    };
    stages
        .iter()
        .filter_map(|(name, stage)| {
            let int = |key: &str| stage.get(key).and_then(msgpack::Value::int).unwrap_or(0) as u32;
            let threads = stage
                .get(".threadgroup_dimensions")
                .and_then(|t| t.array())
                .filter(|t| t.len() == 3)
                .map(|t| [0, 1, 2].map(|i| t[i].int().unwrap_or(1) as u32));
            Some(Stage {
                name: name.str()?.trim_start_matches('.').to_string(),
                vgprs: int(".vgpr_count"),
                sgprs: int(".sgpr_count"),
                lds: int(".lds_size"),
                scratch: int(".scratch_memory_size"),
                wave_size: match int(".wavefront_size") {
                    0 => 64,
                    n => n,
                },
                wgp_mode: matches!(stage.get(".wgp_mode"), Some(msgpack::Value::Bool(true))),
                threads,
            })
        })
        .collect()
}

/// Just enough MessagePack for PAL's metadata.
pub mod msgpack {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Value {
        Nil,
        Bool(bool),
        Int(i128),
        Float(f64),
        Str(String),
        Bin(Vec<u8>),
        Array(Vec<Value>),
        Map(Vec<(Value, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            self.map()?
                .iter()
                .find(|(k, _)| k.str() == Some(key))
                .map(|(_, v)| v)
        }

        pub fn map(&self) -> Option<&[(Value, Value)]> {
            match self {
                Value::Map(m) => Some(m),
                _ => None,
            }
        }

        pub fn array(&self) -> Option<&[Value]> {
            match self {
                Value::Array(a) => Some(a),
                _ => None,
            }
        }

        pub fn str(&self) -> Option<&str> {
            match self {
                Value::Str(s) => Some(s),
                _ => None,
            }
        }

        pub fn int(&self) -> Option<i128> {
            match self {
                Value::Int(i) => Some(*i),
                _ => None,
            }
        }
    }

    /// Reads one value from the start of `bytes`.
    pub fn read(bytes: &[u8]) -> Option<Value> {
        let mut at = 0;
        value(bytes, &mut at)
    }

    fn take<'a>(bytes: &'a [u8], at: &mut usize, n: usize) -> Option<&'a [u8]> {
        let out = bytes.get(*at..*at + n)?;
        *at += n;
        Some(out)
    }

    fn uint(bytes: &[u8], at: &mut usize, n: usize) -> Option<u64> {
        Some(
            take(bytes, at, n)?
                .iter()
                .fold(0u64, |acc, &b| acc << 8 | b as u64),
        )
    }

    fn value(bytes: &[u8], at: &mut usize) -> Option<Value> {
        let tag = *take(bytes, at, 1)?.first()?;
        let string = |bytes: &[u8], at: &mut usize, n: usize| {
            Some(Value::Str(
                String::from_utf8_lossy(take(bytes, at, n)?).into_owned(),
            ))
        };
        let array = |bytes: &[u8], at: &mut usize, n: usize| {
            (0..n)
                .map(|_| value(bytes, at))
                .collect::<Option<Vec<_>>>()
                .map(Value::Array)
        };
        let map = |bytes: &[u8], at: &mut usize, n: usize| {
            (0..n)
                .map(|_| Some((value(bytes, at)?, value(bytes, at)?)))
                .collect::<Option<Vec<_>>>()
                .map(Value::Map)
        };
        match tag {
            0x00..=0x7f => Some(Value::Int(tag as i128)),
            0x80..=0x8f => map(bytes, at, (tag & 0xf) as usize),
            0x90..=0x9f => array(bytes, at, (tag & 0xf) as usize),
            0xa0..=0xbf => string(bytes, at, (tag & 0x1f) as usize),
            0xc0 => Some(Value::Nil),
            0xc2 => Some(Value::Bool(false)),
            0xc3 => Some(Value::Bool(true)),
            0xc4..=0xc6 => {
                let n = uint(bytes, at, 1 << (tag - 0xc4))? as usize;
                Some(Value::Bin(take(bytes, at, n)?.to_vec()))
            }
            0xca => Some(Value::Float(
                f32::from_bits(uint(bytes, at, 4)? as u32) as f64
            )),
            0xcb => Some(Value::Float(f64::from_bits(uint(bytes, at, 8)?))),
            0xcc..=0xcf => Some(Value::Int(uint(bytes, at, 1 << (tag - 0xcc))? as i128)),
            0xd0..=0xd3 => {
                let n = 1usize << (tag - 0xd0);
                let raw = uint(bytes, at, n)?;
                let shift = 64 - 8 * n as u32;
                Some(Value::Int(((raw << shift) as i64 >> shift) as i128))
            }
            0xd9..=0xdb => {
                let n = uint(bytes, at, 1 << (tag - 0xd9))? as usize;
                string(bytes, at, n)
            }
            0xdc | 0xdd => {
                let n = uint(bytes, at, 2 << (tag - 0xdc))? as usize;
                array(bytes, at, n)
            }
            0xde | 0xdf => {
                let n = uint(bytes, at, 2 << (tag - 0xde))? as usize;
                map(bytes, at, n)
            }
            0xe0..=0xff => Some(Value::Int((tag as i8) as i128)),
            // Extensions aren't used by PAL.
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Pipeline;

    fn with_triple(triple: &[u8]) -> Pipeline {
        let mut elf = b"\x7fELF....".to_vec();
        elf.extend_from_slice(triple);
        elf.push(0);
        Pipeline {
            api_hash: 0,
            stages: Vec::new(),
            entries: Vec::new(),
            text: Vec::new(),
            elf,
        }
    }

    /// The GPU is found in the target triple of older and newer drivers.
    #[test]
    fn the_target_is_found_in_either_triple() {
        for triple in [
            &b"amdgcn-amd-amdpal--gfx1101"[..],
            b"amdgcn-unknown-amdpal-unknown-gfx1101",
        ] {
            assert_eq!(with_triple(triple).target().as_deref(), Some("gfx1101"));
        }
        assert_eq!(
            with_triple(b"amdgcn-amd-amdpal--gfx90a")
                .target()
                .as_deref(),
            Some("gfx90a")
        );
    }
}
