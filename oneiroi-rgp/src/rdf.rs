//! The container of a capture: AMD's RDF, a list of named chunks.
//!
//! Laid out in `docs/specification.md` of
//! <https://github.com/GPUOpen-Drivers/libamdrdf>: a 32 byte header which
//! points at an index of 64 byte entries, each naming a chunk and where its
//! header and data are.

use std::ops::Range;

/// One chunk of the file: its name, version and where its parts are.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub id: String,
    pub version: u32,
    pub header: Range<usize>,
    pub data: Range<usize>,
}

#[derive(Debug)]
pub enum Error {
    NotRdf,
    Truncated,
    /// The chunk is compressed with zstd, which this reader does not do.
    Compressed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotRdf => write!(f, "not an RDF capture (RGP 2.x, magic \"AMD_RDF \")"),
            Error::Truncated => write!(f, "the file ends inside its index or a chunk"),
            Error::Compressed(id) => {
                write!(f, "chunk {id} is zstd compressed, which is not supported")
            }
        }
    }
}

const MAGIC: &[u8; 8] = b"AMD_RDF ";
const ENTRY: usize = 64;

/// Lists the chunks of `file`, in the order of its index.
pub fn chunks(file: &[u8]) -> Result<Vec<Chunk>, Error> {
    if file.len() < 32 || &file[..8] != MAGIC {
        return Err(Error::NotRdf);
    }
    let offset = i64_at(file, 16) as usize;
    let size = i64_at(file, 24) as usize;
    let index = file.get(offset..offset + size).ok_or(Error::Truncated)?;
    let mut out = Vec::with_capacity(size / ENTRY);
    for entry in index.as_chunks::<ENTRY>().0 {
        let name = &entry[..16];
        let end = name.iter().position(|&b| b == 0).unwrap_or(16);
        let id = String::from_utf8_lossy(&name[..end]).into_owned();
        if entry[16] != 0 {
            return Err(Error::Compressed(id));
        }
        let range = |at: usize| {
            let start = i64_at(entry, at) as usize;
            let len = i64_at(entry, at + 8) as usize;
            match start.checked_add(len) {
                Some(end) if end <= file.len() => Ok(start..end),
                _ => Err(Error::Truncated),
            }
        };
        out.push(Chunk {
            id,
            version: u32_at(entry, 20),
            header: range(24)?,
            data: range(40)?,
        });
    }
    Ok(out)
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

pub(crate) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn i64_at(bytes: &[u8], at: usize) -> i64 {
    u64_at(bytes, at) as i64
}
