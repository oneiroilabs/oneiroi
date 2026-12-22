//! Shaders put together at compile time, so what several of them share is
//! written once.

/// How many bytes all of `parts` have together.
pub const fn text_len(parts: &[&str]) -> usize {
    let (mut len, mut part) = (0, 0);
    while part < parts.len() {
        len += parts[part].len();
        part += 1;
    }
    len
}

/// The `N` bytes of all of `parts`, one after the other.
pub const fn text_bytes<const N: usize>(parts: &[&str]) -> [u8; N] {
    let mut bytes = [0; N];
    let (mut at, mut part) = (0, 0);
    while part < parts.len() {
        let from = parts[part].as_bytes();
        let mut index = 0;
        while index < from.len() {
            bytes[at] = from[index];
            at += 1;
            index += 1;
        }
        part += 1;
    }
    bytes
}

/// What [`wgsl_words!`](crate::wgsl_words) writes a value with: a choice
/// has fewer than ten.
pub const DIGITS: [&str; 16] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
];

/// Like `concat!`, of constants as well as literals: a `&'static str`.
#[macro_export]
macro_rules! wgsl {
    ($($part:expr),+ $(,)?) => {{
        const PARTS: &[&str] = &[$($part),+];
        const BYTES: [u8; $crate::shader::text::text_len(PARTS)] =
            $crate::shader::text::text_bytes(PARTS);
        match ::core::str::from_utf8(&BYTES) {
            Ok(text) => text,
            Err(_) => unreachable!(),
        }
    }};
}

/// The values of a `#[repr(u32)]` enum as WGSL constants, `Align_Frame` for
/// `Align::Frame`, so a shader never repeats their numbers. All variants
/// have to be listed.
#[macro_export]
macro_rules! wgsl_words {
    ($ty:ident { $($variant:ident),+ $(,)? }) => {{
        const _: fn($ty) = |value| match value {
            $($ty::$variant => {})+
        };
        $crate::wgsl!($(
            concat!("const ", stringify!($ty), "_", stringify!($variant), ": u32 = "),
            $crate::shader::text::DIGITS[$ty::$variant as usize],
            "u;\n",
        )+)
    }};
}
