use std::f32::consts::TAU;

use glam::{Mat3, Quat, Vec3};

use super::*;
use crate::curve::polyline;

/// Points all over every patch, with their normals.
fn samples(patches: &[NurbsPatch]) -> Vec<(Vec3, Vec3)> {
    const STEPS: usize = 6;
    patches
        .iter()
        .flat_map(|patch| {
            (0..=STEPS).flat_map(move |i| {
                (0..=STEPS)
                    .map(move |j| patch.point(i as f32 / STEPS as f32, j as f32 / STEPS as f32))
            })
        })
        .collect()
}

/// Distance from the `y` axis.
fn radius(point: Vec3) -> f32 {
    Vec2::new(point.x, point.z).length()
}

#[test]
fn bezier_points_are_the_segment() {
    let (curves, _) = crate::curve::example_curves(&[6]);
    for segment in &curves {
        let points = segment.bezier();
        for step in 0..=8 {
            let t = step as f32 / 8.0;
            let b = bernstein(t);
            let point = points[0] * b.x + points[1] * b.y + points[2] * b.z + points[3] * b.w;
            let expected = segment.evaluate(t).0;
            assert!((point.xyz() / point.w).distance(expected) < 1e-4 * expected.length().max(1.0));
        }
    }
}

#[test]
fn a_line_turned_around_the_axis_is_a_cylinder() {
    let line = polyline(&[Vec3::new(0.5, 0.0, 0.0), Vec3::new(0.5, 2.0, 0.0)], false);
    let patches = revolve(&line, Vec3::Y, 360.0);
    assert_eq!(patches.len(), 4, "one patch per quarter turn");
    for (point, normal) in samples(&patches) {
        assert!((radius(point) - 0.5).abs() < 1e-5, "{point}");
        let outwards = Vec3::new(point.x, 0.0, point.z).normalize();
        assert!(normal.dot(outwards) > 1.0 - 1e-4, "{normal} at {point}");
    }
}

#[test]
fn a_slanted_line_turned_around_the_axis_is_a_cone() {
    let line = polyline(&[Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 2.0, 0.0)], false);
    let patches = revolve(&line, Vec3::Y, 360.0);
    // The slant of the side: out by 2 for every 1 up.
    let slant = Vec2::new(2.0, 1.0).normalize();
    for (point, normal) in samples(&patches) {
        assert!(
            (radius(point) - (1.0 - point.y / 2.0)).abs() < 1e-5,
            "{point}"
        );
        // At the tip as well, which is a pole.
        assert!(
            normal.is_finite() && (normal.length() - 1.0).abs() < 1e-4,
            "{normal} at {point}"
        );
        if radius(point) > 1e-3 {
            let outwards = Vec3::new(point.x, 0.0, point.z).normalize();
            let expected = outwards * slant.x + Vec3::Y * slant.y;
            assert!(normal.dot(expected) > 1.0 - 1e-3, "{normal} at {point}");
        }
    }
}

#[test]
fn half_a_circle_turned_around_the_axis_is_a_sphere() {
    // From the south pole up to the north pole, on the side of x.
    let half = arc(1.5, -90.0, 90.0);
    let patches = revolve(&half, Vec3::Y, 360.0);
    assert_eq!(patches.len(), 2 * 4);
    for (point, normal) in samples(&patches) {
        assert!((point.length() - 1.5).abs() < 1e-5, "{point}");
        // Outwards everywhere, at both poles too.
        assert!(normal.dot(point / 1.5) > 1.0 - 1e-3, "{normal} at {point}");
    }
}

#[test]
fn part_of_a_turn_stays_within_it() {
    let line = polyline(&[Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0)], false);
    let patches = revolve(&line, Vec3::Y, 135.0);
    assert_eq!(patches.len(), 2, "two pieces of less than a quarter turn");
    let last = patches[1].point(1.0, 1.0).0;
    // Right-handed about y: from x towards -z.
    let expected = Quat::from_rotation_y(135f32.to_radians()) * Vec3::new(1.0, 1.0, 0.0);
    assert!(last.distance(expected) < 1e-5, "{last} {expected}");
    for (point, _) in samples(&patches) {
        let angle = (-point.z).atan2(point.x);
        assert!(
            (-1e-4..=135f32.to_radians() + 1e-4).contains(&angle),
            "{point}"
        );
    }
}

#[test]
fn an_arc_is_round() {
    for (start, end) in [(0.0, 90.0), (-90.0, 90.0), (30.0, 400.0), (90.0, -45.0)] {
        let curve = arc(2.0, start, end);
        assert_eq!(curve.len(), quarter_turns(end - start));
        for segment in &curve {
            for step in 0..=8 {
                let point = segment.evaluate(step as f32 / 8.0).0;
                assert!(
                    (point.length() - 2.0).abs() < 1e-5 && point.z == 0.0,
                    "{point}"
                );
            }
        }
        let first = curve[0].evaluate(0.0).0;
        let last = curve.last().unwrap().evaluate(1.0).0;
        assert!(
            first
                .distance(Vec3::new(start.to_radians().cos(), start.to_radians().sin(), 0.0) * 2.0)
                < 1e-5
        );
        assert!(
            last.distance(Vec3::new(end.to_radians().cos(), end.to_radians().sin(), 0.0) * 2.0)
                < 1e-5
        );
    }
}

/// A closed curve around the `z` axis at `z`, of `segments` exact arcs.
fn ring(radius: f32, z: f32, segments: usize) -> Vec<CubicNurbsSegmentCache> {
    let pieces: Vec<_> = (0..segments)
        .map(|k| {
            let step = TAU / segments as f32;
            arc_around(
                Vec3::new(radius, 0.0, z),
                Vec3::Z,
                step * k as f32,
                step * (k + 1) as f32,
                1.0,
            )
        })
        .collect();
    pieces_to_curve(&pieces)
}

#[test]
fn a_ruled_loft_between_rings_is_a_cone() {
    let (bottom, top) = (ring(1.0, 0.0, 4), ring(0.5, 1.0, 4));
    let patches = loft(&[&bottom, &top], LoftMode::Ruled);
    assert_eq!(patches.len(), 4);
    for (point, normal) in samples(&patches) {
        let radius = Vec2::new(point.x, point.y).length();
        assert!((radius - (1.0 - 0.5 * point.z)).abs() < 1e-5, "{point}");
        // Facing out, away from the axis, and up a little.
        let expected = (Vec3::new(point.x, point.y, 0.0).normalize() + Vec3::Z * 0.5).normalize();
        assert!(normal.dot(expected) > 1.0 - 1e-4, "{normal} at {point}");
    }
}

#[test]
fn curves_of_different_segments_are_cut_alike() {
    // As many segments as do not divide each other: both are cut into 6,
    // and the surface still starts and ends on them.
    let (bottom, top) = (ring(1.0, 0.0, 2), ring(0.5, 1.0, 3));
    let patches = loft(&[&bottom, &top], LoftMode::Ruled);
    assert_eq!(patches.len(), 6);
    for (point, _) in samples(&patches) {
        let radius = Vec2::new(point.x, point.y).length();
        if point.z.abs() < 1e-6 {
            assert!((radius - 1.0).abs() < 1e-5, "{point}");
        } else if (point.z - 1.0).abs() < 1e-6 {
            assert!((radius - 0.5).abs() < 1e-5, "{point}");
        }
    }
    // The pieces of one curve follow each other without a gap.
    for (piece, next) in patches.iter().zip(patches.iter().cycle().skip(1)) {
        for u in [0.0, 0.5, 1.0] {
            assert!(piece.point(u, 1.0).0.distance(next.point(u, 0.0).0) < 1e-5);
        }
    }
}

#[test]
fn a_smooth_loft_goes_through_every_curve() {
    let rings = [
        ring(1.0, 0.0, 4),
        ring(0.6, 1.0, 4),
        ring(1.2, 2.0, 4),
        ring(1.0, 3.0, 4),
    ];
    let curves: Vec<&[CubicNurbsSegmentCache]> = rings.iter().map(Vec::as_slice).collect();
    let patches = loft(&curves, LoftMode::Smooth);
    assert_eq!(patches.len(), 3 * 4);
    for (k, ring) in rings.iter().enumerate() {
        let (span, u) = if k < 3 { (k, 0.0) } else { (2, 1.0) };
        for (piece, segment) in ring.iter().enumerate() {
            for step in 0..=4 {
                let v = step as f32 / 4.0;
                let point = patches[span * 4 + piece].point(u, v).0;
                assert!(
                    point.distance(segment.evaluate(v).0) < 1e-4,
                    "curve {k}: {point}"
                );
            }
        }
    }
    // And smoothly: where two spans meet, they head the same way.
    let (before, after) = (patches[0].row(1.0), patches[4].row(0.0));
    let (_, a, _) = NurbsPatch::derivatives(&before, 0.3);
    let (_, b, _) = NurbsPatch::derivatives(&after, 0.3);
    assert!(a.normalize().dot(b.normalize()) > 1.0 - 1e-4);
}

#[test]
fn too_many_pieces_make_no_loft() {
    let (a, b) = (ring(1.0, 0.0, 1021), ring(1.0, 1.0, 1019));
    assert!(loft(&[&a, &b], LoftMode::Ruled).is_empty());
    assert!(
        loft(&[&a], LoftMode::Ruled).is_empty(),
        "one curve is no loft"
    );
}

#[test]
fn placing_a_patch_places_its_points() {
    let patches = revolve(&arc(1.0, -90.0, 90.0), Vec3::new(0.3, 1.0, 0.2), 300.0);
    let place = Placement {
        rotation: Mat3::from_quat(Quat::from_euler(glam::EulerRot::XYZ, 0.4, -1.1, 2.0)),
        scale: 2.5,
        offset: Vec3::new(3.0, -1.0, 7.0),
    };
    for patch in &patches {
        let placed = patch.placed(&place);
        for (u, v) in [(0.0, 0.0), (0.3, 0.7), (1.0, 0.5), (0.5, 1.0)] {
            let (point, normal) = patch.point(u, v);
            let (moved, turned) = placed.point(u, v);
            assert!(
                moved.distance(place.point(point)) < 1e-4,
                "{moved} {}",
                place.point(point)
            );
            assert!(turned.distance(place.rotation * normal) < 1e-3);
        }
    }
}

#[test]
fn the_extent_holds_every_point() {
    let patches = revolve(&crate::curve::example_curves(&[5]).0, Vec3::Y, 360.0);
    for patch in &patches {
        let (min, max) = patch.extent();
        for (point, _) in samples(std::slice::from_ref(patch)) {
            assert!(
                point.cmpge(min - 1e-4).all() && point.cmple(max + 1e-4).all(),
                "{point}"
            );
        }
    }
}

#[test]
fn a_loft_mode_is_the_choice_of_its_number() {
    for (mode, name) in [(LoftMode::Ruled, "ruled"), (LoftMode::Smooth, "smooth")] {
        assert_eq!(LoftMode::CHOICES[mode as usize], name);
        assert_eq!(LoftMode::from_choice(mode as usize), mode);
    }
}
