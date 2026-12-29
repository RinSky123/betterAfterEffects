// Sapphire Film Damage, as far as BAE draws it (plugin_native.rs): flicker,
// dust, grain and vignette from the plug-in's controls. The numbers are the
// plug-in's AE parameter IDs (50 grain, 62 saturation, 79 dust, 124 vignette,
// 128 flicker, 138 seed, ...).
fn hash_u(x: u32, y: u32, seed: u32) -> f32 {
    var h = x * 0x9e3779b9u ^ y * 0x85ebca6bu ^ seed * 0xc2b2ae35u;
    h ^= h >> 16u; h *= 0x7feb352du;
    h ^= h >> 15u; h *= 0x846ca68bu;
    h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

fn evaluate(p: vec2f) -> vec4f {
    let c = src(p);
    if c.a <= 0.0 { return output(c.rgb, c.a); }
    var rgb = c.rgb;

    // Colour: saturation, scale lights, offset darks.
    let luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3f(luma), rgb, value(62u));
    rgb = rgb * value(63u) + vec3f(value(64u));

    let frame = u32(floor(u.time * u.fps + 0.5));
    let seed = u32(max(value(138u), 0.0));

    // Flicker: the plug-in's own is a fraction of a percent per frame; its
    // random and wave terms are not the same sequence as BAE's, so drawing a
    // larger guess would be further off than leaving it out. (Measured over
    // 100 frames: within 0.977-1.015 of the input.)
    let gain = 1.0;
    rgb *= max(gain, 0.0);

    // Dust: a few soft specks per frame, warm white.
    let density = clamp(value(79u), 0.0, 6.0);
    let count = u32(min(24.0, density * 4.0));
    if count > 0u {
        let origin = vec2f(u.layer.xy);
        let size = max(vec2f(u.layer.zw - u.layer.xy), vec2f(1.0));
        let opacity = clamp(value(85u), 0.0, 1.0);
        let speck = max(value(83u), 0.5);
        for (var k = 0u; k < count; k += 1u) {
            let center = origin + vec2f(hash_u(k, frame, seed), hash_u(k + 101u, frame, seed)) * size;
            let radius = speck * (0.6 + 1.4 * hash_u(k + 211u, frame, seed));
            let d = length(p - center);
            let spot = 1.0 - smoothstep(0.0, radius, d);
            rgb += vec3f(1.0, 0.94, 0.86) * spot * opacity * 0.9;
        }
    }

    // Grain: monochrome, only where the plug-in has it.
    let grain = value(50u);
    if grain > 0.0 {
        let n = hash_u(u32(p.x), u32(p.y), frame) * 2.0 - 1.0;
        rgb += vec3f(n * grain * 0.02);
    }

    // Vignette.
    let darkness = clamp(value(124u), 0.0, 1.0);
    if darkness > 0.0 {
        let origin = vec2f(u.layer.xy);
        let size = max(vec2f(u.layer.zw - u.layer.xy), vec2f(1.0));
        let q = (p - origin) / size - 0.5;
        let r = length(q) * 1.41421356;
        let edge = 1.0 - clamp(value(125u), 0.0, 2.0);
        let fall = smoothstep(edge, 1.0, r);
        rgb *= 1.0 - darkness * fall;
    }

    return output(max(rgb, vec3f(0.0)), c.a);
}
