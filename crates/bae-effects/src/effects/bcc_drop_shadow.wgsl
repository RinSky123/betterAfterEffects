// BCC Drop Shadow inside its blur (the last step of shaders/blur.wgsl), which
// covers the shadow where it falls: `args[0].xy` from there.
// args[0] = (offset_x, offset_y, shadow_intensity, source_opacity)
// args[1] = (shadow_r, shadow_g, shadow_b, gamma)

fn first(c: vec4<f32>) -> vec4<f32> {
    if ALONE && FIRST { return vec4<f32>(c.a, 0.0, 0.0, 1.0); }
    return c;
}

fn last(p: vec2<i32>, blurred: vec4<f32>) -> vec4<f32> {
    if !LAST { return blurred; }
    let raw_a = clamp(select(blurred.a, blurred.x, ALONE), 0.0, 1.0);
    let gamma = max(u.args[1].w, 0.01);
    let shaped = select(pow(raw_a, 1.0 / gamma), 0.0, raw_a <= 0.0);
    let k = clamp(shaped * u.args[0].z, 0.0, 1.0);
    let c = original_at(p + vec2<i32>(u.args[0].xy)) * u.args[0].w;
    return c + vec4<f32>(u.args[1].rgb * k, k) * (1.0 - c.a);
}
