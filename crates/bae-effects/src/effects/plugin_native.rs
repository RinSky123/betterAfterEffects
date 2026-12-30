//! BAE's own algorithms for three AE plug-ins the sample project leans on:
//! Sapphire's Sharpen (`S_Sharpen`) and Film Damage (`S_FilmDamage`), and
//! Magic Bullet's Looks (`MB LookSuite3`).
//!
//! They are replacements, not effects of their own: where the plug-ins are
//! installed, `bae-aex` asks each one to draw the plug-in's effect
//! ([`Effect::stand_in`]) and keeps the plug-in's parameter definitions and
//! values. Where a look is not one BAE knows how to draw, Looks falls back to
//! the plug-in frame by frame ([`Effect::resolve_alias`]).
//!
//! Sharpen is a blur-and-add: the input minus a blur of the input, added back
//! with Sapphire's controls. Film Damage draws dust, grain and vignette from
//! the plug-in's controls (its flicker is left out: the plug-in's own is not
//! the same random sequence, and is under 2 %). Looks draws the three tools
//! the sample project's looks use (`odif`, `2stp`, `lmjo2`) as the colour
//! transforms measured from the plug-in; any other tool is the plug-in's.

use std::sync::Arc;

use bae_model::{EffectDef, Value};
use bae_render::effect::{
    BCC_BRIGHTNESS_CONTRAST_ID, BCC_DROP_SHADOW_ID, BCC_GAUSSIAN_BLUR_ID, BCC_RAYS_ID,
    BCC_UNSHARP_MASK_ID, MAGIC_BULLET_LOOKS_ID, SAPPHIRE_BLUR_DIRECTIONAL_ID, SAPPHIRE_BLUR_ID,
    SAPPHIRE_DROP_SHADOW_ID, SAPPHIRE_FILM_DAMAGE_ID, SAPPHIRE_FLICKER_ID, SAPPHIRE_GAMMA_ID,
    SAPPHIRE_GLOW_ID, SAPPHIRE_HUE_SAT_BRIGHT_ID, SAPPHIRE_RAYS_ID, SAPPHIRE_SHAKE_ID,
    SAPPHIRE_SHARPEN_ID, SAPPHIRE_TEXTURE_FLUX_ID, SAPPHIRE_TEXTURE_PLASMA_ID,
    SAPPHIRE_WARP_CHROMA_ID,
};
use bae_render::{Effect, EffectParams, EncodeContext, GpuImage, IRect, RenderEffect, RenderError};

use crate::{
    EffectTarget, TargetEffect,
    blur::{self, Edge, Pixels, Shape},
    effects::sampled::Shader,
    params::Params,
};

/// The blur's ends: straight colours in, the input plus the detail out.
static UNSHARP: Pixels = Pixels {
    name: "bae.effects/unsharp",
    first: true,
    alone: false,
    wgsl: &[
        crate::wgsl!("spatial/pixel.wgsl"),
        crate::wgsl!("spatial/unsharp.wgsl"),
    ],
};

static FILM_DAMAGE: Shader = Shader {
    label: "bae.effects/sapphire-film-damage",
    source: &[
        crate::wgsl!("sampled.wgsl"),
        crate::wgsl!("film_damage.wgsl"),
    ],
};

static MAGIC_BULLET: Shader = Shader {
    label: "bae.effects/magic-bullet-looks",
    source: &[
        crate::wgsl!("sampled.wgsl"),
        crate::wgsl!("magic_bullet_looks.wgsl"),
    ],
};

static NATIVE_BATCH: Shader = Shader {
    label: "bae.effects/plugin-native-batch",
    source: &[
        crate::wgsl!("sampled.wgsl"),
        crate::wgsl!("plugin_native_batch.wgsl"),
    ],
};

static BCC_SHADOW: Pixels = Pixels {
    name: "bae.effects/bcc-drop-shadow",
    first: false,
    alone: true,
    wgsl: &[crate::wgsl!("bcc_drop_shadow.wgsl")],
};

static SAPPHIRE_GLOW_PIXELS: Pixels = Pixels {
    name: "bae.effects/sapphire-glow",
    first: true,
    alone: false,
    wgsl: &[crate::wgsl!("sapphire_glow.wgsl")],
};

/// A number of a parameter by its AE id, or `default`.
fn number(p: &EffectParams<'_>, id: u32, default: f64) -> f64 {
    match p.value(id) {
        Some(Value::Float(v)) => *v,
        Some(Value::Int(v)) => *v as f64,
        Some(Value::Bool(v)) => f64::from(u8::from(*v)),
        _ => default,
    }
}

fn def(id: &str, name: &str, category: &str) -> EffectDef {
    EffectDef {
        match_name: id.to_owned(),
        name: name.to_owned(),
        category: category.to_owned(),
        plugin: None,
        params: Vec::new(),
        thread_safe: true,
        gpu: true,
    }
}

/// The definition of a stand-in: BAE's name, the plug-in's controls (their ids
/// are what the shaders read).
fn stand_in_def(id: &str, name: &str, category: &str, plugin: &EffectDef) -> EffectDef {
    EffectDef {
        params: plugin.params.clone(),
        ..def(id, name, category)
    }
}

// ---------------------------------------------------------------------------
// Sapphire Sharpen
// ---------------------------------------------------------------------------

/// `S_Sharpen` as BAE draws it. The plug-in's controls: 50 amp, 51 width,
/// 100-104 luma/chroma/R/G/B, 105 edge threshold, 106 small detail size and
/// 107-110 detail scales.
#[derive(Clone)]
pub struct SapphireSharpen {
    def: Arc<EffectDef>,
}

impl Default for SapphireSharpen {
    fn default() -> Self {
        Self {
            def: Arc::new(def(SAPPHIRE_SHARPEN_ID, "Sapphire Sharpen", "Blur & Sharpen")),
        }
    }
}

impl SapphireSharpen {
    /// Sapphire's Width is about 2.2 times the blur radius that matches it.
    fn radius(p: &EffectParams<'_>) -> f64 {
        let width = number(p, 51, 26.875).clamp(0.1, 500.0);
        width * 0.45 * p.scale
    }

    /// Sharpen Amp 0.8 with the sample's detail scales matches a blur-and-add
    /// of about 0.68 at the radius above.
    fn amount(p: &EffectParams<'_>) -> f64 {
        let amp = number(p, 50, 0.8).clamp(0.0, 10.0);
        let luma = number(p, 100, 1.0);
        let chroma = number(p, 101, 1.0);
        (amp * 0.35 * (luma + chroma)).clamp(0.0, 10.0)
    }

    fn plan(input: IRect, edge: Edge, out: IRect, radius: f64) -> blur::Plan {
        let boxes = 0.7385 * radius;
        if boxes >= 1. {
            let sigma = blur::boxes_sigma(3, boxes);
            return blur::plan_averaged(Shape::Boxes, input, [sigma; 2], edge, out);
        }
        let end = 1. + 2. * radius;
        let bell = |d: f64| ((-2.3781 * (d / end).powi(2)).exp() - 0.09255).max(0.);
        blur::plan_gaussian(input, [end / 3.; 2], edge, out).with_taps(bell)
    }
}

impl Effect for SapphireSharpen {
    fn def(&self) -> &EffectDef {
        &self.def
    }

    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool {
        true
    }

    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "S_Sharpen").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(
                    SAPPHIRE_SHARPEN_ID,
                    "Sapphire Sharpen",
                    "Blur & Sharpen",
                    plugin,
                )),
            }) as Arc<dyn Effect>
        })
    }

    fn resolve_alias(
        &self,
        instance: &RenderEffect,
    ) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((
            Arc::new(self.clone()),
            RenderEffect {
                effect: SAPPHIRE_SHARPEN_ID.to_owned(),
                ..instance.clone()
            },
        ))
    }

    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        let radius = Self::radius(p);
        let plan = Self::plan(IRect::EMPTY, Edge::Transparent, output_roi, radius);
        output_roi.union(&plan.read)
    }

    fn render(
        &self,
        ctx: &mut EncodeContext<'_>,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        // The blur is planned in texels: run on those (as Spatial does).
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| {
            self.encode(target, p, input, roi)
        })
    }
}

impl TargetEffect for SapphireSharpen {
    fn encode(
        &self,
        target: &mut dyn EffectTarget,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        let amount = Self::amount(p);
        if amount <= 0. {
            return Ok(input.clone());
        }
        let radius = Self::radius(p);
        let plan = Self::plan(input.rect, Edge::Repeat, output_roi, radius);
        plan.stored(p.store()).encode_given(
            target,
            input,
            None,
            &UNSHARP,
            &[
                [amount as f32, 0., 0., 0.],
                [0.; 4],
                [f32::from(u8::from(p.float)), 0., 0., 0.],
            ],
        )
    }
}

// ---------------------------------------------------------------------------
// Sapphire Film Damage
// ---------------------------------------------------------------------------

/// `S_FilmDamage` as BAE draws it: grain, flicker, dust and vignette.
#[derive(Clone)]
pub struct SapphireFilmDamage {
    def: Arc<EffectDef>,
}

impl Default for SapphireFilmDamage {
    fn default() -> Self {
        Self {
            def: Arc::new(def(
                SAPPHIRE_FILM_DAMAGE_ID,
                "Sapphire Film Damage",
                "Stylize",
            )),
        }
    }
}

impl Effect for SapphireFilmDamage {
    fn def(&self) -> &EffectDef {
        &self.def
    }

    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool {
        true
    }

    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "S_FilmDamage").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(
                    SAPPHIRE_FILM_DAMAGE_ID,
                    "Sapphire Film Damage",
                    "Stylize",
                    plugin,
                )),
            }) as Arc<dyn Effect>
        })
    }

    fn resolve_alias(
        &self,
        instance: &RenderEffect,
    ) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((
            Arc::new(self.clone()),
            RenderEffect {
                effect: SAPPHIRE_FILM_DAMAGE_ID.to_owned(),
                ..instance.clone()
            },
        ))
    }

    fn render(
        &self,
        ctx: &mut EncodeContext<'_>,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        self.encode(ctx, p, input, output_roi)
    }
}

impl TargetEffect for SapphireFilmDamage {
    fn encode(
        &self,
        target: &mut dyn EffectTarget,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        let v = Params::new(&self.def, p);
        let none: [Option<&GpuImage>; 0] = [];
        FILM_DAMAGE.dispatch_last(target, v, output_roi, input, none, [0, 0])
    }
}

// ---------------------------------------------------------------------------
// Magic Bullet Looks
// ---------------------------------------------------------------------------

/// What BAE draws of a look; `None` for a look it does not know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LookTool {
    /// `odif`: a slight lift and contrast.
    Odif,
    /// `2stp`: the green channel pulled down.
    TwoStrip,
    /// `lmjo2`: the green channel pushed up.
    Lmjo,
}

impl LookTool {
    fn of(instance: &RenderEffect) -> Option<Self> {
        Self::of_value(instance.param(1))
    }

    fn of_value(value: Option<&Value>) -> Option<Self> {
        let Value::Bytes(data) = value? else {
            return None;
        };
        let start = data.windows(3).position(|w| w == b"tls")? + 3;
        let tools = &data[start..data.len().min(start + 1024)];
        let at = |name: &[u8]| tools.windows(name.len()).position(|w| w == name);
        if at(b"odif").is_some() {
            Some(Self::Odif)
        } else if at(b"2stp").is_some() {
            Some(Self::TwoStrip)
        } else if at(b"lmjo2").is_some() {
            Some(Self::Lmjo)
        } else {
            None
        }
    }

    fn code(self) -> f32 {
        match self {
            Self::Odif => 1.,
            Self::TwoStrip => 2.,
            Self::Lmjo => 3.,
        }
    }
}

/// `MB LookSuite3` as BAE draws the three looks above.
#[derive(Clone)]
pub struct MagicBulletLooks {
    def: Arc<EffectDef>,
}

impl Default for MagicBulletLooks {
    fn default() -> Self {
        Self {
            def: Arc::new(def(MAGIC_BULLET_LOOKS_ID, "Magic Bullet Looks", "Color Correction")),
        }
    }
}

impl Effect for MagicBulletLooks {
    fn def(&self) -> &EffectDef {
        &self.def
    }

    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool {
        true
    }

    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "MB LookSuite3").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(
                    MAGIC_BULLET_LOOKS_ID,
                    "Magic Bullet Looks",
                    "Color Correction",
                    plugin,
                )),
            }) as Arc<dyn Effect>
        })
    }

    fn resolve_alias(
        &self,
        instance: &RenderEffect,
    ) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        LookTool::of(instance)?;
        Some((
            Arc::new(self.clone()),
            RenderEffect {
                effect: MAGIC_BULLET_LOOKS_ID.to_owned(),
                ..instance.clone()
            },
        ))
    }

    fn render(
        &self,
        ctx: &mut EncodeContext<'_>,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        self.encode(ctx, p, input, output_roi)
    }
}

impl TargetEffect for MagicBulletLooks {
    fn encode(
        &self,
        target: &mut dyn EffectTarget,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        // The alias lost the blob? Then draw nothing rather than guess.
        let Some(tool) = LookTool::of_value(p.value(1)) else {
            return Ok(input.clone());
        };
        let v = Params::new(&self.def, p);
        let none: [Option<&GpuImage>; 0] = [];
        MAGIC_BULLET.dispatch_at(
            "main",
            target,
            v,
            output_roi,
            input,
            none,
            [tool.code() as u32, 0],
            |u, _| {
                u.u32(crate::effects::sampled::STORE, v.p.store() as u32);
            },
        )
    }
}

// ---------------------------------------------------------------------------
// BCC Drop Shadow
// ---------------------------------------------------------------------------

/// `BCC3Drop Shadow` as BAE draws it. The plug-in's disk_id controls:
/// 12 Source Opacity (0..100), 14 Avoid Clipping (bool), 3 Shadow Distance (px),
/// 4 Shadow Intensity (0..100), 6 Shadow Angle (degrees), 7 Shadow Color,
/// 5 Shadow Softness (px), 15 Blur Quality, 16 Gamma (default 1.0).
#[derive(Clone)]
pub struct BccDropShadow {
    def: Arc<EffectDef>,
}

impl Default for BccDropShadow {
    fn default() -> Self {
        Self {
            def: Arc::new(def(BCC_DROP_SHADOW_ID, "BCC Drop Shadow", "BCC Perspective")),
        }
    }
}

impl BccDropShadow {
    fn offset(p: &EffectParams<'_>) -> [i32; 2] {
        // AE/BCC angle: 0° = up, 90° = right, 135° = down-right.
        let angle = (number(p, 6, 135.0) - 90.0).to_radians();
        let distance = number(p, 3, 20.0).clamp(0.0, 4000.0) * p.scale;
        [
            (angle.cos() * distance).round() as i32,
            (angle.sin() * distance).round() as i32,
        ]
    }

    fn radius(p: &EffectParams<'_>) -> f64 {
        let softness = number(p, 5, 10.0).clamp(0.0, 3000.0) * p.scale;
        0.5 * softness
    }

    fn avoid_clipping(p: &EffectParams<'_>) -> bool {
        match p.value(14) {
            Some(Value::Bool(v)) => *v,
            Some(Value::Float(v)) => *v != 0.0,
            Some(Value::Int(v)) => *v != 0,
            _ => true,
        }
    }

    fn color(p: &EffectParams<'_>) -> [f32; 3] {
        match p.value(7) {
            Some(Value::Color(c)) => [c[0] as f32, c[1] as f32, c[2] as f32],
            _ => [0.0, 0.0, 0.0],
        }
    }

    fn pad(p: &EffectParams<'_>) -> [i32; 2] {
        let [dx, dy] = Self::offset(p);
        let r = (Self::radius(p) * 2.0).ceil() as i32;
        [(dx.abs() + r).min(128), (dy.abs() + r).min(128)]
    }
}

impl Effect for BccDropShadow {
    fn def(&self) -> &EffectDef {
        &self.def
    }

    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool {
        true
    }

    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "BCC3Drop Shadow").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(
                    BCC_DROP_SHADOW_ID,
                    "BCC Drop Shadow",
                    "BCC Perspective",
                    plugin,
                )),
            }) as Arc<dyn Effect>
        })
    }

    fn resolve_alias(
        &self,
        instance: &RenderEffect,
    ) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((
            Arc::new(self.clone()),
            RenderEffect {
                effect: BCC_DROP_SHADOW_ID.to_owned(),
                ..instance.clone()
            },
        ))
    }

    fn output_bounds(&self, p: &EffectParams<'_>, input_roi: IRect) -> IRect {
        if input_roi.is_empty() || !Self::avoid_clipping(p) {
            return input_roi;
        }
        let [px, py] = Self::pad(p);
        IRect::new(
            input_roi.x0 - px,
            input_roi.y0 - py,
            input_roi.x1 + px,
            input_roi.y1 + py,
        )
    }

    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        if output_roi.is_empty() {
            return output_roi;
        }
        let [px, py] = Self::pad(p);
        IRect::new(
            output_roi.x0 - px,
            output_roi.y0 - py,
            output_roi.x1 + px,
            output_roi.y1 + py,
        )
    }

    fn render(
        &self,
        ctx: &mut EncodeContext<'_>,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| {
            self.encode(target, p, input, roi)
        })
    }
}

impl TargetEffect for BccDropShadow {
    fn encode(
        &self,
        target: &mut dyn EffectTarget,
        p: &EffectParams<'_>,
        input: &GpuImage,
        output_roi: IRect,
    ) -> Result<GpuImage, RenderError> {
        let [dx, dy] = Self::offset(p);
        let intensity = (number(p, 4, 60.0) / 100.0).clamp(0.0, 1.0) as f32;
        let source_opacity = (number(p, 12, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let gamma = number(p, 16, 1.0).clamp(0.01, 10.0) as f32;
        let [r, g, b] = Self::color(p);
        let region = IRect::new(
            output_roi.x0 - dx,
            output_roi.y0 - dy,
            output_roi.x1 - dx,
            output_roi.y1 - dy,
        );
        let mut image = blur::plan_box(
            input.rect,
            [Self::radius(p); 2],
            3,
            Edge::Transparent,
            region,
        )
        .stored(p.store())
        .encode_between(
            target,
            input,
            &BCC_SHADOW,
            &[
                [dx as f32, dy as f32, intensity, source_opacity],
                [r, g, b, gamma],
            ],
        )?;
        image.rect = output_roi;
        Ok(image)
    }
}

// ---------------------------------------------------------------------------
// BCC Gaussian Blur (BCC3Gaussian Blur)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct BccGaussianBlur {
    def: Arc<EffectDef>,
}

impl Default for BccGaussianBlur {
    fn default() -> Self {
        Self {
            def: Arc::new(def(BCC_GAUSSIAN_BLUR_ID, "BCC Gaussian Blur", "BCC Blur")),
        }
    }
}

impl BccGaussianBlur {
    fn sigma(p: &EffectParams<'_>) -> [f64; 2] {
        let lock = match p.value(2) {
            Some(Value::Bool(v)) => *v,
            Some(Value::Float(v)) => *v != 0.0,
            Some(Value::Int(v)) => *v != 0,
            _ => true,
        };
        let h = number(p, 3, 2.0).clamp(0.0, 2000.0) * p.scale;
        let v = if lock { h } else { number(p, 4, 2.0).clamp(0.0, 2000.0) * p.scale };
        [h * 0.5, v * 0.5]
    }

    fn edge(p: &EffectParams<'_>) -> Edge {
        let mirror = match p.value(8650807) {
            Some(Value::Bool(v)) => *v,
            Some(Value::Float(v)) => *v != 0.0,
            Some(Value::Int(v)) => *v != 0,
            _ => true,
        };
        if mirror { Edge::Repeat } else { Edge::Transparent }
    }
}

impl Effect for BccGaussianBlur {
    fn def(&self) -> &EffectDef { &self.def }
    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool { true }
    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "BCC3Gaussian Blur").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(BCC_GAUSSIAN_BLUR_ID, "BCC Gaussian Blur", "BCC Blur", plugin)),
            }) as Arc<dyn Effect>
        })
    }
    fn resolve_alias(&self, instance: &RenderEffect) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((Arc::new(self.clone()), RenderEffect { effect: BCC_GAUSSIAN_BLUR_ID.to_owned(), ..instance.clone() }))
    }
    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        let plan = blur::plan_gaussian(IRect::EMPTY, Self::sigma(p), Self::edge(p), output_roi);
        output_roi.union(&plan.read)
    }
    fn render(&self, ctx: &mut EncodeContext<'_>, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| self.encode(target, p, input, roi))
    }
}

impl TargetEffect for BccGaussianBlur {
    fn encode(&self, target: &mut dyn EffectTarget, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        let sigma = Self::sigma(p);
        if sigma[0] <= 0.01 && sigma[1] <= 0.01 {
            return Ok(input.clone());
        }
        blur::plan_gaussian(input.rect, sigma, Self::edge(p), output_roi)
            .stored(p.store())
            .encode(target, input)
    }
}

// ---------------------------------------------------------------------------
// BCC Unsharp Mask (BCC3Unsharp Mask)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct BccUnsharpMask {
    def: Arc<EffectDef>,
}

impl Default for BccUnsharpMask {
    fn default() -> Self {
        Self {
            def: Arc::new(def(BCC_UNSHARP_MASK_ID, "BCC Unsharp Mask", "BCC Blur")),
        }
    }
}

impl BccUnsharpMask {
    fn radius(p: &EffectParams<'_>) -> f64 {
        number(p, 2, 1.0).clamp(0.1, 500.0) * p.scale
    }
    fn amount(p: &EffectParams<'_>) -> f64 {
        (number(p, 3, 50.0) / 100.0).clamp(0.0, 10.0)
    }
    fn plan(input: IRect, edge: Edge, out: IRect, radius: f64) -> blur::Plan {
        blur::plan_gaussian(input, [radius.max(0.1); 2], edge, out)
    }
}

impl Effect for BccUnsharpMask {
    fn def(&self) -> &EffectDef { &self.def }
    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool { true }
    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "BCC3Unsharp Mask").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(BCC_UNSHARP_MASK_ID, "BCC Unsharp Mask", "BCC Blur", plugin)),
            }) as Arc<dyn Effect>
        })
    }
    fn resolve_alias(&self, instance: &RenderEffect) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((Arc::new(self.clone()), RenderEffect { effect: BCC_UNSHARP_MASK_ID.to_owned(), ..instance.clone() }))
    }
    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        let plan = Self::plan(IRect::EMPTY, Edge::Transparent, output_roi, Self::radius(p));
        output_roi.union(&plan.read)
    }
    fn render(&self, ctx: &mut EncodeContext<'_>, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| self.encode(target, p, input, roi))
    }
}

impl TargetEffect for BccUnsharpMask {
    fn encode(&self, target: &mut dyn EffectTarget, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        let amount = Self::amount(p);
        if amount <= 0.0 {
            return Ok(input.clone());
        }
        let thr = (number(p, 4, 0.0) / 255.0).clamp(0.0, 1.0) as f32;
        Self::plan(input.rect, Edge::Repeat, output_roi, Self::radius(p))
            .stored(p.store())
            .encode_given(target, input, None, &UNSHARP, &[[amount as f32, thr, 0.0, 0.0], [0.0; 4]])
    }
}

// ---------------------------------------------------------------------------
// Sapphire Glow (S_Glow)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SapphireGlow {
    def: Arc<EffectDef>,
}

impl Default for SapphireGlow {
    fn default() -> Self {
        Self {
            def: Arc::new(def(SAPPHIRE_GLOW_ID, "Sapphire Glow", "Sapphire Lighting")),
        }
    }
}

impl SapphireGlow {
    fn sigma(p: &EffectParams<'_>) -> [f64; 2] {
        let w = number(p, 54, 96.0).clamp(0.0, 2000.0) * 0.25 * p.scale;
        let rx = number(p, 55, 1.0).clamp(0.0, 10.0);
        let ry = number(p, 56, 1.0).clamp(0.0, 10.0);
        [w * rx, w * ry]
    }
}

impl Effect for SapphireGlow {
    fn def(&self) -> &EffectDef { &self.def }
    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool { true }
    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "S_Glow").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(SAPPHIRE_GLOW_ID, "Sapphire Glow", "Sapphire Lighting", plugin)),
            }) as Arc<dyn Effect>
        })
    }
    fn resolve_alias(&self, instance: &RenderEffect) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((Arc::new(self.clone()), RenderEffect { effect: SAPPHIRE_GLOW_ID.to_owned(), ..instance.clone() }))
    }
    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        let plan = blur::plan_gaussian(IRect::EMPTY, Self::sigma(p), Edge::Transparent, output_roi);
        output_roi.union(&plan.read)
    }
    fn render(&self, ctx: &mut EncodeContext<'_>, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| self.encode(target, p, input, roi))
    }
}

impl TargetEffect for SapphireGlow {
    fn encode(&self, target: &mut dyn EffectTarget, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        let brightness = number(p, 50, 2.0).clamp(0.0, 20.0) as f32;
        let sigma = Self::sigma(p);
        if brightness <= 0.0 || (sigma[0] <= 0.01 && sigma[1] <= 0.01) {
            return Ok(input.clone());
        }
        let thr = number(p, 52, 0.5).clamp(0.0, 1.0) as f32;
        let combine = number(p, 101, 3.0) as f32;
        let src_op = number(p, 65, 1.0).clamp(0.0, 1.0) as f32;
        let [r, g, b] = match p.value(51) {
            Some(Value::Color(c)) => [c[0] as f32, c[1] as f32, c[2] as f32],
            _ => [1.0, 1.0, 1.0],
        };
        blur::plan_gaussian(input.rect, sigma, Edge::Transparent, output_roi)
            .stored(p.store())
            .encode_between(
                target,
                input,
                &SAPPHIRE_GLOW_PIXELS,
                &[[thr, brightness, src_op, combine], [r, g, b, 0.0]],
            )
    }
}

// ---------------------------------------------------------------------------
// Sapphire Blur (S_Blur)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SapphireBlur {
    def: Arc<EffectDef>,
}

impl Default for SapphireBlur {
    fn default() -> Self {
        Self {
            def: Arc::new(def(SAPPHIRE_BLUR_ID, "Sapphire Blur", "Sapphire Blur+Sharpen")),
        }
    }
}

impl SapphireBlur {
    fn sigma(p: &EffectParams<'_>) -> [f64; 2] {
        let amt = number(p, 50, 96.0).clamp(0.0, 2000.0) * 0.25 * p.scale;
        let rx = number(p, 51, 1.0).clamp(0.0, 10.0);
        let ry = number(p, 52, 1.0).clamp(0.0, 10.0);
        [amt * rx, amt * ry]
    }
}

impl Effect for SapphireBlur {
    fn def(&self) -> &EffectDef { &self.def }
    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool { true }
    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "S_Blur").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(SAPPHIRE_BLUR_ID, "Sapphire Blur", "Sapphire Blur+Sharpen", plugin)),
            }) as Arc<dyn Effect>
        })
    }
    fn resolve_alias(&self, instance: &RenderEffect) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((Arc::new(self.clone()), RenderEffect { effect: SAPPHIRE_BLUR_ID.to_owned(), ..instance.clone() }))
    }
    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        let plan = blur::plan_gaussian(IRect::EMPTY, Self::sigma(p), Edge::Repeat, output_roi);
        output_roi.union(&plan.read)
    }
    fn render(&self, ctx: &mut EncodeContext<'_>, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| self.encode(target, p, input, roi))
    }
}

impl TargetEffect for SapphireBlur {
    fn encode(&self, target: &mut dyn EffectTarget, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        let sigma = Self::sigma(p);
        if sigma[0] <= 0.01 && sigma[1] <= 0.01 {
            return Ok(input.clone());
        }
        blur::plan_gaussian(input.rect, sigma, Edge::Repeat, output_roi)
            .stored(p.store())
            .encode(target, input)
    }
}

// ---------------------------------------------------------------------------
// Sapphire Drop Shadow (S_DropShadow)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SapphireDropShadow {
    def: Arc<EffectDef>,
}

impl Default for SapphireDropShadow {
    fn default() -> Self {
        Self {
            def: Arc::new(def(SAPPHIRE_DROP_SHADOW_ID, "Sapphire Drop Shadow", "Sapphire Lighting")),
        }
    }
}

impl SapphireDropShadow {
    fn offset(p: &EffectParams<'_>) -> [i32; 2] {
        let dx = (number(p, 53, 40.32) * p.scale).round() as i32;
        let dy = (number(p, 54, 40.32) * p.scale).round() as i32;
        [dx, dy]
    }
    fn radius(p: &EffectParams<'_>) -> f64 {
        number(p, 52, 24.0).clamp(0.0, 2000.0) * 0.35 * p.scale
    }
    fn pad(p: &EffectParams<'_>) -> [i32; 2] {
        let [dx, dy] = Self::offset(p);
        let r = (Self::radius(p) * 3.0).ceil() as i32;
        [dx.abs() + r, dy.abs() + r]
    }
}

impl Effect for SapphireDropShadow {
    fn def(&self) -> &EffectDef { &self.def }
    fn filters_transformed_vectors(&self, _instance: &RenderEffect) -> bool { true }
    fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
        (plugin.match_name == "S_DropShadow").then(|| {
            Arc::new(Self {
                def: Arc::new(stand_in_def(SAPPHIRE_DROP_SHADOW_ID, "Sapphire Drop Shadow", "Sapphire Lighting", plugin)),
            }) as Arc<dyn Effect>
        })
    }
    fn resolve_alias(&self, instance: &RenderEffect) -> Option<(Arc<dyn Effect>, RenderEffect)> {
        Some((Arc::new(self.clone()), RenderEffect { effect: SAPPHIRE_DROP_SHADOW_ID.to_owned(), ..instance.clone() }))
    }
    fn output_bounds(&self, p: &EffectParams<'_>, input_roi: IRect) -> IRect {
        if input_roi.is_empty() { return input_roi; }
        let [px, py] = Self::pad(p);
        IRect::new(input_roi.x0 - px, input_roi.y0 - py, input_roi.x1 + px, input_roi.y1 + py)
    }
    fn input_roi(&self, p: &EffectParams<'_>, output_roi: IRect) -> IRect {
        if output_roi.is_empty() { return output_roi; }
        let [px, py] = Self::pad(p);
        IRect::new(output_roi.x0 - px, output_roi.y0 - py, output_roi.x1 + px, output_roi.y1 + py)
    }
    fn render(&self, ctx: &mut EncodeContext<'_>, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        crate::target::in_texel_space(ctx, p, input, output_roi, |target, input, roi| self.encode(target, p, input, roi))
    }
}

impl TargetEffect for SapphireDropShadow {
    fn encode(&self, target: &mut dyn EffectTarget, p: &EffectParams<'_>, input: &GpuImage, output_roi: IRect) -> Result<GpuImage, RenderError> {
        let [dx, dy] = Self::offset(p);
        let intensity = number(p, 51, 1.0).clamp(0.0, 1.0) as f32;
        let fg_op = number(p, 55, 1.0).clamp(0.0, 1.0) as f32;
        let [r, g, b] = match p.value(50) {
            Some(Value::Color(c)) => [c[0] as f32, c[1] as f32, c[2] as f32],
            _ => [0.0, 0.0, 0.0],
        };
        let region = IRect::new(output_roi.x0 - dx, output_roi.y0 - dy, output_roi.x1 - dx, output_roi.y1 - dy);
        let mut image = blur::plan_box(input.rect, [Self::radius(p); 2], 3, Edge::Transparent, region)
            .stored(p.store())
            .encode_between(target, input, &BCC_SHADOW, &[[dx as f32, dy as f32, intensity, fg_op], [r, g, b, 1.0]])?;
        image.rect = output_roi;
        Ok(image)
    }
}

// ---------------------------------------------------------------------------
// High-frequency Sapphire & BCC single-pass GPU batch
// ---------------------------------------------------------------------------

macro_rules! native_batch_effect {
    ($struct_name:ident,$fn_name:ident, $id:expr,$display:expr, $cat:expr,$match_name:expr, $stage:expr) => {
        #[doc = $display]
        #[derive(Clone)]
        pub struct $struct_name {
            def: Arc<EffectDef>,
        }

        impl Default for$struct_name {
            fn default() -> Self {
                Self {
                    def: Arc::new(def($id,$display, $cat)),
                }
            }
        }

        impl Effect for$struct_name {
            fn def(&self) -> &EffectDef {
                &self.def
            }
            fn stand_in(&self, plugin: &EffectDef) -> Option<Arc<dyn Effect>> {
                (plugin.match_name == $match_name).then(|| {
                    Arc::new(Self {
                        def: Arc::new(stand_in_def($id, $display,$cat, plugin)),
                    }) as Arc<dyn Effect>
                })
            }
            fn resolve_alias(
                &self,
                instance: &RenderEffect,
            ) -> Option<(Arc<dyn Effect>, RenderEffect)> {
                Some((
                    Arc::new(self.clone()),
                    RenderEffect {
                        effect: $id.to_owned(),
                        ..instance.clone()
                    },
                ))
            }
            fn render(
                &self,
                ctx: &mut EncodeContext<'_>,
                p: &EffectParams<'_>,
                input: &GpuImage,
                output_roi: IRect,
            ) -> Result<GpuImage, RenderError> {
                self.encode(ctx, p, input, output_roi)
            }
        }

        impl TargetEffect for$struct_name {
            fn encode(
                &self,
                target: &mut dyn EffectTarget,
                p: &EffectParams<'_>,
                input: &GpuImage,
                output_roi: IRect,
            ) -> Result<GpuImage, RenderError> {
                let v = Params::new(&self.def, p);
                let none: [Option<&GpuImage>; 0] = [];
                NATIVE_BATCH.dispatch_at(
                    "main",
                    target,
                    v,
                    output_roi,
                    input,
                    none,
                    [$stage, 0],
                    |u, _| {
                        u.u32(crate::effects::sampled::STORE, v.p.store() as u32);
                    },
                )
            }
        }

        #[doc = $display]
        pub fn $fn_name() -> Arc<dyn Effect> {
            Arc::new($struct_name::default())
        }
    };
}

native_batch_effect!(
    SapphireGamma,
    sapphire_gamma,
    SAPPHIRE_GAMMA_ID,
    "Sapphire Gamma",
    "Sapphire Adjust",
    "S_Gamma",
    1u32
);
native_batch_effect!(
    SapphireHueSatBright,
    sapphire_hue_sat_bright,
    SAPPHIRE_HUE_SAT_BRIGHT_ID,
    "Sapphire HueSatBright",
    "Sapphire Adjust",
    "S_HueSatBright",
    2u32
);
native_batch_effect!(
    SapphireShake,
    sapphire_shake,
    SAPPHIRE_SHAKE_ID,
    "Sapphire Shake",
    "Sapphire Distort",
    "S_Shake",
    3u32
);
native_batch_effect!(
    SapphireBlurDirectional,
    sapphire_blur_directional,
    SAPPHIRE_BLUR_DIRECTIONAL_ID,
    "Sapphire BlurDirectional",
    "Sapphire Blur+Sharpen",
    "S_BlurDirectional",
    4u32
);
native_batch_effect!(
    SapphireWarpChroma,
    sapphire_warp_chroma,
    SAPPHIRE_WARP_CHROMA_ID,
    "Sapphire WarpChroma",
    "Sapphire Distort",
    "S_WarpChroma",
    5u32
);
native_batch_effect!(
    BccBrightnessContrast,
    bcc_brightness_contrast,
    BCC_BRIGHTNESS_CONTRAST_ID,
    "BCC Brightness-Contrast",
    "BCC Color & Tone",
    "BCC3Brightness-Contrast",
    6u32
);
native_batch_effect!(
    SapphireFlicker,
    sapphire_flicker,
    SAPPHIRE_FLICKER_ID,
    "Sapphire Flicker",
    "Sapphire Time",
    "S_Flicker",
    7u32
);
native_batch_effect!(
    SapphireRays,
    sapphire_rays,
    SAPPHIRE_RAYS_ID,
    "Sapphire Rays",
    "Sapphire Lighting",
    "S_Rays",
    8u32
);
native_batch_effect!(
    SapphireTextureFlux,
    sapphire_texture_flux,
    SAPPHIRE_TEXTURE_FLUX_ID,
    "Sapphire TextureFlux",
    "Sapphire Render",
    "S_TextureFlux",
    9u32
);
native_batch_effect!(
    SapphireTexturePlasma,
    sapphire_texture_plasma,
    SAPPHIRE_TEXTURE_PLASMA_ID,
    "Sapphire TexturePlasma",
    "Sapphire Render",
    "S_TexturePlasma",
    10u32
);
native_batch_effect!(
    BccRays,
    bcc_rays,
    BCC_RAYS_ID,
    "BCC Rays",
    "BCC Lights",
    "BCC3Rays",
    11u32
);

// ---------------------------------------------------------------------------
// Registration helpers
// ---------------------------------------------------------------------------

/// The stand-in for Sapphire's Sharpen.
pub fn sapphire_sharpen() -> Arc<dyn Effect> {
    Arc::new(SapphireSharpen::default())
}

/// The stand-in for Sapphire's Film Damage.
pub fn sapphire_film_damage() -> Arc<dyn Effect> {
    Arc::new(SapphireFilmDamage::default())
}

/// The stand-in for Magic Bullet's Looks.
pub fn magic_bullet_looks() -> Arc<dyn Effect> {
    Arc::new(MagicBulletLooks::default())
}

/// The stand-in for Boris Continuum's Drop Shadow.
pub fn bcc_drop_shadow() -> Arc<dyn Effect> {
    Arc::new(BccDropShadow::default())
}

/// The stand-in for Boris Continuum's Gaussian Blur.
pub fn bcc_gaussian_blur() -> Arc<dyn Effect> {
    Arc::new(BccGaussianBlur::default())
}

/// The stand-in for Boris Continuum's Unsharp Mask.
pub fn bcc_unsharp_mask() -> Arc<dyn Effect> {
    Arc::new(BccUnsharpMask::default())
}

/// The stand-in for Sapphire's Glow.
pub fn sapphire_glow() -> Arc<dyn Effect> {
    Arc::new(SapphireGlow::default())
}

/// The stand-in for Sapphire's Blur.
pub fn sapphire_blur() -> Arc<dyn Effect> {
    Arc::new(SapphireBlur::default())
}

/// The stand-in for Sapphire's Drop Shadow.
pub fn sapphire_drop_shadow() -> Arc<dyn Effect> {
    Arc::new(SapphireDropShadow::default())
}

