//! Eight floats which are worked on together.

use std::ops::{Add, Div, Mul, Sub};

use glam::{BVec4A, Vec4};

pub(crate) const LANES: usize = 8;

/// Two SIMD registers of four floats, on every CPU which has those.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lanes([Vec4; 2]);

impl Lanes {
    #[inline(always)]
    pub(crate) fn splat(value: f32) -> Self {
        Self([Vec4::splat(value); 2])
    }

    #[inline(always)]
    pub(crate) fn from_array(lanes: [f32; LANES]) -> Self {
        let [a, b, c, d, e, f, g, h] = lanes;
        Self([Vec4::new(a, b, c, d), Vec4::new(e, f, g, h)])
    }

    #[inline(always)]
    pub(crate) fn to_array(self) -> [f32; LANES] {
        bytemuck::cast(self.0)
    }

    #[inline(always)]
    pub(crate) fn sqrt(self) -> Self {
        Self(self.0.map(sqrt))
    }

    /// `self` where `value` is more than `limit`, and 0 elsewhere.
    #[inline(always)]
    pub(crate) fn where_above(self, value: Self, limit: f32) -> Self {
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
        use std::arch::x86_64::_mm_sqrt_ps;
        // SAFETY: every x86-64 CPU has SSE.
        Vec4::from(unsafe { _mm_sqrt_ps(v.into()) })
    }
    #[cfg(not(target_arch = "x86_64"))]
    Vec4::from_array(v.to_array().map(f32::sqrt))
}

macro_rules! operator {
    ($trait:ident, $method:ident) => {
        impl $trait for Lanes {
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

/// Eight vectors, one [`Lanes`] for each of their components.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lanes3(pub(crate) [Lanes; 3]);

impl Lanes3 {
    #[inline(always)]
    pub(crate) fn dot(self, other: Self) -> Lanes {
        let ([x, y, z], [a, b, c]) = (self.0, other.0);
        x * a + y * b + z * c
    }

    #[inline(always)]
    pub(crate) fn length(self) -> Lanes {
        self.dot(self).sqrt()
    }

    #[inline(always)]
    pub(crate) fn scaled(self, by: Lanes) -> Self {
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
    pub(crate) fn mirrored(self, normal: Self, k: Lanes) -> Self {
        self.minus(normal.scaled(k * normal.dot(self)))
    }

    #[inline(always)]
    pub(crate) fn to_arrays(self) -> [[f32; LANES]; 3] {
        self.0.map(Lanes::to_array)
    }
}
