// Magic Bullet Looks, as far as BAE draws it (plugin_native.rs): the three
// tools the sample project's looks use, as the colour transforms measured
// from the plug-in. `u.stage` says which tool: 1 odif, 2 2stp, 3 lmjo2.
fn evaluate(p: vec2f) -> vec4f {
    let c = src(p);
    let strength = clamp(value(13u) / 100.0, 0.0, 1.0);
    var rgb = c.rgb;
    switch u.stage {
        case 1u: {
            // odif: a slight lift with a touch of contrast.
            rgb += (strength / 0.8)
                * (vec3f(0.0100, 0.0105, 0.0121) * rgb
                    - vec3f(0.001439, 0.001239, 0.001188));
        }
        case 2u: {
            // 2stp: the green channel pulled down.
            rgb.g += strength * (-0.3447 * rgb.g + 0.019647);
        }
        case 3u: {
            // lmjo2: the green channel pushed up.
            rgb.g += strength * (0.0549 * rgb.g - 0.002886);
        }
        default: {}
    }
    return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), c.a);
}
