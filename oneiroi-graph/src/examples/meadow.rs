//! A meadow with fruit trees: cherries in bloom and apple trees full of
//! apples, scattered over grass and flowers.
//!
//! A tree is made the way it grows. A blossom is one surface; a tuft of
//! them goes onto every bud of a twig, twigs onto a limb, limbs around the
//! trunk, and trees onto spots of the meadow. Each is an instance of the
//! one before, so a crown of thousands of blossoms is a handful of nodes and
//! one blossom. The grass, the flowers and the fallen petals are not even
//! that: every view makes the ones it sees.

use std::f32::consts::TAU;

use oneiroi_core::material::Faces;

use crate::{Graph, GraphParam, Inline, Library, NodeId, NodeKind, Value};

use super::{
    Arg, Operation, add, f32s, line, link, math, outputs, params, rgb, set_material, standard, xyz,
};

/// How `instance.on_points` turns a shape, by the index of its choice.
#[repr(u32)]
#[derive(Clone, Copy)]
enum Align {
    /// As the frame is, `z` along the curve.
    Frame = 0,
    /// Upright, `x` along the curve as seen from above.
    Upright = 1,
    /// Not at all.
    Position = 2,
}

/// Every graph of the meadow, under the names they use each other by.
pub fn meadow() -> Library {
    let mut library = Library::new();
    for graph in [
        blossom(),
        leaf(),
        branch(),
        cherry_tree(),
        apple_tree(),
        spot(),
        wildflower(),
        meadow_graph(),
    ] {
        library.insert(graph);
    }
    library
}

/// Typed in numbers are rounded to a tenth of a millimeter, to be read.
fn rounded(value: f32) -> f32 {
    (value * 1e4).round() / 1e4
}

/// A curve pulled by `points`, each `[x, y, z]`.
fn nurbs(graph: &mut Graph, position: [f32; 2], points: &[[f32; 3]]) -> NodeId {
    let points = points
        .iter()
        .flat_map(|&[x, y, z]| [rounded(x), rounded(y), rounded(z), 1.0])
        .collect();
    add(
        graph,
        "curve.nurbs",
        position,
        vec![("points", Arg::F32(points))],
    )
}

/// The surface straight from one of `curves` to the next, each the control points of one.
fn loft(graph: &mut Graph, position: [f32; 2], curves: &[&[[f32; 3]]]) -> NodeId {
    let join = graph.add_node(NodeKind::Join);
    graph.node_mut(join).unwrap().meta.position = [position[0] - 200., position[1]];
    for (index, points) in curves.iter().enumerate() {
        let at = [position[0] - 450., position[1] + 130. * index as f32];
        let curve = nurbs(graph, at, points);
        let done = graph.connect(curve, "segments", join, "+");
        debug_assert!(done.is_ok(), "{done:?}");
    }
    add(
        graph,
        "surface.loft",
        position,
        vec![("curves", link(join, crate::JOINED))],
    )
}

/// A rod along `spine` with a round section of `radius`, as thick along the
/// way as `scale` says: pairs of how far along and how much of the radius.
fn rod(
    graph: &mut Graph,
    position: [f32; 2],
    spine: (NodeId, &'static str),
    radius: f32,
    scale: &[f32],
) -> NodeId {
    let section = add(
        graph,
        "curve.circle",
        [position[0] - 250., position[1] + 130.],
        vec![("radius", f32s(&[radius]))],
    );
    add(
        graph,
        "curve.sweep",
        position,
        vec![
            ("spine", link(spine.0, spine.1)),
            ("profile", link(section, "circle")),
            (
                "scale",
                Arg::Inline(
                    Inline::new("curve.curve_2d").with("points", Value::F32(scale.to_vec())),
                ),
            ),
        ],
    )
}

/// Frames along `curve` at `t`, fractions of its length.
fn frames_at(
    graph: &mut Graph,
    position: [f32; 2],
    curve: (NodeId, &'static str),
    t: Vec<f32>,
) -> NodeId {
    add(
        graph,
        "curve.sample",
        position,
        vec![("segments", link(curve.0, curve.1)), ("t", Arg::F32(t))],
    )
}

/// `shape`, an output of a node, on every one of `points`.
fn place(
    graph: &mut Graph,
    position: [f32; 2],
    points: (NodeId, &'static str),
    shape: (NodeId, &'static str),
    align: Align,
    scale: f32,
) -> NodeId {
    add(
        graph,
        "instance.on_points",
        position,
        vec![
            ("points", link(points.0, points.1)),
            ("shape", link(shape.0, shape.1)),
            ("scale", f32s(&[scale])),
            ("align", Arg::U32(align as u32)),
        ],
    )
}

/// Frames which look out from the origin into `count` directions, evenly
/// spread from the one along `z` down to `lowest`, `radius` from it: a line
/// goes out and back into each, and a frame is where it nearly got there.
fn burr(graph: &mut Graph, position: [f32; 2], count: usize, lowest: f32, radius: f32) -> NodeId {
    const GOLDEN: f32 = 0.381_966;
    let mut points = vec![0.0; 3];
    for index in 0..count {
        let z = 1.0 + (lowest - 1.0) * (index as f32 + 0.5) / count as f32;
        let (sin, cos) = (index as f32 * GOLDEN * TAU).sin_cos();
        let out = (1.0 - z * z).max(0.0).sqrt();
        points.extend([out * cos, out * sin, z].map(|v| rounded(v * radius)));
        points.extend([0.0; 3]);
    }
    let star = add(
        graph,
        "curve.polyline",
        position,
        vec![("points", Arg::F32(points))],
    );
    let edges = 2.0 * count as f32;
    let t = (0..count)
        .map(|index| (2.0 * index as f32 + 0.98) / edges)
        .collect();
    frames_at(graph, [position[0] + 250., position[1]], (star, "curve"), t)
}

/// Colors from `a` to `b` by `factor`, for every pixel.
fn mix(graph: &mut Graph, position: [f32; 2], factor: Arg, a: Arg, b: Arg) -> NodeId {
    add(
        graph,
        "value.mix",
        position,
        vec![("factor", factor), ("a", a), ("b", b)],
    )
}

fn noise(graph: &mut Graph, position: [f32; 2], of: Arg, scale: f32, detail: f32) -> NodeId {
    add(
        graph,
        "value.noise",
        position,
        vec![
            ("vectors", of),
            ("scale", f32s(&[scale])),
            ("detail", f32s(&[detail])),
        ],
    )
}

/// `values` with more contrast around `middle`: `gain` times as far from it,
/// and `0.5` there. A Mix takes what goes beyond `0` and `1` further than
/// its colors, so it is kept in between.
fn contrast(graph: &mut Graph, position: [f32; 2], values: Arg, middle: f32, gain: f32) -> NodeId {
    let [x, y] = position;
    let grown = math(graph, [x, y], values, f32s(&[gain]), Operation::Multiply);
    let moved = math(
        graph,
        [x + 200., y],
        link(grown, "values"),
        f32s(&[rounded(0.5 - middle * gain)]),
        Operation::Add,
    );
    let low = math(
        graph,
        [x + 400., y],
        link(moved, "values"),
        f32s(&[0.0]),
        Operation::Maximum,
    );
    math(
        graph,
        [x + 600., y],
        link(low, "values"),
        f32s(&[1.0]),
        Operation::Minimum,
    )
}

/// A Material Output of `color`, seen from both sides like a leaf where it
/// is `thin`.
fn painted(
    graph: &mut Graph,
    position: [f32; 2],
    color: NodeId,
    roughness: Arg,
    thin: bool,
) -> NodeId {
    let faces = if thin { Faces::Both } else { Faces::Front };
    add(
        graph,
        "material.output",
        position,
        vec![
            ("base_color", link(color, "vectors")),
            ("perceptual_roughness", roughness),
            ("faces", Arg::U32(faces as u32)),
        ],
    )
}

/// The outline of a flower of `count` petals in the plane of `x` and `y`:
/// every petal reaches `out` from the middle, and the notches between them
/// are pulled to `notch`.
fn lobed(count: usize, out: f32, notch: f32, z: f32) -> Vec<[f32; 3]> {
    // From notch to notch, so that both ends of the curve meet in one.
    (0..=3 * count)
        .map(|index| {
            let (turn, radius) = match index % 3 {
                0 => (0.0, notch),
                1 => (0.24, out),
                _ => (0.76, out),
            };
            let petal = (index / 3) as f32 + turn;
            let (sin, cos) = (petal / count as f32 * TAU).sin_cos();
            [radius * cos, radius * sin, z]
        })
        .collect()
}

/// A flower with five petals around the origin which looks along `z`, one
/// surface from its heart out to the edge of the petals.
fn blossom() -> Graph {
    let mut graph = Graph::new("blossom");
    let g = &mut graph;
    let surface = loft(
        g,
        [0., 0.],
        &[&lobed(5, 0.002, 0.002, 0.0), &lobed(5, 0.105, 0.035, 0.035)],
    );

    // Pink at the heart and nearly white at the edge, some trees of flowers
    // pinker than others.
    let uv = add(g, "material.surface_uv", [-700., 500.], vec![]);
    let out = add(
        g,
        "value.separate_xyz",
        [-500., 500.],
        vec![("vectors", link(uv, "uv"))],
    );
    let each = add(g, "material.random", [-500., 700.], vec![]);
    let edge = mix(
        g,
        [-250., 700.],
        link(each, "value"),
        rgb(0.95, 0.42, 0.58),
        rgb(1.0, 0.84, 0.89),
    );
    let ramp = contrast(g, [-300., 500.], link(out, "x"), 0.25, 1.6);
    let color = mix(
        g,
        [550., 600.],
        link(ramp, "values"),
        rgb(0.7, 0.08, 0.22),
        link(edge, "vectors"),
    );
    let material = painted(g, [800., 600.], color, f32s(&[0.65]), true);
    let drawn = set_material(g, [1050., 0.], (surface, "surface"), material);
    outputs(g, [1300., 0.], &[("blossom", drawn, "shape")]);
    graph.about.doc = Some(
        "A cherry blossom of five petals which looks along `z`, deep pink at its heart.".into(),
    );
    graph
}

/// A leaf from the origin along `z`, folded a little along its rib.
fn leaf() -> Graph {
    let mut graph = Graph::new("leaf");
    let g = &mut graph;
    let side = |x: f32| {
        [
            [0.0, 0.0, 0.0],
            [x, 0.02, 0.04],
            [x * 1.15, 0.02, 0.12],
            [0.0, -0.02, 0.2],
        ]
    };
    let rib = [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.07],
        [0.0, 0.0, 0.14],
        [0.0, -0.02, 0.2],
    ];
    let surface = loft(g, [0., 0.], &[&side(0.065), &rib, &side(-0.065)]);

    // Every leaf a green of its own, blotched, with a pale rib.
    let each = add(g, "material.random", [-500., 500.], vec![]);
    let green = mix(
        g,
        [-250., 500.],
        link(each, "value"),
        rgb(0.045, 0.13, 0.02),
        rgb(0.2, 0.33, 0.05),
    );
    let at = add(
        g,
        "material.position",
        [-500., 700.],
        vec![("space", Arg::U32(1))],
    );
    let across = add(
        g,
        "value.separate_xyz",
        [-250., 700.],
        vec![("vectors", link(at, "position"))],
    );
    // How far off the rib, the larger of `x` and `-x`.
    let other = math(
        g,
        [0., 800.],
        link(across, "x"),
        f32s(&[-1.0]),
        Operation::Multiply,
    );
    let off = math(
        g,
        [200., 700.],
        link(across, "x"),
        link(other, "values"),
        Operation::Maximum,
    );
    let blade = contrast(g, [400., 700.], link(off, "values"), 0.004, 200.0);
    let color = mix(
        g,
        [1200., 500.],
        link(blade, "values"),
        rgb(0.36, 0.45, 0.14),
        link(green, "vectors"),
    );
    let material = painted(g, [1450., 500.], color, f32s(&[0.5]), true);
    let drawn = set_material(g, [1700., 0.], (surface, "surface"), material);
    outputs(g, [1950., 0.], &[("leaf", drawn, "shape")]);
    graph.about.doc = Some("A leaf from the origin along `z`, with a pale rib.".into());
    graph
}

/// A limb from the origin out along `z`, bending up, with a twig across it
/// at every joint. It is only the wood and where things grow on it: every
/// tree puts its own on the twigs.
fn branch() -> Graph {
    let mut graph = Graph::new("branch");
    let g = &mut graph;
    let limb = nurbs(
        g,
        [0., 0.],
        &[
            [0.0, -0.05, -0.1],
            [0.0, 0.05, 0.25],
            [0.08, 0.3, 0.6],
            [-0.06, 0.62, 0.95],
            [0.05, 0.72, 1.35],
            [0.0, 0.6, 1.7],
        ],
    );
    let limb_rod = rod(
        g,
        [500., 0.],
        (limb, "segments"),
        0.065,
        &[0.0, 1.0, 0.5, 0.55, 1.0, 0.15],
    );
    let joints = frames_at(
        g,
        [250., 400.],
        (limb, "segments"),
        vec![0.32, 0.5, 0.66, 0.82, 0.97],
    );
    // From the tip on the left through the limb to the tip on the right.
    let twig = nurbs(
        g,
        [0., 650.],
        &[
            [0.42, 0.22, -0.62],
            [0.34, 0.2, -0.4],
            [0.06, -0.02, -0.2],
            [0.0, -0.02, 0.0],
            [0.12, 0.05, 0.2],
            [0.26, 0.24, 0.36],
            [0.5, 0.3, 0.56],
        ],
    );
    let twig_rod = rod(
        g,
        [500., 650.],
        (twig, "segments"),
        0.022,
        &[0.0, 0.25, 0.5, 1.0, 1.0, 0.25],
    );
    let twigs = place(
        g,
        [800., 400.],
        (joints, "frames"),
        (twig_rod, "surface"),
        Align::Upright,
        1.0,
    );
    outputs(
        g,
        [1100., 300.],
        &[
            ("limb", limb_rod, "surface"),
            ("twigs", twigs, "instances"),
            ("joints", joints, "frames"),
            ("twig", twig, "segments"),
        ],
    );
    graph.about.doc = Some(
        "A limb along `z` with a twig across it at every joint, and the joints and the curve \
         of a twig for what grows there."
            .into(),
    );
    graph
}

/// Bark which is `dark` and `light` in streaks `stretch` times as long one
/// way as the other, with moss on what faces up.
fn bark(graph: &mut Graph, position: [f32; 2], dark: Arg, light: Arg, stretch: [f32; 3]) -> NodeId {
    let [x, y] = position;
    let at = add(
        graph,
        "material.position",
        [x, y],
        vec![("space", Arg::U32(1))],
    );
    let at = add(
        graph,
        "value.separate_xyz",
        [x + 200., y],
        vec![("vectors", link(at, "position"))],
    );
    let [a, b, c] = [("x", 0), ("y", 1), ("z", 2)].map(|(axis, index)| {
        math(
            graph,
            [x + 400., y + 130. * index as f32],
            link(at, axis),
            f32s(&[stretch[index]]),
            Operation::Multiply,
        )
    });
    let grain = xyz(
        graph,
        [x + 600., y],
        link(a, "values"),
        link(b, "values"),
        link(c, "values"),
    );
    let grain = noise(graph, [x + 800., y], link(grain, "vectors"), 1.0, 4.0);
    let streaks = contrast(graph, [x + 1000., y], link(grain, "values"), 0.5, 2.6);
    let wood = mix(graph, [x + 1850., y], link(streaks, "values"), dark, light);

    // Moss in patches where it faces up.
    let normal = add(graph, "material.normal", [x + 400., y + 600.], vec![]);
    let up = add(
        graph,
        "value.separate_xyz",
        [x + 600., y + 600.],
        vec![("vectors", link(normal, "normal"))],
    );
    let patches = math(
        graph,
        [x + 800., y + 600.],
        link(up, "y"),
        link(grain, "values"),
        Operation::Add,
    );
    let moss = contrast(
        graph,
        [x + 1000., y + 600.],
        link(patches, "values"),
        1.05,
        4.0,
    );
    let color = mix(
        graph,
        [x + 2100., y],
        link(moss, "values"),
        link(wood, "vectors"),
        rgb(0.1, 0.16, 0.03),
    );
    painted(graph, [x + 2350., y], color, f32s(&[0.85]), false)
}

/// Frames around the trunk of a tree for its limbs, `count` of them from
/// `low` to `high`, a golden angle from one to the next. Upright on them,
/// a limb grows away from the trunk.
fn whorl(graph: &mut Graph, position: [f32; 2], count: usize, low: f32, high: f32) -> NodeId {
    // Around the trunk close by, clockwise from above: `z` of what stands
    // upright on it looks away from the trunk.
    const STEPS: usize = 24;
    let turns = 0.381_966 * count as f32;
    let points: Vec<_> = (0..=STEPS)
        .map(|step| {
            let t = step as f32 / STEPS as f32;
            let (sin, cos) = (-t * turns * TAU).sin_cos();
            [0.04 * cos, low + (high - low) * t, 0.04 * sin]
        })
        .collect();
    let around = nurbs(graph, position, &points);
    add(
        graph,
        "curve.sample",
        [position[0] + 250., position[1]],
        vec![
            ("segments", link(around, "segments")),
            ("count", Arg::U32(count as u32)),
        ],
    )
}

/// What sets a tree apart from another.
struct Tree {
    /// The curve of its trunk.
    trunk: [[f32; 3]; 5],
    /// The limbs low on the trunk and the ones above them: how many, from
    /// where to where, and how large.
    limbs: [(usize, f32, f32, f32); 2],
}

/// The wood of `tree`, drawn with `bark`, and the parts of its branches:
/// the graph `branch`, and frames for the limbs, each with their size.
fn wood(graph: &mut Graph, tree: &Tree, bark: NodeId) -> (NodeId, [(NodeId, f32); 2], Vec<NodeId>) {
    let trunk = nurbs(graph, [0., 0.], &tree.trunk);
    let trunk = rod(
        graph,
        [500., 0.],
        (trunk, "segments"),
        0.13,
        &[0.0, 1.7, 0.07, 1.1, 0.5, 0.75, 1.0, 0.2],
    );
    let mut parts = vec![set_material(graph, [1500., 0.], (trunk, "surface"), bark)];
    let branch = graph.add_graph("branch");
    graph.node_mut(branch).unwrap().meta.position = [250., 700.];
    let whorls = [0, 1].map(|index| {
        let (count, low, high, scale) = tree.limbs[index];
        let y = 300. + 1200. * index as f32;
        let at = whorl(graph, [0., y], count, low, high);
        for (row, part) in [(0., "limb"), (1., "twigs")] {
            let placed = place(
                graph,
                [1200., y + 150. * row],
                (at, "frames"),
                (branch, part),
                Align::Upright,
                scale,
            );
            parts.push(set_material(
                graph,
                [1500., y + 150. * row],
                (placed, "instances"),
                bark,
            ));
        }
        (at, scale)
    });
    (branch, whorls, parts)
}

/// `shape` at `buds` along every twig of `branch`, on every limb of the
/// tree: one output for each of its whorls.
fn grow(
    graph: &mut Graph,
    y: f32,
    branch: NodeId,
    whorls: [(NodeId, f32); 2],
    shape: (NodeId, &'static str),
    align: Align,
    buds: &[f32],
) -> [NodeId; 2] {
    let buds = frames_at(graph, [500., y], (branch, "twig"), buds.to_vec());
    let twig = place(graph, [750., y], (buds, "frames"), shape, align, 1.0);
    let limb = place(
        graph,
        [1000., y],
        (branch, "joints"),
        (twig, "instances"),
        Align::Upright,
        1.0,
    );
    [0, 1].map(|index| {
        let (at, scale) = whorls[index];
        place(
            graph,
            [1250., y + 150. * index as f32],
            (at, "frames"),
            (limb, "instances"),
            Align::Upright,
            scale,
        )
    })
}

/// Shows the parts of a tree as the outputs of its graph.
fn tree_outputs(graph: &mut Graph, wood: &[NodeId], grown: &[(&str, NodeId)]) {
    let names = ["trunk", "limbs", "twigs", "upper limbs", "upper twigs"];
    let parts: Vec<_> = names
        .into_iter()
        .zip(wood)
        .map(|(name, node)| (name, *node, "shape"))
        .chain(grown.iter().map(|&(name, node)| (name, node, "instances")))
        .collect();
    outputs(graph, [1900., 600.], &parts);
}

/// A cherry in bloom, a little over four meters high.
fn cherry_tree() -> Graph {
    let mut graph = Graph::new("cherry tree");
    let g = &mut graph;
    // Cherries have bands around the trunk.
    let bark = bark(
        g,
        [-1500., -900.],
        rgb(0.05, 0.028, 0.025),
        rgb(0.3, 0.2, 0.17),
        [5.0, 45.0, 5.0],
    );
    let tree = Tree {
        trunk: [
            [0.0, -0.1, 0.0],
            [0.02, 0.5, 0.02],
            [0.1, 1.2, -0.04],
            [-0.04, 2.0, 0.05],
            [0.0, 2.9, 0.0],
        ],
        limbs: [(7, 1.3, 2.0, 1.05), (6, 2.1, 2.85, 0.75)],
    };
    let (branch, whorls, parts) = wood(g, &tree, bark);

    // Tufts of blossoms, which look out all around.
    let blossom = g.add_graph("blossom");
    g.node_mut(blossom).unwrap().meta.position = [0., 2900.];
    let around = burr(g, [-250., 2700.], 6, -0.8, 0.09);
    let tuft = place(
        g,
        [250., 2800.],
        (around, "frames"),
        (blossom, "blossom"),
        Align::Frame,
        1.0,
    );
    let [low, high] = grow(
        g,
        2800.,
        branch,
        whorls,
        (tuft, "instances"),
        Align::Frame,
        &[0.02, 0.14, 0.28, 0.44, 0.62, 0.76, 0.88, 0.99],
    );
    tree_outputs(g, &parts, &[("blossoms", low), ("upper blossoms", high)]);
    graph.about.doc = Some(
        "A cherry tree in bloom: tufts of blossoms on twigs, twigs on limbs, limbs around the \
         trunk, each an instance of the one before."
            .into(),
    );
    graph
}

/// An apple tree with fruit: lower and wider than a cherry.
fn apple_tree() -> Graph {
    let mut graph = Graph::new("apple tree");
    let g = &mut graph;
    // Bark cracked along the trunk.
    let bark = bark(
        g,
        [-1500., -900.],
        rgb(0.06, 0.045, 0.035),
        rgb(0.27, 0.22, 0.17),
        [28.0, 5.0, 28.0],
    );
    let tree = Tree {
        trunk: [
            [0.0, -0.1, 0.0],
            [-0.05, 0.4, 0.03],
            [-0.12, 0.9, 0.0],
            [0.08, 1.5, -0.06],
            [0.0, 2.1, 0.0],
        ],
        limbs: [(7, 0.95, 1.5, 1.05), (6, 1.6, 2.1, 0.75)],
    };
    let (branch, whorls, parts) = wood(g, &tree, bark);

    let leaf = g.add_graph("leaf");
    g.node_mut(leaf).unwrap().meta.position = [0., 2900.];
    let around = burr(g, [-250., 2700.], 9, -0.7, 0.04);
    let tuft = place(
        g,
        [250., 2800.],
        (around, "frames"),
        (leaf, "leaf"),
        Align::Frame,
        1.0,
    );
    let [low, high] = grow(
        g,
        2800.,
        branch,
        whorls,
        (tuft, "instances"),
        Align::Frame,
        &[0.02, 0.13, 0.26, 0.42, 0.62, 0.76, 0.88, 0.99],
    );

    // Apples hang under the twigs: red where the sun gets to them, green
    // below, with fine streaks.
    let round = nurbs(
        g,
        [-250., 3500.],
        &[
            [0.0, -0.165, 0.0],
            [0.02, -0.18, 0.0],
            [0.055, -0.175, 0.0],
            [0.078, -0.11, 0.0],
            [0.07, -0.045, 0.0],
            [0.02, -0.04, 0.0],
            [0.0, -0.065, 0.0],
        ],
    );
    let apple = add(
        g,
        "surface.revolve",
        [0., 3500.],
        vec![("profile", link(round, "segments"))],
    );
    let normal = add(g, "material.normal", [-750., 3800.], vec![]);
    let up = add(
        g,
        "value.separate_xyz",
        [-500., 3800.],
        vec![("vectors", link(normal, "normal"))],
    );
    let uv = add(g, "material.surface_uv", [-750., 4000.], vec![]);
    let streaks = noise(g, [-500., 4000.], link(uv, "uv"), 14.0, 2.0);
    let ripe = math(
        g,
        [-250., 3800.],
        link(up, "y"),
        link(streaks, "values"),
        Operation::Add,
    );
    let ripe = contrast(g, [0., 3800.], link(ripe, "values"), 0.25, 1.1);
    let color = mix(
        g,
        [850., 3800.],
        link(ripe, "values"),
        rgb(0.45, 0.5, 0.06),
        rgb(0.6, 0.02, 0.025),
    );
    let skin = painted(g, [1100., 3800.], color, f32s(&[0.28]), false);
    let apple = set_material(g, [250., 3500.], (apple, "surface"), skin);
    let [fruit, upper_fruit] = grow(
        g,
        3400.,
        branch,
        whorls,
        (apple, "shape"),
        Align::Upright,
        &[0.2, 0.93],
    );
    tree_outputs(
        g,
        &parts,
        &[
            ("leaves", low),
            ("upper leaves", high),
            ("apples", fruit),
            ("upper apples", upper_fruit),
        ],
    );
    graph.about.doc = Some(
        "An apple tree full of apples, red where they face the sun: leaves and fruit on twigs, \
         twigs on limbs, limbs around the trunk, each an instance of the one before."
            .into(),
    );
    graph
}

/// Where in `cell` of a square grid something stands: anywhere around its
/// middle, turned any way. The meadow runs it for each of its trees.
fn spot() -> Graph {
    let mut graph = Graph::new("spot");
    let input = params(
        &mut graph,
        [-750., 0.],
        &[("spacing", 4.8), ("jitter", 0.5), ("seed", 0.0)],
    );
    let added = graph.add_param(GraphParam {
        ty: Some("vec3".into()),
        ..GraphParam::new("cell")
    });
    debug_assert!(added.is_ok());
    let g = &mut graph;
    let cell = add(
        g,
        "value.separate_xyz",
        [-500., 0.],
        vec![("vectors", link(input, "cell"))],
    );
    // Noise of whole numbers is a random number for each: where in the
    // cell along `x` and `z`, and which way it looks.
    let random = |g: &mut Graph, index: usize| {
        let y = 300. + 150. * index as f32;
        let layer = math(
            g,
            [-500., y],
            link(input, "seed"),
            f32s(&[100.0 * index as f32]),
            Operation::Add,
        );
        let at = xyz(
            g,
            [-250., y],
            link(cell, "x"),
            link(layer, "values"),
            link(cell, "z"),
        );
        let value = noise(g, [0., y], link(at, "vectors"), 1.0, 0.0);
        math(
            g,
            [250., y],
            link(value, "values"),
            f32s(&[0.5]),
            Operation::Subtract,
        )
    };
    let [x, z, turn_x, turn_z] = [0, 1, 2, 3].map(|index| random(g, index));
    let stand = |g: &mut Graph, y: f32, cell: Arg, random: NodeId| {
        let moved = math(
            g,
            [500., y],
            link(random, "values"),
            link(input, "jitter"),
            Operation::Multiply,
        );
        let moved = math(g, [700., y], cell, link(moved, "values"), Operation::Add);
        math(
            g,
            [900., y],
            link(moved, "values"),
            link(input, "spacing"),
            Operation::Multiply,
        )
    };
    let x = stand(g, 0., link(cell, "x"), x);
    let z = stand(g, 150., link(cell, "z"), z);
    let ahead_x = math(
        g,
        [1100., 300.],
        link(x, "values"),
        link(turn_x, "values"),
        Operation::Add,
    );
    let ahead_z = math(
        g,
        [1100., 450.],
        link(z, "values"),
        link(turn_z, "values"),
        Operation::Add,
    );
    let from = xyz(
        g,
        [1100., 0.],
        link(x, "values"),
        f32s(&[0.0]),
        link(z, "values"),
    );
    let to = xyz(
        g,
        [1300., 300.],
        link(ahead_x, "values"),
        f32s(&[0.0]),
        link(ahead_z, "values"),
    );
    let ahead = line(g, [1800., 0.], link(from, "vectors"), link(to, "vectors"));
    let frame = frames_at(g, [2050., 0.], (ahead, "curve"), vec![0.0]);
    outputs(g, [2300., 0.], &[("frame", frame, "frames")]);
    graph.about.doc = Some(
        "A random place in `cell` of a grid, turned at random. Run it for each cell where \
         something is to stand."
            .into(),
    );
    graph
}

/// A daisy on its stem, a quarter of a meter high.
fn wildflower() -> Graph {
    let mut graph = Graph::new("wildflower");
    let g = &mut graph;
    let spine = nurbs(
        g,
        [0., 0.],
        &[
            [0.0, -0.02, 0.0],
            [0.02, 0.08, 0.0],
            [0.0, 0.18, 0.01],
            [0.01, 0.26, 0.02],
        ],
    );
    let stem = rod(
        g,
        [500., 0.],
        (spine, "segments"),
        0.006,
        &[0.0, 1.0, 1.0, 0.7],
    );
    // The petals around the end of the stem.
    let around = |count, out, notch, y: f32| -> Vec<[f32; 3]> {
        lobed(count, out, notch, 0.0)
            .into_iter()
            .map(|[x, z, _]| [x + 0.01, y, 0.02 - z])
            .collect()
    };
    let petals = loft(
        g,
        [500., 400.],
        &[
            &around(5, 0.002, 0.002, 0.255),
            &around(5, 0.07, 0.01, 0.272),
        ],
    );
    let heart = add(
        g,
        "surface.sphere",
        [250., 800.],
        vec![("radius", f32s(&[0.017]))],
    );
    let heart = add(
        g,
        "instance.transform",
        [500., 800.],
        vec![
            ("shape", link(heart, "surface")),
            ("translate", f32s(&[0.01, 0.26, 0.02])),
        ],
    );
    // Points of a meadow take shapes, not instances.
    let heart = add(
        g,
        "instance.realize",
        [750., 800.],
        vec![("instances", link(heart, "instances"))],
    );
    let green = standard(
        g,
        [750., 150.],
        vec![
            ("base_color", rgb(0.12, 0.24, 0.04)),
            ("perceptual_roughness", f32s(&[0.7])),
        ],
    );
    let yellow = standard(
        g,
        [750., 1000.],
        vec![
            ("base_color", rgb(0.9, 0.55, 0.02)),
            ("perceptual_roughness", f32s(&[0.8])),
        ],
    );

    // White daisies among poppies and cornflowers: a color by chance.
    let chance = add(g, "material.random", [-500., 1400.], vec![]);
    let white = contrast(g, [-250., 1400.], link(chance, "value"), 0.45, 30.0);
    let red = contrast(g, [-250., 1600.], link(chance, "value"), 0.75, 30.0);
    let color = mix(
        g,
        [600., 1400.],
        link(white, "values"),
        rgb(0.85, 0.84, 0.78),
        rgb(0.7, 0.045, 0.02),
    );
    let color = mix(
        g,
        [850., 1400.],
        link(red, "values"),
        link(color, "vectors"),
        rgb(0.1, 0.14, 0.7),
    );
    let paint = painted(g, [1100., 1400.], color, f32s(&[0.6]), true);
    let stem = set_material(g, [1000., 0.], (stem, "surface"), green);
    let petals = set_material(g, [1300., 400.], (petals, "surface"), paint);
    let heart = set_material(g, [1000., 800.], (heart, "shapes"), yellow);
    outputs(
        g,
        [1600., 400.],
        &[
            ("stem", stem, "shape"),
            ("petals", petals, "shape"),
            ("heart", heart, "shape"),
        ],
    );
    graph.about.doc =
        Some("A wildflower on its stem: a daisy, a poppy or a cornflower by chance.".into());
    graph
}

/// Three blades of grass bent apart, a quarter of a meter high.
fn grass(graph: &mut Graph, position: [f32; 2]) -> NodeId {
    let blade = |angle: f32, lean: f32, height: f32| {
        let (sin, cos) = angle.sin_cos();
        // `across` over the width of the blade and `out` the way it leans.
        let at = |across: f32, out: f32, y: f32| {
            [
                cos * out - sin * across,
                y * height,
                sin * out + cos * across,
            ]
        };
        [1.0f32, -1.0].map(|side| {
            [
                at(0.008 * side, 0.02, -0.05),
                at(0.01 * side, 0.03, 0.45),
                at(0.007 * side, 0.03 + 0.45 * lean, 0.85),
                at(0.0, 0.03 + lean, 1.0),
            ]
        })
    };
    let join = graph.add_node(NodeKind::Join);
    graph.node_mut(join).unwrap().meta.position = [position[0] - 250., position[1]];
    for (index, (angle, lean, height)) in [(0.4, 0.1, 0.2), (2.6, 0.13, 0.16), (4.5, 0.06, 0.26)]
        .into_iter()
        .enumerate()
    {
        let [left, right] = blade(angle, lean, height);
        let at = [position[0] - 500., position[1] + 300. * index as f32];
        let blade = loft(graph, at, &[&left, &right]);
        let done = graph.connect(blade, "surface", join, "+");
        debug_assert!(done.is_ok(), "{done:?}");
    }
    join
}

/// The meadow: a ground `size` wide and deep, trees in cells of a grid
/// `spacing` wide, grass and flowers.
fn meadow_graph() -> Graph {
    let mut graph = Graph::new("meadow");
    let input = params(
        &mut graph,
        [-500., 0.],
        &[
            ("size", 26.0),
            ("grass", 60.0),
            ("flowers", 5.0),
            ("spacing", 4.8),
            ("seed", 3.0),
        ],
    );
    let g = &mut graph;
    let plane = add(
        g,
        "surface.plane",
        [0., 0.],
        vec![
            ("width", link(input, "size")),
            ("depth", link(input, "size")),
        ],
    );

    // Greens which change from place to place, for the ground and the grass
    // on it alike, so that blades fade into the ground far away.
    let tones = |g: &mut Graph, y: f32, at: Arg, dark: Arg, light: Arg| {
        let patches = noise(g, [-1000., y], at, 0.35, 3.0);
        let patches = contrast(g, [-800., y], link(patches, "values"), 0.5, 1.8);
        mix(g, [50., y], link(patches, "values"), dark, light)
    };
    let world = add(g, "material.position", [-1300., 3000.], vec![]);
    let soil = tones(
        g,
        3000.,
        link(world, "position"),
        rgb(0.035, 0.075, 0.015),
        rgb(0.11, 0.17, 0.035),
    );
    // Bare earth shows through here and there.
    let crumbs = noise(g, [-1000., 3300.], link(world, "position"), 1.6, 5.0);
    let bare = contrast(g, [-800., 3300.], link(crumbs, "values"), 0.7, 5.0);
    let soil = mix(
        g,
        [300., 3000.],
        link(bare, "values"),
        link(soil, "vectors"),
        rgb(0.12, 0.08, 0.04),
    );
    let turf = painted(g, [550., 3000.], soil, f32s(&[0.95]), false);
    let ground = set_material(g, [750., 0.], (plane, "surface"), turf);

    // Grass, darker at the root and straw at some of its tips.
    let spread = |g: &mut Graph, y: f32, shape: Arg, density: Arg, seed: u32| {
        add(
            g,
            "distribute.points",
            [250., y],
            vec![
                ("shape", shape),
                ("density", density),
                ("seed", Arg::U32(seed)),
            ],
        )
    };
    let blades = grass(g, [0., 4500.]);
    let root = add(g, "material.instance_position", [-1300., 3700.], vec![]);
    let lush = tones(
        g,
        3700.,
        link(root, "position"),
        rgb(0.07, 0.16, 0.025),
        rgb(0.24, 0.33, 0.06),
    );
    let height = add(
        g,
        "material.position",
        [-1300., 4000.],
        vec![("space", Arg::U32(1))],
    );
    let height = add(
        g,
        "value.separate_xyz",
        [-1000., 4000.],
        vec![("vectors", link(height, "position"))],
    );
    let tip = contrast(g, [-800., 4000.], link(height, "y"), 0.11, 4.5);
    let color = mix(
        g,
        [300., 3700.],
        link(tip, "values"),
        rgb(0.03, 0.065, 0.012),
        link(lush, "vectors"),
    );
    let green = painted(g, [550., 3700.], color, f32s(&[0.6]), true);
    let blades = set_material(g, [500., 4500.], (blades, crate::JOINED), green);
    let on_ground = spread(g, 300., link(plane, "surface"), link(input, "grass"), 1);
    let grown = place(
        g,
        [1000., 300.],
        (on_ground, "points"),
        (blades, "shape"),
        Align::Position,
        1.0,
    );

    let flower = g.add_graph("wildflower");
    g.node_mut(flower).unwrap().meta.position = [500., 700.];
    let on_ground = spread(g, 600., link(plane, "surface"), link(input, "flowers"), 2);
    let flowers = ["stem", "petals", "heart"].map(|part| {
        place(
            g,
            [1000., 600.],
            (on_ground, "points"),
            (flower, part),
            Align::Position,
            1.0,
        )
    });
    for (index, node) in flowers.into_iter().enumerate() {
        g.node_mut(node).unwrap().meta.position = [1000., 600. + 150. * index as f32];
    }

    // Where the trees stand: a random spot in each of these cells.
    let spots = |g: &mut Graph, y: f32, cells: &[[f32; 2]]| {
        let cells = cells.iter().flat_map(|&[x, z]| [x, 0.0, z]).collect();
        let cells = add(g, "value.vec3", [0., y], vec![("values", Arg::F32(cells))]);
        let spot = g.add_graph("spot");
        g.node_mut(spot).unwrap().meta.position = [250., y];
        let linked = [
            g.connect(cells, "values", spot, "cell"),
            g.connect(input, "spacing", spot, "spacing"),
            g.connect(input, "seed", spot, "seed"),
        ];
        debug_assert!(linked.iter().all(Result::is_ok), "{linked:?}");
        let each = g.set_each(spot, "cell", true);
        debug_assert!(each);
        spot
    };
    let cherries = spots(
        g,
        1200.,
        &[[-2., 0.], [0., -1.], [2., -2.], [-1., -2.], [2., 1.]],
    );
    let young = spots(g, 1400., &[[0., 1.], [-2., 2.], [1., -2.]]);
    let apples = spots(g, 1900., &[[1., -1.], [-1., 1.], [2., 0.], [-2., -1.]]);

    // Fallen petals under every cherry.
    let shade = add(
        g,
        "surface.disk",
        [250., 1600.],
        vec![("radius", f32s(&[2.2]))],
    );
    // On top of the grass rather than under it.
    let shade = add(
        g,
        "instance.transform",
        [250., 1500.],
        vec![
            ("shape", link(shade, "surface")),
            ("translate", f32s(&[0.0, 0.09, 0.0])),
        ],
    );
    let shade = place(
        g,
        [500., 1600.],
        (cherries, "frame"),
        (shade, "instances"),
        Align::Upright,
        1.0,
    );
    let shade = add(
        g,
        "instance.realize",
        [750., 1600.],
        vec![("instances", link(shade, "instances"))],
    );
    let on_shade = spread(g, 1750., link(shade, "shapes"), f32s(&[60.0]), 5);
    let petal = add(
        g,
        "surface.disk",
        [500., 1900.],
        vec![("radius", f32s(&[0.035]))],
    );
    let fallen = standard(
        g,
        [500., 2100.],
        vec![
            ("base_color", rgb(0.95, 0.66, 0.74)),
            ("perceptual_roughness", f32s(&[0.8])),
            ("tint", rgb(0.02, 0.4, 0.1)),
        ],
    );
    let petal = set_material(g, [750., 1900.], (petal, "surface"), fallen);
    let petals = place(
        g,
        [1000., 1750.],
        (on_shade, "points"),
        (petal, "shape"),
        Align::Position,
        1.0,
    );

    let mut shown = vec![
        ("ground".to_owned(), ground, "shape"),
        ("grass".to_owned(), grown, "instances"),
        ("stems".to_owned(), flowers[0], "instances"),
        ("petals".to_owned(), flowers[1], "instances"),
        ("hearts".to_owned(), flowers[2], "instances"),
        ("fallen petals".to_owned(), petals, "instances"),
    ];
    let wood = ["trunk", "limbs", "twigs", "upper limbs", "upper twigs"];
    let mut row = 0;
    for (name, tree, scale, spots, grown) in [
        (
            "cherry",
            "cherry tree",
            1.0,
            cherries,
            &["blossoms", "upper blossoms"][..],
        ),
        (
            "young cherry",
            "cherry tree",
            0.6,
            young,
            &["blossoms", "upper blossoms"],
        ),
        (
            "apple",
            "apple tree",
            1.0,
            apples,
            &["leaves", "upper leaves", "apples", "upper apples"],
        ),
    ] {
        let y = 2300. + 150. * row as f32;
        let tree = g.add_graph(tree);
        g.node_mut(tree).unwrap().meta.position = [1250., y];
        for part in wood.iter().chain(grown) {
            let y = 2300. + 150. * row as f32;
            let placed = place(
                g,
                [1500., y],
                (spots, "frame"),
                (tree, part),
                Align::Upright,
                scale,
            );
            shown.push((format!("{name} {part}"), placed, "instances"));
            row += 1;
        }
    }
    let shown: Vec<_> = shown
        .iter()
        .map(|(name, node, port)| (name.as_str(), *node, *port))
        .collect();
    outputs(g, [1900., 1500.], &shown);
    graph.about.doc = Some(
        "Cherry trees in bloom and apple trees scattered over a meadow: one spot in each of the \
         cells typed in, anywhere for another `seed`. Grass, flowers and fallen petals are spread \
         over the ground, and every view makes the ones it sees."
            .into(),
    );
    graph
}
