// A triangle which covers the whole target.

struct FullScreen {
    @builtin(position) position: vec4<f32>,
    @location(0) clip: vec2<f32>,
}

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> FullScreen {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    let clip = uv * 2.0 - 1.0;
    var out: FullScreen;
    out.position = vec4<f32>(clip, 0.0, 1.0);
    out.clip = clip;
    return out;
}

