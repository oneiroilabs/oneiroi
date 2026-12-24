//! Shows an example graph, for the pictures of the check.

use godot::{classes::INode3D, prelude::*};
use oneiroi::{
    engine::{Engine, Executor, Instance},
    glam::Vec3,
    graph::{Library, examples},
    node::NodeRegistry,
    nodes,
    program::ProgramBuilder,
};

use crate::{
    device::GodotExecutor,
    draw::{ShownId, SurfaceStage},
};

#[derive(GodotClass)]
#[class(init, base = Node3D)]
struct OneiroiShow {
    base: Base<Node3D>,
    /// `sphere`, `fence`, `palace` or `meadow`.
    #[var]
    graph: GString,
    shown: Option<Shown>,
}

struct Shown {
    // Dropped first: it draws what the engine has.
    stage: SurfaceStage,
    engine: Engine<GodotExecutor>,
    id: ShownId,
    _instance: Instance,
}

#[godot_api]
impl INode3D for OneiroiShow {
    fn ready(&mut self) {
        let server = godot::classes::RenderingServer::singleton();
        let Some(rd) = server.get_rendering_device() else {
            godot_error!("no device");
            return;
        };
        let mut registry = NodeRegistry::new();
        nodes::register(&mut registry);
        let mut executor = GodotExecutor::new(rd);
        executor.compile_in_background(registry.iter());
        executor.wait_for_pipelines();
        let mut stage = match SurfaceStage::new(&executor) {
            Ok(stage) => stage,
            Err(error) => {
                godot_error!("{error}");
                return;
            }
        };
        let mut engine = Engine::new(executor);
        let name = self.graph.to_string();
        let library = match name.as_str() {
            "fence" => {
                let mut library = Library::new();
                library.insert(examples::fence());
                Some(library)
            }
            "palace" => Some(examples::palace()),
            "meadow" => Some(examples::meadow()),
            _ => None,
        };
        let program = match library {
            Some(library) => library
                .program(&name, &registry, engine.programs_mut())
                .expect("an example"),
            None => {
                let mut builder = ProgramBuilder::new("sphere");
                let radius = builder.param_one_of::<f32>("radius", 1.0);
                let scale = builder.constant(&[Vec3::ONE]);
                let sphere = &nodes::primitive::dim3::SPHERE;
                let sphere = builder.node(sphere, &[radius, scale]).expect("a sphere");
                builder.output("surface", sphere[0]);
                engine.add_program(builder.finish())
            }
        };
        let mut instance = engine.instantiate(program);
        engine.evaluate([&mut instance]);
        engine.executor_mut().submit();
        let world = self.base().get_world_3d().expect("in a world");
        let id = stage.add();
        let at = self.base().get_global_transform();
        stage.show(
            id,
            &mut engine,
            &registry,
            &instance,
            world.get_scenario(),
            at,
        );
        self.shown = Some(Shown {
            stage,
            engine,
            id,
            _instance: instance,
        });
    }

    fn process(&mut self, _: f64) {
        let Some(viewport) = self.base().get_viewport() else {
            return;
        };
        let Some(camera) = viewport.get_camera_3d() else {
            return;
        };
        let size = viewport.get_visible_rect().size;
        if let Some(shown) = &mut self.shown {
            let executor = shown.engine.executor();
            shown.stage.prepare(executor, &camera, size);
        }
    }
}

#[godot_api]
impl OneiroiShow {
    /// How many pieces the camera sees and how many triangles they are, and then both
    /// for the shadows. Waits for the device.
    #[func]
    fn drawn(&mut self) -> Vector4i {
        let shown = self.shown.as_mut();
        let drawn = shown.map_or([0; 4], |shown| shown.stage.drawn(shown.id));
        Vector4i::from_array(drawn.map(|count| count as i32))
    }
}
