pub mod background;
pub mod bake;
mod budget;
pub mod draw;
pub mod executor;
pub mod images;
pub mod items;
mod timestamps;

pub use background::PipelineCache;
pub use budget::HeldBudget;
pub use draw::{
    AutoDetail, DrawSource, DrawStage, DrawView, HostLight, PassKind, PassTime, Places, Prototype,
    References, ReferencesKey, Scattered, SharedMaterial, SharedPipelines, ViewMaterial, ViewSlice,
};
pub use executor::{
    DeferredExecutor, FEATURES, GpuExecutor, GpuStats, LevelStats, MAX_PAGES, ProcessorChoice,
    compute_disabled,
};
pub use items::{
    DrawItem, DrawItems, ItemMaterial, JoinedValues, Likeness, PlaceableValue, Placed, ShapeSummary,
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
