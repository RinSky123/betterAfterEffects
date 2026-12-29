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
use bae_render::effect::{MAGIC_BULLET_LOOKS_ID, SAPPHIRE_FILM_DAMAGE_ID, SAPPHIRE_SHARPEN_ID};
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

