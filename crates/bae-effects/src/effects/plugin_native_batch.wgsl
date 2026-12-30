// High-frequency Sapphire & BCC native GPU effects (plugin_native.rs).
// All parameter indices below use the real AE `disk_id` from aex-plugins.json.
// `u.stage` selects the effect:
//   1  = S_Gamma
//   2  = S_HueSatBright
//   3  = S_Shake
//   4  = S_BlurDirectional
//   5  = S_WarpChroma
//   6  = BCC3Brightness-Contrast
//   7  = S_Flicker
//   8  = S_Rays
//   9  = S_TextureFlux
//   10 = S_TexturePlasma
//   11 = BCC3Rays

fn rgb_to_hsv(c: vec3f) -> vec3f {
    let k = vec4f(0.0, -1.0 / 3.0, 2.0 / 3.0, -1.0);
    let p = mix(vec4f(c.bg, k.wz), vec4f(c.gb, k.xy), step(c.b, c.g));
    let q = mix(vec4f(p.xyw, c.r), vec4f(c.r, p.yzx), step(p.x, c.r));
    let d = q.x - min(q.w, q.y);
    let e = 1.0e-10;
    return vec3f(abs(q.z + (q.w - q.y) / (6.0 * d + e)), d / (q.x + e), q.x);
}

fn hsv_to_rgb(c: vec3f) -> vec3f {
    let k = vec4f(1.0, 2.0 / 3.0, 1.0 / 3.0, 3.0);
    let p = abs(fract(c.xxx + k.xyz) * 6.0 - k.www);
    return c.z * mix(k.xxx, clamp(p - k.xxx, vec3f(0.0), vec3f(1.0)), c.y);
}

fn hash21(p: vec2f) -> f32 {
    var q = fract(p * vec2f(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn vnoise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u2 = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2f(1.0, 0.0));
    let c = hash21(i + vec2f(0.0, 1.0));
    let d = hash21(i + vec2f(1.0, 1.0));
    return mix(mix(a, b, u2.x), mix(c, d, u2.x), u2.y);
}

fn fbm(p: vec2f, octaves: i32) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var pos = p;
    let n = clamp(octaves, 1, 6);
    for (var i = 0; i < n; i++) {
        sum += amp * vnoise(pos);
        pos = pos * 2.03 + vec2f(17.1, 31.7);
        amp *= 0.5;
    }
    return sum;
}

fn combine_tex(base: vec4f, tex_rgb: vec3f, bg_bright: f32, mode: i32, copy_alpha: bool) -> vec4f {
    let a = select(1.0, base.a, copy_alpha);
    if copy_alpha && a <= 0.0001 {
        return output(vec3f(0.0), 0.0);
    }
    let bg = base.rgb * bg_bright;
    var rgb: vec3f;
    if mode <= 1 {
        // Texture Only
        rgb = tex_rgb;
    } else if mode == 2 {
        // Mult
        rgb = bg * tex_rgb;
    } else if mode == 3 {
        // Add
        rgb = bg + tex_rgb;
    } else if mode == 4 {
        // Screen
        rgb = bg + tex_rgb - bg * clamp(tex_rgb, vec3f(0.0), vec3f(1.0));
    } else if mode == 5 {
        // Difference
        rgb = abs(bg - tex_rgb);
    } else {
        // Overlay
        let lo = 2.0 * bg * tex_rgb;
        let hi = vec3f(1.0) - 2.0 * (vec3f(1.0) - bg) * (vec3f(1.0) - tex_rgb);
        rgb = mix(lo, hi, step(vec3f(0.5), bg));
    }
    return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), a);
}

fn evaluate(p: vec2f) -> vec4f {
    let layer_min = vec2f(f32(u.layer.x), f32(u.layer.y));
    let layer_size = max(vec2f(f32(u.layer.z - u.layer.x), f32(u.layer.w - u.layer.y)), vec2f(1.0));
    let center = layer_min + 0.5 * layer_size;
    switch u.stage {
        case 1u: {
            // S_Gamma: 50=Gamma, 51..53=RGB, 58=ScaleLights, 59..61=RGB, 62=OffsetDarks
            let c = src(p);
            let g_all = max(value(50u), 0.01);
            let g_rgb = vec3f(max(value(51u), 0.01), max(value(52u), 0.01), max(value(53u), 0.01)) * g_all;
            let s_all = value(58u);
            let s_rgb = vec3f(value(59u), value(60u), value(61u)) * s_all;
            let off = value(62u);
            let base = max(c.rgb, vec3f(0.0));
            let rgb = pow(base, vec3f(1.0) / g_rgb) * s_rgb + vec3f(off);
            return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), c.a);
        }
        case 2u: {
            // S_HueSatBright: 50=Hue, 52=Sat, 53=Bright, 55=OffsetDarks
            let c = src(p);
            var hsv = rgb_to_hsv(max(c.rgb, vec3f(0.0)));
            hsv.x = fract(hsv.x + value(50u));
            hsv.y = clamp(hsv.y * max(value(52u), 0.0), 0.0, 1.0);
            let rgb = hsv_to_rgb(hsv) * max(value(53u), 0.0) + vec3f(value(55u));
            return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), c.a);
        }
        case 3u: {
            // S_Shake: 50=Amp, 51=Freq, 52=Phase, 53=ZDist, 56=Seed
            let amp = value(50u);
            let freq = value(51u);
            let phase = value(52u);
            let z = max(value(53u), 0.05);
            let seed = value(56u);
            let t = u.time * freq * 6.2831853 + phase * 6.2831853 + seed * 13.37;
            let dx = (sin(t * 1.13) + 0.5 * sin(t * 2.71 + 1.7)) * amp * 40.0;
            let dy = (cos(t * 0.97 + 0.8) + 0.5 * cos(t * 2.33 + 2.3)) * amp * 40.0;
            let q = center + (p - center) * z + vec2f(dx, dy);
            let c = src(q);
            return output(c.rgb, c.a);
        }
        case 4u: {
            // S_BlurDirectional: 50=Amount, 51=Angle, 60=Brightness, 62=MixWithSource
            let amt = clamp(value(50u), 0.0, 400.0) * 0.5;
            let ang = radians(value(51u));
            let dir = vec2f(cos(ang), sin(ang)) * amt;
            var acc = vec4f(0.0);
            for (var i = -6; i <= 6; i++) {
                acc += src(p + dir * (f32(i) / 6.0));
            }
            let blurred = acc / 13.0;
            let orig = src(p);
            let mix_orig = clamp(value(62u), 0.0, 1.0);
            let bright = max(value(60u), 0.0);
            let res = mix(blurred * vec4f(vec3f(bright), 1.0), orig, mix_orig);
            return output(clamp(res.rgb, vec3f(0.0), vec3f(1.0)), res.a);
        }
        case 5u: {
            // S_WarpChroma: 52=FromZ, 56=ToZ, 100=WarpAmount, 60=Brightness
            let from_z = value(52u);
            let to_z = value(56u);
            let warp = value(100u);
            let bright = max(value(60u), 0.0);
            let d = p - center;
            let zr = mix(1.0, from_z, warp);
            let zg = mix(1.0, 0.5 * (from_z + to_z), warp);
            let zb = mix(1.0, to_z, warp);
            let cr = src(center + d * zr);
            let cg = src(center + d * zg);
            let cb = src(center + d * zb);
            let rgb = vec3f(cr.r, cg.g, cb.b) * bright;
            let a = max(cr.a, max(cg.a, cb.a));
            return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), a);
        }
        case 6u: {
            // BCC3Brightness-Contrast: 2=Brightness, 3=Contrast, 5=MixWithOriginal
            let c = src(p);
            let b = value(2u) / 100.0;
            let con = value(3u) / 100.0;
            let factor = (1.0 + con) / max(1.0 - con * 0.99, 0.01);
            var rgb = (c.rgb - vec3f(0.5)) * factor + vec3f(0.5) + vec3f(b);
            let mix_orig = clamp(value(5u) / 100.0, 0.0, 1.0);
            rgb = mix(clamp(rgb, vec3f(0.0), vec3f(1.0)), c.rgb, mix_orig);
            return output(rgb, c.a);
        }
        case 7u: {
            // S_Flicker: 50=Amp, 51=RandLuma, 53=RandFreq, 54=WaveAmp, 55=WaveFreq,
            //            59..61=RGB Amp, 62=Brightness, 63=Seed
            let c = src(p);
            let amp = value(50u);
            let rand_luma = value(51u);
            let rand_freq = value(53u);
            let wave_amp = value(54u);
            let wave_freq = value(55u);
            let bright = max(value(62u), 0.0);
            let seed = value(63u);
            let t = u.time;
            let r_noise = (hash21(vec2f(floor(t * max(rand_freq, 0.1)), seed)) - 0.5) * 2.0;
            let w_val = sin(t * wave_freq * 6.2831853) * wave_amp;
            let f_scale = max(0.0, bright * (1.0 + amp * (r_noise * rand_luma + w_val)));
            let rgb = c.rgb * vec3f(value(59u), value(60u), value(61u)) * f_scale;
            return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), c.a);
        }
        case 8u: {
            // S_Rays: 50=CenterXY, 51=Length, 52=Brightness, 53=Color, 56=Threshold, 68=SourceOpacity
            let orig = src(p);
            let ray_center = u.values[50u].xy * u.scale;
            let len = clamp(value(51u), -2.0, 1.0);
            let bright = max(value(52u), 0.0);
            let thr = clamp(value(56u), 0.0, 1.0);
            let src_op = clamp(value(68u), 0.0, 1.0);
            let ray_col = u.values[53u].rgb;
            let d = p - ray_center;
            var acc = vec3f(0.0);
            var acc_a = 0.0;
            let steps = 16;
            for (var i = 0; i < steps; i++) {
                let t = f32(i) / f32(steps - 1);
                let q = ray_center + d * (1.0 - len * t);
                let s = src(q);
                let lum = dot(s.rgb, vec3f(0.2126, 0.7152, 0.0722));
                let k = select(0.0, max(lum - thr, 0.0) / max(1.0 - thr, 0.001), lum > thr);
                let w = 1.0 - t * 0.75;
                acc += s.rgb * k * w;
                acc_a += s.a * k * w;
            }
            let rays = (acc / f32(steps)) * bright * ray_col;
            let base = orig.rgb * src_op;
            let rgb = base + rays;
            let a = clamp(max(orig.a * src_op, (acc_a / f32(steps)) * bright), 0.0, 1.0);
            return output(clamp(rgb, vec3f(0.0), vec3f(1.0)), a);
        }
        case 9u: {
            // S_TextureFlux: 50=Freq, 51=RelX, 52=Octaves, 53=Seed, 55=Bubble, 58=MorphSpeed,
            //                61=Brightness1, 62=Color1, 63=Color0, 64=Offset0, 66=BgBright,
            //                67=Combine, 69=OutputOpacity (2=CopyFromInput)
            let base = src(p);
            let freq = max(value(50u), 0.05);
            let rel_x = max(value(51u), 0.05);
            let oct = i32(round(value(52u)));
            let seed = value(53u);
            let bubble = value(55u);
            let morph_spd = value(58u);
            let bright1 = max(value(61u), 0.0);
            let col1 = u.values[62u].rgb;
            let col0 = u.values[63u].rgb;
            let off0 = value(64u);
            let bg_bright = max(value(66u), 0.0);
            let mode = i32(round(value(67u)));
            let copy_alpha = i32(round(value(69u))) == 2;
            let uv = (p - layer_min) / max(layer_size.x, layer_size.y) * freq * vec2f(rel_x, 1.0);
            let t = u.time * morph_spd + seed * 0.13;
            let warp = vec2f(fbm(uv + vec2f(t, 0.0), 3), fbm(uv + vec2f(0.0, t) + 5.2, 3));
            let n = fbm(uv + warp * bubble * 0.8 + vec2f(t * 0.5, -t * 0.3), oct);
            let tex = mix(col0, col1 * bright1, clamp(n + off0, 0.0, 1.0));
            return combine_tex(base, tex, bg_bright, mode, copy_alpha);
        }
        case 10u: {
            // S_TexturePlasma: 50=Freq, 51=RelX, 52=Octaves, 53=Seed, 56=Layers,
            //                  59=PhaseStart, 60=PhaseSpeed, 61=Brightness, 62=Color,
            //                  63=GlowBright, 64=GlowColor, 69=BgBright, 70=Combine, 72=OutputOpacity
            let base = src(p);
            let freq = max(value(50u), 0.05);
            let rel_x = max(value(51u), 0.05);
            let oct = i32(round(value(52u)));
            let seed = value(53u);
            let layers = max(value(56u), 0.5);
            let phase = value(59u) + u.time * value(60u);
            let bright = max(value(61u), 0.0);
            let col = u.values[62u].rgb;
            let glow_b = max(value(63u), 0.0);
            let glow_c = u.values[64u].rgb;
            let bg_bright = max(value(69u), 0.0);
            let mode = i32(round(value(70u)));
            let copy_alpha = i32(round(value(72u))) == 2;
            let uv = (p - layer_min) / max(layer_size.x, layer_size.y) * freq * 4.0 * vec2f(rel_x, 1.0);
            let n = fbm(uv + vec2f(seed * 0.17, phase * 0.5), oct);
            let ridge = abs(sin((n * layers + phase) * 3.14159265));
            let core = pow(clamp(1.0 - ridge, 0.0, 1.0), 4.0);
            let halo = pow(clamp(1.0 - ridge, 0.0, 1.0), 1.5);
            let tex = col * (core * bright) + glow_c * (halo * glow_b * 0.35);
            return combine_tex(base, tex, bg_bright, mode, copy_alpha);
        }
        default: {
            let c = src(p);
            return output(c.rgb, c.a);
        }
    }
}
