//! Eight floats which are worked on together.

use std::ops::{Add, Div, Mul, Sub};

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64 as x86;

use glam::{BVec4A, Vec4};

pub(crate) const LANES: usize = 8;

/// Eight floats in whatever registers the CPU has for them.
pub(crate) trait Lanes:
    Copy + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Div<Output = Self>
{
    fn splat(value: f32) -> Self;
    fn from_array(lanes: [f32; LANES]) -> Self;
    fn to_array(self) -> [f32; LANES];
    fn sqrt(self) -> Self;

    /// `self` where `value` is more than `limit`, and 0 elsewhere.
    fn where_above(self, value: Self, limit: f32) -> Self;
}

/// Calls `$work::<L>($args)` with the widest [`Lanes`] this CPU has as `L`.
///
/// There is no fused multiply-add on purpose: the result is the same on every
/// CPU. Mark all `$work` calls as `#[inline(always)]`, as only what is inlined
/// is compiled for AVX2. The call itself is not inlined.
macro_rules! with_widest_lanes {
    ($work:ident, ($($arg:ident: $ty:ty),*) -> $result:ty) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2")]
            fn on_avx2($($arg: $ty),*) -> $result {
                $work::<$crate::lanes::Octet>($($arg),*)
            }

            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the CPU has AVX2.
                return unsafe { on_avx2($($arg),*) };
            }
        }
        $work::<$crate::lanes::Quads>($($arg),*)
    }};
}
pub(crate) use with_widest_lanes;

/// Two registers of four floats, on every CPU which has those.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Quads([Vec4; 2]);

impl Lanes for Quads {
    #[inline(always)]
    fn splat(value: f32) -> Self {
        Self([Vec4::splat(value); 2])
    }

    #[inline(always)]
    fn from_array(lanes: [f32; LANES]) -> Self {
        let [a, b, c, d, e, f, g, h] = lanes;
        Self([Vec4::new(a, b, c, d), Vec4::new(e, f, g, h)])
    }

    #[inline(always)]
    fn to_array(self) -> [f32; LANES] {
        bytemuck::cast(self.0)
    }

    #[inline(always)]
    fn sqrt(self) -> Self {
        Self(self.0.map(sqrt))
    }

    #[inline(always)]
    fn where_above(self, value: Self, limit: f32) -> Self {
        let limit = Vec4::splat(limit);
        let pick = |own: Vec4, value: Vec4| {
            let above: BVec4A = value.cmpgt(limit);
            Vec4::select(above, own, Vec4::ZERO)
        };
        let ([a, b], [x, y]) = (self.0, value.0);
        Self([pick(a, x), pick(b, y)])
    }
}

/// glam has no square root of a whole vector.
#[inline(always)]
fn sqrt(v: Vec4) -> Vec4 {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: every x86-64 CPU has SSE.
        Vec4::from(unsafe { x86::_mm_sqrt_ps(v.into()) })
    }
    #[cfg(not(target_arch = "x86_64"))]
    Vec4::from_array(v.to_array().map(f32::sqrt))
}

macro_rules! operator {
    ($trait:ident, $method:ident) => {
        impl $trait for Quads {
            type Output = Self;

            #[inline(always)]
            fn $method(self, other: Self) -> Self {
                let ([a, b], [x, y]) = (self.0, other.0);
                Self([a.$method(x), b.$method(y)])
            }
        }
    };
}

operator!(Add, add);
operator!(Sub, sub);
operator!(Mul, mul);
operator!(Div, div);

/// One register of eight floats. Only made where the CPU has AVX2, which
/// [`with_widest_lanes`] looks for.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Octet(x86::__m256);

// SAFETY, of every call in here: there are only values of this type where the
// CPU has AVX2, and the functions which make one are only called there.
#[cfg(target_arch = "x86_64")]
impl Lanes for Octet {
    #[inline(always)]
    fn splat(value: f32) -> Self {
        Self(unsafe { x86::_mm256_set1_ps(value) })
    }

    #[inline(always)]
    fn from_array(lanes: [f32; LANES]) -> Self {
        Self(unsafe { x86::_mm256_loadu_ps(lanes.as_ptr()) })
    }

    #[inline(always)]
    fn to_array(self) -> [f32; LANES] {
        let mut lanes = [0.0; LANES];
        unsafe { x86::_mm256_storeu_ps(lanes.as_mut_ptr(), self.0) };
        lanes
    }

    #[inline(always)]
    fn sqrt(self) -> Self {
        Self(unsafe { x86::_mm256_sqrt_ps(self.0) })
    }

    #[inline(always)]
    fn where_above(self, value: Self, limit: f32) -> Self {
        let limit = Self::splat(limit);
        Self(unsafe {
            let above = x86::_mm256_cmp_ps::<{ x86::_CMP_GT_OQ }>(value.0, limit.0);
            x86::_mm256_and_ps(above, self.0)
        })
    }
}

#[cfg(target_arch = "x86_64")]
macro_rules! octet_operator {
    ($trait:ident, $method:ident, $instruction:ident) => {
        impl $trait for Octet {
            type Output = Self;

            #[inline(always)]
            fn $method(self, other: Self) -> Self {
                // SAFETY: as above, the CPU has AVX2.
                Self(unsafe { x86::$instruction(self.0, other.0) })
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
octet_operator!(Add, add, _mm256_add_ps);
#[cfg(target_arch = "x86_64")]
octet_operator!(Sub, sub, _mm256_sub_ps);
#[cfg(target_arch = "x86_64")]
octet_operator!(Mul, mul, _mm256_mul_ps);
#[cfg(target_arch = "x86_64")]
octet_operator!(Div, div, _mm256_div_ps);

/// Eight vectors, one [`Lanes`] for each of their components.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lanes3<L>(pub(crate) [L; 3]);

impl<L: Lanes> Lanes3<L> {
    #[inline(always)]
    pub(crate) fn dot(self, other: Self) -> L {
        let ([x, y, z], [a, b, c]) = (self.0, other.0);
        x * a + y * b + z * c
    }

    #[inline(always)]
    pub(crate) fn length(self) -> L {
        self.dot(self).sqrt()
    }

    #[inline(always)]
    pub(crate) fn scaled(self, by: L) -> Self {
        Self(self.0.map(|component| component * by))
    }

    #[inline(always)]
    pub(crate) fn minus(self, other: Self) -> Self {
        let ([x, y, z], [a, b, c]) = (self.0, other.0);
        Self([x - a, y - b, z - c])
    }

    /// Mirrored at the plane with the normal `normal`, where `k` is 2 over the
    /// square of the length of it.
    #[inline(always)]
    pub(crate) fn mirrored(self, normal: Self, k: L) -> Self {
        self.minus(normal.scaled(k * normal.dot(self)))
    }

    #[inline(always)]
    pub(crate) fn to_arrays(self) -> [[f32; LANES]; 3] {
        self.0.map(L::to_array)
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// Both kinds do the same to the last bit, so a curve does not depend on
    /// the CPU it was made on. Also for what has no value.
    #[test]
    fn both_kinds_of_lanes_agree() {
        fn results<L: Lanes>() -> Vec<[u32; LANES]> {
            let a = L::from_array([0.0, -0.0, 1.5, -2.25, 1e-20, 3e30, f32::NAN, 7.0]);
            let b = L::from_array([3.0, 0.0, 0.1, -7.5, 1e-25, 3e30, 1.0, f32::INFINITY]);
            let found = [
                a + b,
                a - b,
                a * b,
                a / b,
                (b * b).sqrt(),
                b.where_above(a, 1.0),
                Lanes3([a, b, L::splat(0.3)]).dot(Lanes3([b, b, a])),
            ];
            // One NaN is as good as another.
            found
                .map(|lanes| {
                    lanes.to_array().map(|value| match value.is_nan() {
                        true => u32::MAX,
                        false => value.to_bits(),
                    })
                })
                .to_vec()
        }
        fn widest() -> Vec<[u32; LANES]> {
            with_widest_lanes!(results, () -> Vec<[u32; LANES]>)
        }
        assert_eq!(widest(), results::<Quads>());
    }
}
