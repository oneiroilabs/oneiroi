pub mod curve2d;
mod nodes;
pub mod nurbs;
mod profile;
pub mod shapes;
mod sweep;

pub use curve2d::{CURVE_2D, Interpolation, curve_through};
pub(crate) use nodes::example_curves;
pub use nodes::{
    ControlPoint, NURBS, NURBS_BATCH, SAMPLE_CURVE, SAMPLE_CURVE_BATCH, TO_CONTROL_POINTS,
    TO_POINTS, TO_POSES, TRANSLATE, register,
};
pub use nurbs::Pose;
pub(crate) use profile::{
    LATE, SPIKE, cornered_curve, cornered_spine, example_curve, fractions, sweep_example,
    sweep_example_along, sweep_single_example,
};
pub use profile::{PROFILE, Profile};
pub use shapes::{OUTLINE, Outline, POLYLINE, TO_CURVE, polyline, register_outline};
pub(crate) use sweep::sweep_curve;
pub use sweep::{
    PatchKind, SWEEP, SWEEP_BATCH, SweepSpan, SweptPatch, TubePatch, register_profile, swept,
    swept_batch, tube,
};
#[cfg(feature = "meta")]
pub use {
    curve2d::CURVE_2D_META,
    nodes::{
        LOCATED_META, NURBS_META, SAMPLE_CURVE_META, TO_CONTROL_POINTS_META, TO_POINTS_META,
        TO_POSES_META, TRANSLATE_META,
    },
    profile::PROFILE_META,
    shapes::{OUTLINE_META, POLYLINE_META, TO_CURVE_META},
    sweep::SWEEP_META,
};
