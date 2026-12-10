//! What the GPU tests share.

/// Says what a test could not check without a GPU which can do it. With
/// `ONEIROI_REQUIRE_GPU=1`, as on CI, it fails the test instead, so that a
/// missing adapter or feature can't pass as a test which checked something.
pub fn unchecked(what: &str) {
    if std::env::var_os("ONEIROI_REQUIRE_GPU").is_some_and(|value| value != "0") {
        panic!("{what}, but ONEIROI_REQUIRE_GPU is set");
    }
    eprintln!("{what}");
}
