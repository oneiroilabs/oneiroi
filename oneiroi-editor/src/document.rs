//! The document of the editor: the one every editor shares, see
//! [`oneiroi_document`], with the engine which previews it.

use std::{
    ops::{Deref, DerefMut},
    path::Path,
    sync::{Arc, Mutex},
};

use oneiroi_document::examples;
pub use oneiroi_document::{
    Component, CurveDrawing, Edit, Fields, GraphEntry, NEW_PORT, NodeInfo, PaletteEntry, PinInfo,
    PinType, Side, Target, components, format_value, parse_value, parse_word,
};
use oneiroi_graph::{FileError, Graph, Input, Library, NodeId, Value};

use crate::session::Shared;
pub use crate::session::{Compute, Counts, PreviewContent, PreviewMesh, Scene, Session};

pub struct Document(oneiroi_document::Document<Shared>);

impl Deref for Document {
    type Target = oneiroi_document::Document<Shared>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Document {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new(Graph::new("untitled"))
    }
}

impl Document {
    pub fn new(graph: Graph) -> Self {
        let mut library = Library::new();
        let current = graph.name.clone();
        library.insert(graph);
        Self::with_library(library, &current)
    }

    /// A document of several graphs, with `current` opened.
    pub fn with_library(library: Library, current: &str) -> Self {
        let host = Shared(Arc::new(Mutex::new(Session::new())));
        Self(oneiroi_document::Document::new(library, current, host))
    }

    /// Something to look at, see [`examples::library`].
    pub fn example() -> Self {
        Self::with_library(examples::library(), "tube")
    }

    /// Saves all graphs of the document as one file.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), FileError> {
        self.library().save(path)
    }

    /// Opens a file, also one of a single graph.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FileError> {
        Library::load(path).map(|library| Self::with_library(library, ""))
    }

    /// The engine and what it shows, for the preview to run and draw.
    pub fn session(&self) -> Arc<Mutex<Session>> {
        self.host().0.clone()
    }

    /// Reads the images it names by relative paths from `folder`.
    pub fn read_from(&mut self, folder: &Path) {
        self.host().lock().folder = folder.into();
    }

    /// The mesh of the displayed node, if it has one. This runs whatever
    /// is still planned.
    pub fn mesh(&self) -> Option<PreviewMesh> {
        let mut session = self.host().lock();
        let scene = session.scene().clone();
        session.mesh(&scene)
    }

    pub fn shown(&self) -> PreviewContent {
        self.host().lock().scene().shown.clone()
    }

    /// Why the image an input names could not be loaded, if it was tried.
    pub fn image_error(&self, node: NodeId, input: &str) -> Option<String> {
        let Some(Input::Value(Value::Text(path))) = self.graph().input_of(node, input) else {
            return None;
        };
        let session = self.host().lock();
        let mut errors = session.image_errors.iter();
        let (_, error) = errors.find(|(broken, _)| session.is_file(broken, path))?;
        Some(error.clone())
    }

    /// What the preview has to say beyond its numbers: why nothing or
    /// not all of it is shown. What is planned runs here if the preview
    /// did not get to it yet, so what is said is what happened.
    pub fn message(&self) -> Option<String> {
        let overflow = self.host().lock().overflow();
        if let Some(overflow) = overflow {
            return Some(format!(
                "`{}` ran for {} of {} elements, the rest is left out",
                overflow.program, overflow.max, overflow.elements
            ));
        }
        if let Some(problem) = self.problem() {
            return Some(problem);
        }
        let session = self.host().lock();
        if let Some(error) = session.complaint() {
            return Some(error);
        }
        if let Some(bytes) = session.too_large() {
            return Some(format!(
                "not all of it is shown: {} MB in one value are more than the graphics card takes",
                bytes / 1_000_000
            ));
        }
        // Looked at in place: this is asked every frame.
        let nothing = matches!(session.scene().shown, PreviewContent::Nothing);
        match (nothing, self.displayed()) {
            (false, _) => None,
            (true, Some(_)) => Some("the displayed node has nothing to show".into()),
            (true, None) => Some("no node is displayed".into()),
        }
    }

    /// How many nodes ran for what is shown since it was last planned,
    /// running what is still planned first.
    pub fn ran(&self) -> usize {
        self.host().lock().ran_all()
    }

    #[cfg(test)]
    fn reopened(&self) -> Self {
        Self::with_library(Library::from_json(&self.to_json()).unwrap(), "")
    }
}

#[cfg(test)]
mod tests {
    use glam::{Vec2, Vec3};
    use oneiroi_core::{node::Cardinality, store::ContentKey, types::DataType};
    use oneiroi_graph::{EnvironmentImage, NodeKind};
    use oneiroi_nodes::{curve::nurbs::clamped_uniform_knots, meta::Kind};
    use oneiroi_wgpu::DrawItem;

    use oneiroi_nodes::meta::gizmo::Move;

    use super::*;
    use crate::session::Sphere;

    fn nodes(document: &Document) -> [NodeId; 3] {
        let find = |id: &str| {
            document
                .graph()
                .nodes()
                .find(|(_, node)| node.kind == NodeKind::Node(id.into()))
                .unwrap()
                .0
        };
        [
            find("curve.nurbs"),
            find("curve.circle"),
            find("curve.sweep"),
        ]
    }

    /// A mesh of the sweep of the example. It is in no palette, but a
    /// file can still name it.
    fn add_mesh(document: &mut Document) -> NodeId {
        let [_, _, sweep] = nodes(document);
        let mesh = document.add_node("surface.mesh", [540.0, 110.0]);
        assert!(document.connect(sweep, "surface", mesh, "surface"));
        mesh
    }

    /// The example with a mesh node shown.
    fn meshed() -> (Document, [NodeId; 4]) {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        // The surface was looked at before, so it is there already.
        document.ran();
        let mesh = add_mesh(&mut document);
        document.set_display(Some(mesh));
        (document, [curve, circle, sweep, mesh])
    }

    #[test]
    fn the_example_shows_its_surface() {
        let document = Document::example();
        // Nothing is picked, so the output node shows the surface.
        assert_eq!(document.graph().display, None);
        assert_eq!(document.displayed(), document.graph().output_node());

        // The sweep is drawn as it is: only the curve, the circle and the
        // sweep run, and nobody makes a mesh.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("a surface can be drawn");
        };
        let DrawItem { key, drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "tube_patch");
        assert_eq!((document.message(), document.ran()), (None, 3));
        assert!(document.mesh().is_none() && document.error().is_none());

        // Saying how many nodes ran runs them, if the preview did not.
        let session = document.session();
        let mut session = session.lock().unwrap();
        assert_eq!(session.run(), 0);
        // One patch for each of the 5 segments of the curve.
        let patches = session.engine_mut().fetch_key::<u32>(key).unwrap().len() / 42;
        // One for each of its 5 segments, and its 2 caps.
        assert_eq!(patches, 5 + 2);
        let (center, radius) = session.bounds().unwrap();
        assert!(radius > 3.0 && (center.y - 3.5).abs() < 0.5);
    }

    /// Bounds are asked for in every frame which casts shadows: of values nobody
    /// knows the box of only one which was not shown before is looked at, and the
    /// sphere is around those which were as well.
    #[test]
    fn bounds_look_at_each_value_once() {
        use std::cell::Cell;

        thread_local!(static LOOKED: Cell<usize> = const { Cell::new(0) });
        // A sphere for each kind of value, far from that of the other.
        fn segments(_: &[u32]) -> Option<Sphere> {
            LOOKED.set(LOOKED.get() + 1);
            Some((Vec3::new(-10.0, 0.0, 0.0), 1.0))
        }
        fn patches(_: &[u32]) -> Option<Sphere> {
            LOOKED.set(LOOKED.get() + 1);
            Some((Vec3::new(10.0, 0.0, 0.0), 1.0))
        }

        let mut document = Document::example();
        let [curve, _, sweep] = nodes(&document);
        let mut drawn = |node, bounds| {
            document.set_display(Some(node));
            document.session().lock().unwrap().run();
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("it can be drawn");
            };
            let mut drawn = drawn[0];
            drawn.drawable.bounds = bounds;
            // The same value from somewhere which says no box.
            let session = document.session();
            let mut session = session.lock().unwrap();
            let engine = session.engine_mut();
            let words = engine.fetch_key::<u32>(drawn.key).unwrap().to_vec();
            drawn.key = ContentKey::derive("elsewhere", 0, &[drawn.key]);
            engine.parts_mut().0.insert(drawn.key, &words);
            drawn
        };
        let curve = drawn(curve, segments);
        let sweep = drawn(sweep, patches);

        let session = document.session();
        let mut session = session.lock().unwrap();
        let mut bounds = |shown: &[&DrawItem]| {
            let shown = shown.iter().map(|drawn| **drawn).collect();
            session.show(PreviewContent::Items(shown), Vec::new());
            let before = LOOKED.get();
            let (center, radius) = session.bounds().unwrap();
            assert_eq!(session.bounds(), Some((center, radius)));
            (center.x, radius > 10.0, LOOKED.get() - before)
        };
        assert_eq!(bounds(&[&curve]), (-10.0, false, 1));
        assert_eq!(bounds(&[&curve, &sweep]), (0.0, true, 1));
        assert_eq!(bounds(&[&sweep]), (10.0, false, 0));
        // What is not shown anymore is forgotten.
        assert_eq!(bounds(&[&curve, &sweep]), (0.0, true, 1));
    }

    /// A document whose nodes run on a graphics device, or `None` without
    /// one which can, which fails where CI has one.
    fn document_on_the_gpu() -> Option<Document> {
        use iced::wgpu;

        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = oneiroi_wgpu::instance_backends();
        descriptor.flags = oneiroi_wgpu::instance_flags();
        let instance = wgpu::Instance::new(descriptor);
        let device = pollster::block_on(async {
            let adapter = instance.request_adapter(&Default::default()).await.ok()?;
            let descriptor = wgpu::DeviceDescriptor {
                required_features: adapter.features() & oneiroi_wgpu::FEATURES,
                required_limits: adapter.limits(),
                ..Default::default()
            };
            adapter.request_device(&descriptor).await.ok()
        });
        let supported = device.filter(|(device, _)| oneiroi_wgpu::GpuExecutor::supports(device));
        let Some((device, queue)) = supported else {
            let set = |name| std::env::var_os(name).is_some_and(|value| value != "0");
            let excused = std::env::var_os("ONEIROI_REQUIRE_BINDING_ARRAYS")
                .is_some_and(|value| value == "0");
            assert!(!set("ONEIROI_REQUIRE_GPU") || excused, "no device to test");
            return None;
        };
        let document = Document::example();
        {
            let mut session = document.host().lock();
            let executor = session.engine_mut().executor_mut();
            executor.attach(device, queue);
            executor
                .gpu_mut()
                .unwrap()
                .set_processor_choice(oneiroi_wgpu::ProcessorChoice::Device);
        }
        Some(document)
    }

    /// What a frame does: hands over its work, which the device then does.
    fn finish_frame(document: &Document) {
        let mut session = document.host().lock();
        let (store, executor) = session.engine_mut().parts_mut();
        let gpu = executor.gpu_mut().unwrap();
        gpu.sync(store);
        gpu.wait();
    }

    /// References are drawn once the CPU knows the shape they refer to, and a
    /// mesh once it has it. Until then the scene before is drawn, all of
    /// whose values stay in the store. Scenes a drag makes in the meantime
    /// do not keep the one on its way from being drawn.
    #[test]
    fn the_scene_before_is_drawn_until_the_next_arrived() {
        let Some(mut document) = document_on_the_gpu() else {
            return;
        };
        let [_, _, sweep] = nodes(&document);
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let references = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", references, "points"));
        assert!(document.connect(sphere, "surface", references, "shape"));

        let drawn = |document: &Document| {
            let mut session = document.host().lock();
            let scene = session.scene_to_draw();
            // As if the store was full.
            session.engine_mut().end_frame(0);
            session.engine_mut().end_frame(0);
            let store = session.engine_mut().store();
            assert!(scene.keys().all(|key| store.contains(key)));
            (scene.shown.clone(), session.awaiting())
        };
        // Nothing has to be known of a surface to draw it.
        document.set_display(Some(sweep));
        let surface = document.shown();
        assert_eq!(drawn(&document), (surface.clone(), false));

        document.set_display(Some(references));
        let first = document.shown();
        assert_eq!(drawn(&document), (surface, true));
        assert!(document.set_input(sphere, "radius", "2"));
        let second = document.shown();
        assert!(first != second);
        finish_frame(&document);
        assert_eq!(drawn(&document), (first.clone(), true));
        finish_frame(&document);
        assert_eq!(drawn(&document), (second.clone(), false));
        // Drawn with the second radius, not the first.
        {
            let mut session = document.host().lock();
            let PreviewContent::Items(drawn) = &second else {
                panic!("references are drawn");
            };
            let (elements, groups) = drawn[0].shape.unwrap();
            let summary = session.shape_summary(&drawn[0].drawable, elements, groups);
            // Around the box of the sphere of radius 2.
            assert!((summary.unwrap().spheres[0][3] - 2.0 * 3.0f32.sqrt()).abs() < 1e-3);
        }

        // A mesh node runs on the CPU, so any value only the GPU has stands
        // in for a mesh made there.
        let PreviewContent::Items(values) = &second else {
            panic!("references are drawn");
        };
        let mesh = PreviewContent::Mesh {
            positions: values[0].key,
            indices: values[0].key,
            normals: None,
        };
        let mut session = document.host().lock();
        session.show(mesh.clone(), Vec::new());
        drop(session);
        assert_eq!(drawn(&document), (second, true));
        finish_frame(&document);
        assert_eq!(drawn(&document), (mesh, false));
    }

    /// Around the ground and what stands on it, however the references there are
    /// scaled and turned: the shadows are drawn for this sphere.
    #[test]
    fn bounds_of_scattered_references_go_as_far_as_they_do() {
        let mut document = Document::example();
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let placed = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", placed, "points"));
        assert!(document.connect(sphere, "surface", placed, "shape"));
        for (node, port, value) in [
            (plane, "width", "6"),
            (plane, "depth", "8"),
            (sphere, "radius", "1"),
            (placed, "scale", "0.5"),
        ] {
            assert!(document.set_input(node, port, value), "{port}");
        }
        document.set_display(Some(placed));
        let mut radius = |port: &str, value: &str| {
            assert!(document.set_input(placed, port, value), "{port}");
            document.session().lock().unwrap().bounds().unwrap().1
        };
        let alike = radius("seed", "1");
        // At least from the middle to a corner, and half of the sphere.
        assert!(alike > 5.5 && alike < 12.0, "{alike}");
        assert_eq!(radius("random_turn", "180"), alike);
        assert_eq!(radius("random_scale", "0.9"), alike);
        assert!(radius("scale", "4") > alike + 3.0);
    }

    /// Values only the GPU has are asked for and nothing waits for them.
    /// What is shown in the meantime does not start over: the sphere around
    /// what was shown before arrives first, then the current one.
    #[test]
    fn bounds_follow_what_the_gpu_makes_without_waiting() {
        let Some(mut document) = document_on_the_gpu() else {
            return;
        };
        let [curve, _, sweep] = nodes(&document);
        // Around what the CPU made, as if no node had said a box.
        let read = |node| {
            let mut document = Document::example();
            document.set_display(Some(node));
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("it can be drawn");
            };
            let mut session = document.host().lock();
            session.run();
            let words = session.engine_mut().fetch_key::<u32>(drawn[0].key);
            let (center, radius) = (drawn[0].drawable.bounds)(words.unwrap()).unwrap();
            (center, radius * 3.0f32.sqrt())
        };
        let known = |node| {
            let mut document = Document::example();
            document.set_display(Some(node));
            document.host().lock().bounds().unwrap()
        };
        let close = |found: Option<Sphere>, expected: Sphere| {
            let ((a, r), (b, s)) = (found.expect("it arrived"), expected);
            assert!(
                a.distance(b) < 1e-2 && (r - s).abs() < 1e-2,
                "{a} {r}, {b} {s}"
            );
        };
        let bounds = |document: &Document| {
            let mut session = document.host().lock();
            (session.bounds(), session.last_bounds(), session.awaiting())
        };

        // Its points are numbers in the graph, so nothing is waited for.
        document.set_display(Some(curve));
        let (now, last, awaiting) = bounds(&document);
        assert!(now == last && !awaiting);
        close(now, known(curve));
        // The curve it follows is only on the GPU.
        document.set_display(Some(sweep));
        assert_eq!(bounds(&document), (None, now, true));
        finish_frame(&document);
        let (now, last, awaiting) = bounds(&document);
        assert!(now == last && !awaiting);
        close(now, read(sweep));
        assert!((known(curve).1 - read(sweep).1).abs() > 0.1);
    }

    #[test]
    fn a_mesh_node_shows_its_mesh() {
        let (document, _) = meshed();
        let mesh = document.mesh().unwrap();
        // 5 segments and 2 caps, each a grid of the same size.
        assert!(!mesh.positions.is_empty() && mesh.positions.len() % 7 == 0);
        assert!(mesh.normals.is_some());
        // Only the mesh was new, the surface was there from before.
        assert_eq!((document.message(), document.ran()), (None, 1));
        assert!(document.session().lock().unwrap().bounds().unwrap().1 > 3.0);
    }

    #[test]
    fn an_image_is_named_by_the_path_of_its_file() {
        let (mut document, _) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        assert_eq!(
            document.input_text(texture, "image").unwrap(),
            (String::new(), true)
        );
        assert_eq!(document.image_error(texture, "image"), None);
        // A path, not numbers: no fields, any text, and saved as text.
        let target = Target::Input(texture, "image".into());
        assert!(document.fields(&target).is_none());
        assert!(document.set_input(texture, "image", " textures/bricks 2.png "));
        assert_eq!(
            document.input_text(texture, "image").unwrap(),
            ("textures/bricks 2.png".into(), true)
        );
        let json = document.to_json();
        assert!(json.contains("textures/bricks 2.png"), "{json}");
    }

    #[test]
    fn an_unlinked_uv_is_told_to_be_the_surface_uv() {
        let (mut document, [_, _, sweep, _]) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        let tip = |document: &Document, node, name: &str| {
            let view = document.info(node).unwrap();
            let port = view.inputs.iter().find(|port| port.name == name).unwrap();
            document.input_tip(port)
        };
        assert_eq!(
            document.input_text(texture, "uv").unwrap(),
            ("Surface UV".into(), false)
        );
        assert!(tip(&document, texture, "uv").contains("without a link it is the Surface UV"));
        // Other inputs which are left out are still nothing.
        assert!(tip(&document, sweep, "scale").contains("does without it"));
    }

    #[test]
    fn only_images_which_are_still_read_are_complained_about() {
        let (mut document, [_, _, sweep, _]) = meshed();
        let texture = document.add_node("material.texture", [0.0, 0.0]);
        let output = document.add_node("material.output", [0.0, 0.0]);
        let set = document.add_node("material.set", [0.0, 0.0]);
        let uv = document.add_node("material.surface_uv", [0.0, 0.0]);
        assert!(document.connect(uv, "uv", texture, "uv"));
        assert!(document.connect(texture, "color", output, "base_color"));
        assert!(document.connect(output, "material", set, "material"));
        assert!(document.connect(sweep, "surface", set, "shape"));
        document.set_display(Some(set));
        document.set_input(texture, "image", "gone.png");
        assert_eq!(document.message(), None);

        // As the preview finds out while it draws.
        let broken = [
            ("gone.png", "gone.png: not found"),
            ("old.png", "old.png: bad"),
        ];
        document.session().lock().unwrap().image_errors = broken
            .map(|(path, error)| (path.into(), error.to_string()))
            .to_vec();
        assert_eq!(document.message().unwrap(), "gone.png: not found");
        assert_eq!(
            document.image_error(texture, "image").unwrap(),
            "gone.png: not found"
        );
        // Another file is picked: the old one is nobody's problem.
        document.set_input(texture, "image", "there.png");
        assert_eq!(document.image_error(texture, "image"), None);
        assert_eq!(document.message(), None);
    }

    #[test]
    fn the_light_is_saved_and_changes_nothing_a_graph_makes() {
        let mut document = Document::example();
        document.ran();
        let generation = document.session().lock().unwrap().scene().generation;
        let mut image = EnvironmentImage::new("light/studio.hdr");
        image.intensity = 250.0;
        document.set_environment(Some(image.clone()));
        {
            let session = document.session();
            let mut session = session.lock().unwrap();
            assert_eq!(session.environment, Some(image.clone()));
            assert_eq!((session.run(), session.scene().generation), (0, generation));
        }
        // It comes back with the file, for the preview too.
        let loaded = document.reopened();
        assert_eq!(loaded.environment(), Some(&image));
        assert_eq!(loaded.session().lock().unwrap().environment, Some(image));

        document.set_environment(None);
        assert_eq!(document.session().lock().unwrap().environment, None);
        assert!(!document.to_json().contains("environment"));
    }

    #[test]
    fn numbers_which_can_be_per_pixel_are_typed_in_like_any() {
        let (mut document, _) = meshed();
        let math = document.add_node("value.math", [0.0, 0.0]);
        // The pin takes a number or a number per pixel, and what is typed in
        // is a number.
        let a = document.info(math).unwrap().inputs[0].clone();
        assert!(matches!(a.ty, PinType::Trait(_)));
        assert_eq!(a.typed(), Some(f32::INFO));
        assert_eq!(document.input_text(math, "a").unwrap(), ("0".into(), true));
        assert!(document.set_input(math, "a", "1.5, 2"));
        assert_eq!(
            document.input_text(math, "a").unwrap(),
            ("1.5, 2".into(), true)
        );
        assert!(!document.set_input(math, "a", "tiny"));

        let output = document.add_node("material.output", [0.0, 0.0]);
        assert!(document.set_input(output, "base_color", "0.1, 0.2, 0.3"));
        // A single color: every pixel has the same.
        assert!(!document.set_input(output, "base_color", "0.1, 0.2, 0.3, 1, 1, 1"));
        // A port which only a link gives a type has nothing to type in.
        let noise = document.add_node("value.noise", [0.0, 0.0]);
        assert_eq!(
            document.input_text(noise, "vectors").unwrap(),
            ("needs a link".into(), false)
        );
    }

    /// A surface with a material is drawn with it, and its constants are
    /// outputs which the preview finds: a value typed in is one of them,
    /// and typing in another changes only that, not the shader.
    #[test]
    fn a_surface_is_shown_with_its_material() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        assert!(document.set_input(output, "base_color", "0.1, 0.2, 0.3"));
        document.set_display(Some(set));

        let shown = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            assert_eq!(drawn.len(), 1);
            assert_eq!(drawn[0].drawable.ty.name, "tube_patch");
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            let material = session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap();
            // The constants of three words.
            let mut colors = Vec::new();
            for &key in &material.values {
                let words = session.engine_mut().fetch_key::<u32>(key).unwrap();
                if let [x, y, z] = *words {
                    colors.push(Vec3::new(
                        f32::from_bits(x),
                        f32::from_bits(y),
                        f32::from_bits(z),
                    ));
                }
            }
            (material.structure, colors)
        };
        let (structure, colors) = shown(&document);
        // The base colour and the light it gives off, nothing.
        assert_eq!(colors, [Vec3::new(0.1, 0.2, 0.3), Vec3::ZERO]);

        assert!(document.set_input(output, "base_color", "1, 0, 0"));
        assert_eq!(shown(&document), (structure, vec![Vec3::X, Vec3::ZERO]));
    }

    /// A material of single values or of where on its patch a pixel is is
    /// baked, each image as large as the pattern in it is fine; one of
    /// where in the world a pixel is never.
    #[test]
    fn a_material_of_its_surface_uv_is_baked() {
        use oneiroi_core::material::{BAKE_MAX_SIZE, BAKE_MIN_SIZE, BAKE_SIZE};
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        document.set_display(Some(set));
        let bake = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap()
                .bake
                .map(|plan| plan.sizes)
        };
        // Reading images takes longer than single values do.
        assert_eq!(bake(&document), None);
        assert!(document.choose(output, "baking", "bake"));
        assert_eq!(bake(&document), Some([1, 1, 1]));
        let uv = document.add_node("material.surface_uv", [300.0, 300.0]);
        assert!(document.connect(uv, "uv", output, "base_color"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 1, 1]));
        // Noise of the uv: four texels and a bit to a cell of its finest
        // octave, 5 x 2^2 cells, so 113 rounded up.
        let noise = document.add_node("value.noise", [300.0, 200.0]);
        assert!(document.connect(uv, "uv", noise, "vectors"));
        assert!(document.connect(noise, "values", output, "perceptual_roughness"));
        assert!(document.set_input(noise, "scale", "5"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 128, 1]));
        assert!(document.set_input(noise, "scale", "40"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, 1024, 1]));
        assert!(document.set_input(noise, "detail", "6"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, BAKE_MAX_SIZE, 1]));
        // A scale worked out by the graph is only known on the GPU.
        let math = document.add_node("value.math", [100.0, 200.0]);
        assert!(document.connect(math, "values", noise, "scale"));
        assert_eq!(bake(&document), Some([BAKE_MIN_SIZE, BAKE_SIZE, 1]));
        let position = document.add_node("material.position", [300.0, 400.0]);
        assert!(document.connect(position, "position", output, "emissive"));
        assert_eq!(bake(&document), None);
    }

    /// Material Output says whether its material is baked: `live` never,
    /// `bake` always, outside the budget; neither changes its shader, and
    /// neither bakes one which reads more of the pixel.
    #[test]
    fn material_output_says_whether_it_is_baked() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let uv = document.add_node("material.surface_uv", [300.0, 300.0]);
        assert!(document.connect(uv, "uv", output, "base_color"));
        document.set_display(Some(set));
        let shown = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            let material = session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap();
            (material.structure, material.bake.map(|plan| plan.forced))
        };
        let (structure, auto) = shown(&document);
        assert_eq!(auto, None);
        assert!(document.choose(output, "baking", "live"));
        assert_eq!(shown(&document), (structure, None));
        assert!(document.choose(output, "baking", "bake"));
        assert_eq!(shown(&document), (structure, Some(true)));
        // By itself once it is very expensive.
        assert!(document.choose(output, "baking", "auto"));
        let mut place = uv;
        for _ in 0..3 {
            let noise = document.add_node("value.noise", [300.0, 200.0]);
            assert!(document.set_input(noise, "detail", "9"));
            let port = if place == uv { "uv" } else { "vectors" };
            assert!(document.connect(place, port, noise, "vectors"));
            let mix = document.add_node("value.mix", [400.0, 200.0]);
            assert!(document.connect(noise, "values", mix, "factor"));
            place = mix;
        }
        assert!(document.connect(place, "vectors", output, "base_color"));
        assert_eq!(shown(&document).1, Some(false));
        assert!(document.choose(output, "baking", "live"));
        assert_eq!(shown(&document).1, None);
        assert!(document.choose(output, "baking", "bake"));
        let position = document.add_node("material.position", [300.0, 400.0]);
        assert!(document.connect(position, "position", output, "emissive"));
        assert_eq!(shown(&document).1, None);
    }

    /// Noise of the UV in meters which tiles is baked as one tile: a tile
    /// of 4 cells of noise of scale 2 is 2 meters wide, 2 x 2 x 2^2 cells
    /// of its finest octave, at a bit over 4 texels each: 91, rounded up.
    /// Noise which does not tile stays live.
    #[test]
    fn noise_of_meters_which_tiles_is_baked_as_a_tile() {
        use oneiroi_core::material::BakeDomain;
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let meters = document.add_node("material.uv_meters", [100.0, 300.0]);
        let noise = document.add_node("value.noise", [300.0, 200.0]);
        assert!(document.connect(meters, "uv", noise, "vectors"));
        assert!(document.connect(noise, "values", output, "perceptual_roughness"));
        assert!(document.set_input(noise, "scale", "2"));
        document.set_display(Some(set));
        let bake = |document: &Document| {
            let PreviewContent::Items(drawn) = document.shown() else {
                panic!("a surface can be drawn");
            };
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.run();
            session.scene().materials[drawn[0].material.unwrap() as usize]
                .clone()
                .unwrap()
                .bake
                .map(|plan| (plan.domain, plan.period, plan.sizes))
        };
        assert_eq!(bake(&document), None);
        assert!(document.set_input(noise, "tile", "4"));
        assert!(document.choose(output, "baking", "bake"));
        assert_eq!(
            bake(&document),
            Some((BakeDomain::Meters, 2.0, [1, 128, 1]))
        );
    }

    /// A join of a surface with a material and the same without is drawn
    /// as the two slices of one value: each is its own part of it, drawn
    /// with its own material.
    #[test]
    fn a_join_of_two_materials_is_shown_in_runs() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let output = document.add_node("material.output", [540.0, 300.0]);
        let set = document.add_node("material.set", [700.0, 110.0]);
        assert!(document.connect(sweep, "surface", set, "shape"));
        assert!(document.connect(output, "material", set, "material"));
        let join = document.add(NodeKind::Join, [900.0, 110.0]);
        assert!(document.connect(set, "shape", join, NEW_PORT));
        assert!(document.connect(sweep, "surface", join, NEW_PORT));
        document.set_display(Some(join));
        assert!(document.error().is_none(), "{:?}", document.error());

        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("surfaces can be drawn");
        };
        assert_eq!(drawn.len(), 2);
        assert!(drawn[0].material.is_some());
        assert_eq!(drawn[1].material, None);
        assert_ne!(drawn[0].key, drawn[1].key);
        let session = document.session();
        let mut session = session.lock().unwrap();
        session.run();
        let engine = session.engine_mut();
        let slices: Vec<Vec<u32>> = drawn
            .iter()
            .map(|drawn| engine.fetch_key::<u32>(drawn.key).unwrap().to_vec())
            .collect();
        assert!(!slices[0].is_empty());
        assert_eq!(slices[0], slices[1]);
        // One after the other in one page: the preview draws both in one
        // view, a draw for each shader.
        let store = engine.parts_mut().0;
        assert_eq!(
            oneiroi_wgpu::items::slices_of(&drawn, |key| store.get(key)),
            [0..2]
        );
    }

    #[test]
    fn edits_show_up_in_the_preview() {
        let (mut document, [curve, circle, sweep, mesh]) = meshed();
        let before = document.session().lock().unwrap().scene().generation;

        let fine = document.mesh().unwrap().positions.len();
        assert!(document.set_input(mesh, "tolerance", "0.05"));
        assert_ne!(
            before,
            document.session().lock().unwrap().scene().generation
        );
        assert!(document.mesh().unwrap().positions.len() < fine);
        // The surface is what it was, only its mesh had to be made again.
        assert_eq!(document.ran(), 1);

        // Text which is not a value of the input changes nothing.
        let after = document.session().lock().unwrap().scene().generation;
        assert!(!document.set_input(mesh, "tolerance", "tiny"));
        // A single value, not a list.
        assert!(!document.set_input(mesh, "tolerance", "0.1, 0.2"));
        assert!(!document.set_input(curve, "points", "1, 2, 3"));
        assert!(!document.set_input(sweep, "profile", "1"));
        assert_eq!(document.session().lock().unwrap().scene().generation, after);

        assert_eq!(
            document.input_text(circle, "radius").unwrap(),
            ("0.25".into(), true)
        );
        assert_eq!(
            document.input_text(mesh, "tolerance").unwrap(),
            ("0.05".into(), true)
        );
        assert_eq!(
            document.input_text(sweep, "spine").unwrap(),
            ("linked".into(), false)
        );
        assert_eq!(
            document.input_text(sweep, "profile").unwrap(),
            ("linked".into(), false)
        );
        document.reset(sweep, "profile");
        assert_eq!(
            document.input_text(sweep, "profile").unwrap(),
            ("needs a link".into(), false)
        );
        // A curve can not be typed in: the scale is nothing without a link,
        // and the spine can not do without one.
        assert_eq!(
            document.input_text(sweep, "scale").unwrap(),
            ("none".into(), false)
        );
        document.reset(sweep, "spine");
        assert_eq!(
            document.input_text(sweep, "spine").unwrap(),
            ("needs a link".into(), false)
        );
    }

    #[test]
    fn edits_do_not_pile_up_programs() {
        let (mut document, [_, _, _, mesh]) = meshed();
        for step in 1..20 {
            assert!(document.set_input(mesh, "tolerance", &(step as f32 * 0.01).to_string()));
        }
        // The one of the preview, the graph uses no others.
        let programs = |document: &Document| {
            let session = document.session();
            let mut session = session.lock().unwrap();
            session.engine_mut().programs().len()
        };
        assert_eq!(programs(&document), 1);

        // The palace also has one for each graph it uses, however indirect.
        let mut document = Document::example();
        assert!(document.open("palace"));
        let used = document
            .graphs()
            .iter()
            .filter(|name| *name != "palace" && document.library().uses("palace", name))
            .count();
        assert!(used > 1);
        assert_eq!(programs(&document), used + 1);
        let (node, handle) = document
            .graph()
            .nodes()
            .find_map(|(id, _)| Some((id, document.gizmo(id)?.handles.first()?.clone())))
            .unwrap();
        for step in 1..20 {
            assert!(document.drag_gizmo(node, &handle, Move::To([step as f32, 0.0, 0.0])));
        }
        assert_eq!(programs(&document), used + 1);
    }

    #[test]
    fn links_are_checked_and_can_be_undone() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let mesh = add_mesh(&mut document);

        // A radius is not a profile and a curve is not a number.
        assert!(!document.connect(curve, "segments", circle, "radius"));
        assert!(!document.connect(mesh, "positions", sweep, "profile"));
        // A curve is a profile too, and only a surface can become a mesh.
        assert!(document.accepts(curve, "segments", sweep, "profile"));
        assert!(document.accepts(sweep, "surface", mesh, "surface"));
        assert!(!document.accepts(curve, "segments", mesh, "surface"));
        // A link back would be a cycle.
        assert!(!document.connect(mesh, "positions", mesh, "surface"));

        document.disconnect(circle, "circle", sweep, "profile");
        assert_eq!(document.shown(), PreviewContent::Nothing);
        assert_eq!(
            document.message().unwrap(),
            "Profile of Sweep needs something linked to it"
        );
        assert_eq!(document.error().unwrap().node, Some(sweep));

        assert!(document.connect(circle, "circle", sweep, "profile"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)) && document.error().is_none());
    }

    #[test]
    fn any_node_can_be_displayed() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);
        let mesh = add_mesh(&mut document);

        // A curve and a circle are shown as the lines they are. The sweep
        // was never looked at, so only the curve had to run.
        document.set_display(Some(curve));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("a curve can be drawn");
        };
        assert_eq!(drawn[0].drawable.ty.name, "cubic_nurbs_segment");
        assert_eq!((document.message(), document.ran()), (None, 1));
        document.set_display(Some(circle));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        assert!(document.session().lock().unwrap().bounds().unwrap().1 > 0.2);

        // Poses are neither a line nor a surface nor a mesh.
        let poses = document.add_node("curve.sample", [0.0, 0.0]);
        document.connect(curve, "segments", poses, "segments");
        document.set_display(Some(poses));
        assert_eq!(document.shown(), PreviewContent::Nothing);
        assert_eq!(
            document.message().as_deref(),
            Some("the displayed node has nothing to show")
        );

        document.set_display(Some(mesh));
        assert!(matches!(document.shown(), PreviewContent::Mesh { .. }));
        document.set_display(Some(sweep));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));

        // Without it the output node is shown again, which has nothing.
        document.remove_nodes(&[sweep]);
        assert_eq!(document.graph().display, None);
        assert_eq!(document.displayed(), document.graph().output_node());
        assert_eq!(
            document.message().as_deref(),
            Some("the displayed node has nothing to show")
        );
    }

    fn radius(document: &Document) -> f32 {
        document.session().lock().unwrap().bounds().unwrap().1
    }

    #[test]
    fn graphs_are_nodes_in_other_graphs() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);
        let thin = radius(&document);

        // A graph of its own for the profile: a circle whose radius is a
        // parameter and which is what the graph gives.
        let profile = document.new_graph();
        assert_eq!((profile.as_str(), document.current()), ("graph", "graph"));
        let circle = document.add_node("curve.circle", [0.0, 0.0]);
        assert!(document.set_input(circle, "radius", "0.5"));
        assert!(document.toggle_exposed(circle, "radius"));
        document.toggle_output(circle, "circle");
        assert!(document.is_exposed(circle, "radius") && document.is_output(circle, "circle"));

        // Back in the first graph it can be picked like any node.
        assert!(document.open("tube"));
        let entry = document
            .palette()
            .iter()
            .find(|entry| entry.to_string() == "Graph / graph")
            .unwrap()
            .clone();
        let used = document.add(entry.kind, [0.0, 0.0]);
        let view = document.info(used).unwrap();
        assert_eq!((view.title.as_str(), view.known), ("graph", true));
        assert_eq!(view.inputs[0].name, "radius");
        assert_eq!(view.outputs[0].ty.name(), "circle");
        assert_eq!(document.input_text(used, "radius").unwrap().0, "0.5");

        // Its circle is a profile, and a thicker one than before.
        assert!(document.connect(used, "circle", sweep, "profile"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        let thick = radius(&document);
        assert!(thick > thin + 0.2, "{thick} {thin}");
        assert!(document.set_input(used, "radius", "0.25"));
        assert!((radius(&document) - thin).abs() < 1e-3);

        // An edit inside the other graph is seen here.
        document.reset(used, "radius");
        document.open("graph");
        assert!(document.is_exposed(circle, "radius"));
        assert!(document.set_param("radius", "1"));
        assert_eq!(document.param_text("radius").as_deref(), Some("1"));
        document.open("tube");
        assert!(radius(&document) > thick);

        // A graph can not be put into one which it is used by.
        document.open("graph");
        assert!(
            document
                .palette()
                .iter()
                .all(|entry| entry.kind != NodeKind::Graph("tube".into()))
        );

        // One program per graph and the one of the preview, however many
        // edits there were.
        let graphs = document.graphs().len();
        let session = document.session();
        assert!(session.lock().unwrap().engine_mut().programs().len() <= graphs + 1);
        drop(session);

        // All of it survives its file.
        let loaded = document.reopened();
        assert_eq!(
            loaded.graphs(),
            [
                "apple tree",
                "baluster",
                "bay",
                "blossom",
                "branch",
                "brick",
                "brick house",
                "brick wall",
                "cherry tree",
                "city",
                "column",
                "district",
                "fence",
                "graph",
                "instances",
                "leaf",
                "meadow",
                "palace",
                "portico",
                "roof ring",
                "sash window",
                "tube",
                "wildflower",
                "window",
                "wing"
            ]
        );
        let mut loaded = loaded;
        loaded.open("tube");
        assert!(radius(&loaded) > thick);
    }

    #[test]
    fn a_graph_can_run_for_each_element() {
        let mut document = Document::example();
        let [curve, circle, sweep] = nodes(&document);

        // A graph which sweeps a circle of any radius along the curve.
        let name = document.new_graph();
        let inner_curve = document.add_node("curve.nurbs", [0.0, 0.0]);
        let points: Vec<String> = (0..8)
            .flat_map(|i| {
                [
                    ((i % 2) as f32).to_string(),
                    i.to_string(),
                    "0".into(),
                    "1".into(),
                ]
            })
            .collect();
        assert!(document.set_input(inner_curve, "points", &points.join(",")));
        let knots: Vec<_> = clamped_uniform_knots(8)
            .iter()
            .map(f32::to_string)
            .collect();
        assert!(document.set_input(inner_curve, "knots", &knots.join(",")));
        let inner_circle = document.add_node("curve.circle", [0.0, 0.0]);
        document.toggle_exposed(inner_circle, "radius");
        let inner_sweep = document.add_node("curve.sweep", [0.0, 0.0]);
        assert!(document.connect(inner_curve, "segments", inner_sweep, "spine"));
        assert!(document.connect(inner_circle, "circle", inner_sweep, "profile"));
        document.toggle_output(inner_sweep, "surface");

        // Back in the first graph, three tubes of three radii.
        document.open("tube");
        let radii = document.add_node("value.f32", [0.0, 0.0]);
        assert!(document.set_input(radii, "values", "0.1, 0.2, 0.3"));
        let tubes = document.add(NodeKind::Graph(name), [0.0, 0.0]);
        assert!(document.connect(radii, "values", tubes, "radius"));
        assert!(document.can_be_each(tubes, "radius") && !document.can_be_each(sweep, "spine"));
        document.toggle_each(tubes, "radius");
        assert!(document.is_each(tubes, "radius"));
        assert_eq!(
            document.input_text(tubes, "radius").unwrap().0,
            "each element"
        );

        document.set_display(Some(tubes));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the tubes are a surface");
        };
        let DrawItem { key, drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "tube_patch");
        // The numbers, the curve once, and a circle and a sweep for each.
        assert_eq!((document.message(), document.ran()), (None, 8));
        let session = document.session();
        let patches = session
            .lock()
            .unwrap()
            .engine_mut()
            .fetch_key::<u32>(key)
            .unwrap()
            .len()
            / 42;
        // Three tubes, each of the five segments of the curve and two caps.
        assert_eq!(patches, 3 * (5 + 2));
        drop(session);

        // Once for all of it again, which is one tube of the first radius.
        document.toggle_each(tubes, "radius");
        assert!(!document.is_each(tubes, "radius"));
        let _ = (curve, circle);
    }

    #[test]
    fn a_broken_graph_says_what_is_wrong_where_it_is_used() {
        let mut document = Document::example();
        let [_, _, sweep] = nodes(&document);

        let name = document.new_graph();
        let inner = document.add_node("curve.sweep", [0.0, 0.0]);
        document.toggle_output(inner, "surface");
        document.open("tube");
        let used = document.add(NodeKind::Graph(name), [0.0, 0.0]);
        document.set_display(Some(used));

        // The sweep in there has no profile, which is the real problem.
        let message = document.message().unwrap();
        assert_eq!(
            message,
            "in `graph`, Spine of Sweep needs something linked to it"
        );
        assert!(!document.info(used).unwrap().known);

        // Everything else keeps working.
        document.set_display(Some(sweep));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
    }

    /// The second example puts rings onto points along its curve.
    /// The graphs of [`Document::example`], by name.
    const EXAMPLES: [&str; 24] = [
        "apple tree",
        "baluster",
        "bay",
        "blossom",
        "branch",
        "brick",
        "brick house",
        "brick wall",
        "cherry tree",
        "city",
        "column",
        "district",
        "fence",
        "instances",
        "leaf",
        "meadow",
        "palace",
        "portico",
        "roof ring",
        "sash window",
        "tube",
        "wildflower",
        "window",
        "wing",
    ];

    #[test]
    fn the_examples_run() {
        let mut document = Document::example();
        assert_eq!(document.graphs(), EXAMPLES);
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
        // The palace through every graph it uses, down to a window, and the city.
        for graph in ["instances", "palace", "wing", "window", "city"] {
            assert!(document.open(graph));
            assert!(
                document.error().is_none(),
                "{graph}: {:?}",
                document.error()
            );
            assert!(
                matches!(document.shown(), PreviewContent::Items(_)),
                "{graph}"
            );
        }
    }

    #[test]
    fn an_object_of_many_parts_is_one_pin() {
        let mut document = Document::example();
        assert!(document.open("meadow"));
        assert!(document.error().is_none(), "{:?}", document.error());
        let tree = document
            .graph()
            .nodes()
            .find(|(_, node)| node.kind == NodeKind::Graph("cherry tree".into()))
            .unwrap()
            .0;
        let outputs = &document.info(tree).unwrap().outputs;
        assert_eq!(outputs.len(), 1, "{outputs:?}");
        assert_eq!(outputs[0].name, "tree");
        // Every part of it is drawn: 7 of the cherries and 9 of the
        // apple trees, next to the ground, the grass, 3 of a flower and the
        // fallen petals.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("{:?}", document.shown());
        };
        assert_eq!(drawn.len(), 7 + 9 + 6);
    }

    #[test]
    fn a_document_survives_its_file() {
        let document = Document::example();
        let mut loaded = document.reopened();
        assert_eq!(loaded.graphs(), EXAMPLES);
        assert!(loaded.open("tube"));
        assert_eq!(loaded.graph(), document.graph());
        // The same graph is the same work, so it shows the very same value.
        assert_eq!(loaded.shown(), document.shown());

        // A node nobody knows is still shown with its links.
        let mut graph = document.graph().clone();
        let [curve, _, _] = nodes(&document);
        let unknown = graph.add("someone_elses.node");
        graph.connect(curve, "segments", unknown, "curve").unwrap();
        let loaded = Document::new(graph);
        let view = loaded.info(unknown).unwrap();
        assert!(!view.known);
        assert_eq!(view.inputs[0].name, "curve");
    }

    #[test]
    fn what_can_not_be_drawn_is_shown_through_a_conversion() {
        use oneiroi_core::node::{GenericNode, GenericPort, NodeDef, PortDecl};
        use oneiroi_nodes::primitive::Circle;
        // Numbers as circles of that radius, only for this test.
        static AS_CIRCLES: GenericNode = GenericNode {
            id: "test.as_circles",
            inputs: &[GenericPort::exact::<f32>("values")],
            outputs: &[GenericPort::exact::<Circle>("circles")],
        };
        static F32_AS_CIRCLES: NodeDef = NodeDef {
            id: "test.as_circles.f32",
            version: 0,
            inputs: &[PortDecl::new::<f32>("values")],
            outputs: &[PortDecl::new::<Circle>("circles")],
            cpu: |inputs, outputs| {
                let circles: Vec<_> = inputs
                    .get::<f32>(0)
                    .iter()
                    .map(|r| Circle::new(*r))
                    .collect();
                outputs.set(0, &circles);
            },
            bounds: None,
            gpu: &[],
        };
        let mut document = Document::example();
        let value = document.add_node("value.f32", [0.0, 0.0]);
        document.set_display(Some(value));
        assert!(matches!(document.shown(), PreviewContent::Nothing));

        document
            .registry_mut()
            .register_variant(&AS_CIRCLES, &F32_AS_CIRCLES);
        document.registry_mut().add_conversion(&AS_CIRCLES);
        document.set_display(Some(value));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the numbers are not drawn as circles");
        };
        let DrawItem { drawable, .. } = drawn[0];
        assert_eq!(drawable.ty, Circle::INFO);
        // A link into a port which takes circles goes through it as well.
        // That makes no references, so it looks like any link.
        let [_, _, sweep] = nodes(&document);
        assert!(document.accepts(value, "values", sweep, "profile"));
        assert!(!document.realizes(value, "values", sweep, "profile"));
    }

    #[test]
    fn a_rectangle_is_shown_as_its_curve() {
        let mut document = Document::example();
        let rectangle = document.add_node("curve.rectangle", [0.0, 0.0]);
        document.set_display(Some(rectangle));
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the rectangle is not drawn");
        };
        let DrawItem { drawable, .. } = drawn[0];
        assert_eq!(drawable.ty.name, "cubic_nurbs_segment");
        assert!(document.error().is_none());
    }

    /// Spheres on points spread over a plane are drawn as references a view
    /// makes for itself, of the plane it says how to evaluate, and framed
    /// around the plane.
    #[test]
    fn references_on_spread_points_are_drawn_where_they_are_seen() {
        let mut document = Document::example();
        let plane = document.add_node("surface.plane", [0.0, 0.0]);
        assert!(document.set_input(plane, "width", "8"));
        let points = document.add_node("distribute.points", [0.0, 0.0]);
        let sphere = document.add_node("surface.sphere", [0.0, 0.0]);
        let placed = document.add_node("instance.on_points", [0.0, 0.0]);
        assert!(document.connect(plane, "surface", points, "shape"));
        assert!(document.connect(points, "points", placed, "points"));
        assert!(document.connect(sphere, "surface", placed, "shape"));
        document.set_display(Some(placed));
        assert!(document.error().is_none(), "{:?}", document.error());
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the references are not drawn");
        };
        let DrawItem {
            drawable,
            shape,
            source,
            ..
        } = drawn[0];
        let types = drawable.scatter.expect("drawn as references on points");
        assert_eq!(types.source.name, "plane");
        assert_eq!(types.references.name, "instances<sphere>");
        assert_eq!(source.map(|source| source.ty.name), Some("plane"));
        assert!(shape.is_some());

        let (center, radius) = document.host().lock().bounds().unwrap();
        // Around the plane, 8 wide and 1 deep, and the spheres of radius 1
        // on it, loosely: a box around the spheres around each.
        assert!(center.length() < 1e-3, "{center}");
        assert!((4.03 + 1.0..12.0).contains(&radius), "{radius}");
    }

    #[test]
    fn the_new_ports_make_parameters_and_outputs() {
        let mut document = Document::example();
        let [_, circle, sweep] = nodes(&document);
        let output = document.graph().output_node().unwrap();
        let input = document.add(NodeKind::Input, [0.0, 0.0]);
        assert!(
            document
                .info(input)
                .unwrap()
                .outputs
                .iter()
                .any(|port| port.name == NEW_PORT)
        );

        // The circle becomes a second output, next to the surface: the output
        // node shows both, each drawn as it is.
        assert!(document.connect(circle, "circle", output, NEW_PORT));
        let names: Vec<_> = document
            .graph()
            .outputs()
            .iter()
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(names, ["surface", "circle"]);
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the outputs are not drawn");
        };
        let types: Vec<_> = drawn.iter().map(|drawn| drawn.drawable.ty.name).collect();
        assert_eq!(types, ["tube_patch", "circle"]);
        assert_eq!(document.message(), None);
        // Named after the output, with a number when that is taken.
        assert!(document.connect(sweep, "surface", output, NEW_PORT));
        assert_eq!(document.graph().outputs()[2].name, "surface 2");

        // The radius becomes a parameter of its type, which starts at the
        // radius the circle had.
        assert!(document.connect(input, NEW_PORT, circle, "radius"));
        let param = document.graph().param("radius").unwrap();
        assert_eq!(
            (param.ty.as_deref(), param.cardinality),
            (Some("f32"), Some(Cardinality::One))
        );
        assert_eq!(document.param_text("radius").as_deref(), Some("0.25"));
        assert!(document.is_exposed(circle, "radius"));
        assert!(document.set_param("radius", "0.5"));
        assert!(!document.set_param("radius", "nope"));

        assert!(document.rename_param("radius", "size"));
        assert!(!document.rename_param("size", " "));
        assert_eq!(document.graph().exposed_as(circle, "radius"), Some("size"));
        assert!(document.rename_output("surface 2", "again"));
        document.move_output("again", -1);
        let names: Vec<_> = document
            .graph()
            .outputs()
            .iter()
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(names, ["surface", "again", "circle"]);
        document.remove_output("again");
        document.remove_param("size");
        assert!(!document.is_exposed(circle, "radius"));
        // Taking an output back is cutting its link.
        document.disconnect(circle, "circle", output, "circle");
        assert_eq!(document.graph().outputs().len(), 1);
    }

    #[test]
    fn a_new_graph_has_an_input_and_an_output() {
        let mut document = Document::example();
        document.new_graph();
        assert!(
            document.graph().input_node().is_some() && document.graph().output_node().is_some()
        );
        assert_eq!(document.displayed(), document.graph().output_node());
        assert_eq!(document.shown(), PreviewContent::Nothing);
    }

    #[test]
    fn the_fence_is_shown_as_a_whole() {
        let mut document = Document::example();
        assert!(document.open("fence"));
        assert!(document.error().is_none(), "{:?}", document.error());
        // Its output node shows every part of it at once, each made once and
        // put where it goes: the rails, the posts and their caps, and the
        // pickets.
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("the fence is not drawn");
        };
        assert_eq!(drawn.len(), 8);
        assert_eq!(
            drawn.iter().filter(|drawn| drawn.shape.is_some()).count(),
            8
        );
        assert!(document.set_param("length", "6"));
        assert!(matches!(document.shown(), PreviewContent::Items(_)));
    }

    #[test]
    fn inputs_are_typed_in_number_by_number() {
        let (mut document, [curve, circle, sweep, mesh]) = meshed();
        let points = Target::Input(curve, "points".into());
        let fields = document.fields(&points).unwrap();
        assert_eq!(
            (fields.components.len(), fields.cardinality),
            (4, Cardinality::Many)
        );
        let count = fields.len();
        assert!(count >= 4);

        // One number of one point.
        assert!(document.set_component(&points, 1, 2, "0.75"));
        assert_eq!(document.fields(&points).unwrap().text(1, 2), "0.75");
        let generation = document.session().lock().unwrap().scene().generation;
        assert!(!document.set_component(&points, 1, 2, "0.7x"));
        assert!(!document.set_component(&points, 1, 2, "inf"));
        assert!(!document.set_component(&points, count, 0, "1"));
        // The same number again changes nothing.
        assert!(document.set_component(&points, 1, 2, "0.750"));
        assert_eq!(
            document.session().lock().unwrap().scene().generation,
            generation
        );

        // Another point copies the last one, and points can be taken out.
        assert!(document.add_element(&points));
        let fields = document.fields(&points).unwrap();
        assert_eq!(fields.len(), count + 1);
        for component in 0..fields.components.len() {
            let last = fields.text(count, component);
            assert_eq!(last, fields.text(count - 1, component));
        }
        assert!(document.remove_element(&points, 1));
        assert!(!document.remove_element(&points, count));
        assert_eq!(document.fields(&points).unwrap().len(), count);

        // A single number has no elements to add or take out.
        let tolerance = Target::Input(mesh, "tolerance".into());
        assert_eq!(
            document.fields(&tolerance).unwrap().cardinality,
            Cardinality::One
        );
        assert!(!document.add_element(&tolerance) && !document.remove_element(&tolerance, 0));
        assert!(document.set_component(&tolerance, 0, 0, "0.05"));
        assert_eq!(document.input_text(mesh, "tolerance").unwrap().0, "0.05");

        // A link is no number, and a choice is picked instead.
        assert!(
            document
                .fields(&Target::Input(sweep, "spine".into()))
                .is_none()
        );
        assert!(
            document
                .fields(&Target::Input(sweep, "ends".into()))
                .is_none()
        );

        // What a parameter starts at is typed in the same way.
        assert!(document.toggle_exposed(circle, "radius"));
        let radius = Target::Param("radius".into());
        assert_eq!(document.fields(&radius).unwrap().text(0, 0), "0.25");
        assert!(document.set_component(&radius, 0, 0, "0.5"));
        assert_eq!(document.param_text("radius").as_deref(), Some("0.5"));
    }

    #[test]
    fn a_curve_is_drawn_right_at_an_input() {
        let (mut document, [_, _, sweep, _]) = meshed();
        // Nothing scales the sweep of the example yet, so a curve can be
        // drawn there, flat at 1 to start with.
        assert!(document.curve_drawing(sweep, "scale").is_none());
        assert!(document.can_draw_curve(sweep, "scale"));
        assert!(!document.can_draw_curve(sweep, "spine"));
        let before = document.session().lock().unwrap().scene().generation;
        assert!(document.draw_curve(sweep, "scale"));
        let drawing = document.curve_drawing(sweep, "scale").unwrap();
        assert_eq!(
            (drawing.points.len(), drawing.interpolation, drawing.inline),
            (2, 0, true)
        );
        assert!(!document.can_draw_curve(sweep, "scale"));
        assert_eq!(
            document.input_text(sweep, "scale").unwrap(),
            ("Curve 2D, drawn here".into(), false)
        );

        // Down to a point: the surface changes.
        let points = [
            Vec2::new(0.0, 1.0),
            Vec2::new(0.5, 0.8),
            Vec2::new(1.0, 0.0),
        ];
        assert!(document.set_curve(sweep, "scale", &points, 1));
        assert_ne!(
            document.session().lock().unwrap().scene().generation,
            before
        );
        assert!(document.error().is_none(), "{:?}", document.error());
        let drawing = document.curve_drawing(sweep, "scale").unwrap();
        assert_eq!(
            (drawing.points, drawing.interpolation),
            (points.to_vec(), 1)
        );
        // As straight lines, the curve is drawn through its points.
        let line = document.curve_drawing(sweep, "scale").unwrap().line();
        assert!(
            points
                .iter()
                .all(|point| line.iter().any(|drawn| drawn.distance(*point) < 1e-4))
        );

        // Put back, there is nothing drawn there anymore.
        document.reset(sweep, "scale");
        assert!(document.curve_drawing(sweep, "scale").is_none());
    }

    #[test]
    fn a_gizmo_drags_what_a_node_is_made_of() {
        let (mut document, [curve, circle, sweep, _]) = meshed();
        // The control points of the curve, joined as its control polygon.
        let gizmo = document.gizmo(curve).unwrap();
        let count = document
            .fields(&Target::Input(curve, "points".into()))
            .unwrap()
            .len();
        assert_eq!(gizmo.handles.len(), count);
        assert_eq!(gizmo.guides.len(), 1);

        let before = document.session().lock().unwrap().scene().generation;
        let handle = gizmo.handles[2].clone();
        assert!(document.drag_gizmo(curve, &handle, Move::To([1.0, 2.0, 3.0])));
        assert_ne!(
            document.session().lock().unwrap().scene().generation,
            before
        );
        assert_eq!(
            document.gizmo(curve).unwrap().handles[2].at,
            [1.0, 2.0, 3.0]
        );
        let points = document
            .fields(&Target::Input(curve, "points".into()))
            .unwrap();
        let point = [0, 1, 2].map(|component| points.text(2, component));
        assert_eq!(point, ["1", "2", "3"]);
        // Dragged to where it is, nothing changes.
        let handle = document.gizmo(curve).unwrap().handles[2].clone();
        assert!(!document.drag_gizmo(curve, &handle, Move::To([1.0, 2.0, 3.0])));

        // A circle's radius, and a sweep has no gizmo.
        let radius = document.gizmo(circle).unwrap().handles[0].clone();
        assert!(document.drag_gizmo(circle, &radius, Move::To([0.5, 0.0, 0.0])));
        assert_eq!(document.input_text(circle, "radius").unwrap().0, "0.5");
        assert!(document.gizmo(sweep).is_none());

        // A linked input is dragged at the node it comes from.
        let points = document.add_node("value.vec3", [0.0, 0.0]);
        let line = document.add_node("curve.polyline", [0.0, 0.0]);
        assert!(document.connect(points, "values", line, "points"));
        let handle = document.gizmo(line).unwrap().handles[0].clone();
        assert!(document.drag_gizmo(line, &handle, Move::To([1.0, 2.0, 3.0])));
        assert_eq!(document.input_text(points, "values").unwrap().0, "1, 2, 3");
    }

    #[test]
    fn a_join_grows_a_pin_for_every_part_of_any_type() {
        let mut document = Document::example();
        let [curve, circle, _] = nodes(&document);
        let join = document.add(NodeKind::Join, [0.0, 0.0]);
        let names = |document: &Document| -> Vec<String> {
            let view = document.info(join).unwrap();
            view.inputs.iter().map(|port| port.name.clone()).collect()
        };
        assert_eq!(names(&document), [NEW_PORT]);

        assert!(document.connect(curve, "segments", join, NEW_PORT));
        assert!(document.connect(curve, "segments", join, NEW_PORT));
        assert_eq!(names(&document), ["1", "2", NEW_PORT]);
        // The output is what the parts are: curves, a list of them.
        let view = document.info(join).unwrap();
        assert_eq!(document.kinds(&view.outputs[0]), [Kind::Curve]);
        assert_eq!(view.outputs[0].cardinality, Cardinality::Grouped);
        assert!(
            view.inputs[0].label.contains("NURBS Curve"),
            "{}",
            view.inputs[0].label
        );

        // Anything can be joined: curves and a circle are drawn as both, and
        // the output carries both.
        assert!(document.connect(circle, "circle", join, NEW_PORT));
        document.set_display(Some(join));
        assert!(document.error().is_none(), "{:?}", document.error());
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("curves and circles can be drawn");
        };
        assert_eq!(drawn.len(), 2);
        assert_eq!(document.info(join).unwrap().outputs[0].ty, PinType::Unknown);

        // Moved to the front and taken out again, the others close up.
        document.move_input(join, "3", -2);
        assert!(matches!(
            document.graph().input_of(join, "1"),
            Some(Input::Link { node, .. }) if *node == circle
        ));
        document.reset(join, "1");
        assert_eq!(names(&document), ["1", "2", NEW_PORT]);
        let PreviewContent::Items(drawn) = document.shown() else {
            panic!("curves can be drawn");
        };
        assert_eq!(drawn.len(), 1);
    }
}
