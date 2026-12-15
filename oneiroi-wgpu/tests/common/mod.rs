//! What the GPU tests share.

/// Says what a test could not check without a GPU which can do it. With
/// `ONEIROI_REQUIRE_GPU=1`, as on CI, it fails the test instead, so that a
/// missing adapter or feature can't pass as a test which checked something.
pub fn unchecked(what: &str) {
    if required("ONEIROI_REQUIRE_GPU") {
        panic!("{what}, but ONEIROI_REQUIRE_GPU is set");
    }
    eprintln!("{what}");
}

/// What a feature of the adapter is required for, and the variable which
/// can let an adapter without it pass: WARP on CI has neither.
#[allow(dead_code, reason = "each test uses some of them")]
#[derive(Clone, Copy)]
pub enum Feature {
    /// Drawing with mesh shaders, `ONEIROI_REQUIRE_MESH_SHADERS`.
    MeshShaders,
    /// Running nodes on the GPU, `ONEIROI_REQUIRE_BINDING_ARRAYS`.
    BindingArrays,
}

impl Feature {
    fn variable(self) -> &'static str {
        match self {
            Feature::MeshShaders => "ONEIROI_REQUIRE_MESH_SHADERS",
            Feature::BindingArrays => "ONEIROI_REQUIRE_BINDING_ARRAYS",
        }
    }
}

/// [`unchecked`] for what only `feature` can do. It is required with the
/// GPU, unless its variable is `0`.
#[allow(dead_code, reason = "not every test checks a feature")]
pub fn unchecked_without(feature: Feature, what: &str) {
    let variable = feature.variable();
    let required = match std::env::var_os(variable) {
        Some(value) => value != "0",
        None => required("ONEIROI_REQUIRE_GPU"),
    };
    if required {
        panic!("{what}, but {variable} is set");
    }
    eprintln!("{what}");
}

fn required(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| value != "0")
}

/// An instance as a host may make it, see [`oneiroi_wgpu::instance_flags`].
/// `WGPU_BACKEND` picks the backend.
pub fn instance() -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::from_env().unwrap_or(descriptor.backends);
    descriptor.flags = oneiroi_wgpu::instance_flags();
    wgpu::Instance::new(descriptor)
}
