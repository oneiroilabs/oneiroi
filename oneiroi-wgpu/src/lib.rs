pub mod background;
pub mod bake;
pub mod draw;
pub mod executor;
pub mod images;
pub mod items;
pub mod shader;
mod timestamps;

pub use background::PipelineCache;
pub use draw::{
    AutoDetail, CopiedShape, Copies, DrawSource, DrawStage, DrawView, GroupOffsets, HostLight,
    PassKind, PassTime, Scattered, SharedMaterial, SharedPipelines, ViewMaterial, ViewSlice,
};
pub use executor::{
    DeferredExecutor, FEATURES, GpuExecutor, GpuStats, LevelStats, MAX_PAGES, SMALL_ON_CPU,
    compute_disabled,
};
pub use items::{
    DrawItem, DrawItems, ItemMaterial, JoinedCopies, Placed, PlacedCopies, ShapeSummary,
};
/// What devices and buffers are of. A host has to hand over a device of the
/// same version.
pub use wgpu;

/// The instance flags oneiroi has to draw right under: those of the
/// strictest host, without `DEBUG`. A host may leave out
/// `VALIDATION_INDIRECT_CALL` (iced does), and on DX12 `vertex_index` and
/// `instance_index` then miss the `first_vertex` and `first_instance` of an
/// indirect draw. Tests and benchmarks make their devices with these, the
/// environment can still change them (`WGPU_VALIDATION_INDIRECT_CALL=1`).
pub fn instance_flags() -> wgpu::InstanceFlags {
    (wgpu::InstanceFlags::default()
        - wgpu::InstanceFlags::DEBUG
        - wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
        .with_env()
}

/// The backends tests and benchmarks make their instance with: those of
/// `WGPU_BACKEND`, else Vulkan, DX12 and Metal. Never GL by default: an
/// instance with it opens a WGL context on Windows, which loads the
/// OpenGL driver, and AMD's (atio6axx.dll) fails fast with 0xc0000409
/// while the process exits. oneiroi needs features GL does not have
/// anyway.
pub fn instance_backends() -> wgpu::Backends {
    wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY)
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
fn now() -> f64 { START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() }
/// Throwaway: what takes how long, and on which thread.
pub fn probe<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let from = now();
    let done = run();
    let t = std::thread::current();
    eprintln!("PROBE,{from:.3},{:.3},{} {:?},{what}", now() - from, t.name().unwrap_or("?"), t.id());
    done
}
/// Throwaway: the first time something is drawn in some way, and long frames.
pub fn shown(what: String) {
    static SEEN: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    if SEEN.lock().unwrap().insert(what.clone()) { eprintln!("SHOWN,{:.3},{what}", now()); }
}
/// Throwaway: once per frame.
pub fn frame() {
    static LAST: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);
    let (at, mut last) = (now(), LAST.lock().unwrap());
    if at - *last > 0.05 { eprintln!("FRAME,{at:.3},{:.3}", at - *last); }
    *last = at;
}
