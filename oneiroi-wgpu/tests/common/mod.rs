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

/// [`unchecked`] for what only mesh shaders can do. They are required
/// with the GPU, unless `ONEIROI_REQUIRE_MESH_SHADERS=0`, as for an adapter
/// which has none (WARP on CI).
#[allow(dead_code, reason = "only the tests which draw use it")]
pub fn unchecked_mesh_shaders(what: &str) {
    let required = match std::env::var_os("ONEIROI_REQUIRE_MESH_SHADERS") {
        Some(value) => value != "0",
        None => required("ONEIROI_REQUIRE_GPU"),
    };
    if required {
        panic!("{what}, but mesh shaders are required");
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
