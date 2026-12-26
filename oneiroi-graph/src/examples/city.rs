//! A city of brick houses in which every brick is there: bricks are laid into a
//! wall, walls go around a house, houses into a district and districts into the
//! city.
//!
//! Each is references to the one before, so a million bricks are a few nodes and one
//! brick. With the counts it starts with, a wall has 1024 bricks and a district 1024
//! walls: 32 by 32 districts are a billion bricks. Every count is a parameter of the
//! city.

use oneiroi_core::node::Cardinality;

use crate::{Graph, GraphParam, Library, NodeId, NodeKind, Value};

use super::{
    Arg, Operation, add, f32s, line, link, math, outputs, point, rgb, set_material, spike,
    standard, xyz,
};

/// `instance.on_points` puts a shape at each point as it is, without turning it.
const AT_POSITION: u32 = 2;
/// And upright, its `x` where the point heads.
const UPRIGHT: u32 = 1;

/// From one brick of a course to the next, with the joint in between.
const BRICK: f32 = 0.25;
/// How many courses are a meter high.
const COURSES: f32 = 12.0;
const JOINT: f32 = 0.01;
/// From one house to the next.
const PLOT: f32 = 12.0;

/// Every graph of the city, under the names they use each other by.
pub fn city() -> Library {
    let mut library = Library::new();
    for graph in [
        brick(),
        sash_window(),
        brick_wall(),
        brick_house(),
        district(),
        city_graph(),
    ] {
        library.insert(graph);
    }
    library
}

/// A parameter of these graphs.
struct Param {
    name: &'static str,
    ty: &'static str,
    default: Value,
}

fn count(name: &'static str, default: u32) -> Param {
    Param {
        name,
        ty: "u32",
        default: Value::U32(vec![default]),
    }
}

fn color(name: &'static str, [r, g, b]: [f32; 3]) -> Param {
    Param {
        name,
        ty: "vec3",
        default: Value::F32(vec![r, g, b]),
    }
}

const RED: [f32; 3] = [0.33, 0.085, 0.045];
const BUFF: [f32; 3] = [0.5, 0.33, 0.17];

/// How long a wall is in bricks, and how high in courses.
fn wall_params() -> [Param; 2] {
    [count("bricks", 32), count("courses", 32)]
}

/// Adds `params` and the node which shows them.
fn input(graph: &mut Graph, params: impl IntoIterator<Item = Param>) -> NodeId {
    for Param { name, ty, default } in params {
        let added = graph.add_param(GraphParam {
            ty: Some(ty.into()),
            cardinality: Some(Cardinality::One),
            default: Some(default),
            ..GraphParam::new(name)
        });
        debug_assert!(added.is_ok(), "{name}: {added:?}");
    }
    at(graph, NodeKind::Input, [-900., 0.])
}

fn at(graph: &mut Graph, kind: NodeKind, position: [f32; 2]) -> NodeId {
    let node = graph.add_node(kind);
    graph.node_mut(node).unwrap().meta.position = position;
    node
}

/// Graph `name` with its parameters `inputs`.
fn using(graph: &mut Graph, name: &str, position: [f32; 2], inputs: Vec<(&str, Arg)>) -> NodeId {
    let node = graph.add_graph(name);
    graph.node_mut(node).unwrap().meta.position = position;
    for (port, arg) in inputs {
        let done = match arg {
            Arg::Link(from, output) => graph.connect(from, output, node, port),
            Arg::F32(values) => graph.set(node, port, Value::F32(values)),
            Arg::U32(value) => graph.set(node, port, value),
            Arg::Inline(inline) => graph.set_inline(node, port, inline),
        };
        debug_assert!(done.is_ok(), "{name}.{port}: {done:?}");
    }
    node
}

/// `value` times `by`.
fn times(graph: &mut Graph, position: [f32; 2], value: Arg, by: f32) -> Arg {
    let product = math(graph, position, value, f32s(&[by]), Operation::Multiply);
    link(product, "values")
}

/// `x`, `y` and `z` as one point.
fn joined(graph: &mut Graph, position: [f32; 2], x: Arg, y: Arg, z: Arg) -> Arg {
    link(xyz(graph, position, x, y, z), "vectors")
}

/// A box which stands on `from` and reaches up to `to`, `width` along `x` and `depth`
/// along `z`.
fn block(
    graph: &mut Graph,
    position: [f32; 2],
    [from, to]: [Arg; 2],
    [width, depth]: [Arg; 2],
    scale: Option<Arg>,
) -> NodeId {
    let [x, y] = position;
    let spine = line(graph, [x - 250., y], from, to);
    let section = add(
        graph,
        "curve.rectangle",
        [x - 250., y + 120.],
        vec![("width", width), ("height", depth)],
    );
    let mut inputs = vec![
        ("spine", link(spine, "curve")),
        ("profile", link(section, "rectangle")),
    ];
    inputs.extend(scale.map(|scale| ("scale", scale)));
    add(graph, "curve.sweep", position, inputs)
}

/// `count` points from `from` to `to`.
fn row(graph: &mut Graph, position: [f32; 2], from: Arg, to: Arg, count: Arg) -> NodeId {
    add(
        graph,
        "points.line",
        position,
        vec![("from", from), ("to", to), ("count", count)],
    )
}

/// `count` by `count` points on the ground.
fn grid(graph: &mut Graph, position: [f32; 2], count: Arg, spacing: Arg) -> NodeId {
    add(
        graph,
        "points.grid",
        position,
        vec![
            ("count_x", count.clone_link()),
            ("count_z", count),
            ("spacing", spacing),
        ],
    )
}

/// `shape`, an output of a node, on every one of `points`.
fn place(
    graph: &mut Graph,
    position: [f32; 2],
    points: Arg,
    shape: (NodeId, &'static str),
    align: u32,
) -> NodeId {
    add(
        graph,
        "instance.on_points",
        position,
        vec![
            ("points", points),
            ("shape", link(shape.0, shape.1)),
            ("align", Arg::U32(align)),
        ],
    )
}

/// `parts` as one shape.
fn join(graph: &mut Graph, position: [f32; 2], parts: &[(NodeId, &'static str)]) -> NodeId {
    let join = at(graph, NodeKind::Join, position);
    for &(part, port) in parts {
        let done = graph.connect(part, port, join, "+");
        debug_assert!(done.is_ok(), "{done:?}");
    }
    join
}

/// Stone, paint and slate: a color, how rough it is, and how far each reference strays from
/// the color.
fn plain(graph: &mut Graph, position: [f32; 2], color: Arg, roughness: f32, tint: Arg) -> NodeId {
    standard(
        graph,
        position,
        vec![
            ("base_color", color),
            ("perceptual_roughness", f32s(&[roughness])),
            ("tint", tint),
        ],
    )
}

/// One brick around the origin, along `x`.
fn brick() -> Graph {
    let mut graph = Graph::new("brick");
    let input = input(&mut graph, [color("color", RED)]);
    let g = &mut graph;
    let (length, half) = (BRICK - JOINT, 0.5 / COURSES - 0.5 * JOINT);
    let shape = block(
        g,
        [0., 0.],
        [point(0.0, -half, 0.0), point(0.0, half, 0.0)],
        [f32s(&[length]), f32s(&[0.5 * BRICK - JOINT])],
        None,
    );
    // Every brick was fired a little differently.
    let clay = plain(
        g,
        [0., 250.],
        link(input, "color"),
        0.9,
        rgb(0.02, 0.2, 0.45),
    );
    let drawn = set_material(g, [300., 0.], (shape, "surface"), clay);
    outputs(g, [600., 0.], &[("brick", drawn, "shape")]);
    graph.about.doc = Some("A brick along `x`, each reference to a slightly other color.".into());
    graph
}

/// A window around the origin in the plane of `x` and `y` which looks along `z`.
fn sash_window() -> Graph {
    let mut graph = Graph::new("sash window");
    let g = &mut graph;
    let (width, height) = (1.1, 1.5);
    let pane = block(
        g,
        [0., 0.],
        [
            point(0.0, -0.5 * height, 0.0),
            point(0.0, 0.5 * height, 0.0),
        ],
        [f32s(&[width]), f32s(&[0.16])],
        None,
    );
    let outline = add(
        g,
        "curve.rectangle",
        [-250., 300.],
        vec![("width", f32s(&[width])), ("height", f32s(&[height]))],
    );
    let bar = add(
        g,
        "curve.rectangle",
        [-250., 420.],
        vec![("width", f32s(&[0.09])), ("height", f32s(&[0.22]))],
    );
    let frame = add(
        g,
        "curve.sweep",
        [0., 300.],
        vec![
            ("spine", link(outline, "rectangle")),
            ("profile", link(bar, "rectangle")),
        ],
    );
    let bars = block(
        g,
        [0., 600.],
        [point(0.0, -0.03, 0.0), point(0.0, 0.03, 0.0)],
        [f32s(&[width]), f32s(&[0.2])],
        None,
    );
    let sill = block(
        g,
        [0., 900.],
        [
            point(0.0, -0.5 * height - 0.14, 0.03),
            point(0.0, -0.5 * height - 0.04, 0.03),
        ],
        [f32s(&[width + 0.3]), f32s(&[0.3])],
        None,
    );
    let glass = plain(
        g,
        [0., 1200.],
        rgb(0.03, 0.045, 0.055),
        0.12,
        rgb(0.0, 0.2, 0.5),
    );
    let paint = plain(
        g,
        [0., 1450.],
        rgb(0.8, 0.79, 0.74),
        0.5,
        rgb(0.0, 0.0, 0.0),
    );
    let parts = [
        (pane, glass, 0.),
        (frame, paint, 300.),
        (bars, paint, 600.),
        (sill, paint, 900.),
    ]
    .map(|(part, material, y)| {
        (
            set_material(g, [300., y], (part, "surface"), material),
            "shape",
        )
    });
    let window = join(g, [600., 450.], &parts);
    outputs(g, [850., 450.], &[("window", window, crate::JOINED)]);
    graph.about.doc =
        Some("A window with a sill around the origin which looks along `z`, a little deeper than a wall.".into());
    graph
}

/// One side of a storey: bricks in running bond along `x` from the ground up, mortar
/// between them, and windows.
///
/// Each course is half a brick further than the one below. So the ends are toothed, and
/// walls around a corner reach into each other.
fn brick_wall() -> Graph {
    let mut graph = Graph::new("brick wall");
    let params = wall_params().into_iter().chain([color("color", RED)]);
    let input = input(&mut graph, params);
    let g = &mut graph;
    let zero = || f32s(&[0.0]);

    // A course of bricks around the middle.
    let brick = using(
        g,
        "brick",
        [250., -150.],
        vec![("color", link(input, "color"))],
    );
    let gaps = math(
        g,
        [-650., 0.],
        link(input, "bricks"),
        f32s(&[1.0]),
        Operation::Subtract,
    );
    let last = times(g, [-450., 0.], link(gaps, "values"), 0.5 * BRICK);
    let first = times(g, [-450., 120.], link(gaps, "values"), -0.5 * BRICK);
    let first = joined(g, [-200., 0.], first, zero(), zero());
    let last = joined(g, [-200., 120.], last, zero(), zero());
    let along = row(g, [50., 0.], first, last, link(input, "bricks"));
    let course = place(
        g,
        [500., 0.],
        link(along, "points"),
        (brick, "brick"),
        AT_POSITION,
    );

    // Two of them, and as many pairs as it takes.
    let shift = 0.25 * BRICK;
    let low = 0.5 / COURSES;
    let two = f32s(&[-shift, low, 0.0, shift, 3.0 * low, 0.0]);
    let two = add(g, "value.vec3", [500., 200.], vec![("values", two)]);
    let pair = place(
        g,
        [750., 0.],
        link(two, "values"),
        (course, "instances"),
        AT_POSITION,
    );
    let pairs = times(g, [-450., 300.], link(input, "courses"), 0.5);
    let up = math(
        g,
        [-200., 300.],
        pairs.clone_link(),
        f32s(&[1.0]),
        Operation::Subtract,
    );
    let up = times(g, [50., 300.], link(up, "values"), 2.0 / COURSES);
    let up = joined(g, [300., 300.], zero(), up, zero());
    let pairs = row(g, [750., 300.], point(0.0, 0.0, 0.0), up, pairs);
    let bricks = place(
        g,
        [1000., 0.],
        link(pairs, "points"),
        (pair, "instances"),
        AT_POSITION,
    );

    // The mortar is a slab a little behind the bricks, so nobody looks through a joint.
    let length = times(g, [-450., 600.], link(input, "bricks"), BRICK);
    let height = times(g, [-450., 720.], link(input, "courses"), 1.0 / COURSES);
    let top = joined(g, [-200., 720.], zero(), height, zero());
    let mortar = block(
        g,
        [500., 600.],
        [point(0.0, 0.0, 0.0), top],
        [length.clone_link(), f32s(&[0.5 * BRICK - 3.0 * JOINT])],
        None,
    );
    let grey = plain(
        g,
        [500., 850.],
        rgb(0.4, 0.37, 0.33),
        0.95,
        rgb(0.0, 0.0, 0.0),
    );
    let mortar = set_material(g, [800., 600.], (mortar, "surface"), grey);

    // Three windows for eight meters.
    let window = using(g, "sash window", [500., 1250.], vec![]);
    let end = times(g, [-200., 1100.], length.clone_link(), 0.3);
    let start = times(g, [-200., 1220.], length.clone_link(), -0.3);
    let sill = || f32s(&[1.5]);
    let start = joined(g, [50., 1100.], start, sill(), zero());
    let end = joined(g, [50., 1220.], end, sill(), zero());
    let windows = times(g, [50., 1340.], length, 0.375);
    let spots = row(g, [300., 1100.], start, end, windows);
    let windows = place(
        g,
        [800., 1100.],
        link(spots, "points"),
        (window, "window"),
        AT_POSITION,
    );

    let wall = join(
        g,
        [1250., 400.],
        &[
            (bricks, "instances"),
            (mortar, "shape"),
            (windows, "instances"),
        ],
    );
    outputs(g, [1500., 400.], &[("wall", wall, crate::JOINED)]);
    graph.about.doc = Some(
        "One side of a storey: `courses` of `bricks` along `x`, each half a brick further than the \
         one below, with windows. Walls around a corner reach into each other."
            .into(),
    );
    graph
}

/// A square house, `storeys` of four walls each, with a pointed roof.
fn brick_house() -> Graph {
    let mut graph = Graph::new("brick house");
    let params = [count("storeys", 3)]
        .into_iter()
        .chain(wall_params())
        .chain([color("color", RED)]);
    let input = input(&mut graph, params);
    let g = &mut graph;
    let zero = || f32s(&[0.0]);

    // A wall looks along `z`, and the points around the middle head outward.
    let wall = using(
        g,
        "brick wall",
        [-450., 0.],
        ["bricks", "courses", "color"]
            .map(|name| (name, link(input, name)))
            .into(),
    );
    let outward = add(
        g,
        "instance.transform",
        [-200., 0.],
        vec![
            ("shape", link(wall, "wall")),
            ("rotate", f32s(&[0.0, 90.0, 0.0])),
        ],
    );
    let out = times(g, [-450., 250.], link(input, "bricks"), 0.5 * BRICK);
    let sides = add(
        g,
        "points.circle",
        [-200., 250.],
        vec![("radius", out), ("count", Arg::U32(4))],
    );
    let walls = place(
        g,
        [50., 0.],
        link(sides, "points"),
        (outward, "instances"),
        UPRIGHT,
    );

    // A band of stone at the top of every storey.
    let width = times(g, [-450., 500.], link(input, "bricks"), BRICK);
    let wide = |g: &mut Graph, y: f32, by: f32| {
        let sum = math(
            g,
            [-200., y],
            width.clone_link(),
            f32s(&[by]),
            Operation::Add,
        );
        link(sum, "values")
    };
    let height = times(g, [-450., 750.], link(input, "courses"), 1.0 / COURSES);
    let below = math(
        g,
        [-200., 750.],
        height.clone_link(),
        f32s(&[0.12]),
        Operation::Subtract,
    );
    let below = joined(g, [50., 750.], zero(), link(below, "values"), zero());
    let above = joined(g, [50., 870.], zero(), height.clone_link(), zero());
    let out = wide(g, 500., 0.35);
    let band = block(
        g,
        [500., 600.],
        [below, above],
        [out.clone_link(), out],
        None,
    );
    let stone = plain(
        g,
        [500., 350.],
        rgb(0.6, 0.56, 0.48),
        0.8,
        rgb(0.0, 0.05, 0.1),
    );
    let band = set_material(g, [750., 600.], (band, "surface"), stone);
    let storey = join(g, [1000., 200.], &[(walls, "instances"), (band, "shape")]);
    let gaps = math(
        g,
        [-450., 1100.],
        link(input, "storeys"),
        f32s(&[1.0]),
        Operation::Subtract,
    );
    let last = math(
        g,
        [-200., 1100.],
        link(gaps, "values"),
        height.clone_link(),
        Operation::Multiply,
    );
    let last = joined(g, [50., 1100.], zero(), link(last, "values"), zero());
    let floors = row(
        g,
        [750., 1100.],
        point(0.0, 0.0, 0.0),
        last,
        link(input, "storeys"),
    );
    let storeys = place(
        g,
        [1250., 200.],
        link(floors, "points"),
        (storey, crate::JOINED),
        AT_POSITION,
    );

    // A roof of slate down to a point, a little wider than the house, and a chimney.
    let eaves = math(
        g,
        [-200., 1400.],
        link(input, "storeys"),
        height,
        Operation::Multiply,
    );
    let above = |g: &mut Graph, y: f32, x: f32, by: f32| {
        let sum = math(
            g,
            [50., y],
            link(eaves, "values"),
            f32s(&[by]),
            Operation::Add,
        );
        joined(g, [300., y], f32s(&[x]), link(sum, "values"), f32s(&[x]))
    };
    let ends = [above(g, 1400., 0.0, 0.0), above(g, 1520., 0.0, 3.2)];
    let out = wide(g, 1250., 1.0);
    let roof = block(
        g,
        [800., 1400.],
        ends,
        [out.clone_link(), out],
        Some(spike(1.0)),
    );
    let slate = plain(
        g,
        [800., 1650.],
        rgb(0.07, 0.075, 0.09),
        0.6,
        rgb(0.03, 0.2, 0.5),
    );
    let roof = set_material(g, [1050., 1400.], (roof, "surface"), slate);
    let ends = [above(g, 1900., 1.7, 0.8), above(g, 2020., 1.7, 3.3)];
    let chimney = block(g, [800., 1900.], ends, [f32s(&[0.6]), f32s(&[0.6])], None);
    let soot = plain(
        g,
        [800., 2150.],
        link(input, "color"),
        0.95,
        rgb(0.02, 0.2, 0.4),
    );
    let chimney = set_material(g, [1050., 1900.], (chimney, "surface"), soot);

    let house = join(
        g,
        [1500., 800.],
        &[(storeys, "instances"), (roof, "shape"), (chimney, "shape")],
    );
    outputs(g, [1750., 800.], &[("house", house, crate::JOINED)]);
    graph.about.doc = Some(
        "A house of `storeys` with four brick walls each, under a roof of slate. A wall is one \
         shape however many there are."
            .into(),
    );
    graph
}

/// What a district is made of, and so the city too.
fn district_params() -> impl Iterator<Item = Param> {
    [count("blocks", 4), count("low", 3), count("high", 5)]
        .into_iter()
        .chain(wall_params())
}

/// Blocks of four houses in a square, high ones across from each other and low ones
/// between them.
fn district() -> Graph {
    let mut graph = Graph::new("district");
    let input = input(&mut graph, district_params());
    let g = &mut graph;
    let grid = grid(g, [0., 600.], link(input, "blocks"), f32s(&[2.0 * PLOT]));
    let half = 0.5 * PLOT;
    let kinds = [
        ("high", RED, [-half, 0.0, -half, half, 0.0, half]),
        ("low", BUFF, [half, 0.0, -half, -half, 0.0, half]),
    ];
    let mut parts = Vec::new();
    for (index, (storeys, color, spots)) in kinds.into_iter().enumerate() {
        let y = 350. * index as f32;
        let house = using(
            g,
            "brick house",
            [-450., y],
            vec![
                ("storeys", link(input, storeys)),
                ("bricks", link(input, "bricks")),
                ("courses", link(input, "courses")),
                ("color", f32s(&color)),
            ],
        );
        let spots = add(
            g,
            "value.vec3",
            [-450., y + 200.],
            vec![("values", f32s(&spots))],
        );
        let two = place(
            g,
            [0., y],
            link(spots, "values"),
            (house, "house"),
            AT_POSITION,
        );
        let all = place(
            g,
            [300., y],
            link(grid, "points"),
            (two, "instances"),
            AT_POSITION,
        );
        parts.push((all, "instances"));
    }

    // The pavement the houses stand on, a step above the road.
    let width = times(g, [-450., 800.], link(input, "blocks"), 2.0 * PLOT);
    let pavement = block(
        g,
        [300., 850.],
        [point(0.0, -0.05, 0.0), point(0.0, 0.0, 0.0)],
        [width.clone_link(), width],
        None,
    );
    let flags = plain(
        g,
        [300., 1100.],
        rgb(0.3, 0.29, 0.27),
        0.9,
        rgb(0.0, 0.05, 0.1),
    );
    let pavement = set_material(g, [600., 850.], (pavement, "surface"), flags);
    parts.push((pavement, "shape"));
    let district = join(g, [900., 400.], &parts);
    outputs(g, [1150., 400.], &[("district", district, crate::JOINED)]);
    graph.about.doc = Some(
        "`blocks` by `blocks` blocks of four houses, two `high` and two `low`: 1024 walls to begin \
         with."
            .into(),
    );
    graph
}

/// The city: `districts` by `districts` of them with roads in between.
fn city_graph() -> Graph {
    let mut graph = Graph::new("city");
    let params = [count("districts", 3)].into_iter().chain(district_params());
    let input = input(&mut graph, params);
    let g = &mut graph;
    let names = ["blocks", "low", "high", "bricks", "courses"];
    let district = using(
        g,
        "district",
        [0., 0.],
        names.map(|name| (name, link(input, name))).into(),
    );
    let width = times(g, [-450., 300.], link(input, "blocks"), 2.0 * PLOT);
    let spacing = math(g, [-200., 300.], width, f32s(&[PLOT]), Operation::Add);
    let grid = grid(
        g,
        [50., 300.],
        link(input, "districts"),
        link(spacing, "values"),
    );
    let districts = place(
        g,
        [300., 0.],
        link(grid, "points"),
        (district, "district"),
        AT_POSITION,
    );

    let size = math(
        g,
        [50., 600.],
        link(input, "districts"),
        link(spacing, "values"),
        Operation::Multiply,
    );
    let road = add(
        g,
        "surface.plane",
        [300., 600.],
        vec![
            ("width", link(size, "values")),
            ("depth", link(size, "values")),
        ],
    );
    let road = add(
        g,
        "instance.transform",
        [550., 600.],
        vec![
            ("shape", link(road, "surface")),
            ("translate", f32s(&[0.0, -0.05, 0.0])),
        ],
    );
    let asphalt = plain(
        g,
        [550., 850.],
        rgb(0.06, 0.06, 0.065),
        0.95,
        rgb(0.0, 0.0, 0.0),
    );
    let road = set_material(g, [800., 600.], (road, "instances"), asphalt);
    outputs(
        g,
        [1100., 200.],
        &[
            ("districts", districts, "instances"),
            ("road", road, "shape"),
        ],
    );
    graph.about.doc = Some(
        "A city in which every brick is there: `districts` by `districts` of 1024 walls with 1024 \
         bricks each. 32 by 32 districts are a billion bricks."
            .into(),
    );
    graph
}
