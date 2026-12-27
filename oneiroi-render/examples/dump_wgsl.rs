use oneiroi_core::{node::NodeRegistry, types::DataType};
use oneiroi_nodes::reference::Shape;
use oneiroi_nodes::{
    curve::{SweptPatch, TubePatch},
    nurbs_surface::NurbsPatch,
};
use oneiroi_shaders::{LodMethod, draw_lod};
fn main() {
    let out = std::env::args().nth(1).unwrap();
    let mut r = NodeRegistry::new();
    oneiroi_nodes::register(&mut r);
    for (name, info) in [
        ("nurbs", &NurbsPatch::INFO),
        ("tube", &TubePatch::INFO),
        ("swept", &SweptPatch::INFO),
        ("nurbs_ref", &NurbsPatch::REFERENCES),
        ("tube_ref", &TubePatch::REFERENCES),
    ] {
        let d = r.drawable(info).unwrap();
        let s = draw_lod(d, LodMethod::VertexPulling).unwrap();
        std::fs::write(format!("{out}/{name}.vs.wgsl"), s.wgsl).unwrap();
        std::fs::write(format!("{out}/{name}.cs.wgsl"), s.prepass_alone).unwrap();
        println!("{name} {} words", info.words);
    }
    for node in r.iter() {
        let name = match node.id {
            "curve.nurbs.batch" => "knurbs",
            "curve.sample.batch" => "ksample",
            id if id.contains("sweep.batch")
                || id.starts_with("surface.sweep")
                || id.starts_with("curve.sweep") =>
            {
                id
            }
            _ => continue,
        };
        let c = oneiroi_core::compute::compute(
            node,
            &node.gpu[0],
            oneiroi_core::compute::Memory::Arena,
        )
        .unwrap();
        std::fs::write(
            format!("{out}/{}.wgsl", name.replace(['<', '>', ' ', '/'], "_")),
            c.wgsl,
        )
        .unwrap();
    }
}
