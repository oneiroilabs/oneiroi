//! What runs and draws every instance.

use std::{cell::RefCell, collections::HashMap};

use godot::{
    classes::{
        Camera3D, EditorInterface, Engine as Godot, ProjectSettings, RenderingServer, SceneTree,
        Viewport,
    },
    prelude::*,
};
use oneiroi::{
    engine::{Engine, Executor, Instance},
    node::NodeRegistry,
    nodes,
    program::ProgramId,
};

use crate::{
    budget::Budget,
    device::GodotExecutor,
    draw::{ShownId, SurfaceStage},
    library::OneiroiLibrary,
    screen::Screen,
};

/// How many words of results nobody shows anymore are kept: 256 MiB.
const BUDGET_WORDS: u64 = 1 << 26;

/// `rendering/driver/threads/thread_model`: drawing on a thread of its own.
const SEPARATE: i64 = 2;

/// Where a node is and whether it is seen.
#[derive(Debug, Clone, Copy)]
pub struct Placed {
    pub scenario: Rid,
    pub world: Transform3D,
    pub visible: bool,
}

struct Shown {
    instance: Instance,
    id: ShownId,
    placed: Placed,
    changed: bool,
}

/// One for everything which is shown, as graphs share what they have in common.
pub struct Runtime {
    // Dropped first: it draws what the engine has.
    stage: SurfaceStage,
    engine: Engine<GodotExecutor>,
    registry: NodeRegistry,
    /// By the node which shows it.
    shown: HashMap<InstanceId, Shown>,
    /// The programs of graphs, by the library, its revision and the name.
    programs: HashMap<(InstanceId, u64, String), ProgramId>,
    /// Whether something changed since the last [`Runtime::update`].
    due: bool,
    /// Whether what is shown changed since then, and not only where it is.
    stale: bool,
    prepare: Callable,
    /// Runs every frame while images are on their way, or something is left to compile.
    follow: Callable,
    awaiting: bool,
    screen: Screen,
    budget: Budget,
}

enum State {
    /// Nothing was shown yet.
    Idle,
    /// Godot has nothing we can draw with, which was said.
    Unable,
    Running(Box<Runtime>),
}

// Godot draws and calls nodes on the main thread.
thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State::Idle) };
}

fn tree() -> Gd<SceneTree> {
    let main_loop = Godot::singleton().get_main_loop();
    main_loop.expect("nothing is shown without it").cast()
}

impl Runtime {
    /// With references kept as `places` of a block where that takes less, or a row for each.
    fn new(places: bool) -> Result<Self, String> {
        let threads = ProjectSettings::singleton()
            .get_setting("rendering/driver/threads/thread_model")
            .try_to::<i64>();
        if threads.is_ok_and(|threads| threads == SEPARATE) {
            return Err("nothing is drawn with rendering on a separate thread".into());
        }
        let mut server = RenderingServer::singleton();
        let Some(rd) = server.get_rendering_device() else {
            return Err("only the renderers Forward+ and Mobile can draw graphs".into());
        };
        let mut registry = match places {
            true => NodeRegistry::with_places(),
            false => NodeRegistry::new(),
        };
        nodes::register(&mut registry);
        let mut executor = GodotExecutor::new(rd);
        executor.compile_in_background(registry.iter());
        let stage = SurfaceStage::new(&executor).map_err(|error| error.to_string())?;
        let prepare = Callable::from_fn("oneiroi_prepare", |_| {
            Runtime::running(Runtime::prepare);
        });
        server.connect("frame_pre_draw", &prepare);
        Ok(Self {
            stage,
            engine: Engine::new(executor),
            registry,
            shown: HashMap::new(),
            programs: HashMap::new(),
            due: false,
            stale: false,
            prepare,
            follow: Callable::from_fn("oneiroi_follow", |_| {
                Runtime::running(Runtime::follow);
            }),
            awaiting: false,
            screen: Screen::default(),
            budget: Budget::default(),
        })
    }

    fn start(places: bool) -> State {
        match Self::new(places) {
            Ok(runtime) => State::Running(Box::new(runtime)),
            Err(error) => {
                godot_error!("oneiroi: {error}");
                State::Unable
            }
        }
    }

    /// Starts anew while nothing is shown, to compare both ways to keep references.
    #[cfg(feature = "check")]
    pub fn restart(places: bool) {
        Self::stop();
        let state = Self::start(places);
        STATE.set(state);
    }

    /// Calls `run` with the runtime, which is there from the first time on. `None`
    /// where graphs can't be drawn, which is an error the first time.
    pub fn with<R>(run: impl FnOnce(&mut Self) -> R) -> Option<R> {
        STATE.with_borrow_mut(|state| {
            if let State::Idle = state {
                *state = Self::start(true);
            }
            match state {
                State::Running(runtime) => Some(run(runtime)),
                State::Idle | State::Unable => None,
            }
        })
    }

    /// Like [`Runtime::with`], but only once something was shown.
    pub fn running<R>(run: impl FnOnce(&mut Self) -> R) -> Option<R> {
        STATE.with_borrow_mut(|state| match state {
            State::Running(runtime) => Some(run(runtime)),
            State::Idle | State::Unable => None,
        })
    }

    /// Frees everything, before Godot does so with its device.
    pub fn stop() {
        let state = STATE.replace(State::Idle);
        if let State::Running(runtime) = state {
            RenderingServer::singleton().disconnect("frame_pre_draw", &runtime.prepare);
            if runtime.awaiting {
                tree().disconnect("process_frame", &runtime.follow);
            }
        }
    }

    /// Shows the graph `name` for `node`, in place of what it showed before, with these
    /// parameters and all others as the graph has them. A graph which is broken changes
    /// nothing.
    pub fn show<'a>(
        &mut self,
        node: InstanceId,
        library: &Gd<OneiroiLibrary>,
        name: &str,
        params: impl Iterator<Item = (&'a str, Vec<u32>)>,
        placed: Placed,
    ) -> Result<(), String> {
        let program = {
            let id = library.instance_id();
            let library = library.bind();
            let key = (id, library.revision(), name.to_string());
            match self.programs.get(&key) {
                Some(program) => *program,
                None => {
                    let programs = self.engine.programs_mut();
                    let (graphs, registry) = (library.library(), &self.registry);
                    let program = match library.preview_of(name) {
                        Some(node) => {
                            let drawable = |ty: &_| registry.drawable(ty).is_some();
                            graphs.program_of(name, node, registry, programs, drawable)
                        }
                        None => graphs.program(name, registry, programs),
                    };
                    let program = program.map_err(|error| error.to_string())?;
                    self.programs.insert(key, program);
                    program
                }
            }
        };
        let mut instance = self.engine.instantiate(program);
        for (param, words) in params {
            // A graph can say it has a parameter which its program does not need.
            let _ = self.engine.set_param_words(&mut instance, param, &words);
        }
        let id = match self.shown.remove(&node) {
            Some(shown) => shown.id,
            None => self.stage.add(),
        };
        let shown = Shown {
            instance,
            id,
            placed,
            changed: true,
        };
        self.stale = true;
        self.shown.insert(node, shown);
        self.ask();
        Ok(())
    }

    pub fn set_param(&mut self, node: InstanceId, param: &str, words: &[u32]) {
        let Some(shown) = self.shown.get_mut(&node) else {
            return;
        };
        let set = self
            .engine
            .set_param_words(&mut shown.instance, param, words);
        if set.is_ok() {
            shown.changed = true;
            self.stale = true;
            self.ask();
        }
    }

    /// Every node which shows something.
    pub fn nodes(&self) -> Vec<InstanceId> {
        self.shown.keys().copied().collect()
    }

    pub fn place(&mut self, node: InstanceId, placed: Placed) {
        if let Some(shown) = self.shown.get_mut(&node) {
            shown.placed = placed;
            self.stage.place(shown.id, placed.world, placed.visible);
            self.ask();
        }
    }

    pub fn remove(&mut self, node: InstanceId) {
        if let Some(shown) = self.shown.remove(&node) {
            self.stage.remove(shown.id);
            self.stale = true;
            self.ask();
        }
    }

    /// Runs [`Runtime::update`] before the next frame, once for all changes until then.
    /// Not while Godot draws: the editor only draws again if something it knows of
    /// changed, like an instance.
    fn ask(&mut self) {
        if !self.due {
            self.due = true;
            let update = Callable::from_fn("oneiroi_update", |_| {
                Runtime::running(Runtime::update);
            });
            update.call_deferred(&[]);
        }
    }

    /// Follows all changes.
    fn update(&mut self) {
        self.due = false;
        if std::mem::take(&mut self.stale) {
            self.evaluate();
        }
        self.stage.settle();
        self.follow();
    }

    /// Looks for images every frame while some are on their way, and gets the editor ready
    /// for clicks, also when it draws nothing.
    fn follow(&mut self) {
        self.stage.follow_images();
        let edited = Godot::singleton().is_editor_hint();
        if edited {
            self.stage.get_ready_to_pick();
        }
        let awaits = self.stage.awaits_images() || (edited && !self.stage.is_ready_to_pick());
        if awaits != self.awaiting {
            self.awaiting = awaits;
            let mut tree = tree();
            match awaits {
                true => _ = tree.connect("process_frame", &self.follow),
                false => tree.disconnect("process_frame", &self.follow),
            }
        }
    }

    /// Runs every graph which changed.
    fn evaluate(&mut self) {
        let changed = self.shown.values_mut().filter(|shown| shown.changed);
        self.engine
            .evaluate(changed.map(|shown| &mut shown.instance));
        self.engine.executor_mut().submit();
        for shown in self.shown.values_mut().filter(|shown| shown.changed) {
            shown.changed = false;
            self.stage.show(
                shown.id,
                &mut self.engine,
                &self.registry,
                &shown.instance,
                shown.placed.scenario,
            );
            let Placed { world, visible, .. } = shown.placed;
            self.stage.place(shown.id, world, visible);
        }
        let shown = || self.shown.values().map(|shown| shown.instance.program());
        self.programs
            .retain(|_, program| shown().any(|used| used == *program));
        self.engine.programs_mut().retain(shown());
        self.engine.end_frame(BUDGET_WORDS);
    }

    /// Finds what the camera sees, right before Godot draws.
    fn prepare(&mut self) {
        let Some((camera, viewport)) = self.camera() else {
            return;
        };
        let area = self.screen.area(&viewport) / self.budget.strain(&viewport);
        self.stage.prepare(self.engine.executor(), &camera, area);
        if !self.awaiting && Godot::singleton().is_editor_hint() && !self.stage.is_ready_to_pick() {
            self.follow();
        }
    }

    /// The one which is looked through, and what it draws into.
    fn camera(&self) -> Option<(Gd<Camera3D>, Gd<Viewport>)> {
        let viewport: Gd<Viewport> = match Godot::singleton().is_editor_hint() {
            // The camera somebody edits with, and not the ones of the scene.
            true => EditorInterface::singleton()
                .get_editor_viewport_3d()?
                .upcast(),
            false => {
                let mut nodes = self.shown.keys();
                nodes.find_map(|node| {
                    let node: Gd<Node> = Gd::try_from_instance_id(*node).ok()?;
                    node.get_viewport()
                })?
            }
        };
        let camera = viewport.get_camera_3d()?;
        Some((camera, viewport))
    }

    /// Finds the node which is seen at `at` by `camera`, and calls `found` with it and where
    /// it was hit some frames later, or with nothing.
    pub fn pick(&mut self, camera: &Gd<Camera3D>, size: Vector2, at: Vector2, found: Callable) {
        let nodes: HashMap<_, _> = self
            .shown
            .iter()
            .map(|(node, shown)| (shown.id, *node))
            .collect();
        self.stage.pick(camera, size, at, move |hit| {
            let hit = hit.and_then(|(id, at)| Some((*nodes.get(&id)?, at)));
            // Later, as Godot is in the middle of a frame.
            let (node, at) = hit.map_or((0, Vector3::ZERO), |(node, at)| (node.to_i64(), at));
            found.call_deferred(&[node.to_variant(), at.to_variant()]);
        });
    }

    /// See [`SurfaceStage::kept`].
    #[cfg(feature = "check")]
    pub fn kept(&self, node: InstanceId) -> [u32; 3] {
        let shown = self.shown.get(&node);
        shown.map_or([0; 3], |shown| self.stage.kept(shown.id))
    }

    /// See [`SurfaceStage::drawn`].
    #[cfg(feature = "check")]
    pub fn drawn(&mut self, node: InstanceId) -> [u32; 4] {
        match self.shown.get(&node) {
            Some(shown) => self.stage.drawn(shown.id),
            None => [0; 4],
        }
    }
}
