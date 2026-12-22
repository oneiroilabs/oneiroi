//! A palace with a portico and a dome, of graphs which use each other: a
//! window is put into a bay, bays into a wing, and wings, a portico and a
//! dome into the palace. Columns, balusters and the rings of a roof are
//! graphs of their own as well.
//!
//! Every part is a shape made once and put where it goes by reference, so
//! a window is one shape however many there are. Shapes of different kinds
//! are not joined into one: every graph has an output for each part, and
//! the graph which uses it places each of them.

use crate::{Graph, Library, NodeId, NodeKind};

use oneiroi_core::material::LayerMask;

use super::{
    Arg, Operation, add, f32s, line, link, math, outputs, params, point, rgb, set_material,
    standard, vectors, xyz,
};

/// `instance.on_points` puts a shape at each point as it is, without
/// turning it.
const AT_POSITION: u32 = 2;
/// `curve.polyline` closes its curve.
const CLOSED: u32 = 1;

/// Every graph of the palace, under the names they use each other by.
pub fn palace() -> Library {
    let mut library = Library::new();
    for graph in [
        window(),
        bay(),
        column(),
        baluster(),
        roof_ring(),
        wing(),
        portico(),
        palace_graph(),
    ] {
        library.insert(graph);
    }
    library
}

/// What the palace is made of. Every one is a Standard Material, so all
/// of them share one shader; a graph which needs one makes its own, of the
/// same values, as a material does not go from graph to graph.
#[derive(Clone, Copy, PartialEq)]
enum Stone {
    /// The warm sandstone of the walls, each wall of a slightly other hue.
    Wall,
    /// The pale limestone of everything carved: mouldings, columns,
    /// balusters, posts and urns, with a little moss where it faces up.
    Trim,
    /// White paint, on the window frames.
    Paint,
    /// Slate, on the roofs.
    Slate,
    /// Copper gone green where it faces the sky, on the dome.
    Copper,
}

/// A Standard Material of `stone` at `position`.
fn material(graph: &mut Graph, position: [f32; 2], stone: Stone) -> NodeId {
    let roughness = |r: f32| ("perceptual_roughness", f32s(&[r]));
    let inputs = match stone {
        Stone::Wall => vec![
            ("base_color", rgb(0.55, 0.42, 0.29)),
            roughness(0.85),
            ("tint", rgb(0.015, 0.08, 0.1)),
        ],
        Stone::Trim => vec![
            ("base_color", rgb(0.78, 0.74, 0.66)),
            roughness(0.7),
            ("layer_color", rgb(0.22, 0.26, 0.14)),
            ("mask", Arg::U32(LayerMask::Facing as u32)),
            ("threshold", f32s(&[0.9])),
            ("softness", f32s(&[0.08])),
        ],
        Stone::Paint => vec![("base_color", rgb(0.85, 0.85, 0.82)), roughness(0.4)],
        Stone::Slate => vec![
            ("base_color", rgb(0.09, 0.1, 0.12)),
            roughness(0.55),
            ("tint", rgb(0.0, 0.1, 0.15)),
        ],
        Stone::Copper => vec![
            ("base_color", rgb(0.95, 0.64, 0.54)),
            ("metallic", f32s(&[1.0])),
            roughness(0.35),
            ("layer_color", rgb(0.3, 0.58, 0.47)),
            ("layer_roughness", f32s(&[0.75])),
            ("mask", Arg::U32(LayerMask::Facing as u32)),
            ("threshold", f32s(&[0.35])),
            ("softness", f32s(&[0.3])),
        ],
    };
    standard(graph, position, inputs)
}

/// Shows `outputs` as the outputs of the graph like [`outputs`], each of
/// an output of a node drawn with a material of its stone. Nodes for the
/// materials and for setting them go between the shapes and the output at
/// `position`, one material node for every stone.
fn dressed(graph: &mut Graph, position: [f32; 2], outputs: &[(&str, NodeId, &'static str, Stone)]) {
    let output = graph.add_node(NodeKind::Output);
    graph.node_mut(output).unwrap().meta.position = [position[0] + 600., position[1]];
    let mut made: Vec<(Stone, NodeId)> = Vec::new();
    for (index, &(name, node, port, stone)) in outputs.iter().enumerate() {
        let material = match made.iter().find(|(made, _)| *made == stone) {
            Some(&(_, material)) => material,
            None => {
                let at = [position[0], position[1] + 500. * made.len() as f32];
                let material = material(graph, at, stone);
                made.push((stone, material));
                material
            }
        };
        let at = [position[0] + 300., position[1] + 120. * index as f32];
        let drawn = set_material(graph, at, (node, port), material);
        let done = graph.connect(drawn, "shape", output, name);
        debug_assert!(done.is_ok(), "{name}: {done:?}");
    }
}

/// A curve which is pulled by `points`, each `[x, y]` in the plane of `x`
/// and `y`: the profile of something round, `x` from the axis and `y` up.
fn profile(graph: &mut Graph, position: [f32; 2], points: &[[f32; 2]]) -> NodeId {
    let points: Vec<f32> = points.iter().flat_map(|&[x, y]| [x, y, 0.0, 1.0]).collect();
    add(
        graph,
        "curve.nurbs",
        position,
        vec![("points", Arg::F32(points))],
    )
}

/// Straight from point to point through `points`, each `[x, y]`.
fn polyline(graph: &mut Graph, position: [f32; 2], points: &[[f32; 2]], closed: bool) -> NodeId {
    let points: Vec<f32> = points.iter().flat_map(|&[x, y]| [x, y, 0.0]).collect();
    let closed = Arg::U32(if closed { CLOSED } else { 0 });
    add(
        graph,
        "curve.polyline",
        position,
        vec![("points", Arg::F32(points)), ("closed", closed)],
    )
}

/// A box as wide as `width` and as high as `height`, the length of `spine`.
fn beam(graph: &mut Graph, position: [f32; 2], spine: NodeId, width: Arg, height: Arg) -> NodeId {
    let section = add(
        graph,
        "curve.rectangle",
        [position[0] - 250., position[1] + 120.],
        vec![("width", width), ("height", height)],
    );
    add(
        graph,
        "curve.sweep",
        position,
        vec![
            ("spine", link(spine, "curve")),
            ("profile", link(section, "rectangle")),
        ],
    )
}

/// Puts `shape`, an output of a node, at every one of `points`, as large
/// as `scale`.
fn place(
    graph: &mut Graph,
    position: [f32; 2],
    points: Arg,
    shape: (NodeId, &'static str),
    scale: Option<Arg>,
) -> NodeId {
    let mut inputs = vec![
        ("points", points),
        ("shape", link(shape.0, shape.1)),
        ("align", Arg::U32(AT_POSITION)),
    ];
    inputs.extend(scale.map(|scale| ("scale", scale)));
    add(graph, "instance.on_points", position, inputs)
}

/// A window around the origin in the plane of `x` and `y`: a frame, a sill
/// under it and a curved hood over it, an arc of a circle.
fn window() -> Graph {
    let mut graph = Graph::new("window");
    let input = params(&mut graph, [-500., 0.], &[("width", 1.4), ("height", 2.6)]);
    let (width, height) = (link(input, "width"), link(input, "height"));
    let g = &mut graph;

    let outline = add(
        g,
        "curve.rectangle",
        [0., 0.],
        vec![
            ("width", width.clone_link()),
            ("height", height.clone_link()),
        ],
    );
    let frame = add(
        g,
        "curve.rectangle",
        [0., 120.],
        vec![("width", f32s(&[0.16])), ("height", f32s(&[0.12]))],
    );
    let frame = add(
        g,
        "curve.sweep",
        [250., 0.],
        vec![
            ("spine", link(outline, "rectangle")),
            ("profile", link(frame, "rectangle")),
        ],
    );

    // A sill a little wider than the window, under it.
    let half = math(
        g,
        [-250., 300.],
        width.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let reach = math(
        g,
        [0., 300.],
        link(half, "values"),
        f32s(&[0.22]),
        Operation::Add,
    );
    let low = math(
        g,
        [-250., 420.],
        height.clone_link(),
        f32s(&[-0.5]),
        Operation::Multiply,
    );
    let low = math(
        g,
        [0., 420.],
        link(low, "values"),
        f32s(&[0.1]),
        Operation::Subtract,
    );
    let from = math(
        g,
        [0., 540.],
        link(reach, "values"),
        f32s(&[-1.0]),
        Operation::Multiply,
    );
    let from = vectors(g, [250., 300.], link(from, "values"), link(low, "values"));
    let to = vectors(g, [250., 420.], link(reach, "values"), link(low, "values"));
    let sill = line(g, [500., 300.], link(from, "vectors"), link(to, "vectors"));
    let sill = beam(g, [750., 300.], sill, f32s(&[0.16]), f32s(&[0.3]));

    // A hood: a flat arc of a circle as wide as the window, its top a
    // little above the window, swept into a moulding.
    let arc = add(
        g,
        "curve.arc",
        [0., 700.],
        vec![
            ("radius", width.clone_link()),
            ("start", f32s(&[55.0])),
            ("end", f32s(&[125.0])),
        ],
    );
    let top = math(
        g,
        [-250., 820.],
        height.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let top = math(
        g,
        [0., 820.],
        link(top, "values"),
        f32s(&[0.4]),
        Operation::Add,
    );
    let centre = math(
        g,
        [250., 820.],
        link(top, "values"),
        width.clone_link(),
        Operation::Subtract,
    );
    let centre = vectors(g, [500., 820.], f32s(&[0.0]), link(centre, "values"));
    let arc = add(
        g,
        "curve.translate",
        [500., 700.],
        vec![
            ("segments", link(arc, "curve")),
            ("offset", link(centre, "vectors")),
        ],
    );
    let moulding = add(
        g,
        "curve.rectangle",
        [500., 940.],
        vec![("width", f32s(&[0.22])), ("height", f32s(&[0.26]))],
    );
    let hood = add(
        g,
        "curve.sweep",
        [750., 700.],
        vec![
            ("spine", link(arc, "segments")),
            ("profile", link(moulding, "rectangle")),
        ],
    );

    dressed(
        g,
        [1050., 300.],
        &[
            ("frame", frame, "surface", Stone::Paint),
            ("sill", sill, "surface", Stone::Trim),
            ("hood", hood, "surface", Stone::Trim),
        ],
    );
    graph.about.doc = Some(
        "A window frame with a sill under it and a curved hood over it, around the origin.".into(),
    );
    graph
}

/// One bay of a wing, around `x = 0` on the ground, its front at `z = 0`:
/// a window in each of two storeys, and a pilaster on its left side.
fn bay() -> Graph {
    let mut graph = Graph::new("bay");
    let input = params(&mut graph, [-500., 0.], &[("width", 3.4), ("height", 10.4)]);
    let (width, height) = (link(input, "width"), link(input, "height"));
    let g = &mut graph;

    let window = g.add_graph("window");
    g.node_mut(window).unwrap().meta.position = [250., 0.];
    // A window a third up the ground floor and one two thirds up, just in
    // front of the wall.
    let rows = math(
        g,
        [-250., 200.],
        height.clone_link(),
        f32s(&[0.27, 0.7]),
        Operation::Multiply,
    );
    let rows = xyz(
        g,
        [0., 200.],
        f32s(&[0.0]),
        link(rows, "values"),
        f32s(&[0.06]),
    );
    let frames = place(
        g,
        [600., 0.],
        link(rows, "vectors"),
        (window, "frame"),
        None,
    );
    let sills = place(
        g,
        [600., 120.],
        link(rows, "vectors"),
        (window, "sill"),
        None,
    );
    let hoods = place(
        g,
        [600., 240.],
        link(rows, "vectors"),
        (window, "hood"),
        None,
    );

    // A flat pilaster from the plinth up to the cornice, just inside the
    // left side.
    let left = math(
        g,
        [-500., 400.],
        width.clone_link(),
        f32s(&[-0.5]),
        Operation::Multiply,
    );
    let left = math(
        g,
        [-250., 400.],
        link(left, "values"),
        f32s(&[0.25]),
        Operation::Add,
    );
    let bottom = vectors(g, [0., 400.], link(left, "values"), f32s(&[0.6]));
    let top = vectors(g, [0., 520.], link(left, "values"), height.clone_link());
    let pilaster = line(
        g,
        [250., 400.],
        link(bottom, "vectors"),
        link(top, "vectors"),
    );
    let pilaster = beam(g, [600., 400.], pilaster, f32s(&[0.5]), f32s(&[0.16]));

    // The window has its materials already.
    let trim = material(g, [600., 640.], Stone::Trim);
    let pilaster = set_material(g, [900., 400.], (pilaster, "surface"), trim);
    outputs(
        g,
        [1200., 200.],
        &[
            ("frames", frames, "instances"),
            ("sills", sills, "instances"),
            ("hoods", hoods, "instances"),
            ("pilaster", pilaster, "shape"),
        ],
    );
    graph.about.doc =
        Some("A bay of a wing: a window on each of two storeys and a pilaster on its left.".into());
    graph
}

/// A column one high, standing on the origin: a base, a shaft which gets
/// a little thinner to the top, and a capital, each turned around `y`.
fn column() -> Graph {
    let mut graph = Graph::new("column");
    let g = &mut graph;
    let base = polyline(
        g,
        [0., 0.],
        &[
            [0.0, 0.0],
            [0.085, 0.0],
            [0.085, 0.022],
            [0.072, 0.03],
            [0.074, 0.045],
            [0.062, 0.056],
            [0.0, 0.056],
        ],
        false,
    );
    let shaft = profile(
        g,
        [0., 120.],
        &[[0.061, 0.05], [0.062, 0.35], [0.056, 0.65], [0.05, 0.91]],
    );
    let capital = polyline(
        g,
        [0., 240.],
        &[
            [0.0, 0.9],
            [0.054, 0.9],
            [0.054, 0.915],
            [0.05, 0.92],
            [0.072, 0.95],
            [0.082, 0.955],
            [0.082, 1.0],
            [0.0, 1.0],
        ],
        false,
    );
    let turn = |g: &mut Graph, y: f32, profile: NodeId| {
        add(
            g,
            "surface.revolve",
            [250., y],
            vec![("profile", link(profile, "curve"))],
        )
    };
    let base = turn(g, 0., base);
    let shaft = add(
        g,
        "surface.revolve",
        [250., 120.],
        vec![("profile", link(shaft, "segments"))],
    );
    let capital = turn(g, 240., capital);
    dressed(
        g,
        [550., 120.],
        &[
            ("base", base, "surface", Stone::Trim),
            ("shaft", shaft, "surface", Stone::Trim),
            ("capital", capital, "surface", Stone::Trim),
        ],
    );
    graph.about.doc = Some(
        "A column one high on the origin: a base, a shaft and a capital, each turned around `y`."
            .into(),
    );
    graph
}

/// A baluster one high, standing on the origin, turned around `y`.
fn baluster() -> Graph {
    let mut graph = Graph::new("baluster");
    let g = &mut graph;
    let outline = profile(
        g,
        [0., 0.],
        &[
            [0.0, 0.0],
            [0.14, 0.0],
            [0.14, 0.09],
            [0.07, 0.12],
            [0.09, 0.3],
            [0.19, 0.45],
            [0.07, 0.74],
            [0.05, 0.82],
            [0.13, 0.88],
            [0.13, 1.0],
            [0.0, 1.0],
        ],
    );
    let baluster = add(
        g,
        "surface.revolve",
        [250., 0.],
        vec![("profile", link(outline, "segments"))],
    );
    dressed(
        g,
        [550., 0.],
        &[("baluster", baluster, "surface", Stone::Trim)],
    );
    graph.about.doc = Some("A baluster one high on the origin, turned around `y`.".into());
    graph
}

/// A ring of a hipped roof, flat in the plane of `x` and `y` and lifted
/// along `z` by `rise` times `level`: the eaves at `level = 0`, as `width`
/// and `depth`, and the ridge at `level = 1`, where it has shrunk by the
/// depth.
///
/// It is run for each level and the rings lofted, which is how a graph
/// gives several curves without joining them.
fn roof_ring() -> Graph {
    let mut graph = Graph::new("roof ring");
    let input = params(
        &mut graph,
        [-500., 0.],
        &[
            ("level", 0.0),
            ("width", 10.0),
            ("depth", 12.0),
            ("rise", 3.0),
        ],
    );
    let (level, width, depth, rise) = (
        link(input, "level"),
        link(input, "width"),
        link(input, "depth"),
        link(input, "rise"),
    );
    let g = &mut graph;

    let shrink = math(
        g,
        [-250., 0.],
        level.clone_link(),
        depth.clone_link(),
        Operation::Multiply,
    );
    let across = math(
        g,
        [0., 0.],
        link(shrink, "values"),
        f32s(&[0.94]),
        Operation::Multiply,
    );
    let across = math(
        g,
        [250., 0.],
        width.clone_link(),
        link(across, "values"),
        Operation::Subtract,
    );
    let deep = math(
        g,
        [0., 120.],
        link(shrink, "values"),
        f32s(&[0.98]),
        Operation::Multiply,
    );
    let deep = math(
        g,
        [250., 120.],
        depth.clone_link(),
        link(deep, "values"),
        Operation::Subtract,
    );
    let ring = add(
        g,
        "curve.rectangle",
        [500., 0.],
        vec![
            ("width", link(across, "values")),
            ("height", link(deep, "values")),
        ],
    );
    let lift = math(
        g,
        [250., 240.],
        level.clone_link(),
        rise.clone_link(),
        Operation::Multiply,
    );
    let lift = xyz(
        g,
        [500., 240.],
        f32s(&[0.0]),
        f32s(&[0.0]),
        link(lift, "values"),
    );
    let ring = add(
        g,
        "curve.translate",
        [750., 0.],
        vec![
            ("segments", link(ring, "rectangle")),
            ("offset", link(lift, "vectors")),
        ],
    );
    outputs(g, [1000., 0.], &[("ring", ring, "segments")]);
    graph.about.doc =
        Some("A ring of a hipped roof at `level`, from the eaves at 0 to the ridge at 1.".into());
    graph
}

/// A wing of the palace from `x = 0` to `length`, on the ground with its
/// front at `z = 0`: a wall with a bay every `bay`, a plinth and a cornice
/// along it, a balustrade on top and a hipped roof behind that.
fn wing() -> Graph {
    let mut graph = Graph::new("wing");
    let input = params(
        &mut graph,
        [-500., 0.],
        &[
            ("length", 17.0),
            ("height", 10.4),
            ("depth", 12.0),
            ("bay", 3.4),
        ],
    );
    let (length, height, depth, bay_width) = (
        link(input, "length"),
        link(input, "height"),
        link(input, "depth"),
        link(input, "bay"),
    );
    let g = &mut graph;

    // The wall: a box swept from the back to the front, the length of the
    // wing and as high.
    let middle = math(
        g,
        [-250., 0.],
        length.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let up = math(
        g,
        [-250., 120.],
        height.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let back = math(
        g,
        [-250., 240.],
        depth.clone_link(),
        f32s(&[-1.0]),
        Operation::Multiply,
    );
    let from = xyz(
        g,
        [0., 0.],
        link(middle, "values"),
        link(up, "values"),
        link(back, "values"),
    );
    let to = xyz(
        g,
        [0., 120.],
        link(middle, "values"),
        link(up, "values"),
        f32s(&[0.0]),
    );
    let through = line(g, [250., 0.], link(from, "vectors"), link(to, "vectors"));
    let wall = beam(
        g,
        [500., 0.],
        through,
        length.clone_link(),
        height.clone_link(),
    );

    // A plinth at the bottom and a cornice at the top, a little longer than
    // the wall and standing out of it.
    let along = |g: &mut Graph, y: f32, at: Arg, out: f32| {
        let end = math(
            g,
            [-250., y],
            length.clone_link(),
            f32s(&[0.3]),
            Operation::Add,
        );
        let from = xyz(g, [0., y], f32s(&[-0.3]), at.clone_link(), f32s(&[out]));
        let to = xyz(g, [0., y + 120.], link(end, "values"), at, f32s(&[out]));
        line(g, [250., y], link(from, "vectors"), link(to, "vectors"))
    };
    let plinth = along(g, 400., f32s(&[0.3]), 0.0);
    let plinth = beam(g, [500., 400.], plinth, f32s(&[0.6]), f32s(&[0.5]));
    let top = math(
        g,
        [-250., 640.],
        height.clone_link(),
        f32s(&[0.3]),
        Operation::Add,
    );
    let cornice = along(g, 640., link(top, "values"), 0.05);
    let moulding = polyline(
        g,
        [250., 880.],
        &[
            [-0.3, -0.45],
            [0.3, -0.45],
            [0.3, 0.5],
            [0.15, 0.5],
            [0.0, 0.3],
            [-0.15, 0.2],
            [-0.3, 0.05],
        ],
        true,
    );
    let cornice = add(
        g,
        "curve.sweep",
        [500., 640.],
        vec![
            ("spine", link(cornice, "curve")),
            ("profile", link(moulding, "curve")),
        ],
    );

    // A bay every `bay` along the wall, from the middle of the first.
    let bay = g.add_graph("bay");
    g.node_mut(bay).unwrap().meta.position = [250., 1000.];
    let linked = [
        g.connect(input, "bay", bay, "width"),
        g.connect(input, "height", bay, "height"),
    ];
    debug_assert!(linked.iter().all(Result::is_ok));
    let first = math(
        g,
        [-250., 1200.],
        bay_width.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let last = math(
        g,
        [-250., 1320.],
        bay_width.clone_link(),
        f32s(&[0.25]),
        Operation::Multiply,
    );
    let last = math(
        g,
        [0., 1320.],
        length.clone_link(),
        link(last, "values"),
        Operation::Subtract,
    );
    let first = vectors(g, [0., 1200.], link(first, "values"), f32s(&[0.0]));
    let last = vectors(g, [250., 1320.], link(last, "values"), f32s(&[0.0]));
    let bays = line(
        g,
        [250., 1200.],
        link(first, "vectors"),
        link(last, "vectors"),
    );
    let bays = add(
        g,
        "curve.sample",
        [500., 1200.],
        vec![
            ("segments", link(bays, "curve")),
            ("spacing", bay_width.clone_link()),
        ],
    );
    let at_bays = |g: &mut Graph, y: f32, output: &'static str| {
        place(g, [750., y], link(bays, "frames"), (bay, output), None)
    };
    let frames = at_bays(g, 1000., "frames");
    let sills = at_bays(g, 1120., "sills");
    let hoods = at_bays(g, 1240., "hoods");
    let pilasters = at_bays(g, 1360., "pilaster");

    // A balustrade on the cornice: balusters three quarters high every
    // 0.4, and a rail on them.
    let baluster = g.add_graph("baluster");
    g.node_mut(baluster).unwrap().meta.position = [250., 1600.];
    let foot = math(
        g,
        [-250., 1720.],
        height.clone_link(),
        f32s(&[0.8]),
        Operation::Add,
    );
    let end = math(
        g,
        [-250., 1840.],
        length.clone_link(),
        f32s(&[0.2]),
        Operation::Subtract,
    );
    let from = xyz(
        g,
        [0., 1720.],
        f32s(&[0.2]),
        link(foot, "values"),
        f32s(&[0.0]),
    );
    let to = xyz(
        g,
        [0., 1840.],
        link(end, "values"),
        link(foot, "values"),
        f32s(&[0.0]),
    );
    let row = line(g, [250., 1720.], link(from, "vectors"), link(to, "vectors"));
    let row = add(
        g,
        "curve.sample",
        [500., 1720.],
        vec![("segments", link(row, "curve")), ("spacing", f32s(&[0.4]))],
    );
    let balusters = place(
        g,
        [750., 1600.],
        link(row, "frames"),
        (baluster, "baluster"),
        Some(f32s(&[0.75])),
    );
    let rail_at = math(
        g,
        [-250., 1960.],
        height.clone_link(),
        f32s(&[1.6]),
        Operation::Add,
    );
    let rail = along(g, 1960., link(rail_at, "values"), 0.0);
    let rail = beam(g, [500., 1960.], rail, f32s(&[0.12]), f32s(&[0.36]));

    // A hipped roof from the foot of the balustrade: rings from the eaves
    // to the ridge, lofted, flat in the plane of `x` and `y` and stood up.
    let levels = add(
        g,
        "value.f32",
        [0., 2200.],
        vec![("values", f32s(&[0.0, 1.0]))],
    );
    let rings = g.add_graph("roof ring");
    g.node_mut(rings).unwrap().meta.position = [250., 2200.];
    let linked = [
        g.connect(levels, "values", rings, "level"),
        g.connect(input, "length", rings, "width"),
        g.connect(input, "depth", rings, "depth"),
    ];
    debug_assert!(linked.iter().all(Result::is_ok));
    let each = g.set_each(rings, "level", true);
    debug_assert!(each);
    let roof = add(
        g,
        "surface.loft",
        [500., 2200.],
        vec![("curves", link(rings, "ring"))],
    );
    let eaves = math(
        g,
        [-250., 2440.],
        depth.clone_link(),
        f32s(&[-0.5]),
        Operation::Multiply,
    );
    let eaves = xyz(
        g,
        [0., 2440.],
        link(middle, "values"),
        link(foot, "values"),
        link(eaves, "values"),
    );
    let roof = add(
        g,
        "instance.transform",
        [750., 2200.],
        vec![
            ("shape", link(roof, "surface")),
            ("translate", link(eaves, "vectors")),
            ("rotate", point(-90.0, 0.0, 0.0)),
        ],
    );

    // The bays and the balusters have their materials already.
    let wall_stone = material(g, [750., -600.], Stone::Wall);
    let trim = material(g, [750., 2400.], Stone::Trim);
    let slate = material(g, [750., 2900.], Stone::Slate);
    let wall = set_material(g, [1100., 0.], (wall, "surface"), wall_stone);
    let plinth = set_material(g, [1100., 400.], (plinth, "surface"), trim);
    let cornice = set_material(g, [1100., 640.], (cornice, "surface"), trim);
    let rail = set_material(g, [1100., 1960.], (rail, "surface"), trim);
    let roof = set_material(g, [1100., 2200.], (roof, "instances"), slate);
    outputs(
        g,
        [1400., 1000.],
        &[
            ("wall", wall, "shape"),
            ("plinth", plinth, "shape"),
            ("cornice", cornice, "shape"),
            ("roof", roof, "shape"),
            ("frames", frames, "instances"),
            ("sills", sills, "instances"),
            ("hoods", hoods, "instances"),
            ("pilasters", pilasters, "instances"),
            ("balusters", balusters, "instances"),
            ("rail", rail, "shape"),
        ],
    );
    graph.about.doc = Some(
        "A wing of the palace, `length` long: a wall with a bay every `bay`, a plinth, a cornice, \
         a balustrade and a hipped roof."
            .into(),
    );
    graph
}

/// A portico of six columns `front` in front of the wall, across `width`
/// around `x = 0`: columns as high as `height`, a beam on them back to the
/// wall, and a pediment on that.
fn portico() -> Graph {
    let mut graph = Graph::new("portico");
    let input = params(
        &mut graph,
        [-500., 0.],
        &[("width", 14.0), ("height", 9.0), ("front", 3.0)],
    );
    let (width, height, front) = (
        link(input, "width"),
        link(input, "height"),
        link(input, "front"),
    );
    let g = &mut graph;

    // Six columns on the plinth, from one end to the other.
    let column = g.add_graph("column");
    g.node_mut(column).unwrap().meta.position = [500., 0.];
    let half = math(
        g,
        [-250., 0.],
        width.clone_link(),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let spacing = math(
        g,
        [-250., 120.],
        width.clone_link(),
        f32s(&[0.2]),
        Operation::Multiply,
    );
    let past = math(
        g,
        [0., 120.],
        width.clone_link(),
        f32s(&[0.55]),
        Operation::Multiply,
    );
    let from = math(
        g,
        [0., 0.],
        link(half, "values"),
        f32s(&[-1.0]),
        Operation::Multiply,
    );
    let from = xyz(
        g,
        [250., 0.],
        link(from, "values"),
        f32s(&[0.6]),
        front.clone_link(),
    );
    let to = xyz(
        g,
        [250., 120.],
        link(past, "values"),
        f32s(&[0.6]),
        front.clone_link(),
    );
    let row = line(g, [500., 120.], link(from, "vectors"), link(to, "vectors"));
    let row = add(
        g,
        "curve.sample",
        [750., 120.],
        vec![
            ("segments", link(row, "curve")),
            ("spacing", link(spacing, "values")),
        ],
    );
    let columns = |g: &mut Graph, y: f32, output: &'static str| {
        place(
            g,
            [1000., y],
            link(row, "frames"),
            (column, output),
            Some(height.clone_link()),
        )
    };
    let bases = columns(g, 0., "base");
    let shafts = columns(g, 120., "shaft");
    let capitals = columns(g, 240., "capital");

    // A beam on the columns, from a little in front of them back to the
    // wall, and the pediment on it, swept the same way.
    let on = math(
        g,
        [-250., 400.],
        height.clone_link(),
        f32s(&[0.6]),
        Operation::Add,
    );
    let deep = math(
        g,
        [-250., 520.],
        front.clone_link(),
        f32s(&[0.8]),
        Operation::Add,
    );
    let low = math(
        g,
        [0., 400.],
        link(on, "values"),
        f32s(&[0.5]),
        Operation::Add,
    );
    let from = xyz(
        g,
        [250., 400.],
        f32s(&[0.0]),
        link(low, "values"),
        f32s(&[0.0]),
    );
    let to = xyz(
        g,
        [250., 520.],
        f32s(&[0.0]),
        link(low, "values"),
        link(deep, "values"),
    );
    let through = line(g, [500., 400.], link(from, "vectors"), link(to, "vectors"));
    let wide = math(
        g,
        [0., 640.],
        width.clone_link(),
        f32s(&[1.6]),
        Operation::Add,
    );
    let entablature = beam(g, [750., 400.], through, link(wide, "values"), f32s(&[1.0]));

    let ridge = math(
        g,
        [0., 760.],
        link(on, "values"),
        f32s(&[1.0]),
        Operation::Add,
    );
    let from = xyz(
        g,
        [250., 760.],
        f32s(&[0.0]),
        link(ridge, "values"),
        f32s(&[0.0]),
    );
    let to = xyz(
        g,
        [250., 880.],
        f32s(&[0.0]),
        link(ridge, "values"),
        link(deep, "values"),
    );
    let through = line(g, [500., 760.], link(from, "vectors"), link(to, "vectors"));
    let reach = math(
        g,
        [-250., 1000.],
        link(wide, "values"),
        f32s(&[0.5]),
        Operation::Multiply,
    );
    let corners = math(
        g,
        [0., 1000.],
        link(reach, "values"),
        f32s(&[-1.0, 1.0, 0.0]),
        Operation::Multiply,
    );
    let rise = math(
        g,
        [0., 1120.],
        width.clone_link(),
        f32s(&[0.0, 0.0, 0.2]),
        Operation::Multiply,
    );
    let triangle = xyz(
        g,
        [250., 1000.],
        link(corners, "values"),
        link(rise, "values"),
        f32s(&[0.0]),
    );
    let triangle = add(
        g,
        "curve.polyline",
        [500., 1000.],
        vec![
            ("points", link(triangle, "vectors")),
            ("closed", Arg::U32(CLOSED)),
        ],
    );
    let pediment = add(
        g,
        "curve.sweep",
        [750., 760.],
        vec![
            ("spine", link(through, "curve")),
            ("profile", link(triangle, "curve")),
        ],
    );

    // The columns have their material already.
    let trim = material(g, [1000., 1000.], Stone::Trim);
    let entablature = set_material(g, [1000., 400.], (entablature, "surface"), trim);
    let pediment = set_material(g, [1000., 760.], (pediment, "surface"), trim);
    outputs(
        g,
        [1300., 400.],
        &[
            ("bases", bases, "instances"),
            ("shafts", shafts, "instances"),
            ("capitals", capitals, "instances"),
            ("entablature", entablature, "shape"),
            ("pediment", pediment, "shape"),
        ],
    );
    graph.about.doc = Some(
        "A portico of six columns in front of the wall, with a beam and a pediment on them.".into(),
    );
    graph
}

/// The palace: three wings side by side, the middle one standing out a
/// little, a portico in front of it, a dome on it, and two gate posts
/// with urns in front of all.
fn palace_graph() -> Graph {
    let mut graph = Graph::new("palace");
    let input = params(&mut graph, [-500., 0.], &[("bays", 5.0), ("height", 10.4)]);
    let (bays, height) = (link(input, "bays"), link(input, "height"));
    let g = &mut graph;

    let bay = 3.4;
    let wing = g.add_graph("wing");
    g.node_mut(wing).unwrap().meta.position = [250., 0.];
    let length = math(
        g,
        [0., 0.],
        bays.clone_link(),
        f32s(&[bay]),
        Operation::Multiply,
    );
    let linked = [
        g.connect(length, "values", wing, "length"),
        g.connect(input, "height", wing, "height"),
    ];
    debug_assert!(linked.iter().all(Result::is_ok));
    let done = g.set(wing, "bay", bay);
    debug_assert!(done.is_ok());

    // Left, middle and right, the middle one a metre further out.
    let starts = math(
        g,
        [0., 200.],
        link(length, "values"),
        f32s(&[-1.5, -0.5, 0.5]),
        Operation::Multiply,
    );
    let wings = xyz(
        g,
        [250., 200.],
        link(starts, "values"),
        f32s(&[0.0]),
        f32s(&[0.0, 1.0, 0.0]),
    );
    let parts = [
        ("wall", "walls"),
        ("plinth", "plinths"),
        ("cornice", "cornices"),
        ("roof", "roofs"),
        ("frames", "frames"),
        ("sills", "sills"),
        ("hoods", "hoods"),
        ("pilasters", "pilasters"),
        ("balusters", "balusters"),
        ("rail", "rails"),
    ];
    let mut shown: Vec<(&str, NodeId, &'static str)> = Vec::new();
    for (index, (part, name)) in parts.into_iter().enumerate() {
        let placed = place(
            g,
            [600., 120. * index as f32],
            link(wings, "vectors"),
            (wing, part),
            None,
        );
        shown.push((name, placed, "instances"));
    }

    // The portico in front of the middle wing, from the middle of its
    // first bay to the middle of its last.
    let portico = g.add_graph("portico");
    g.node_mut(portico).unwrap().meta.position = [600., 1300.];
    let span = math(
        g,
        [0., 1300.],
        bays.clone_link(),
        f32s(&[bay]),
        Operation::Multiply,
    );
    let span = math(
        g,
        [250., 1300.],
        link(span, "values"),
        f32s(&[bay]),
        Operation::Subtract,
    );
    let column = math(
        g,
        [250., 1420.],
        height.clone_link(),
        f32s(&[0.6]),
        Operation::Subtract,
    );
    let linked = [
        g.connect(span, "values", portico, "width"),
        g.connect(column, "values", portico, "height"),
    ];
    debug_assert!(linked.iter().all(Result::is_ok));
    let done = g.set(portico, "front", 4.0f32);
    debug_assert!(done.is_ok());
    for name in ["bases", "shafts", "capitals", "entablature", "pediment"] {
        shown.push((name, portico, name));
    }

    // A dome on a drum on the middle wing: a quarter of a circle and a
    // straight line, turned around `y`.
    let roof = math(
        g,
        [0., 1600.],
        height.clone_link(),
        f32s(&[0.8]),
        Operation::Add,
    );
    let centre = xyz(
        g,
        [250., 1600.],
        f32s(&[0.0]),
        link(roof, "values"),
        f32s(&[-5.0]),
    );
    let drum = line(g, [250., 1720.], point(4.0, 0.0, 0.0), point(4.0, 3.2, 0.0));
    let drum = add(
        g,
        "surface.revolve",
        [500., 1720.],
        vec![("profile", link(drum, "curve"))],
    );
    let dome = add(
        g,
        "curve.arc",
        [0., 1840.],
        vec![
            ("radius", f32s(&[4.3])),
            ("start", f32s(&[0.0])),
            ("end", f32s(&[90.0])),
        ],
    );
    let dome = add(
        g,
        "curve.translate",
        [250., 1840.],
        vec![
            ("segments", link(dome, "curve")),
            ("offset", point(0.0, 3.2, 0.0)),
        ],
    );
    let dome = add(
        g,
        "surface.revolve",
        [500., 1840.],
        vec![("profile", link(dome, "segments"))],
    );
    let on_roof = |g: &mut Graph, y: f32, shape: NodeId| {
        add(
            g,
            "instance.transform",
            [850., y],
            vec![
                ("shape", link(shape, "shape")),
                ("translate", link(centre, "vectors")),
            ],
        )
    };
    let wall_stone = material(g, [250., 1960.], Stone::Wall);
    let copper = material(g, [500., 1960.], Stone::Copper);
    let drum = set_material(g, [600., 1720.], (drum, "surface"), wall_stone);
    let dome = set_material(g, [600., 1840.], (dome, "surface"), copper);
    let drum = on_roof(g, 1720., drum);
    let dome = on_roof(g, 1840., dome);
    shown.push(("drum", drum, "instances"));
    shown.push(("dome", dome, "instances"));

    // Two gate posts well in front, each with an urn on it.
    let posts_at = xyz(
        g,
        [0., 2100.],
        f32s(&[-7.0, 7.0]),
        f32s(&[0.0]),
        f32s(&[16.0]),
    );
    let post = line(g, [0., 2220.], point(0.0, 0.0, 0.0), point(0.0, 2.8, 0.0));
    let post = beam(g, [250., 2220.], post, f32s(&[0.9]), f32s(&[0.9]));
    let urn = profile(
        g,
        [0., 2400.],
        &[
            [0.0, 0.0],
            [0.22, 0.0],
            [0.22, 0.08],
            [0.1, 0.12],
            [0.12, 0.25],
            [0.42, 0.45],
            [0.36, 0.75],
            [0.18, 0.85],
            [0.2, 0.92],
            [0.0, 1.0],
        ],
    );
    let urn = add(
        g,
        "surface.revolve",
        [250., 2400.],
        vec![("profile", link(urn, "segments"))],
    );
    let urns_at = xyz(
        g,
        [0., 2520.],
        f32s(&[-7.0, 7.0]),
        f32s(&[2.8]),
        f32s(&[16.0]),
    );
    let trim = material(g, [250., 2640.], Stone::Trim);
    let post = set_material(g, [450., 2220.], (post, "surface"), trim);
    let urn = set_material(g, [450., 2400.], (urn, "surface"), trim);
    let posts = place(
        g,
        [700., 2220.],
        link(posts_at, "vectors"),
        (post, "shape"),
        None,
    );
    let urns = place(
        g,
        [700., 2400.],
        link(urns_at, "vectors"),
        (urn, "shape"),
        Some(f32s(&[1.4])),
    );
    shown.push(("posts", posts, "instances"));
    shown.push(("urns", urns, "instances"));

    outputs(g, [1100., 1000.], &shown);
    graph.about.doc = Some(
        "A palace of three wings of `bays` bays each, a portico of six columns in front of the middle one \
         and a dome on it, and two gate posts with urns in front."
            .into(),
    );
    graph
}
