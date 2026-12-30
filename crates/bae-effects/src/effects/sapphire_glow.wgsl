// Sapphire Glow inside its blur (first + last steps of shaders/blur.wgsl).
// args[0] = (threshold, brightness, source_opacity, combine_mode)
//   combine_mode: 1=Mult, 2=Add, 3=Screen, 4=Difference, 5=Overlay
// args[1] = (color_r, color_g, color_b, 0.0)

fn first(c: vec4<f32>) -> vec4<f32> {
    if !FIRST { return c; }
    let thr = u.args[0].x;
    let lum = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let k = select(0.0, max(lum - thr, 0.0) / max(1.0 - thr, 0.001), lum > thr);
    let scale = select(0.0, k / max(lum, 0.0001), lum > 0.0001);
    return vec4<f32>(c.rgb * scale * u.args[1].rgb, c.a * k);
}

fn last(p: vec2<i32>, blurred: vec4<f32>) -> vec4<f32> {
    if !LAST { return blurred; }
    let src = original_at(p) * u.args[0].z;
    let g = max(blurred.rgb, vec3<f32>(0.0)) * u.args[0].y;
    let mode = i32(round(u.args[0].w));
    var rgb: vec3<f32>;
    if mode == 2 {
        rgb = src.rgb + g;
    } else if mode == 1 {
        rgb = src.rgb * g;
    } else {
        // Screen (default = 3) and fallback
        rgb = src.rgb + g - src.rgb * clamp(g, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let a = clamp(max(src.a, clamp(blurred.a * u.args[0].y, 0.0, 1.0)), 0.0, 1.0);
    return vec4<f32>(rgb, a);
}
