//! Gizmos: what an editor draws of the inputs of a node in its viewport,
//! and how dragging what it draws changes them.
//!
//! Everything here is plain data and plain functions over the words of
//! values, so it needs nothing of the engine. The nodes say what their
//! gizmos are, see [`GizmoMeta`], and an editor draws them however it likes.

/// A point in space.
pub type Point = [f32; 3];

/// Where a handle can be dragged to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Constraint {
    /// Anywhere: an editor moves it in the plane through it which faces the
    /// viewer, unless it is told otherwise.
    Free,
    /// Along the line through it in this direction.
    Axis(Point),
    /// In the plane through it with this normal.
    Plane(Point),
    /// Around the line through `center` along `axis`. Dragging it sets word
    /// `word` of its input, which is `value` now, in degrees.
    Turn {
        center: Point,
        axis: Point,
        word: usize,
        value: f32,
    },
    /// Towards and away from where it is, as seen by the viewer. Dragging it
    /// multiplies word `word` of its input, which is `value` now.
    Grow { word: usize, value: f32 },
}

/// What a handle looks like. All but the dot are as large on the screen
/// however far away they are.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleShape {
    /// A point where the handle is.
    Dot,
    /// An arrow from there along the axis it moves along.
    Arrow,
    /// A square next to there, in the plane it moves in.
    Patch,
    /// A circle around there, the way it turns.
    Ring,
    /// A circle around all the others, facing the viewer.
    Rim,
}

/// Something to drag, which stands for an element of an input.
#[derive(Debug, Clone, PartialEq)]
pub struct Handle {
    pub at: Point,
    /// The input it changes.
    pub port: &'static str,
    /// Which element of that input it stands for.
    pub element: usize,
    pub constraint: Constraint,
    pub shape: HandleShape,
}

/// What a handle is dragged to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    /// A point, for one which moves.
    To(Point),
    /// The number it sets, for one which turns or grows.
    Value(f32),
}

impl Handle {
    /// The word of its input it sets and what that is now, if it turns or
    /// grows.
    pub fn number(&self) -> Option<(usize, f32)> {
        match self.constraint {
            Constraint::Free | Constraint::Axis(_) | Constraint::Plane(_) => None,
            Constraint::Turn { word, value, .. } | Constraint::Grow { word, value } => {
                Some((word, value))
            }
        }
    }

    /// The move which leaves it where it is.
    pub fn stay(&self) -> Move {
        match self.number() {
            Some((_, value)) => Move::Value(value),
            None => Move::To(self.at),
        }
    }
}

/// Something drawn to show what the handles mean, which is not dragged.
#[derive(Debug, Clone, PartialEq)]
pub enum Guide {
    /// A point.
    Point(Point),
    /// Straight lines through the points, one after the other.
    Polyline(Vec<Point>),
    /// A circle around `center`, in the plane with the normal `normal`.
    Circle {
        center: Point,
        radius: f32,
        normal: Point,
    },
}

/// What a gizmo shows of a node.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Gizmo {
    pub handles: Vec<Handle>,
    pub guides: Vec<Guide>,
}

/// An input set to new words, which a drag makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub port: &'static str,
    pub words: Vec<u32>,
}

/// The inputs of a node a gizmo can change, by name, as the words of their
/// values. An input which is linked is not among them: what it is depends
/// on another node.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GizmoInputs {
    values: Vec<(String, Vec<u32>)>,
}

impl GizmoInputs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, port: impl Into<String>, words: Vec<u32>) -> Self {
        self.values.push((port.into(), words));
        self
    }

    /// Makes the words of input `port` `words`, if it is there.
    pub fn set(&mut self, port: &str, words: Vec<u32>) {
        if let Some((_, value)) = self.values.iter_mut().find(|(name, _)| name == port) {
            *value = words;
        }
    }

    /// The words of input `port`, unless it is linked.
    pub fn get(&self, port: &str) -> Option<&[u32]> {
        self.values
            .iter()
            .find(|(name, _)| name == port)
            .map(|(_, words)| words.as_slice())
    }
}

/// The gizmo of a node, by its id.
#[derive(Debug, Clone, Copy)]
pub struct GizmoMeta {
    pub node: &'static str,
    /// What it shows of these inputs.
    pub show: fn(&GizmoInputs) -> Gizmo,
    /// What a handle it showed, dragged to a point, changes. Those which turn
    /// or grow say themselves which number they set.
    pub drag: fn(&GizmoInputs, &Handle, Point) -> Vec<Edit>,
}

impl GizmoMeta {
    /// What `to` of a handle it showed changes.
    pub fn moved(&self, inputs: &GizmoInputs, handle: &Handle, to: Move) -> Vec<Edit> {
        let value = match to {
            Move::To(point) => return (self.drag)(inputs, handle, point),
            Move::Value(value) => value,
        };
        let words = inputs.get(handle.port).map(<[u32]>::to_vec);
        let Some((mut words, (word, _))) = words.zip(handle.number()) else {
            return Vec::new();
        };
        let Some(set) = words.get_mut(word) else {
            return Vec::new();
        };
        *set = value.to_bits();
        vec![Edit {
            port: handle.port,
            words,
        }]
    }
}
