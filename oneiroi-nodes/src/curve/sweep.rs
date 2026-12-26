//! The surface a profile leaves behind when it is moved along a curve.

use std::{f32::consts::TAU, marker::PhantomData};

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3, Vec3Swizzles, Vec4};
use oneiroi_core::{
    cost::{self, ElementCost, Work},
    node::{
        DeviceCaps, GenericNode, GenericPort, GpuKernel, GpuOutput, Inputs, Known, NodeDef,
        NodeRegistry, Outputs, PortDecl,
    },
    program::{BuildError, Program, ProgramBuilder, SlotId},
    types::{Bounds, DataType, Field, FieldType, Layout, Scalar},
    wgsl, wgsl_words,
};

use super::{
    fractions,
    nurbs::{CurveSegment, MovingFrame},
    profile::{PROFILE, Profile},
};
use crate::{
    bounds,
    generic::variant,
    instance::Placement,
    primitive::CIRCLE,
    surface::{self, SURFACE, Surface, register_surface},
};

/// What a patch of a sweep is: a piece of the side, or a piece of the flat
/// cap at an end of the curve. Patches keep it as a `u32`, the way they are
/// stored and read on the GPU, which compares against the same numbers.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchKind {
    /// A piece of the side, along a segment of the curve.
    Side = 0,
    /// A cap at the start of the curve, from its middle out to the side.
    Start = 1,
    /// A cap at the end of the curve, from the side in to its middle.
    End = 2,
    /// A cap which is not there, of a closed curve: all of it is a point.
    None = 3,
}

impl PatchKind {
    pub(crate) const WGSL: &str = wgsl_words!(PatchKind {
        Side,
        Start,
        End,
        None
    });

    /// The kind a stored word says. Like the shader, a cap which is
    /// neither at the start nor at the end is not there.
    pub fn from_word(word: u32) -> Self {
        match word {
            0 => Self::Side,
            1 => Self::Start,
            2 => Self::End,
            _ => Self::None,
        }
    }
}

/// How far a point `offset` across the curve, where it heads `tangent`,
/// is moved along it to lie on the plane through the curve with the normal
/// `miter`: where it meets its neighbour at a corner. Nothing without one.
fn cut(offset: Vec3, tangent: Vec3, miter: [f32; 4]) -> f32 {
    let miter = Vec4::from(miter).truncate();
    let facing = tangent.dot(miter);
    match facing.abs() < 1e-3 {
        true => 0.0,
        false => -offset.dot(miter) / facing,
    }
}

/// Where a cap is, and how far out its point at `u` is: a cap at the start
/// grows from its middle, one at the end shrinks to it, so both face out.
fn cap(segment: &CurveSegment, kind: PatchKind, u: f32) -> (MovingFrame, f32, Vec3) {
    let at_end = kind == PatchKind::End;
    let frame = segment.frame(if at_end { 1.0 } else { 0.0 });
    let scale = match kind {
        PatchKind::Start => u,
        PatchKind::End => 1.0 - u,
        PatchKind::Side | PatchKind::None => 0.0,
    };
    let facing = if at_end {
        frame.tangent
    } else {
        -frame.tangent
    };
    (frame, scale, facing)
}

/// Where a patch is along a curve and how it is cut and scaled: what a
/// [`Profile`] makes a patch of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepSpan {
    pub segment: CurveSegment,
    /// The part of the segment it covers, from `0` to `1`.
    pub span: [f32; 2],
    /// Where along the whole curve it starts and ends.
    pub along: [f32; 2],
    pub kind: PatchKind,
    /// See [`TubePatch`].
    pub miters: [[f32; 4]; 2],
    /// The scale of the profile along it, `a + b u + c u² + d u³`.
    pub scale: [f32; 4],
}

impl SweepSpan {
    /// All of `segment`, at its own size.
    pub fn whole(
        segment: CurveSegment,
        along: [f32; 2],
        kind: PatchKind,
        miters: [[f32; 4]; 2],
    ) -> Self {
        Self {
            segment,
            span: [0.0, 1.0],
            along,
            kind,
            miters,
            scale: [1.0, 0.0, 0.0, 0.0],
        }
    }
}

/// The scale `a + b u + c u² + d u³` at `u`, and how fast it changes.
fn scale_at(scale: [f32; 4], u: f32) -> (f32, f32) {
    let [a, b, c, d] = scale;
    (
        a + u * (b + u * (c + u * d)),
        b + u * (2.0 * c + u * 3.0 * d),
    )
}

/// How far the spine runs from the start of its curve to `u` of a patch
/// which covers `span` of `segment`.
fn spine_meters(segment: &CurveSegment, span: [f32; 2], u: f32) -> f32 {
    segment.cumulative_length() - segment.length() + segment.length_until(lerp(span[0], span[1], u))
}

/// The frame of the spine at `u` of a patch which covers `span` of
/// `segment`, and how fast the spine runs there per `u`.
fn spine_at(segment: &CurveSegment, span: [f32; 2], u: f32) -> (MovingFrame, f32) {
    let (frame, velocity) = segment.frame_and_velocity(lerp(span[0], span[1], u));
    (frame, velocity.length() * (span[1] - span[0]))
}

/// The normal of a swept surface where the profile, at `offset` from the
/// spine with the normal `outwards` there, grows by `growth` per `u` while
/// the spine runs `speed` per `u` along `tangent`: it leans back where the
/// surface widens, like on a cone.
fn leaning(outwards: Vec3, offset: Vec3, tangent: Vec3, speed: f32, growth: f32) -> Vec3 {
    (outwards * speed - tangent * outwards.dot(offset) * growth)
        .try_normalize()
        .unwrap_or(outwards)
}

/// What every point of a ring of a sweep shares: the frame of the spine
/// there and how the profile is scaled, see [`Surface::row`].
#[derive(Debug, Clone, Copy)]
pub struct SweepRow {
    frame: MovingFrame,
    /// How fast the spine runs per `u` of the patch.
    speed: f32,
    /// How large the profile is, and how fast that changes per `u`. On a
    /// cap how far out from its middle the ring is.
    scale: f32,
    growth: f32,
    /// Where a cap faces. Nothing on a side.
    facing: Vec3,
}

impl SweepRow {
    /// The ring at `u` of a patch of `kind` which covers `span` of `spine`.
    fn of(spine: &CurveSegment, kind: PatchKind, span: [f32; 2], scale: [f32; 4], u: f32) -> Self {
        if kind != PatchKind::Side {
            let (frame, scale, facing) = cap(spine, kind, u);
            return Self {
                frame,
                speed: 0.0,
                scale,
                growth: 0.0,
                facing,
            };
        }
        let (frame, speed) = spine_at(spine, span, u);
        let (scale, growth) = scale_at(scale, u);
        Self {
            frame,
            speed,
            scale,
            growth,
            facing: Vec3::ZERO,
        }
    }
}

/// A circle swept along one segment of a curve, or a cap of the tube.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct TubePatch {
    segment: CurveSegment,
    radius: f32,
    /// Where along the whole curve the segment starts and ends.
    along: [f32; 2],
    /// A [`PatchKind`], as the word it is stored as.
    kind: u32,
    /// The planes the tube is cut at, at the start of the segment and at
    /// its end, as their normals: where it meets the tube of the segment
    /// next to it at an angle. A normal of `0` cuts straight across.
    miters: [[f32; 4]; 2],
    /// See [`SweepSpan`].
    span: [f32; 2],
    scale: [f32; 4],
}

impl TubePatch {
    pub fn new(segment: CurveSegment, radius: f32, along: [f32; 2]) -> Self {
        Self::of(
            &SweepSpan::whole(segment, along, PatchKind::Side, [[0.0; 4]; 2]),
            radius,
        )
    }

    pub fn of(span: &SweepSpan, radius: f32) -> Self {
        Self {
            segment: span.segment,
            radius,
            along: span.along,
            kind: span.kind as u32,
            miters: span.miters,
            span: span.span,
            scale: span.scale,
        }
    }

    pub fn kind(&self) -> PatchKind {
        PatchKind::from_word(self.kind)
    }

    /// The same tube put somewhere else, see [`Placement`].
    pub fn placed(&self, place: &Placement) -> Self {
        let turn = |miter: [f32; 4]| {
            (place.rotation * Vec4::from(miter).truncate())
                .extend(0.0)
                .to_array()
        };
        Self {
            segment: self
                .segment
                .placed(place.rotation, place.scale, place.offset),
            radius: self.radius * place.scale,
            miters: self.miters.map(turn),
            ..*self
        }
    }
}

impl DataType for TubePatch {
    const NAME: &'static str = "tube_patch";
    const WGSL: &'static str = "TubePatch";
    /// A surface is all of its patches.
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("segment", CurveSegment::INFO),
        Field::new("radius", FieldType::F32),
        Field::new("along", FieldType::Vec2),
        Field::new("kind", FieldType::U32),
        Field::new("miter_start", FieldType::Vec4),
        Field::new("miter_end", FieldType::Vec4),
        Field::new("span", FieldType::Vec2),
        Field::new("scale", FieldType::Vec4),
    ]);
}

describe_type! {
    /// A tube around a piece of a curve, what a circle sweeps out, or a cap at
    /// an end of it.
    TubePatch { label: "Tube", kind: Surface }
}

impl Surface for TubePatch {
    type Row = SweepRow;

    fn row(&self, u: f32) -> SweepRow {
        SweepRow::of(&self.segment, self.kind(), self.span, self.scale, u)
    }

    fn at(&self, row: &SweepRow, u: f32, v: f32) -> (Vec3, Vec3) {
        let around = Vec2::from_angle(v * TAU);
        let frame = &row.frame;
        let outwards = frame.normal * around.x + frame.binormal * around.y;
        if self.kind() != PatchKind::Side {
            return (
                frame.position + outwards * self.radius * row.scale * self.scale[0],
                row.facing,
            );
        }
        let offset = outwards * self.radius * row.scale;
        let along = lerp(
            cut(offset, frame.tangent, self.miters[0]),
            cut(offset, frame.tangent, self.miters[1]),
            u,
        );
        let normal = leaning(
            outwards,
            outwards * self.radius,
            frame.tangent,
            row.speed,
            row.growth,
        );
        (frame.position + offset + frame.tangent * along, normal)
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        match self.kind() {
            PatchKind::Side => Vec2::new(v, self.along[0] + (self.along[1] - self.along[0]) * u),
            PatchKind::Start | PatchKind::End | PatchKind::None => Vec2::new(v, self.along[0]),
        }
    }

    const METERS: bool = true;

    /// Around the ring as long as it is, and along the curve as far as it
    /// runs from its start; a cap as seen from outside. Where segments meet
    /// at an angle, both are cut by the plane between them, which no flat
    /// image can follow on both sides at once: meters go on across the cut
    /// unbroken instead, and stretch a little near it, by up to the depth of
    /// the cut over the length of the segment.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        let row = self.row(u);
        if self.kind() != PatchKind::Side {
            return Vec2::from_angle(v * TAU) * self.radius.abs() * row.scale * self.scale[0];
        }
        Vec2::new(
            TAU * v * (self.radius * row.scale).abs(),
            spine_meters(&self.segment, self.span, u),
        )
    }

    const WGSL: &'static str = wgsl!(
        include_str!("curve.wgsl"),
        PatchKind::WGSL,
        include_str!("cut.wgsl"),
        include_str!("tube.wgsl")
    );
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// One segment of a profile swept along one segment of a curve, or a piece
/// of a cap.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct SweptPatch {
    spine: CurveSegment,
    profile: CurveSegment,
    /// Where along the whole curve the segment of the spine starts and ends.
    along: [f32; 2],
    /// The same for the segment of the profile.
    around: [f32; 2],
    /// See [`TubePatch`].
    miters: [[f32; 4]; 2],
    /// A [`PatchKind`], as the word it is stored as.
    kind: u32,
    /// See [`SweepSpan`].
    span: [f32; 2],
    scale: [f32; 4],
}

impl SweptPatch {
    /// The same surface put somewhere else, see [`Placement`]. The profile
    /// lies in the frames of the spine, which turn along with it, so it
    /// only grows with the scale.
    pub fn placed(&self, place: &Placement) -> Self {
        let turn = |miter: [f32; 4]| {
            (place.rotation * Vec4::from(miter).truncate())
                .extend(0.0)
                .to_array()
        };
        Self {
            spine: self.spine.placed(place.rotation, place.scale, place.offset),
            profile: self
                .profile
                .placed(glam::Mat3::IDENTITY, place.scale, Vec3::ZERO),
            miters: self.miters.map(turn),
            ..*self
        }
    }

    pub fn new(
        spine: CurveSegment,
        profile: CurveSegment,
        along: [f32; 2],
        around: [f32; 2],
    ) -> Self {
        Self::of(
            &SweepSpan::whole(spine, along, PatchKind::Side, [[0.0; 4]; 2]),
            profile,
            around,
        )
    }

    pub fn of(span: &SweepSpan, profile: CurveSegment, around: [f32; 2]) -> Self {
        Self {
            spine: span.segment,
            profile,
            along: span.along,
            around,
            miters: span.miters,
            kind: span.kind as u32,
            span: span.span,
            scale: span.scale,
        }
    }

    pub fn kind(&self) -> PatchKind {
        PatchKind::from_word(self.kind)
    }
}

impl DataType for SweptPatch {
    const NAME: &'static str = "swept_patch";
    const WGSL: &'static str = "SweptPatch";
    /// A surface is all of its patches.
    const COMPOSITE: bool = true;
    const SCALAR: Scalar = Scalar::F32;
    const LAYOUT: Layout = Layout::Struct(&[
        Field::nested("spine", CurveSegment::INFO),
        Field::nested("profile", CurveSegment::INFO),
        Field::new("along", FieldType::Vec2),
        Field::new("around", FieldType::Vec2),
        Field::new("miter_start", FieldType::Vec4),
        Field::new("miter_end", FieldType::Vec4),
        Field::new("kind", FieldType::U32),
        Field::new("span", FieldType::Vec2),
        Field::new("scale", FieldType::Vec4),
    ]);
}

describe_type! {
    /// A piece of the surface a curve sweeps out along another one, or of a
    /// cap at an end of it.
    SweptPatch { label: "Swept surface", kind: Surface }
}

impl Surface for SweptPatch {
    type Row = SweepRow;

    fn row(&self, u: f32) -> SweepRow {
        SweepRow::of(&self.spine, self.kind(), self.span, self.scale, u)
    }

    fn at(&self, row: &SweepRow, u: f32, v: f32) -> (Vec3, Vec3) {
        let (outline, _, tangent) = self.profile.evaluate(v);
        let frame = &row.frame;
        let across = frame.normal * outline.x + frame.binormal * outline.y;
        if self.kind() != PatchKind::Side {
            return (
                frame.position + across * row.scale * self.scale[0],
                row.facing,
            );
        }
        let tangent = tangent.xy().normalize_or_zero();
        // To the right of the direction the profile runs in.
        let outwards = Vec2::new(tangent.y, -tangent.x);
        let outwards = frame.normal * outwards.x + frame.binormal * outwards.y;
        let offset = across * row.scale;
        let along = lerp(
            cut(offset, frame.tangent, self.miters[0]),
            cut(offset, frame.tangent, self.miters[1]),
            u,
        );
        (
            frame.position + offset + frame.tangent * along,
            leaning(outwards, across, frame.tangent, row.speed, row.growth),
        )
    }

    fn uv(&self, u: f32, v: f32) -> Vec2 {
        let around = self.around[0] + (self.around[1] - self.around[0]) * v;
        match self.kind() {
            PatchKind::Side => {
                Vec2::new(around, self.along[0] + (self.along[1] - self.along[0]) * u)
            }
            PatchKind::Start | PatchKind::End | PatchKind::None => Vec2::new(around, self.along[0]),
        }
    }

    const METERS: bool = true;

    /// Along the profile as far as it runs from its start, as large as it
    /// is there, and along the spine like a tube's, see
    /// [`TubePatch::meters`]; a cap as seen from outside.
    fn meters(&self, u: f32, v: f32) -> Vec2 {
        let row = self.row(u);
        if self.kind() != PatchKind::Side {
            let outline = self.profile.evaluate(v).0;
            return Vec2::new(outline.x, outline.y) * row.scale * self.scale[0];
        }
        let around =
            self.profile.cumulative_length() - self.profile.length() + self.profile.length_until(v);
        Vec2::new(
            around * row.scale.abs(),
            spine_meters(&self.spine, self.span, u),
        )
    }

    const WGSL: &'static str = wgsl!(
        include_str!("curve.wgsl"),
        PatchKind::WGSL,
        include_str!("cut.wgsl"),
        include_str!("swept.wgsl")
    );
}

/// Whether a curve from `start` to `end` ends where it starts.
fn closes(start: Vec3, end: Vec3, curve: &[CurveSegment]) -> bool {
    let length = curve.last().map_or(0.0, CurveSegment::cumulative_length);
    curve.len() > 1 && start.distance(end) <= 1e-5 * (1.0 + length)
}

/// Whether a curve which came `from` one way and goes on `to` another is cut there.
/// Not where it goes straight on, nor where it goes right back.
fn corner(from: Vec3, to: Vec3) -> bool {
    let turn = from.dot(to);
    (-1.0 + 1e-4..=1.0 - 1e-4).contains(&turn)
}

/// Where each segment of one curve is cut at its ends: across where it meets
/// the one before or after at an angle, so that both meet on the plane
/// between them. A curve which ends where it starts is cut there too, and
/// has no caps.
pub(crate) fn miters(spine: &[CurveSegment]) -> (bool, Vec<[[f32; 4]; 2]>) {
    let (Some(first), Some(last)) = (spine.first(), spine.last()) else {
        return (false, Vec::new());
    };
    // The tangents where each segment starts and ends, each evaluated once.
    let ends = |segment: &CurveSegment| {
        let ((start, _, from), (end, _, to)) = (segment.evaluate(0.0), segment.evaluate(1.0));
        ((start, from), (end, to))
    };
    let (((start, first_from), (_, first_to)), (_, (end, last_to))) = (ends(first), ends(last));
    let closed = closes(start, end, spine);
    let between = |from: Vec3, to: Vec3| match corner(from, to) {
        true => (from + to).normalize().extend(0.0).to_array(),
        false => [0.0; 4],
    };
    let mut cuts = Vec::with_capacity(spine.len());
    // How the one before ends, and how this one starts and ends.
    let mut before = closed.then_some(last_to);
    let (mut from, mut to) = (first_from, first_to);
    for index in 0..spine.len() {
        let next = spine.get(index + 1).map(ends);
        let after = match next {
            Some(((_, next_from), _)) => Some(next_from),
            None => closed.then_some(first_from),
        };
        cuts.push([
            before.map_or([0.0; 4], |before| between(before, from)),
            after.map_or([0.0; 4], |after| between(to, after)),
        ]);
        before = Some(to);
        if let Some(((_, next_from), (_, next_to))) = next {
            (from, to) = (next_from, next_to);
        }
    }
    (closed, cuts)
}

/// How much a profile is scaled along the spine: a curve whose `x` is how
/// far along the spine, as a fraction of its length, and whose `y` is the
/// scale there. Before it starts and after it ends its ends hold. Without
/// one the profile keeps its size.
pub(crate) struct Scaling<'a>(&'a [CurveSegment]);

impl Scaling<'_> {
    /// The scale `along` the spine, and how fast it changes there: where
    /// two segments of it meet, as it goes on `after` it or as it came.
    fn at(&self, along: f32, after: bool) -> (f32, f32) {
        let (Some(first), Some(last)) = (self.0.first(), self.0.last()) else {
            return (1.0, 0.0);
        };
        let x = |segment: &CurveSegment, u: f32| segment.evaluate(u).0.x;
        // Only before it starts and after it ends does it not change.
        if along < x(first, 0.0) {
            return (first.evaluate(0.0).0.y, 0.0);
        }
        if along > x(last, 1.0) {
            return (last.evaluate(1.0).0.y, 0.0);
        }
        let segment = match after {
            true => self
                .0
                .iter()
                .rev()
                .find(|segment| x(segment, 0.0) <= along)
                .unwrap_or(first),
            false => self
                .0
                .iter()
                .find(|segment| along <= x(segment, 1.0))
                .unwrap_or(last),
        };
        // Right at an end of the segment, or else `x` grows along it, so
        // halving finds where it is `along`.
        let u = if along == x(segment, 0.0) {
            0.0
        } else if along == x(segment, 1.0) {
            1.0
        } else {
            let (mut low, mut high) = (0.0f32, 1.0f32);
            for _ in 0..32 {
                let middle = (low + high) * 0.5;
                match x(segment, middle) < along {
                    true => low = middle,
                    false => high = middle,
                }
            }
            (low + high) * 0.5
        };
        let (point, velocity, _) = segment.evaluate(u);
        let slope = match velocity.x.abs() > 1e-12 {
            true => velocity.y / velocity.x,
            false => 0.0,
        };
        (point.y, slope)
    }

    /// Where along the spine its segments meet, where the scale can turn.
    fn joints(&self) -> impl Iterator<Item = f32> + '_ {
        self.0
            .iter()
            .skip(1)
            .map(|segment| segment.evaluate(0.0).0.x)
    }

    /// The scale along `span` of `segment`, which lies `along` of a spine
    /// `total` long, as `a + b u + c u² + d u³` in `u` of the piece: right
    /// at both ends, and turning as it does there.
    fn cubic(
        &self,
        segment: &CurveSegment,
        span: [f32; 2],
        along: [f32; 2],
        total: f32,
    ) -> [f32; 4] {
        if self.0.is_empty() {
            return [1.0, 0.0, 0.0, 0.0];
        }
        // How fast the spine runs through the fractions per `u` of the piece.
        let rate = |t: f32| segment.evaluate(t).1.length() * (span[1] - span[0]) / total;
        let ((s0, slope0), (s1, slope1)) = (self.at(along[0], true), self.at(along[1], false));
        let (m0, m1) = (slope0 * rate(span[0]), slope1 * rate(span[1]));
        [
            s0,
            m0,
            3.0 * (s1 - s0) - 2.0 * m0 - m1,
            2.0 * (s0 - s1) + m0 + m1,
        ]
    }
}

/// The patches of one curve of the spine: every piece of the profile along
/// every segment, then the caps at its start and at its end if it is
/// `capped`. A closed curve has caps which are not there, so that every
/// curve has as many, and so does an end the profile is scaled to nothing
/// at.
///
/// A segment is cut where the scale has a joint, so it can turn there, into
/// `slots` pieces at most: every segment gets as many, and those it does not
/// need are not there. So where a patch is follows from its index alone,
/// which is what the GPU needs.
pub(crate) fn sweep_curve<P: Profile>(
    spine: &[CurveSegment],
    profile: &[P],
    capped: bool,
    scale: &[CurveSegment],
    slots: usize,
) -> Vec<P::Patch> {
    let scaling = Scaling(scale);
    let profile_segments = P::segments(profile.len());
    let (closed, cuts) = miters(spine);
    let total = spine
        .last()
        .map_or(0.0, |last| last.cumulative_length())
        .max(f32::MIN_POSITIVE);
    let mut patches = Vec::with_capacity((spine.len() * slots + 2) * profile_segments);
    // Where a segment is cut, as `u` and as how far along the spine: right
    // at the joints of the scale, which the scale turns at.
    let mut cuts_at: Vec<(f32, f32)> = Vec::with_capacity(slots + 1);
    for ((segment, along), cuts) in spine.iter().zip(fractions(spine)).zip(&cuts) {
        let before = segment.cumulative_length() - segment.length();
        cuts_at.clear();
        cuts_at.push((0.0, along[0]));
        cuts_at.extend(
            scaling
                .joints()
                .filter(|joint| *joint > along[0] + 1e-6 && *joint < along[1] - 1e-6)
                .map(|joint| (segment.u_at_distance(joint * total - before), joint)),
        );
        cuts_at.push((1.0, along[1]));
        let last = cuts_at.len() - 2;
        for (index, cut) in cuts_at.windows(2).enumerate() {
            let (span, along) = ([cut[0].0, cut[1].0], [cut[0].1, cut[1].1]);
            let swept = SweepSpan {
                segment: *segment,
                span,
                along,
                kind: PatchKind::Side,
                // Only where the segment itself ends can it be at a corner.
                miters: [
                    if index == 0 { cuts[0] } else { [0.0; 4] },
                    if index == last { cuts[1] } else { [0.0; 4] },
                ],
                scale: scaling.cubic(segment, span, along, total),
            };
            for at in 0..profile_segments {
                patches.push(P::patch(&swept, profile, at));
            }
        }
        let empty = SweepSpan {
            scale: [0.0; 4],
            ..SweepSpan::whole(*segment, [along[1]; 2], PatchKind::None, [[0.0; 4]; 2])
        };
        for _ in cuts_at.len() - 1..slots {
            for at in 0..profile_segments {
                patches.push(P::patch(&empty, profile, at));
            }
        }
    }
    if capped {
        for (end, kind) in [
            (spine.first(), PatchKind::Start),
            (spine.last(), PatchKind::End),
        ] {
            for at in 0..profile_segments {
                patches.push(match end {
                    Some(segment) => {
                        let along = if kind == PatchKind::End {
                            [1.0; 2]
                        } else {
                            [0.0; 2]
                        };
                        let size = scaling.at(along[0], kind == PatchKind::Start).0;
                        let kind = if closed || size == 0.0 {
                            PatchKind::None
                        } else {
                            kind
                        };
                        let cap = SweepSpan {
                            scale: [size, 0.0, 0.0, 0.0],
                            ..SweepSpan::whole(*segment, along, kind, [[0.0; 4]; 2])
                        };
                        P::patch(&cap, profile, at)
                    }
                    None => P::Patch::zeroed(),
                });
            }
        }
    }
    patches
}

generic_node! {
    /// The surface a profile leaves behind when it is moved along a curve.
    ///
    /// The profile stays upright to the curve and twists as little as it can.
    /// It has to run counter-clockwise for the surface to face outwards. Where
    /// the curve has a corner, the surface is cut on the plane between both
    /// sides of it, so they meet without a gap.
    pub static SWEEP = "curve.sweep" {
        label: "Sweep",
        category: "Curve",
        inputs {
            /// The curve to move the profile along.
            port GenericPort::exact::<CurveSegment>("spine").required().one();
            /// The cross-section, in the plane of `x` and `y`: `x` points along the
            /// normal of the curve, `y` along its binormal.
            port GenericPort::implementing("profile", PROFILE).one();
            /// Whether the ends of a curve are closed by flat caps, or left open. A
            /// curve which ends where it starts has no ends. A cap is flat across
            /// from the middle of the profile, which has to see all of it.
            port GenericPort::exact::<u32>("ends").choices(&["capped", "open"]);
            /// How big the profile is along the curve: a curve whose `x` is how far
            /// along, from `0` at its start to `1` at its end, and whose `y` is the
            /// scale there. From `(0, 1)` to `(1, 0)` it ends in a point. None keeps
            /// the profile as it is.
            port GenericPort::exact::<CurveSegment>("scale").one();
        }
        outputs {
            /// The swept surface.
            port GenericPort::implementing("surface", SURFACE).one();
        }
    }
}

/// [`SWEEP`] along many curves at once, a surface for each. Not for the
/// palette: it is the batch the engine runs where it knows there are many,
/// like the benchmarks do. A curve of the spine takes the profile and the
/// scale with its index, or the last ones.
pub static SWEEP_BATCH: GenericNode = GenericNode {
    id: "curve.sweep.batch",
    inputs: &[
        GenericPort::exact::<CurveSegment>("spine")
            .required()
            .grouped(),
        GenericPort::implementing("profile", PROFILE),
        GenericPort::exact::<u32>("ends").choices(&["capped", "open"]),
        GenericPort::exact::<CurveSegment>("scale").grouped(),
    ],
    outputs: &[GenericPort::implementing("surface", SURFACE).grouped()],
};

/// The sweep of `profile` along `spine`, with every other input of
/// [`SWEEP`] at its default. What a program written by hand calls.
pub fn swept(
    builder: &mut ProgramBuilder,
    registry: &NodeRegistry,
    spine: SlotId,
    profile: SlotId,
) -> Result<SlotId, BuildError> {
    Ok(crate::with_defaults(builder, registry, &SWEEP, &[spine, profile])?[0])
}

/// [`swept`] along many curves at once, with [`SWEEP_BATCH`].
pub fn swept_batch(
    builder: &mut ProgramBuilder,
    registry: &NodeRegistry,
    spine: SlotId,
    profile: SlotId,
) -> Result<SlotId, BuildError> {
    Ok(crate::with_defaults(builder, registry, &SWEEP_BATCH, &[spine, profile])?[0])
}

struct Ports<P>(PhantomData<P>);

/// A patch only takes its numbers over, unless it follows a scale: that is
/// a curve of its own, which is evaluated for each.
fn sweep_work(inputs: &Inputs<'_>, patches: usize) -> Work {
    match inputs.len(3) {
        0 => cost::place(inputs, patches),
        _ => cost::evaluate(inputs, patches),
    }
}

impl<P: Profile> Ports<P> {
    const SINGLE: &'static [PortDecl] = &SWEEP.inputs_of::<4>(&[P::INFO]);
    const SINGLE_OUTPUTS: &'static [PortDecl] = &[PortDecl::new::<P::Patch>("surface").one()];
    const SINGLE_GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: P::SWEEP_WGSL,
        outputs: &[GpuOutput {
            entry: "sweep_patch",
            // No curve has no caps either.
            len: |inputs| match inputs.len(0) {
                0 => 0,
                segments => {
                    segments * slots(inputs) * P::segments(inputs.len(1)) + 2 * caps::<P>(inputs)
                }
            },
            words: None,
        }],
        requires: DeviceCaps::NONE,
        // Whether there are caps.
        reads: &[2],
        accepts: None,
        examples: P::SWEEP_SINGLE_EXAMPLES,
        work: sweep_work,
        stages: &[],
    }];
    const INPUTS: &'static [PortDecl] = &SWEEP_BATCH.inputs_of::<4>(&[P::INFO]);
    const OUTPUTS: &'static [PortDecl] = &[PortDecl::new::<P::Patch>("surface").grouped()];
    const GPU: &'static [GpuKernel] = &[GpuKernel {
        wgsl: P::SWEEP_WGSL,
        outputs: &[
            GpuOutput {
                entry: "sweep_patch",
                len: |inputs| {
                    let profile_segments = P::segments(inputs.len(1));
                    inputs.len(0) * slots(inputs) * profile_segments
                        + inputs.group_count(0) * 2 * caps::<P>(inputs)
                },
                words: None,
            },
            GpuOutput {
                entry: "sweep_offset",
                len: |inputs| inputs.group_count(0) + 1,
                // From where the curves of the spine start, which the CPU
                // has unless the spine came of a kernel which did not say.
                words: Some(|inputs| {
                    let (profile_segments, caps) = (
                        P::segments(inputs.len(1)) * slots(inputs),
                        caps::<P>(inputs),
                    );
                    let mut offsets = vec![0];
                    for curve in inputs.groups(0) {
                        let patches = (curve.len() * profile_segments + 2 * caps) as u32;
                        offsets.push(offsets.last().unwrap() + patches);
                    }
                    offsets
                }),
            },
        ],
        requires: DeviceCaps::NONE,
        // Whether there are caps, where the curves of the spine start, and
        // how long the curves of the scale are.
        reads: &[2, 4, 5],
        // An empty curve sweeps out nothing, not even caps, which only the
        // CPU leaves out.
        accepts: Some(|inputs| inputs.groups(0).iter().all(|curve| !curve.is_empty())),
        examples: P::SWEEP_EXAMPLES,
        work: sweep_work,
        stages: &[],
    }];
}

/// Into how many pieces a segment of the spine can be cut at most: as many
/// as the longest curve of the scale has segments.
fn slots(inputs: &Inputs<'_>) -> usize {
    match inputs.len(3) {
        0 => 1,
        _ => inputs
            .groups(3)
            .iter()
            .map(|group| group.len())
            .max()
            .unwrap_or(1)
            .max(1),
    }
}

/// How many patches each cap of a curve has.
fn caps<P: Profile>(inputs: &Inputs<'_>) -> usize {
    match inputs.choice(2) {
        0 => P::segments(inputs.len(1)),
        _ => 0,
    }
}

/// Makes `P` usable wherever a profile is asked for, by registering the
/// variant of every node that takes one for it. The surface it sweeps out
/// is registered along with it.
pub fn register_profile<P: Profile>(registry: &mut NodeRegistry) {
    let node = variant(&SWEEP, P::NAME, |id| NodeDef {
        id,
        inputs: Ports::<P>::SINGLE,
        outputs: Ports::<P>::SINGLE_OUTPUTS,
        version: 4,
        cpu: sweep::<P>,
        bounds: Some(sweep_bounds),
        gpu: Ports::<P>::SINGLE_GPU,
    });
    registry.register_variant(&SWEEP, node);
    let node = variant(&SWEEP_BATCH, P::NAME, |id| NodeDef {
        id,
        inputs: Ports::<P>::INPUTS,
        outputs: Ports::<P>::OUTPUTS,
        version: 3,
        cpu: sweep::<P>,
        bounds: Some(sweep_bounds),
        gpu: Ports::<P>::GPU,
    });
    registry.register_variant(&SWEEP_BATCH, node);
    registry.hide(SWEEP_BATCH.id);
    register_surface::<P::Patch>(registry);
}

/// The box of a sweep: the spine, and around it the profile as far as it reaches,
/// at its largest.
fn sweep_bounds(known: &Known<'_>) -> Option<Bounds> {
    let spine = bounds::given(known, 0)?;
    let reach = bounds::given(known, 1)?.farthest().length();
    // The scale is smoothed along each piece of the spine, so it may go a little
    // over the curve it follows.
    const OVER: f32 = 1.25;
    let scale = match known.is_empty(3) {
        true => 1.0,
        false => bounds::given(known, 3)?.farthest().y * OVER,
    };
    let segments = known.get::<CurveSegment>(0)?;
    let corners = match known.offsets(0)? {
        [] => sharpest(segments),
        offsets => (offsets.windows(2))
            .map(|curve| sharpest(&segments[curve[0] as usize..curve[1] as usize]))
            .fold(1.0, f32::max),
    };
    Some(spine.grown(reach * scale * corners))
}

/// How much further than the profile reaches the corners of a spine stick out,
/// where both sides of one are cut on the plane between them, see [`miters`]: the
/// sharper, the more.
fn sharpest(curve: &[CurveSegment]) -> f32 {
    let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
        return 1.0;
    };
    let mut before =
        closes(first.evaluate(0.0).0, last.evaluate(1.0).0, curve).then(|| last.end_tangents().1);
    let mut sharpest = 1.0f32;
    for segment in curve {
        let (from, to) = segment.end_tangents();
        if let Some(before) = before
            && corner(before, from)
        {
            // One over the cosine of half of the turn.
            sharpest = sharpest.max((2.0 / (1.0 + before.dot(from))).sqrt());
        }
        before = Some(to);
    }
    sharpest
}

/// Every curve of the spine is swept on its own, into a group of patches:
/// the single curve of [`SWEEP`] into one surface.
fn sweep<P: Profile>(inputs: &Inputs<'_>, outputs: &mut Outputs) {
    let spine = inputs.get::<CurveSegment>(0);
    let profile = inputs.get::<P>(1);
    let capped = inputs.choice(2) == 0;
    let scale = inputs.get::<CurveSegment>(3);
    let scales = inputs.groups(3);
    let slots = slots(inputs);
    let (patches, offsets) = crate::parallel::per_group(
        inputs.tasks(),
        inputs.groups(0),
        ElementCost::Evaluate,
        std::ops::Range::len,
        |group, curve| {
            // No curve, no surface, and no caps of it either.
            if curve.is_empty() {
                return Vec::new();
            }
            let scale = match scale.is_empty() {
                true => &[][..],
                false => &scale[scales[group.min(scales.len() - 1)].clone()],
            };
            sweep_curve(
                &spine[curve],
                P::select(profile, group),
                capped,
                scale,
                slots,
            )
        },
    );
    outputs.set(0, &patches);
    outputs.set_groups(0, &offsets);
}

/// A tube is this graph, not a node: a circle swept along the `spine`, and a
/// mesh of it. Its parameters are `spine`, `radius` and the `tolerance` of the
/// mesh, its outputs the `surface` and the ones of [`MESH`](surface::MESH).
pub fn tube(registry: &NodeRegistry) -> Program {
    let mut b = ProgramBuilder::new("tube");
    let spine = b.param::<CurveSegment>("spine", &[]);
    let radius = b.param_one_of::<f32>("radius", 0.2);
    let tolerance = b.param_one_of::<f32>("tolerance", surface::TOLERANCE);

    let circle = b.node(&CIRCLE, &[radius]).expect("a radius is a f32")[0];
    let swept = swept(&mut b, registry, spine, circle).expect("circles are registered as profiles");
    let mesh = surface::mesh(&mut b, registry, swept, tolerance)
        .expect("tubes are registered as surfaces");
    b.output("surface", swept);
    for (name, slot) in mesh {
        b.output(name, slot);
    }
    b.finish()
}

#[cfg(test)]
mod tests {
    use glam::Vec4;
    use oneiroi_core::{
        engine::{Engine, Instance},
        program::BuildError,
    };

    use oneiroi_core::types::DataType;

    use super::*;
    use crate::curve::{ControlPoint, NURBS, nurbs::clamped_uniform_knots};

    const BENT: [[f32; 4]; 5] = [
        [0., 0., 0., 1.],
        [1., 2., 0., 1.],
        [2., 0., 1., 1.],
        [3., 2., 0., 1.],
        [4., 0., -1., 1.],
    ];

    fn registry() -> NodeRegistry {
        let mut registry = NodeRegistry::new();
        crate::register(&mut registry);
        registry
    }

    /// A spine with the tube graph called on it.
    fn tube_on(spine: &[[f32; 4]]) -> (Engine, Instance) {
        let mut engine = Engine::default();
        let tube = engine.add_program(tube(&registry()));

        let mut b = ProgramBuilder::new("test");
        let points: Vec<ControlPoint> = spine.iter().copied().map(ControlPoint::from).collect();
        let points = b.constant(&points);
        let knots = b.constant(&clamped_uniform_knots(spine.len()));
        let radius = b.param_one_of::<f32>("radius", 0.25);
        let tolerance = b.param_one_of::<f32>("tolerance", 0.01);
        let segments = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let outputs = b
            .call(
                engine.programs(),
                tube,
                &[Some(segments), Some(radius), Some(tolerance)],
            )
            .unwrap();
        let names = engine
            .programs()
            .get(tube)
            .outputs
            .iter()
            .map(|o| o.name.clone());
        for (name, slot) in names.collect::<Vec<_>>().into_iter().zip(outputs) {
            b.output(name, slot);
        }

        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);
        (engine, instance)
    }

    /// A square with sharp corners as a NURBS curve, counter-clockwise.
    fn square() -> (Vec<ControlPoint>, Vec<f32>) {
        // Small enough to fit through the bends of the spine.
        let corners = [
            (0.2, -0.2),
            (0.2, 0.2),
            (-0.2, 0.2),
            (-0.2, -0.2),
            (0.2, -0.2),
        ];
        let mut points = vec![ControlPoint::at(Vec3::new(0.2, -0.2, 0.))];
        for pair in corners.windows(2) {
            let (a, b) = (Vec2::from(pair[0]), Vec2::from(pair[1]));
            for step in 1..=3 {
                let point = a.lerp(b, step as f32 / 3.0);
                points.push(ControlPoint::at(point.extend(0.)));
            }
        }
        let mut knots = vec![0.0; 4];
        for knot in [0.25, 0.5, 0.75] {
            knots.extend([knot; 3]);
        }
        knots.extend([1.0; 4]);
        (points, knots)
    }

    fn assert_faces_outwards(engine: &Engine, instance: &Instance) {
        let positions = engine.read::<Vec3>(instance, "positions").unwrap();
        let normals = engine.read::<Vec3>(instance, "normals").unwrap();
        let indices = engine.read::<u32>(instance, "indices").unwrap();
        assert!(!indices.is_empty());

        for triangle in indices.as_chunks::<3>().0 {
            let [a, b, c] = [0, 1, 2].map(|i| triangle[i] as usize);
            let face = (positions[b] - positions[a]).cross(positions[c] - positions[a]);
            // Where a cap meets in its middle, triangles have no area.
            if face.length() > 1e-9 {
                assert!(face.dot(normals[a] + normals[b] + normals[c]) > 0.0);
            }
        }
    }

    /// How fine the mesh of the tube is.
    fn tube_detail(engine: &Engine, instance: &Instance) -> (usize, usize) {
        let patches = engine.read::<TubePatch>(instance, "surface").unwrap();
        let tolerance = engine.read::<f32>(instance, "tolerance");
        surface::detail(patches, tolerance.map_or(0.01, |t| t[0]))
    }

    #[test]
    fn a_tube_is_a_grid_per_segment() {
        let (engine, instance) = tube_on(&BENT);
        let positions = engine.read::<Vec3>(&instance, "positions").unwrap();
        let normals = engine.read::<Vec3>(&instance, "normals").unwrap();
        let uvs = engine.read::<Vec2>(&instance, "uvs").unwrap();
        let indices = engine.read::<u32>(&instance, "indices").unwrap();

        // 2 segments and 2 caps, each with rings + 1 rings of sides + 1
        // vertices.
        let (rings, sides) = tube_detail(&engine, &instance);
        let ring = sides + 1;
        assert!(rings > 1 && sides > 8, "{rings} {sides}");
        assert_eq!(positions.len(), 4 * (rings + 1) * ring);
        assert_eq!(indices.len(), 4 * rings * sides * 6);
        assert!(indices.iter().all(|i| (*i as usize) < positions.len()));

        // The seam closes and the texture runs once along and around.
        for ring in positions.chunks_exact(ring) {
            assert!(ring[0].distance(ring[sides]) < 1e-4);
        }
        assert_eq!(uvs[0], Vec2::ZERO);
        assert!(uvs[uvs.len() - 1].distance(Vec2::ONE) < 1e-4);

        // Where the two segments meet they agree on everything, so the
        // tube is smooth there although they share no vertices.
        for side in 0..ring {
            let (end, start) = (rings * ring + side, (rings + 1) * ring + side);
            assert!(positions[end].distance(positions[start]) < 1e-4);
            assert!(normals[end].distance(normals[start]) < 1e-3);
            assert!(uvs[end].distance(uvs[start]) < 1e-4);
        }

        assert_faces_outwards(&engine, &instance);
    }

    #[test]
    fn the_mesh_stays_within_the_tolerance() {
        for tolerance in [0.05, 0.01, 0.002] {
            let (mut engine, mut instance) = tube_on(&BENT);
            engine
                .set_param(&mut instance, "tolerance", &[tolerance])
                .unwrap();
            engine.evaluate([&mut instance]);
            let patches = engine.read::<TubePatch>(&instance, "surface").unwrap();
            let (rings, sides) = surface::detail(patches, tolerance);
            let positions = engine.read::<Vec3>(&instance, "positions").unwrap();

            // The middle of every quad of the mesh against the surface.
            let mut worst = 0.0f32;
            for (index, patch) in patches.iter().enumerate() {
                let grid = &positions[index * (rings + 1) * (sides + 1)..];
                for ring in 0..rings {
                    for side in 0..sides {
                        let at = |r: usize, s: usize| grid[(ring + r) * (sides + 1) + side + s];
                        // Both triangles share the diagonal between these.
                        let diagonal = (at(0, 1) + at(1, 0)) * 0.5;
                        let u = (ring as f32 + 0.5) / rings as f32;
                        let v = (side as f32 + 0.5) / sides as f32;
                        worst = worst.max(diagonal.distance(patch.point(u, v).0));
                    }
                }
            }
            assert!(worst <= tolerance, "{worst} is further than {tolerance}");
        }
    }

    #[test]
    fn a_tube_keeps_its_radius() {
        let line: Vec<_> = (0..5).map(|i| [i as f32, 0., 0., 1.]).collect();
        let (engine, instance) = tube_on(&line);
        for position in engine.read::<Vec3>(&instance, "positions").unwrap() {
            let on_axis = Vec4::new(position.x, 0., 0., 1.).truncate();
            let off = position.distance(on_axis);
            // On the side, or on a cap at either end, inside it.
            let capped =
                (position.x.abs() < 1e-4 || (position.x - 4.0).abs() < 1e-4) && off <= 0.25 + 1e-4;
            assert!((off - 0.25).abs() < 1e-4 || capped, "{position}");
        }
    }

    #[test]
    fn detail_only_meshes_again() {
        let (mut engine, mut instance) = tube_on(&BENT);
        // A new circle, a new surface and a new mesh, but the same curve.
        engine
            .set_param(&mut instance, "radius", &[0.5f32])
            .unwrap();
        assert_eq!(engine.evaluate([&mut instance]), 3);

        // The surface is what it was, only its mesh gets finer.
        let coarse = engine.read::<Vec3>(&instance, "positions").unwrap().len();
        engine
            .set_param(&mut instance, "tolerance", &[0.001f32])
            .unwrap();
        assert_eq!(engine.evaluate([&mut instance]), 1);
        assert!(engine.read::<Vec3>(&instance, "positions").unwrap().len() > coarse);
    }

    #[test]
    fn a_surface_is_small() {
        let registry = registry();
        let mut b = ProgramBuilder::new("surface");
        let points = b.constant(&BENT.map(ControlPoint::from));
        let knots = b.constant(&clamped_uniform_knots(5));
        let radius = b.constant::<f32>(&[0.25]);
        let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let circle = b.node(&CIRCLE, &[radius]).unwrap()[0];
        let surface = swept(&mut b, &registry, spine, circle).unwrap();
        b.output("surface", surface);

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);

        // One patch per segment of the curve and one per cap, whatever it
        // is drawn with.
        let patches = engine.read::<TubePatch>(&instance, "surface").unwrap();
        assert_eq!(patches.len(), 4);
        assert_eq!(size_of::<TubePatch>(), 42 * 4);
        let (position, normal) = patches[0].point(0.0, 0.25);
        assert!(position.distance(Vec3::ZERO) - 0.25 < 1e-4);
        assert!((normal.length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_curve_is_a_profile_too() {
        let registry = registry();
        let (square_points, square_knots) = square();

        let mut b = ProgramBuilder::new("beam");
        let points = b.constant(&BENT.map(ControlPoint::from));
        let knots = b.constant(&clamped_uniform_knots(5));
        let spine = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let points = b.constant(&square_points);
        let knots = b.constant(&square_knots);
        let profile = b.node(&NURBS, &[points, knots]).unwrap()[0];
        let surface = swept(&mut b, &registry, spine, profile).unwrap();
        let tolerance = b.constant::<f32>(&[0.01]);
        b.output("surface", surface);
        for (name, slot) in surface::mesh(&mut b, &registry, surface, tolerance).unwrap() {
            b.output(name, slot);
        }

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine.evaluate([&mut instance]);

        // A patch for each of the 4 edges along each of the 2 segments,
        // and for each of them in both caps.
        assert_eq!(
            engine
                .read::<SweptPatch>(&instance, "surface")
                .unwrap()
                .len(),
            16
        );
        let patches = engine.read::<SweptPatch>(&instance, "surface").unwrap();
        let (rings, sides) = surface::detail(patches, 0.01);
        let positions = engine.read::<Vec3>(&instance, "positions").unwrap();
        let normals = engine.read::<Vec3>(&instance, "normals").unwrap();
        // The edges are straight, so across them a single step is enough.
        assert_eq!(sides, 1);
        let per = (rings + 1) * (sides + 1);
        assert_eq!(positions.len(), 16 * per);
        assert_eq!(
            engine.read::<u32>(&instance, "indices").unwrap().len(),
            16 * rings * 6
        );

        // A corner is one position with the normals of both edges: the
        // end of the first edge and the start of the second one.
        assert!(positions[sides].distance(positions[per]) < 1e-4);
        assert!(normals[sides].dot(normals[per]).abs() < 1e-3);
        // Along an edge the normal does not change.
        assert!(normals[0].distance(normals[sides]) < 1e-3);

        assert_faces_outwards(&engine, &instance);
    }

    #[test]
    fn every_curve_of_a_batch_is_swept_on_its_own() {
        // Two curves in one list of points, told apart by their groups:
        // a straight one along x, and the bent one far away from it. The
        // batches take them all at once.
        let mut points: Vec<ControlPoint> = (0..4)
            .map(|i| ControlPoint::at(Vec3::X * i as f32))
            .collect();
        points.extend(BENT.map(|[x, y, z, w]| ControlPoint::new(Vec3::new(x, y + 10.0, z), w)));

        let mut b = ProgramBuilder::new("two curves");
        let points = b.param_grouped("points", ControlPoint::INFO, bytemuck::cast_slice(&points));
        let knots = b.constant::<f32>(&[]);
        let spine = b
            .node(&crate::curve::NURBS_BATCH, &[points, knots])
            .unwrap()[0];
        let circle = b.constant(&[
            crate::primitive::Circle::new(0.25),
            crate::primitive::Circle::new(0.5),
        ]);
        let surface = swept_batch(&mut b, &registry(), spine, circle).unwrap();
        b.output("spine", spine);
        b.output("surface", surface);

        let mut engine = Engine::default();
        let id = engine.add_program(b.finish());
        let mut instance = engine.instantiate(id);
        engine
            .set_param(&mut instance, "points#groups", &[0u32, 4, 9])
            .unwrap();
        engine.evaluate([&mut instance]);

        // A segment for the first curve and two for the second, each
        // curve a group of its own all the way through, with its caps.
        assert_eq!(engine.groups(&instance, "spine"), Some(&[0, 1, 3][..]));
        assert_eq!(engine.groups(&instance, "surface"), Some(&[0, 3, 7][..]));
        let patches = engine.read::<TubePatch>(&instance, "surface").unwrap();
        assert_eq!(patches.len(), 7);
        let kinds: Vec<_> = patches.iter().map(TubePatch::kind).collect();
        assert_eq!(
            kinds,
            [
                PatchKind::Side,
                PatchKind::Start,
                PatchKind::End,
                PatchKind::Side,
                PatchKind::Side,
                PatchKind::Start,
                PatchKind::End
            ]
        );

        // Each curve gets its own circle, and the texture runs along each
        // curve from its start to its end.
        let radius = |patch: &TubePatch| {
            let (position, _) = patch.point(0.5, 0.0);
            position.distance(patch.point(0.5, 0.5).0) / 2.0
        };
        assert!((radius(&patches[0]) - 0.25).abs() < 1e-3);
        assert!((radius(&patches[3]) - 0.5).abs() < 1e-3);
        assert_eq!(patches[0].uv(1.0, 0.0).y, 1.0);
        assert_eq!(patches[3].uv(0.0, 0.0).y, 0.0);
        assert!((patches[4].uv(1.0, 0.0).y - 1.0).abs() < 1e-5);
    }

    /// Where two patches along a curve meet, the end of the one and the
    /// start of the next are the same points all around.
    fn assert_meets<S: Surface>(ending: &S, starting: &S) {
        for step in 0..=24 {
            let v = step as f32 / 24.0;
            let (a, b) = (ending.point(1.0, v).0, starting.point(0.0, v).0);
            assert!(a.distance(b) < 1e-4, "{a} and {b} at {v}");
        }
    }

    #[test]
    fn corners_meet_without_a_gap() {
        use crate::{curve::polyline, primitive::Circle};
        let corner = [
            Vec3::ZERO,
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(2.0, 1.5, 0.5),
            Vec3::new(0.0, 2.0, 0.0),
        ];
        let open = polyline(&corner, false);
        let (square_points, square_knots) = square();
        let points: Vec<_> = square_points.iter().map(|p| p.homogeneous()).collect();
        let square = crate::curve::nurbs::extract_segments(&points, &square_knots);

        // A tube and a bar around two corners: each side of a corner reaches
        // the plane between both, so they meet all around.
        let tubes = sweep_curve(&open, &[Circle::new(0.2)], false, &[], 1);
        assert_eq!(tubes.len(), 3);
        for pair in tubes.windows(2) {
            assert_meets(&pair[0], &pair[1]);
        }
        let bars = sweep_curve(&open, &square, false, &[], 1);
        assert_eq!(bars.len(), 3 * 4);
        for (segment, edge) in (0..2).flat_map(|segment| (0..4).map(move |edge| (segment, edge))) {
            assert_meets(&bars[segment * 4 + edge], &bars[(segment + 1) * 4 + edge]);
        }

        // A closed curve is cut where it ends as well, and its caps are not
        // there.
        let ring = polyline(
            &[Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y],
            true,
        );
        let tubes = sweep_curve(&ring, &[Circle::new(0.1)], true, &[], 1);
        assert_eq!(tubes.len(), 4 + 2);
        assert_meets(&tubes[3], &tubes[0]);
        assert!(tubes[4..].iter().all(|cap| cap.kind() == PatchKind::None));
        let point = tubes[4].point(0.5, 0.3).0;
        assert_eq!(
            point,
            tubes[4].point(0.9, 0.7).0,
            "a cap which is not there is a point"
        );
    }

    /// Meters on a straight tube and bar are as long as the surface both
    /// ways, caps included. Around corners they go on unbroken where one
    /// segment meets the next, so an image in meters runs on around the
    /// corner, and stretch only by as much as the cut is deep.
    #[test]
    fn meters_run_on_around_corners() {
        use crate::{curve::polyline, primitive::Circle, surface::stretch};
        let (along, around) = (Vec2::new(1e-3, 0.0), Vec2::new(0.0, 1e-3));
        let all = |_: f32, _: f32| true;
        let close = |ratio: f32, off: f32, what: &str| {
            assert!((ratio - 1.0).abs() < off, "{what}: {ratio}");
        };
        let (square_points, square_knots) = square();
        let points: Vec<_> = square_points.iter().map(|p| p.homogeneous()).collect();
        let square = crate::curve::nurbs::extract_segments(&points, &square_knots);

        let line = polyline(&[Vec3::ZERO, Vec3::new(3.0, 1.0, -0.5)], false);
        for tube in sweep_curve(&line, &[Circle::new(0.5)], true, &[], 1) {
            close(stretch(&tube, along, all), 0.01, "straight tube along");
            close(stretch(&tube, around, all), 0.01, "straight tube around");
        }
        for bar in sweep_curve(&line, &square, true, &[], 1) {
            close(stretch(&bar, along, all), 0.01, "straight bar along");
            close(stretch(&bar, around, all), 0.01, "straight bar around");
        }
        // Grown along the way, a profile is as much longer around.
        let scale = polyline(&[Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 3.0, 0.0)], false);
        for bar in sweep_curve(&line, &square, true, &scale, scale.len()) {
            close(stretch(&bar, around, all), 0.01, "growing bar around");
        }
        for tube in sweep_curve(&line, &[Circle::new(0.5)], true, &scale, scale.len()) {
            close(stretch(&tube, around, all), 0.01, "growing tube around");
        }

        let corner = [
            Vec3::ZERO,
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(2.0, 1.5, 0.5),
            Vec3::new(0.0, 2.0, 0.0),
        ];
        let open = polyline(&corner, false);
        let tubes = sweep_curve(&open, &[Circle::new(0.2)], false, &[], 1);
        let bars = sweep_curve(&open, &square, false, &[], 1);
        // Cut 0.2 deep at most on both ends of segments 1.6 long or more.
        for patch in &tubes {
            close(stretch(patch, along, all), 0.5, "tube along");
        }
        for patch in &bars {
            close(stretch(patch, along, all), 0.5, "bar along");
        }
        for step in 0..=8 {
            let v = step as f32 / 8.0;
            for pair in tubes.windows(2) {
                let (end, start) = (pair[0].meters(1.0, v), pair[1].meters(0.0, v));
                assert!(end.distance(start) < 1e-4, "{end} {start}");
            }
            for edge in 0..4 {
                let (end, start) = (bars[edge].meters(1.0, v), bars[4 + edge].meters(0.0, v));
                assert!(end.distance(start) < 1e-4, "{end} {start}");
            }
        }
        // The last segment ends as far along as the curve is long, and
        // around a bar is as far as around the square.
        let length = 2.0 + Vec3::new(0.0, 1.5, 0.5).length() + Vec3::new(-2.0, 0.5, -0.5).length();
        assert!((tubes[2].meters(1.0, 0.25).y - length).abs() < 1e-3);
        assert!((bars[3].meters(0.5, 1.0).x - 1.6).abs() < 1e-4);
    }

    #[test]
    fn caps_close_the_ends() {
        use crate::{curve::polyline, primitive::Circle};
        let line = polyline(&[Vec3::ZERO, Vec3::new(3.0, 0.0, 0.0)], false);
        let patches = sweep_curve(&line, &[Circle::new(0.5)], true, &[], 1);
        let [side, start, end] = [patches[0], patches[1], patches[2]];
        assert_eq!(
            (start.kind(), end.kind()),
            (PatchKind::Start, PatchKind::End)
        );
        for step in 0..=12 {
            let v = step as f32 / 12.0;
            // From the middle of each end out to where the side is.
            assert!(start.point(0.0, v).0.distance(Vec3::ZERO) < 1e-5);
            assert!(start.point(1.0, v).0.distance(side.point(0.0, v).0) < 1e-5);
            assert!(end.point(1.0, v).0.distance(Vec3::new(3.0, 0.0, 0.0)) < 1e-5);
            assert!(end.point(0.0, v).0.distance(side.point(1.0, v).0) < 1e-5);
            // Facing away from the tube.
            assert!(start.point(0.5, v).1.distance(-Vec3::X) < 1e-5);
            assert!(end.point(0.5, v).1.distance(Vec3::X) < 1e-5);
        }
        assert_eq!(
            sweep_curve(&line, &[Circle::new(0.5)], false, &[], 1).len(),
            1
        );
    }

    /// Caps are flat, so how they are twisted is only there for what is laid along them.
    /// The side between them gets narrower and is round: there it bends the shading.
    #[test]
    fn only_what_is_laid_along_a_cap_is_twisted() {
        use crate::{curve::polyline, primitive::Circle};
        let registry = registry();
        let drawable = registry.drawable(&TubePatch::INFO).unwrap();
        let line = polyline(&[Vec3::ZERO, Vec3::Y], false);
        let narrower = polyline(&[Vec3::Y, Vec3::new(1.0, 0.3, 0.0)], false);
        let patches = sweep_curve(&line, &[Circle::new(0.5)], true, &narrower, 1);
        let mut flat = 0;
        for patch in &patches {
            let Some(detail) = (drawable.detail)(bytemuck::cast_slice(std::slice::from_ref(patch)))
            else {
                continue;
            };
            assert_eq!(detail.drawn_with(true).twist, detail.laid_twist);
            assert_eq!(detail.drawn_with(false), detail);
            let normals = [(0.5, 0.1), (0.5, 0.9)].map(|(u, v)| patch.point(u, v).1);
            if normals[0].dot(normals[1]) > 0.9999 {
                flat += 1;
                assert!(detail.laid_twist > 0.01, "{detail:?}");
                assert!(detail.twist < 1e-4 * detail.laid_twist, "{detail:?}");
            } else {
                assert_eq!(detail.twist, detail.laid_twist, "{detail:?}");
            }
        }
        assert!(flat > 0 && flat < patches.len());
    }

    /// Every segment of a spine has room for as many pieces, and those which
    /// are not there ask for no steps: they once made every tube with one of
    /// them take twice as many as it needs.
    #[test]
    fn patches_which_are_not_there_ask_for_no_steps() {
        use crate::{curve::polyline, primitive::Circle};
        let registry = registry();
        let detail = |patches: &[TubePatch]| {
            let drawable = registry.drawable(&TubePatch::INFO).unwrap();
            (drawable.detail)(bytemuck::cast_slice(patches))
        };
        let points: Vec<_> = BENT.map(Vec4::from).to_vec();
        let open = crate::curve::nurbs::extract_segments(&points, &clamped_uniform_knots(5));
        // A joint in the scale cuts one of the segments, and at the start there
        // is nothing to close.
        let joint = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.3, 1.0, 0.0),
            Vec3::new(1.0, 0.5, 0.0),
        ];
        let scale = polyline(&joint, false);
        let corners = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let closed = polyline(&corners, true);
        for (name, spine, scale) in [("open", &open, &scale[..]), ("closed", &closed, &[])] {
            let slots = scale.len().max(1);
            let patches = sweep_curve(spine, &[Circle::new(0.1)], true, scale, slots);
            let there = |patch: &&TubePatch| {
                let corner = patch.point(0.0, 0.0).0;
                [(0.5, 0.0), (1.0, 0.5), (0.5, 0.5), (0.0, 0.25)]
                    .iter()
                    .any(|&(u, v)| patch.point(u, v).0 != corner)
            };
            let drawn: Vec<TubePatch> = patches.iter().filter(there).copied().collect();
            assert!(!drawn.is_empty() && drawn.len() < patches.len(), "{name}");
            let found = detail(&patches).unwrap();
            assert_eq!(found, detail(&drawn).unwrap(), "{name}");
            // One step along, and enough around it to stay a tube.
            assert_eq!(found.least, [1, 4], "{name}");
        }
    }

    /// A line along `x`, `length` long, swept by a circle of `radius`
    /// scaled along it through `scale` as a polyline.
    fn scaled_tube(length: f32, radius: f32, scale: &[Vec3]) -> Vec<TubePatch> {
        use crate::{curve::polyline, primitive::Circle};
        let line = polyline(&[Vec3::ZERO, Vec3::new(length, 0.0, 0.0)], false);
        let scale = polyline(scale, false);
        sweep_curve(&line, &[Circle::new(radius)], true, &scale, scale.len())
    }

    #[test]
    fn a_scale_down_to_nothing_makes_a_spike() {
        let patches = scaled_tube(
            3.0,
            0.5,
            &[Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 0.0, 0.0)],
        );
        let [side, start, end] = [patches[0], patches[1], patches[2]];
        assert_eq!(
            (start.kind(), end.kind()),
            (PatchKind::Start, PatchKind::None),
            "nothing to cap at the tip"
        );
        // The normal of a cone leans towards its tip.
        let slope = (0.5f32 / 3.0).atan();
        for (u, v) in [(0.0, 0.0), (0.3, 0.25), (0.7, 0.6), (0.95, 0.9)] {
            let (point, normal) = side.point(u, v);
            let radius = Vec2::new(point.y, point.z).length();
            assert!(
                (radius - 0.5 * (1.0 - point.x / 3.0)).abs() < 1e-3,
                "{point} at {u}"
            );
            assert!((normal.x - slope.sin()).abs() < 1e-3, "{normal}");
            assert!((normal.length() - 1.0).abs() < 1e-4);
        }
        assert!(side.point(1.0, 0.3).0.distance(Vec3::new(3.0, 0.0, 0.0)) < 1e-4);
    }

    #[test]
    fn a_scale_turns_where_its_curve_has_a_corner() {
        // Full size until 80 % of the way, then down to a fifth.
        let scale = [
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.8, 1.0, 0.0),
            Vec3::new(1.0, 0.2, 0.0),
        ];
        let patches = scaled_tube(10.0, 1.0, &scale);
        // The segment is cut there, into two patches.
        let kinds: Vec<_> = patches.iter().map(TubePatch::kind).collect();
        assert_eq!(
            kinds,
            [
                PatchKind::Side,
                PatchKind::Side,
                PatchKind::Start,
                PatchKind::End
            ]
        );
        let radius = |patch: &TubePatch, u: f32| {
            let point = patch.point(u, 0.0).0;
            (point.x, Vec2::new(point.y, point.z).length())
        };
        for u in [0.0, 0.5, 1.0] {
            let (x, r) = radius(&patches[0], u);
            assert!((r - 1.0).abs() < 1e-3 && x <= 8.0 + 1e-3, "{x} {r}");
        }
        for u in [0.0, 0.5, 1.0] {
            let (x, r) = radius(&patches[1], u);
            let expected = 1.0 - 0.8 * (x - 8.0) / 2.0;
            assert!((r - expected).abs() < 1e-3, "{x} {r} {expected}");
        }
        // Both pieces meet, and the cap at the end has the size there.
        assert_meets(&patches[0], &patches[1]);
        assert!((radius(&patches[3], 0.0).1 - 0.2).abs() < 1e-3);
        assert_eq!(patches[0].uv(1.0, 0.0).y, patches[1].uv(0.0, 0.0).y);
    }

    #[test]
    fn only_profiles_can_be_swept() {
        let registry = registry();
        let mut b = ProgramBuilder::new("broken");
        let spine = b.param::<CurveSegment>("spine", &[]);
        let not_a_profile = b.constant(&[Vec3::ONE]);
        assert_eq!(
            swept(&mut b, &registry, spine, not_a_profile),
            Err(BuildError::Trait {
                target: "curve.sweep".into(),
                port: "profile".into(),
                expected: "profile",
                found: "vec3",
            })
        );
        // And only surfaces can be turned into a mesh.
        let tolerance = b.constant::<f32>(&[0.01]);
        assert!(matches!(
            surface::mesh(&mut b, &registry, spine, tolerance),
            Err(BuildError::Trait { .. })
        ));

        let names = |tr| {
            let mut names: Vec<_> = registry.implementors(tr).iter().map(|ty| ty.name).collect();
            names.sort();
            names
        };
        assert_eq!(names(PROFILE), ["circle", "cubic_nurbs_segment"]);
        assert_eq!(
            names(SURFACE),
            [
                "cone",
                "cylinder",
                "disk",
                "nurbs_patch",
                "plane",
                "sphere",
                "swept_patch",
                "torus",
                "tube_patch"
            ]
        );
    }
}

#[cfg(test)]
mod kind_tests {
    use super::PatchKind;

    #[test]
    fn a_stored_kind_reads_back_as_itself() {
        use PatchKind::{End, None, Side, Start};
        for kind in [Side, Start, End, None] {
            assert_eq!(PatchKind::from_word(kind as u32), kind);
        }
        // Like the shader, a word of no kind is a cap which is not there.
        assert_eq!(PatchKind::from_word(7), None);
    }
}
