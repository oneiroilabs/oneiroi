//! Reading Radiance `.hdr` files: what most HDRIs come as.

use std::fmt;

use glam::Vec3;

/// An image of light, row by row from the top, wrapped around the sphere
/// the equirectangular way: see [`Environment::from_equirect`](super::Environment::from_equirect).
#[derive(Debug, Clone, PartialEq)]
pub struct Equirect {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<[f32; 3]>,
}

impl Equirect {
    /// The image at most `width` texels wide, and lower by as much: each
    /// texel the mean of those it covers, so that it gives the same light.
    /// One which is no wider stays as it is.
    pub fn shrunk(self, width: u32) -> Self {
        let width = width.max(1);
        if self.width <= width {
            return self;
        }
        let scaled = u64::from(self.height) * u64::from(width) / u64::from(self.width);
        let height = (scaled as u32).max(1);
        // Where the texels of a new one start, of `new` made from `old`.
        let start = |at: u32, new: u32, old: u32| {
            (u64::from(at) * u64::from(old) / u64::from(new)) as usize
        };
        let columns: Vec<usize> = (0..=width).map(|x| start(x, width, self.width)).collect();
        let mut texels = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            let rows = start(y, height, self.height)..start(y + 1, height, self.height);
            let mut sums = vec![Vec3::ZERO; width as usize];
            for row in rows.clone() {
                let row = &self.texels[row * self.width as usize..][..self.width as usize];
                for (sum, span) in sums.iter_mut().zip(columns.windows(2)) {
                    for &texel in &row[span[0]..span[1]] {
                        *sum += Vec3::from_array(texel);
                    }
                }
            }
            texels.extend(
                sums.iter().zip(columns.windows(2)).map(|(sum, span)| {
                    (*sum / (rows.len() * (span[1] - span[0])) as f32).to_array()
                }),
            );
        }
        Self {
            width,
            height,
            texels,
        }
    }
}

/// Why a file is no `.hdr` this can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HdrError(pub &'static str);

impl fmt::Display for HdrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a Radiance .hdr file this can read: {}", self.0)
    }
}

impl std::error::Error for HdrError {}

/// Reads a Radiance `.hdr` file of RGBE texels, flat or run-length encoded,
/// whose rows go from the top down (`-Y height +X width`).
pub fn read_hdr(bytes: &[u8]) -> Result<Equirect, HdrError> {
    let mut at = 0;
    let mut line = || -> Result<&[u8], HdrError> {
        let rest = &bytes[at..];
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or(HdrError("the header does not end"))?;
        at += end + 1;
        Ok(&rest[..end])
    };
    let first = line()?;
    if !first.starts_with(b"#?") {
        return Err(HdrError("no #? at the start"));
    }
    loop {
        let header = line()?;
        if header.is_empty() {
            break;
        }
        if header.starts_with(b"FORMAT=") && header != b"FORMAT=32-bit_rle_rgbe" {
            return Err(HdrError("only RGBE texels"));
        }
    }
    let size = std::str::from_utf8(line()?).map_err(|_| HdrError("the size is no text"))?;
    let parts: Vec<&str> = size.split_whitespace().collect();
    let (height, width) = match parts.as_slice() {
        ["-Y", height, "+X", width] => (height, width),
        _ => return Err(HdrError("only rows from the top, left to right")),
    };
    let parse = |text: &str| {
        text.parse::<u32>()
            .map_err(|_| HdrError("the size is no number"))
    };
    let (width, height) = (parse(width)?, parse(height)?);
    if width == 0 || height == 0 || width > 1 << 15 || height > 1 << 15 {
        return Err(HdrError("the size is out of range"));
    }

    let mut data = &bytes[at..];
    let mut texels = Vec::with_capacity(width as usize * height as usize);
    let mut row = vec![[0u8; 4]; width as usize];
    let mut take = |count: usize| -> Result<&[u8], HdrError> {
        if data.len() < count {
            return Err(HdrError("the texels end early"));
        }
        let (taken, rest) = data.split_at(count);
        data = rest;
        Ok(taken)
    };
    for _ in 0..height {
        let start = take(4)?;
        let rle = (8..32768).contains(&width)
            && start[0] == 2
            && start[1] == 2
            && u32::from(start[2]) << 8 | u32::from(start[3]) == width;
        if rle {
            // Each channel of the row in runs: a count above 128 repeats
            // the next byte, any other count is that many bytes as they are.
            for channel in 0..4 {
                let mut x = 0;
                while x < width as usize {
                    let count = take(1)?[0] as usize;
                    let (run, repeat) = match count > 128 {
                        true => (count - 128, true),
                        false => (count, false),
                    };
                    if run == 0 || x + run > width as usize {
                        return Err(HdrError("a run is out of the row"));
                    }
                    match repeat {
                        true => {
                            let value = take(1)?[0];
                            row[x..x + run]
                                .iter_mut()
                                .for_each(|texel| texel[channel] = value);
                        }
                        false => {
                            let values = take(run)?;
                            for (texel, value) in row[x..x + run].iter_mut().zip(values) {
                                texel[channel] = *value;
                            }
                        }
                    }
                    x += run;
                }
            }
        } else {
            // Flat: the 4 bytes already taken are the first texel.
            row[0] = start.try_into().expect("4 bytes");
            for texel in &mut row[1..] {
                *texel = take(4)?.try_into().expect("4 bytes");
            }
        }
        texels.extend(row.iter().map(|&texel| from_rgbe(texel)));
    }
    Ok(Equirect {
        width,
        height,
        texels,
    })
}

/// A texel of three mantissas and a shared exponent.
fn from_rgbe([r, g, b, e]: [u8; 4]) -> [f32; 3] {
    if e == 0 {
        return [0.0; 3];
    }
    let scale = 2f32.powi(i32::from(e) - 136);
    [r, g, b].map(|channel| (f32::from(channel) + 0.5) * scale)
}

/// The RGBE texel closest to `light`, the way Radiance writes it: for
/// tests, which write files to read.
#[doc(hidden)]
pub fn to_rgbe(light: [f32; 3]) -> [u8; 4] {
    let max = light[0].max(light[1]).max(light[2]);
    if max < 1e-32 {
        return [0; 4];
    }
    let exponent = max.log2().floor() as i32 + 1;
    let scale = 256.0 / 2f32.powi(exponent);
    let [r, g, b] = light.map(|channel| (channel * scale).clamp(0.0, 255.0) as u8);
    [r, g, b, (exponent + 128) as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(width: u32, height: u32) -> Vec<u8> {
        format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n").into_bytes()
    }

    /// Flat texels come back as they were written, within what 8 bits of
    /// mantissa keep.
    #[test]
    fn flat_texels_are_read() {
        let light = [
            [0.5, 1.0, 2.0],
            [100.0, 0.0, 0.25],
            [0.0; 3],
            [3.0, 3.0, 3.0],
        ];
        let mut file = header(2, 2);
        file.extend(light.iter().flat_map(|texel| to_rgbe(*texel)));
        let read = read_hdr(&file).unwrap();
        assert_eq!((read.width, read.height), (2, 2));
        // The channels share an exponent, so each is as exact as an 8-bit
        // fraction of the brightest.
        for (read, written) in read.texels.iter().zip(light) {
            let step = written[0].max(written[1]).max(written[2]) / 128.0;
            for (read, written) in read.iter().zip(written) {
                assert!((read - written).abs() <= step, "{read} {written}");
            }
        }
    }

    /// Run-length encoded rows: runs which repeat and runs as they are,
    /// per channel.
    #[test]
    fn encoded_rows_are_read() {
        let width = 10u32;
        let mut file = header(width, 1);
        file.extend([2, 2, 0, width as u8]);
        // Red: 6 times 128, then 4 as they are; green and blue all 0;
        // exponent all 129.
        file.extend([128 + 6, 128, 4, 10, 20, 30, 40]);
        file.extend([128 + 10, 0]);
        file.extend([128 + 10, 0]);
        file.extend([128 + 10, 129]);
        let read = read_hdr(&file).unwrap();
        let red: Vec<f32> = read.texels.iter().map(|texel| texel[0]).collect();
        let scale = 2f32.powi(129 - 136);
        let expected: Vec<f32> = [128u8, 128, 128, 128, 128, 128, 10, 20, 30, 40]
            .iter()
            .map(|value| (f32::from(*value) + 0.5) * scale)
            .collect();
        assert_eq!(red, expected);
        assert!(read.texels.iter().all(|texel| texel[1] == 0.5 * scale));
    }

    #[test]
    fn what_is_no_hdr_is_refused() {
        assert!(read_hdr(b"PNG").is_err());
        let mut file = header(4, 4);
        file.extend([0u8; 8]);
        assert_eq!(read_hdr(&file), Err(HdrError("the texels end early")));
        let mut file = b"#?RADIANCE\n\n+Y 4 +X 4\n".to_vec();
        file.extend([0u8; 64]);
        assert!(read_hdr(&file).is_err());
    }

    #[test]
    fn a_shrunk_image_gives_the_same_light() {
        // 6 by 4 into 4 wide: columns of one and of two texels.
        let image = Equirect {
            width: 6,
            height: 4,
            texels: (0..24).map(|at| [at as f32, 1.0, 0.0]).collect(),
        };
        let small = image.clone().shrunk(4);
        assert_eq!((small.width, small.height), (4, 2));
        // The rows 0 and 1 of the columns 0, then 1 and 2.
        assert_eq!(small.texels[0], [3.0, 1.0, 0.0]);
        assert_eq!(small.texels[1], [4.5, 1.0, 0.0]);

        // Halved, every texel covers four: the mean stays, also of a sun of
        // a single texel.
        let mut image = Equirect {
            width: 8,
            height: 4,
            texels: vec![[1.0; 3]; 32],
        };
        image.texels[13] = [9.0, 5.0, 1.0];
        let small = image.clone().shrunk(4);
        assert_eq!((small.width, small.height), (4, 2));
        assert_eq!(small.texels[2], [3.0, 2.0, 1.0]);
        assert_eq!(small.texels.iter().filter(|t| **t != [1.0; 3]).count(), 1);
        // Never made larger.
        assert_eq!(image.clone().shrunk(8), image);
        assert_eq!(image.clone().shrunk(100), image);
    }
}
