mod surfaces;
mod kernels;
use std::time::Instant;
use godot::{classes::RenderingServer, prelude::*};
use oneiroi::{engine::Engine, graph::{Library, examples}, node::{Cardinality, NodeRegistry}, nodes,
    program::{ProgramBuilder, groups_param, prototype_param, total_param}};

struct Spike;
#[gdextension]
unsafe impl ExtensionLibrary for Spike {}

pub fn library(name: &str) -> Library {
    match name {
        "fence" => { let mut l = Library::new(); l.insert(examples::fence()); l }
        "palace" => examples::palace(),
        "meadow" => examples::meadow(),
        other => panic!("no graph {other}"),
    }
}

#[derive(GodotClass)]
#[class(init, base=RefCounted)]
struct OneiroiKernels {}

#[godot_api]
impl OneiroiKernels {
    #[func]
    fn check() {
        let rd = RenderingServer::singleton().create_local_rendering_device().expect("a device");
        godot_print!("device: {}", rd.get_device_name());
        let mut registry = NodeRegistry::new();
        nodes::register(&mut registry);
        let mut engine = Engine::new(kernels::RdCheck::new(rd));
        let start = Instant::now();
        let mut with_kernel = 0;
        for node in registry.iter() {
            let Some(kernel) = node.gpu.first() else { continue };
            with_kernel += 1;
            let mut b = ProgramBuilder::new(node.id);
            let inputs: Vec<_> = node.inputs.iter().map(|port| {
                let default = port.default.words();
                match port.cardinality {
                    Cardinality::One => b.param_one(port.name, port.ty, default),
                    Cardinality::Many => b.param_words(port.name, port.ty, default),
                    Cardinality::Grouped => b.param_grouped(port.name, port.ty, default),
                }
            }).collect();
            let outputs = b.node(node, &inputs).unwrap();
            for (port, slot) in node.outputs.iter().zip(outputs) { b.output(port.name, slot); }
            let program = engine.add_program(b.finish());
            for example in kernel.examples {
                let mut instance = engine.instantiate(program);
                let grouped = node.inputs.iter().filter(|p| p.cardinality == Cardinality::Grouped);
                let shapes = node.inputs.iter().filter(|p| p.ty.prototype.is_some()).flat_map(|p| {
                    let s = prototype_param(p.name);
                    [s.clone(), groups_param(&s), total_param(p.name)]
                });
                let names = node.inputs.iter().map(|p| p.name.to_string()).chain(grouped.map(|p| groups_param(p.name))).chain(shapes);
                for (name, words) in names.zip(example()) { engine.set_param_words(&mut instance, &name, &words).unwrap(); }
                engine.evaluate([&mut instance]);
            }
        }
        let e = engine.executor();
        godot_print!("examples: {} of {with_kernel} nodes with a kernel ran, {} calls, worst {:?}, {:?}", e.ran.len(), e.ran.values().sum::<usize>(), e.worst, start.elapsed());
        for name in ["fence", "palace", "meadow"] {
            engine.executor_mut().ran.clear();
            engine.executor_mut().worst.0 = 0.;
            let library = library(name);
            let program = library.program(name, &registry, engine.programs_mut()).unwrap();
            let mut instance = engine.instantiate(program);
            engine.evaluate([&mut instance]);
            let e = engine.executor();
            godot_print!("{name}: {} calls of {} nodes, worst {:?}", e.ran.values().sum::<usize>(), e.ran.len(), e.worst);
        }
        for f in &engine.executor().failed { godot_print!("FAILED {f}"); }
        godot_print!("{} failed, {:?}", engine.executor().failed.len(), start.elapsed());
    }
}
