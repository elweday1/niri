use std::sync::{Arc, Mutex};

use sauce_compositor_config::{CornerRadius, CustomShaderEffect};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::alpha_modifier::AlphaModifierSurfaceCachedState;
use smithay::wayland::compositor::{with_states, SurfaceData};
use wayland_server::protocol::wl_surface::WlSurface;

use crate::handlers::background_effect::get_cached_blur_region_with_capsules;
use crate::sauce_render_elements;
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

sauce_render_elements! {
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
                // Compute the tight union bounding box of `rects` in local surface coordinates,
                // clamped against the surface's logical bounds so oversized client regions cannot
                // inflate framebuffer capture beyond the surface itself.
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for r in rects.iter() {
                    if r.size.w <= 0 || r.size.h <= 0 {
                        continue;
                    }
                    let x1 = r.loc.x as f64;
                    let y1 = r.loc.y as f64;
                    let x2 = x1 + (r.size.w as f64);
                    let y2 = y1 + (r.size.h as f64);
                    min_x = min_x.min(x1);
                    min_y = min_y.min(y1);
                    max_x = max_x.max(x2);
                    max_y = max_y.max(y2);
                }

                let surf_w = surface_geo.size.w.max(0.0);
                let surf_h = surface_geo.size.h.max(0.0);
                let min_x = min_x.max(0.0);
                let min_y = min_y.max(0.0);
                let max_x = max_x.min(surf_w);
                let max_y = max_y.min(surf_h);
                if !(max_x > min_x && max_y > min_y) {
                    return None;
                }

                let mut surface_offset = surface_geo.loc.upscale(surface_anim_scale);
                surface_offset += geometry.loc;

                subregion = Some(TransformedRegion {
                    rects,
                    capsules: blur_capsules,
                    scale: surface_anim_scale,
                    offset: surface_offset,
                });

                let local_bbox = Rectangle::from_extremities((min_x, min_y), (max_x, max_y));
                let mut bbox = local_bbox.upscale(surface_anim_scale);
                bbox.loc += surface_offset;

                // Snap to encapsulating physical pixels (with a tiny epsilon so exact
                // physical-aligned edges never inflate by 1px from float error), ensuring
                // `rects` and `capsules` keep exact screen positions with zero AA clipping.
                let safe_scale = if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    1.0
                };
                const EPS: f64 = 1e-6;
                let phys_min_x = (bbox.loc.x * safe_scale + EPS).floor() as i32;
                let phys_min_y = (bbox.loc.y * safe_scale + EPS).floor() as i32;
                let phys_max_x = ((bbox.loc.x + bbox.size.w) * safe_scale - EPS).ceil() as i32;
                let phys_max_y = ((bbox.loc.y + bbox.size.h) * safe_scale - EPS).ceil() as i32;
                effect_geometry = Rectangle::<i32, Physical>::from_extremities(
                    (phys_min_x, phys_min_y),
                    (phys_max_x.max(phys_min_x), phys_max_y.max(phys_min_y)),
                )
                .to_f64()
                .to_logical(safe_scale);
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

#[cfg(test)]
mod tests {
    use smithay::utils::Size;

    use super::*;

    #[test]
    fn render_params_for_tile_uses_tight_blur_region_bbox() {
        // Simulates a dock stage with 58px top popout headroom and 26px horizontal padding,
        // where only the pill itself requests backdrop blur.
        let geometry = Rectangle::new(Point::new(500.0, 800.0), Size::new(472.0, 122.0));
        let surface_geo = Rectangle::new(Point::new(0.0, 0.0), Size::new(472.0, 122.0));
        let pill_rect = Rectangle::new(Point::new(26, 58), Size::new(420, 60));
        let blur_region = Some(Arc::new(vec![pill_rect]));
        let blur_capsules = Some(Arc::new(vec![GlassCapsule {
            rect: pill_rect,
            corner_radius: CornerRadius::from(18.0),
        }]));

        let params = render_params_for_tile(
            geometry,
            1.5,
            false,
            false,
            blur_region,
            blur_capsules,
            surface_geo,
            Scale::from(1.0),
            1.0,
            0.0,
        )
        .expect("non-empty blur region should produce RenderParams");

        // `effect_geometry` shrinks strictly to the pill bbox, shedding all popout headroom.
        assert_eq!(
            params.geometry,
            Rectangle::new(Point::new(526.0, 858.0), Size::new(420.0, 60.0))
        );
        assert!(params.clip.is_none());

        let subregion = params.subregion.expect("subregion should be populated");
        assert_eq!(subregion.offset, Point::new(500.0, 800.0));

        let rects: Vec<_> = subregion.iter().collect();
        assert_eq!(
            rects,
            vec![(Point::new(526.0, 858.0), Point::new(946.0, 918.0))]
        );

        let capsules: Vec<_> = subregion.iter_capsules().collect();
        assert_eq!(
            capsules,
            vec![(
                Rectangle::new(Point::new(526.0, 858.0), Size::new(420.0, 60.0)),
                CornerRadius::from(18.0),
            )]
        );
    }

    #[test]
    fn render_params_for_tile_clamps_oversized_and_preserves_fractional_encapsulation() {
        // Multi-rect region with one oversized rect, non-zero surface offset, animation scale,
        // and fractional 1.5x display scale.
        let geometry = Rectangle::new(Point::new(100.0, 200.0), Size::new(400.0, 300.0));
        let surface_geo = Rectangle::new(Point::new(-20.0, -10.0), Size::new(440.0, 320.0));
        let r1 = Rectangle::new(Point::new(27, 15), Size::new(100, 40));
        let r2 = Rectangle::new(Point::new(300, 250), Size::new(500, 200));
        let blur_region = Some(Arc::new(vec![r1, r2]));

        let anim_scale = Scale::from(0.5);
        let scale = 1.5;
        let params = render_params_for_tile(
            geometry,
            scale,
            true,
            false,
            blur_region,
            None,
            surface_geo,
            anim_scale,
            0.9,
            1.2,
        )
        .expect("clamped non-empty region should produce RenderParams");

        // Clamped local bbox is [27, 440] x [15, 320].
        // surface_offset = (-20, -10) * 0.5 + (100, 200) = (90, 195).
        // Output bbox = (90 + 13.5, 195 + 7.5, 413 * 0.5, 305 * 0.5)
        //             = (103.5, 202.5, 206.5, 152.5) -> [103.5, 310.0] x [202.5, 355.0].
        // At 1.5x: [155.25, 465.0] x [303.75, 532.5] -> encapsulating physical [155, 465] x [303, 533].
        let subregion = params.subregion.expect("subregion should be populated");
        assert_eq!(subregion.offset, Point::new(90.0, 195.0));

        assert!(params.geometry.loc.x <= 103.5 + 1e-9);
        assert!(params.geometry.loc.y <= 202.5 + 1e-9);
        assert!(params.geometry.loc.x + params.geometry.size.w >= 310.0 - 1e-9);
        assert!(params.geometry.loc.y + params.geometry.size.h >= 355.0 - 1e-9);
        // Must still be strictly smaller than uncropped full surface when rects start at (27, 15).
        assert!(params.geometry.loc.x > 90.0);
        assert!(params.geometry.loc.y > 195.0);
        assert_eq!(
            params.clip,
            Some((geometry, CornerRadius::default()))
        );
    }

    #[test]
    fn render_params_for_tile_empty_or_outside_returns_none() {
        let geometry = Rectangle::new(Point::new(0.0, 0.0), Size::new(200.0, 100.0));
        let surface_geo = geometry;

        assert!(render_params_for_tile(
            geometry,
            1.0,
            false,
            false,
            Some(Arc::new(Vec::new())),
            None,
            surface_geo,
            Scale::from(1.0),
            1.0,
            0.0,
        )
        .is_none());

        assert!(render_params_for_tile(
            geometry,
            1.0,
            false,
            false,
            Some(Arc::new(vec![Rectangle::new(Point::new(300, 300), Size::new(50, 50))])),
            None,
            surface_geo,
            Scale::from(1.0),
            1.0,
            0.0,
        )
        .is_none());

        let blocked = render_params_for_tile(
            geometry,
            1.0,
            false,
            true,
            Some(Arc::new(vec![Rectangle::new(Point::new(10, 10), Size::new(50, 50))])),
            None,
            surface_geo,
            Scale::from(1.0),
            1.0,
            0.0,
        )
        .expect("block_out should keep geometry-shaped blur");
        assert_eq!(blocked.geometry, geometry);
        assert!(blocked.subregion.is_none());
    }
}
