use std::sync::{Arc, Mutex};

use sauce_compositor_config::{CornerRadius, CustomShaderEffect};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Logical, Point, Rectangle, Scale};
use smithay::wayland::alpha_modifier::AlphaModifierSurfaceCachedState;
use smithay::wayland::compositor::{with_states, SurfaceData};
use wayland_server::protocol::wl_surface::WlSurface;

use crate::handlers::background_effect::get_cached_blur_region_with_capsules;
use crate::niri_render_elements;
use crate::render_helpers::blur::BlurOptions;
use crate::render_helpers::damage::ExtraDamage;
use crate::render_helpers::framebuffer_effect::{FramebufferEffect, FramebufferEffectElement};
use crate::render_helpers::xray::{XrayElement, XrayPos};
use crate::render_helpers::RenderCtx;
use crate::utils::region::{GlassCapsule, TransformedRegion};
use crate::utils::surface_geo;

#[derive(Debug)]
pub struct BackgroundEffect {
    nonxray: FramebufferEffect,
    /// Damage when options change.
    damage: ExtraDamage,
    /// Corner radius for clipping.
    ///
    /// Stored here in addition to `RenderParams` to damage when it changes.
    // FIXME: would be good to remove this duplication of radius.
    corner_radius: CornerRadius,
    blur_config: sauce_compositor_config::Blur,
    options: Options,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Options {
    pub blur: bool,
    pub xray: bool,
    pub noise: Option<f64>,
    pub saturation: Option<f64>,
    pub custom_shader: Option<CustomShaderEffect>,
}

impl Options {
    fn is_visible(&self) -> bool {
        self.xray
            || self.blur
            || self.custom_shader.is_some()
            || self.noise.is_some_and(|x| x > 0.)
            || self.saturation.is_some_and(|x| x != 1.)
    }
}

/// Render-time parameters.
#[derive(Debug)]
pub struct RenderParams {
    /// Geometry of the background effect.
    pub geometry: Rectangle<f64, Logical>,
    /// Effect subregion, will be clipped to `geometry`.
    ///
    /// `subregion.iter()` should return `geometry`-relative rectangles.
    pub subregion: Option<TransformedRegion>,
    /// Geometry and radius for clipping in the same coordinate space as `geometry`.
    pub clip: Option<(Rectangle<f64, Logical>, CornerRadius)>,
    /// Scale to use for rounding to physical pixels.
    pub scale: f64,
    /// Opacity multiplier in [0, 1] (used for smooth popup/window open & close transitions).
    pub alpha: f32,
    /// Monotonic time in seconds for animated custom shaders.
    pub time: f32,
}

impl RenderParams {
    fn fit_clip_radius(&mut self) {
        if let Some((geo, radius)) = &mut self.clip {
            // HACK: increase radius to avoid slight bleed on rounded corners.
            *radius = radius.expanded_by(1.);

            *radius = radius.fit_to(geo.size.w as f32, geo.size.h as f32);
        }
    }
}

niri_render_elements! {
    BackgroundEffectElement => {
        FramebufferEffect = FramebufferEffectElement,
        Xray = XrayElement,
        ExtraDamage = ExtraDamage,
    }
}

impl BackgroundEffect {
    pub fn new() -> Self {
        Self {
            nonxray: FramebufferEffect::new(),
            damage: ExtraDamage::new(),
            corner_radius: CornerRadius::default(),
            blur_config: sauce_compositor_config::Blur::default(),
            options: Options::default(),
        }
    }

    /// Damage the background effect, for example when a blur subregion changes.
    pub fn damage(&mut self) {
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn update_config(&mut self, config: sauce_compositor_config::Blur) {
        if self.blur_config == config {
            return;
        }

        self.blur_config = config;
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn update_render_elements(
        &mut self,
        corner_radius: CornerRadius,
        effect: &sauce_compositor_config::BackgroundEffect,
        has_blur_region: bool,
    ) {
        // If the surface explicitly requests a blur region, default blur to true.
        let blur = if has_blur_region {
            effect.blur != Some(false)
        } else {
            effect.blur == Some(true)
        };

        let custom_shader = effect
            .shader
            .as_ref()
            .filter(|_| has_blur_region || effect.blur != Some(false))
            .cloned();

        let mut options = Options {
            blur,
            xray: effect.xray == Some(true),
            noise: effect.noise,
            saturation: effect.saturation,
            custom_shader,
        };

        // If we have some background effect but xray wasn't explicitly set, default it to true
        // since it's cheaper — EXCEPT for custom backdrop shaders, which require live framebuffer
        // capture.
        if options.is_visible() && effect.xray.is_none() && options.custom_shader.is_none() {
            options.xray = true;
        }

        if self.options == options && self.corner_radius == corner_radius {
            return;
        }

        self.options = options;
        self.corner_radius = corner_radius;
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn is_visible(&self) -> bool {
        self.options.is_visible()
    }

    pub fn render(
        &self,
        ctx: RenderCtx<GlesRenderer>,
        ns: Option<usize>,
        mut params: RenderParams,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(BackgroundEffectElement),
    ) {
        if !self.is_visible() {
            return;
        }

        if let Some(clip) = &mut params.clip {
            clip.1 = self.corner_radius;
        }
        params.fit_clip_radius();

        let damage = self.damage.render(params.geometry);

        // Use noise/saturation from options, falling back to blur defaults if blurred, and
        // to no effect if not blurred.
        let blur = self.options.blur && !self.blur_config.off;
        let blur_options = blur.then_some(BlurOptions::from(self.blur_config));
        let noise = if blur { self.blur_config.noise } else { 0. };
        let noise = self.options.noise.unwrap_or(noise) as f32;
        let saturation = if blur {
            self.blur_config.saturation
        } else {
            1.
        };
        let saturation = self.options.saturation.unwrap_or(saturation) as f32;

        if self.options.xray && self.options.custom_shader.is_none() {
            let Some(xray) = ctx.xray else {
                return;
            };

            push(damage.into());
            xray.render(
                ctx,
                params,
                xray_pos,
                blur,
                noise,
                saturation,
                &mut |elem| push(elem.into()),
            );
        } else {
            // Render non-xray effect (standard blur or custom backdrop shader).
            let elem = self.nonxray.render(
                ns,
                params,
                blur_options,
                noise,
                saturation,
                self.options.custom_shader.clone(),
            );
            push(elem.into());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_params_for_tile(
    geometry: Rectangle<f64, Logical>,
    scale: f64,
    clip_to_geometry: bool,
    block_out: bool,
    blur_region: Option<Arc<Vec<Rectangle<i32, Logical>>>>,
    blur_capsules: Option<Arc<Vec<GlassCapsule>>>,
    surface_geo: Rectangle<f64, Logical>,
    surface_anim_scale: Scale<f64>,
    alpha: f32,
    time: f32,
) -> Option<RenderParams> {
    // Effects not requested by the surface itself are drawn to match the geometry.
    let mut clip = true;

    let mut effect_geometry = geometry;
    let mut subregion = None;
    if let Some(rects) = blur_region {
        if rects.is_empty() {
            // Surface has a set, but empty blur region.
            return None;
        } else {
            // If the surface itself requests the effects, apply different defaults.
            clip = clip_to_geometry;

            // Use geometry-shaped blur for blocked-out windows to avoid unintentionally
            // leaking any surface shapes. We render those windows as geometry-shaped solid
            // rectangles anyway.
            if block_out {
                clip = true;
            } else {
                let mut surface_geo = surface_geo.upscale(surface_anim_scale);
                surface_geo.loc += geometry.loc;

                subregion = Some(TransformedRegion {
                    rects,
                    capsules: blur_capsules,
                    scale: surface_anim_scale,
                    offset: surface_geo.loc,
                });

                surface_geo = surface_geo
                    .to_physical_precise_round(scale)
                    .to_logical(scale);
                effect_geometry = surface_geo;
            }
        }
    }

    // This corner radius is reset to self.corner_radius in render().
    let clip = clip.then_some((geometry, CornerRadius::default()));

    Some(RenderParams {
        geometry: effect_geometry,
        subregion,
        clip,
        scale,
        alpha,
        time,
    })
}

/// Per-surface background effect stored in its data map.
struct SurfaceBackgroundEffect(Mutex<BackgroundEffect>);

impl SurfaceBackgroundEffect {
    fn get(states: &SurfaceData) -> &Self {
        states
            .data_map
            .get_or_insert(|| SurfaceBackgroundEffect(Mutex::new(BackgroundEffect::new())))
    }
}

pub fn damage_surface(states: &SurfaceData) {
    if let Some(effect) = states.data_map.get::<SurfaceBackgroundEffect>() {
        effect.0.lock().unwrap().damage();
    }
}

/// Snapshot of a surface's blur region + capsules + surface geometry, used so closing popups
/// can keep rendering live animated backdrop effects (blur / glass / custom shaders) while
/// fading out after their `WlSurface` has unmapped.
#[derive(Debug)]
pub struct BackdropSnapshot {
    pub blur_region: Option<Arc<Vec<Rectangle<i32, Logical>>>>,
    pub blur_capsules: Option<Arc<Vec<GlassCapsule>>>,
    pub surface_geo: Rectangle<f64, Logical>,
    pub corner_radius: CornerRadius,
    pub effect: sauce_compositor_config::BackgroundEffect,
    pub background_effect: BackgroundEffect,
}

impl BackdropSnapshot {
    pub fn capture(
        surface: &WlSurface,
        surface_off: Point<f64, Logical>,
        blur_config: sauce_compositor_config::Blur,
        corner_radius: CornerRadius,
        effect: sauce_compositor_config::BackgroundEffect,
    ) -> Option<Self> {
        with_states(surface, |states| {
            let (blur_region, blur_capsules) = get_cached_blur_region_with_capsules(states);
            let has_blur_region = blur_region.as_ref().is_some_and(|r| !r.is_empty());

            let mut background_effect = BackgroundEffect::new();
            background_effect.update_config(blur_config);
            background_effect.update_render_elements(corner_radius, &effect, has_blur_region);
            if !background_effect.is_visible() {
                return None;
            }

            let mut sg = surface_geo(states).unwrap_or_default().to_f64();
            sg.loc += surface_off;

            Some(Self {
                blur_region,
                blur_capsules,
                surface_geo: sg,
                corner_radius,
                effect,
                background_effect,
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        ctx: RenderCtx<GlesRenderer>,
        ns: Option<usize>,
        geometry: Rectangle<f64, Logical>,
        scale: f64,
        surface_anim_scale: Scale<f64>,
        alpha: f32,
        time: f32,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(BackgroundEffectElement),
    ) {
        if alpha <= 0.001 || !self.background_effect.is_visible() {
            return;
        }
        let Some(params) = render_params_for_tile(
            geometry,
            scale,
            false,
            false,
            self.blur_region.clone(),
            self.blur_capsules.clone(),
            self.surface_geo,
            surface_anim_scale,
            alpha,
            time,
        ) else {
            return;
        };
        let xray_pos = xray_pos.offset(params.geometry.loc - geometry.loc);
        self.background_effect.render(ctx, ns, params, xray_pos, push);
    }
}

// Silence, Clippy
// A Smithay user is talking
#[allow(clippy::too_many_arguments)]
pub fn render_for_tile(
    ctx: RenderCtx<GlesRenderer>,
    ns: Option<usize>,
    geometry: Rectangle<f64, Logical>,
    scale: f64,
    clip_to_geometry: bool,
    surface: &WlSurface,
    surface_off: Point<f64, Logical>,
    surface_anim_scale: Scale<f64>,
    blur_config: sauce_compositor_config::Blur,
    radius: CornerRadius,
    effect: &sauce_compositor_config::BackgroundEffect,
    should_block_out: bool,
    alpha: f32,
    time: f32,
    xray_pos: XrayPos,
    push: &mut dyn FnMut(BackgroundEffectElement),
) {
    if alpha <= 0.001 {
        return;
    }

    with_states(surface, |states| {
        let surface_alpha = states
            .cached_state
            .get::<AlphaModifierSurfaceCachedState>()
            .current()
            .multiplier_f32()
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let effective_alpha = (alpha * surface_alpha).clamp(0.0, 1.0);
        if effective_alpha <= 0.001 {
            return;
        }

        let background_effect = SurfaceBackgroundEffect::get(states);
        let mut background_effect = background_effect.0.lock().unwrap();

        let (blur_region, blur_capsules) = get_cached_blur_region_with_capsules(states);
        let has_blur_region = blur_region.as_ref().is_some_and(|r| !r.is_empty());

        background_effect.update_config(blur_config);
        background_effect.update_render_elements(radius, effect, has_blur_region);

        if !background_effect.is_visible() {
            return;
        }

        let mut surface_geo = surface_geo(states).unwrap_or_default().to_f64();
        surface_geo.loc += surface_off;

        let Some(params) = render_params_for_tile(
            geometry,
            scale,
            clip_to_geometry,
            should_block_out,
            blur_region,
            blur_capsules,
            surface_geo,
            surface_anim_scale,
            effective_alpha,
            time,
        ) else {
            return;
        };

        let xray_pos = xray_pos.offset(params.geometry.loc - geometry.loc);
        background_effect.render(ctx, ns, params, xray_pos, push);
    });
}
