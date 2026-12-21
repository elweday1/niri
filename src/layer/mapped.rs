use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use glam::{Mat3, Vec2};
use sauce_compositor_config::utils::MergeWith as _;
use sauce_compositor_config::{BlockOutFrom, Config, LayerAnimationStyle, LayerRule};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture, Uniform};
use smithay::backend::renderer::Texture as _;
use smithay::desktop::{LayerSurface, PopupKind, PopupManager};
use smithay::utils::{Logical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::{remove_pre_commit_hook, HookId};
use smithay::wayland::shell::wlr_layer::{Anchor, ExclusiveZone, Layer};
use wayland_server::backend::ObjectId;
use wayland_server::Resource as _;

use super::ResolvedLayerRules;
use crate::animation::{Animation, Clock};
use crate::layout::shadow::Shadow;
use crate::sauce_render_elements;
use crate::render_helpers::background_effect::{BackdropSnapshot, BackgroundEffectElement};
use crate::render_helpers::damage::ExtraDamage;
use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::shader_element::ShaderRenderElement;
use crate::render_helpers::shaders::{
    get_or_compile_surface_effect, mat3_uniform, ProgramType, Shaders,
};
use crate::render_helpers::shadow::ShadowRenderElement;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::surface::push_elements_from_surface_tree;
use crate::render_helpers::surface_shader::SurfaceShaderRenderElement;
use crate::render_helpers::texture::{TextureBuffer, TextureRenderElement};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::{background_effect, render_to_encompassing_texture, RenderCtx};
use crate::utils::{baba_is_float_offset, round_logical_in_physical};

pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Debug)]
pub(crate) struct PopupSnapshot {
    pub(crate) buffer: TextureBuffer<GlesTexture>,
    pub(crate) buffer_loc: Point<f64, Logical>,
    pub(crate) geo_loc: Point<f64, Logical>,
    pub(crate) geo_size: Size<f64, Logical>,
    pub(crate) base_alpha: f32,
    pub(crate) pivot_rel: (f64, f64),
    pub(crate) dir: (f64, f64),
    pub(crate) backdrop: Option<BackdropSnapshot>,
}

#[derive(Debug)]
pub(crate) struct PopupAnimEntry {
    pub(crate) anim: Animation,
    pub(crate) random_seed: f32,
    pub(crate) snapshot: Option<PopupSnapshot>,
}

#[derive(Debug)]
pub(crate) struct ClosingPopup {
    pub(crate) snapshot: PopupSnapshot,
    pub(crate) anim: Animation,
    pub(crate) random_seed: f32,
}

#[derive(Debug)]
pub(crate) struct LayerSnapshot {
    buffer: TextureBuffer<GlesTexture>,
    buffer_loc: Point<f64, Logical>,
    geo_loc: Point<f64, Logical>,
    geo_size: Size<f64, Logical>,
    base_alpha: f32,
    pivot_rel: (f64, f64),
    dir: (f64, f64),
    backdrop: Option<BackdropSnapshot>,
}

#[derive(Debug)]
pub struct ClosingLayer {
    snapshot: LayerSnapshot,
    anim: Animation,
    random_seed: f32,
    clock: Clock,
    pub layer: Layer,
    pub place_within_backdrop: bool,
    block_out_from: Option<BlockOutFrom>,
    style: LayerAnimationStyle,
    anchor: Anchor,
    scale: f64,
}

fn edge_slide_params(anchor: Anchor, dist: f64, scale_delta: f64) -> (f64, f64, f64, f64, f64, f64, f64) {
    if anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP) {
        (0.0, dist, 0.5, 1.0, 0.0, 1.0, scale_delta)
    } else if anchor.contains(Anchor::TOP) && !anchor.contains(Anchor::BOTTOM) {
        (0.0, -dist, 0.5, 0.0, 0.0, -1.0, scale_delta)
    } else if anchor.contains(Anchor::LEFT) && !anchor.contains(Anchor::RIGHT) {
        (-dist, 0.0, 0.0, 0.5, -1.0, 0.0, scale_delta)
    } else if anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT) {
        (dist, 0.0, 1.0, 0.5, 1.0, 0.0, scale_delta)
    } else {
        (0.0, 16.0, 0.5, 0.5, 0.0, 1.0, scale_delta)
    }
}

pub(crate) fn compute_layer_anim_params(
    anchor: Anchor,
    layer: Layer,
    style: LayerAnimationStyle,
) -> (f64, f64, f64, f64, f64, f64, f64) {
    match style {
        LayerAnimationStyle::Fade => (0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0),
        LayerAnimationStyle::Scale => (0.0, 10.0, 0.5, 0.5, 0.0, 1.0, 0.06),
        LayerAnimationStyle::Slide => edge_slide_params(anchor, 24.0, 0.0),
        LayerAnimationStyle::Auto => {
            let all_edges = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
            if layer == Layer::Background || anchor.contains(all_edges) {
                (0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0)
            } else if (anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP))
                || (anchor.contains(Anchor::TOP) && !anchor.contains(Anchor::BOTTOM))
                || (anchor.contains(Anchor::LEFT) && !anchor.contains(Anchor::RIGHT))
                || (anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT))
            {
                edge_slide_params(anchor, 16.0, 0.03)
            } else {
                (0.0, 10.0, 0.5, 0.5, 0.0, 1.0, 0.06)
            }
        }
    }
}

fn capture_surface_texture(
    renderer: &mut GlesRenderer,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    location: Point<f64, Logical>,
    scale: Scale<f64>,
) -> Option<(GlesTexture, Point<f64, Logical>)> {
    let mut gles_elems = Vec::new();
    push_elements_from_surface_tree(
        renderer,
        surface,
        location.to_physical_precise_round(scale),
        scale,
        1.0,
        Kind::Unspecified,
        &mut |elem| gles_elems.push(elem),
    );
    if gles_elems.is_empty() {
        return None;
    }
    let (tex, _sync, tex_geo) = render_to_encompassing_texture(
        renderer,
        scale,
        Transform::Normal,
        Fourcc::Abgr8888,
        &gles_elems,
    )
    .ok()?;
    let buffer_loc = tex_geo.loc.to_f64().to_logical(scale);
    Some((tex, buffer_loc))
}

impl ClosingLayer {
    pub fn is_done(&self) -> bool {
        self.anim.is_done()
    }

    pub fn render<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        ns: Option<usize>,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        if ctx.target.should_hide(self.block_out_from) || ctx.target.should_block_out(self.block_out_from) {
            return;
        }

        let scale = Scale::from(self.scale);
        let shader_time = (self.clock.now_unadjusted().as_secs_f64() % 3600.0) as f32;
        let (slide_x, slide_y, pivot_rel_x, pivot_rel_y, _dir_x, _dir_y, scale_delta) =
            compute_layer_anim_params(self.anchor, self.layer, self.style);

        let progress = self.anim.value();
        let clamped_progress = self.anim.clamped_value().clamp(0.0, 1.0);
        let has_custom_close_shader = Shaders::get(ctx.renderer)
            .program(ProgramType::LayerClose)
            .is_some();

        if has_custom_close_shader
            && self.snapshot.geo_size.w > 1.0
            && self.snapshot.geo_size.h > 1.0
        {
            let elem = build_popup_shader_element(
                ProgramType::LayerClose,
                self.snapshot.buffer.texture(),
                self.snapshot.buffer_loc,
                self.snapshot.geo_loc,
                self.snapshot.geo_size,
                scale,
                self.snapshot.base_alpha,
                progress,
                clamped_progress,
                self.random_seed,
                self.snapshot.pivot_rel,
                self.snapshot.dir,
            );
            push(LayerSurfaceRenderElement::Shader(elem));

            if let Some(backdrop) = &self.snapshot.backdrop {
                let p = clamped_progress;
                let close_scale = (1.0 - scale_delta * p).max(0.01);
                let close_slide = Point::from((
                    self.snapshot.dir.0 * 8.0 * p,
                    self.snapshot.dir.1 * 8.0 * p,
                ));
                let pivot_logical: Point<f64, Logical> = Point::from((
                    self.snapshot.geo_loc.x + self.snapshot.geo_size.w * self.snapshot.pivot_rel.0,
                    self.snapshot.geo_loc.y + self.snapshot.geo_size.h * self.snapshot.pivot_rel.1,
                ));
                let anim_geo_loc = Point::from((
                    pivot_logical.x + (self.snapshot.geo_loc.x - pivot_logical.x) * close_scale,
                    pivot_logical.y + (self.snapshot.geo_loc.y - pivot_logical.y) * close_scale,
                )) + close_slide;
                let geometry = Rectangle::new(
                    anim_geo_loc,
                    self.snapshot.geo_size.upscale(close_scale),
                );
                let bg_alpha = (self.snapshot.base_alpha
                    * (1.0 - smoothstep(0.0, 0.82, p as f32)))
                .clamp(0.0, 1.0);
                backdrop.render(
                    ctx.as_gles(),
                    ns,
                    geometry,
                    self.scale,
                    Scale::from(close_scale),
                    bg_alpha,
                    shader_time,
                    xray_pos.offset(anim_geo_loc),
                    &mut |elem| push(elem.into()),
                );
            }
        } else {
            let p = clamped_progress;
            let close_scale = (1.0 - scale_delta * p).max(0.01);
            let close_alpha = (self.snapshot.base_alpha * (1.0 - p as f32)).clamp(0.0, 1.0);
            let close_slide = Point::from((slide_x * 0.75 * p, slide_y * 0.75 * p));
            let shifted_geo = self.snapshot.geo_loc + close_slide;
            let pivot_logical = Point::from((
                shifted_geo.x + self.snapshot.geo_size.w * pivot_rel_x,
                shifted_geo.y + self.snapshot.geo_size.h * pivot_rel_y,
            ));
            let pivot_physical = pivot_logical.to_physical_precise_round(scale);
            let tex_elem = PrimaryGpuTextureRenderElement(
                TextureRenderElement::from_texture_buffer(
                    self.snapshot.buffer.clone(),
                    self.snapshot.buffer_loc + close_slide,
                    close_alpha,
                    None,
                    None,
                    Kind::Unspecified,
                ),
            );
            let scaled = RescaleRenderElement::from_element(tex_elem, pivot_physical, close_scale);
            push(LayerSurfaceRenderElement::ClosingPopup(scaled));

            if let Some(backdrop) = &self.snapshot.backdrop {
                let anim_geo_loc = Point::from((
                    pivot_logical.x + (shifted_geo.x - pivot_logical.x) * close_scale,
                    pivot_logical.y + (shifted_geo.y - pivot_logical.y) * close_scale,
                ));
                let geometry = Rectangle::new(
                    anim_geo_loc,
                    self.snapshot.geo_size.upscale(close_scale),
                );
                backdrop.render(
                    ctx.as_gles(),
                    ns,
                    geometry,
                    self.scale,
                    Scale::from(close_scale),
                    close_alpha,
                    shader_time,
                    xray_pos.offset(anim_geo_loc),
                    &mut |elem| push(elem.into()),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_popup_shader_element(
    program: ProgramType,
    texture: &GlesTexture,
    buffer_loc: Point<f64, Logical>,
    geo_loc: Point<f64, Logical>,
    geo_size: Size<f64, Logical>,
    scale: Scale<f64>,
    alpha: f32,
    progress: f64,
    clamped_progress: f64,
    random_seed: f32,
    pivot_rel: (f64, f64),
    dir: (f64, f64),
) -> ShaderRenderElement {
    let tex_scale = Vec2::new(scale.x as f32, scale.y as f32);
    let tex_size_logical = Size::from((
        texture.width() as f64 / scale.x,
        texture.height() as f64 / scale.y,
    ));

    let mut area = Rectangle::new(buffer_loc, tex_size_logical);

    // Expand the shader quad a bit so custom shaders can slide/zoom/bounce outside nominal bounds.
    let mut target_size = area.size.upscale(1.5);
    target_size.w = f64::max(area.size.w + 256., target_size.w);
    target_size.h = f64::max(area.size.h + 256., target_size.h);
    let diff = (target_size.to_point() - area.size.to_point()).downscale(2.);
    let diff = diff.to_physical_precise_round(scale).to_logical(scale);
    area.loc -= diff;
    area.size += diff.upscale(2.).to_size();

    let area_loc = Vec2::new(area.loc.x as f32, area.loc.y as f32);
    let area_size = Vec2::new(area.size.w as f32, area.size.h as f32);

    let geo_loc_v = Vec2::new(geo_loc.x as f32, geo_loc.y as f32);
    let geo_size_v = Vec2::new(geo_size.w as f32, geo_size.h as f32);

    let input_to_geo = Mat3::from_scale(area_size / geo_size_v)
        * Mat3::from_translation((area_loc - geo_loc_v) / area_size);

    let offset = buffer_loc - geo_loc;
    let tex_loc = Vec2::new(offset.x as f32, offset.y as f32);
    let tex_size = Vec2::new(texture.width() as f32, texture.height() as f32) / tex_scale;

    let geo_to_tex =
        Mat3::from_translation(-tex_loc / tex_size) * Mat3::from_scale(geo_size_v / tex_size);

    ShaderRenderElement::new(
        program,
        area.size,
        None,
        scale.x as f32,
        alpha,
        Rc::new([
            mat3_uniform("sauce_input_to_geo", input_to_geo),
            Uniform::new("sauce_geo_size", geo_size_v.to_array()),
            mat3_uniform("sauce_geo_to_tex", geo_to_tex),
            Uniform::new("sauce_progress", progress as f32),
            Uniform::new("sauce_clamped_progress", clamped_progress as f32),
            Uniform::new("sauce_random_seed", random_seed),
            Uniform::new("sauce_popup_pivot", [pivot_rel.0 as f32, pivot_rel.1 as f32]),
            Uniform::new("sauce_popup_dir", [dir.0 as f32, dir.1 as f32]),
            Uniform::new("sauce_origin_rect", [0.0f32; 4]),
            Uniform::new("sauce_has_origin", 0.0f32),
        ]),
        HashMap::from([(String::from("sauce_tex"), texture.clone())]),
        Kind::Unspecified,
    )
    .with_location(area.loc)
}

#[derive(Debug)]
pub struct MappedLayer {
    /// The surface itself.
    surface: LayerSurface,

    /// Pre-commit hook that we have on all mapped layer surfaces.
    pre_commit_hook: HookId,

    /// Up-to-date rules.
    rules: ResolvedLayerRules,

    /// Whether to recompute layer rules on the next commit.
    ///
    /// Set in the pre-commit hook when the layer changes; consumed in the commit handler.
    recompute_rules_on_commit: bool,

    /// Buffer to draw instead of the surface when it should be blocked out.
    block_out_buffer: SolidColorBuffer,

    /// The shadow around the surface.
    shadow: Shadow,

    /// The blur config, passed for background effect rendering.
    blur_config: sauce_compositor_config::Blur,

    /// The view size for the layer surface's output.
    view_size: Size<f64, Logical>,

    /// Scale of the output the layer surface is on (and rounds its sizes to).
    scale: f64,

    /// Clock for driving animations.
    clock: Clock,

    /// Optional compositor-side layer open animation.
    open_anim: Option<Animation>,
    open_random_seed: f32,

    /// Config for compositor-side layer close animation.
    close_anim_config: sauce_compositor_config::Animation,

    /// Cached GPU + backdrop snapshot for smooth closing and custom open shaders.
    last_snapshot: RefCell<Option<LayerSnapshot>>,

    /// Dirty flag set on layer surface commits so the snapshot refreshes on next render.
    snapshot_dirty: Cell<bool>,

    /// Config for XDG popup open/close animations.
    popup_open_anim: sauce_compositor_config::Animation,
    popup_close_anim: sauce_compositor_config::Animation,

    /// Per-popup open animations + cached snapshot for close animations.
    popup_open_anims: RefCell<HashMap<ObjectId, PopupAnimEntry>>,

    /// Active snapshot-based closing popup animations.
    closing_popups: RefCell<Vec<ClosingPopup>>,

    /// Extra damage triggered when a layer's custom surface shader or parameters change.
    surface_shader_damage: ExtraDamage,
}

sauce_render_elements! {
    LayerSurfaceRenderElement<R> => {
        Wayland = WaylandSurfaceRenderElement<R>,
        SurfaceShader = SurfaceShaderRenderElement<R>,
        Rescale = RescaleRenderElement<WaylandSurfaceRenderElement<R>>,
        ClosingPopup = RescaleRenderElement<PrimaryGpuTextureRenderElement>,
        Shader = ShaderRenderElement,
        SolidColor = SolidColorRenderElement,
        Shadow = ShadowRenderElement,
        BackgroundEffect = BackgroundEffectElement,
        ExtraDamage = ExtraDamage,
    }
}

impl MappedLayer {
    pub fn new(
        surface: LayerSurface,
        pre_commit_hook: HookId,
        rules: ResolvedLayerRules,
        view_size: Size<f64, Logical>,
        scale: f64,
        clock: Clock,
        config: &Config,
    ) -> Self {
        let mut shadow_config = config.layout.shadow;
        // Shadows for layer surfaces need to be explicitly enabled.
        shadow_config.on = false;
        shadow_config.merge_with(&rules.shadow);

        let mut popup_open_anim = config.animations.popup_open.anim;
        popup_open_anim.off |= config.animations.off;
        let mut popup_close_anim = config.animations.popup_close.anim;
        popup_close_anim.off |= config.animations.off;

        let mut layer_open_anim = rules
            .open_animation
            .unwrap_or(config.animations.layer_open.anim);
        layer_open_anim.off |= config.animations.off;
        let open_anim = (!layer_open_anim.off)
            .then(|| Animation::new(clock.clone(), 0.0, 1.0, 0.0, layer_open_anim));

        let mut close_anim_config = rules
            .close_animation
            .unwrap_or(config.animations.layer_close.anim);
        close_anim_config.off |= config.animations.off;

        Self {
            surface,
            pre_commit_hook,
            rules,
            recompute_rules_on_commit: false,
            block_out_buffer: SolidColorBuffer::new((0., 0.), [0., 0., 0., 1.]),
            view_size,
            scale,
            shadow: Shadow::new(shadow_config),
            blur_config: config.blur,
            clock,
            open_anim,
            open_random_seed: fastrand::f32(),
            close_anim_config,
            last_snapshot: RefCell::new(None),
            snapshot_dirty: Cell::new(true),
            popup_open_anim,
            popup_close_anim,
            popup_open_anims: RefCell::new(HashMap::new()),
            closing_popups: RefCell::new(Vec::new()),
            surface_shader_damage: ExtraDamage::new(),
        }
    }

    pub fn update_config(&mut self, config: &Config) {
        let mut shadow_config = config.layout.shadow;
        // Shadows for layer surfaces need to be explicitly enabled.
        shadow_config.on = false;
        shadow_config.merge_with(&self.rules.shadow);
        self.shadow.update_config(shadow_config);

        self.blur_config = config.blur;
        self.popup_open_anim = config.animations.popup_open.anim;
        self.popup_open_anim.off |= config.animations.off;
        self.popup_close_anim = config.animations.popup_close.anim;
        self.popup_close_anim.off |= config.animations.off;

        let mut close_anim = self
            .rules
            .close_animation
            .unwrap_or(config.animations.layer_close.anim);
        close_anim.off |= config.animations.off;
        self.close_anim_config = close_anim;

        if config.animations.off {
            self.open_anim = None;
        }
        self.snapshot_dirty.set(true);
    }

    pub fn update_shaders(&mut self) {
        self.shadow.update_shaders();
        self.surface_shader_damage.damage_all();
    }

    pub fn update_sizes(&mut self, view_size: Size<f64, Logical>, scale: f64) {
        self.view_size = view_size;
        self.scale = scale;
    }

    pub fn update_render_elements(&mut self, size: Size<f64, Logical>) {
        // Round to physical pixels.
        let size = size
            .to_physical_precise_round(self.scale)
            .to_logical(self.scale);

        self.block_out_buffer.resize(size);

        let radius = self.rules.geometry_corner_radius.unwrap_or_default();
        // FIXME: is_active based on keyboard focus?
        self.shadow
            .update_render_elements(size, true, radius, self.scale, 1., 1.15);
    }

    pub fn are_animations_ongoing(&self) -> bool {
        self.rules.baba_is_float
            || self.rules.has_animated_shader()
            || self.open_anim.as_ref().is_some_and(|a| !a.is_done())
            || self
                .popup_open_anims
                .borrow()
                .values()
                .any(|entry| !entry.anim.is_done())
            || self
                .closing_popups
                .borrow()
                .iter()
                .any(|closing| !closing.anim.is_done())
    }

    pub fn mark_snapshot_dirty(&self) {
        self.snapshot_dirty.set(true);
    }

    pub fn into_closing_layer(self) -> Option<ClosingLayer> {
        if self.close_anim_config.off {
            return None;
        }
        let snapshot = self.last_snapshot.borrow_mut().take()?;
        Some(ClosingLayer {
            snapshot,
            anim: Animation::new(
                self.clock.clone(),
                0.0,
                1.0,
                0.0,
                self.close_anim_config,
            ),
            random_seed: fastrand::f32(),
            clock: self.clock.clone(),
            layer: self.surface.layer(),
            place_within_backdrop: self.place_within_backdrop(),
            block_out_from: self.rules.block_out_from,
            style: self.rules.animation_style,
            anchor: self.surface.cached_state().anchor,
            scale: self.scale,
        })
    }

    pub fn surface(&self) -> &LayerSurface {
        &self.surface
    }

    pub fn rules(&self) -> &ResolvedLayerRules {
        &self.rules
    }

    /// Recomputes the resolved layer rules and returns whether they changed.
    pub fn recompute_layer_rules(&mut self, rules: &[LayerRule], is_at_startup: bool) -> bool {
        let new_rules = ResolvedLayerRules::compute(rules, &self.surface, is_at_startup);
        if new_rules == self.rules {
            return false;
        }

        if new_rules.surface_shader != self.rules.surface_shader {
            self.surface_shader_damage.damage_all();
        }
        self.rules = new_rules;
        true
    }

    pub fn set_recompute_rules_on_commit(&mut self) {
        self.recompute_rules_on_commit = true;
    }

    pub fn take_recompute_rules_on_commit(&mut self) -> bool {
        std::mem::take(&mut self.recompute_rules_on_commit)
    }

    pub fn place_within_backdrop(&self) -> bool {
        if !self.rules.place_within_backdrop {
            return false;
        }

        if self.surface.layer() != Layer::Background {
            return false;
        }

        let state = self.surface.cached_state();
        if state.exclusive_zone != ExclusiveZone::DontCare {
            return false;
        }

        true
    }

    pub fn bob_offset(&self) -> Point<f64, Logical> {
        if !self.rules.baba_is_float {
            return Point::from((0., 0.));
        }

        let y = baba_is_float_offset(self.clock.now_unadjusted(), self.view_size.h);
        let y = round_logical_in_physical(self.scale, y);
        Point::from((0., y))
    }

    pub fn render_normal<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        ns: Option<usize>,
        location: Point<f64, Logical>,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        if ctx.target.should_hide(self.rules.block_out_from) {
            return;
        }

        let scale = Scale::from(self.scale);
        let alpha = self.rules.opacity.unwrap_or(1.).clamp(0., 1.);

        let bob_offset = self.bob_offset();
        let location = location + bob_offset;
        let xray_pos = xray_pos.offset(bob_offset);

        let surface = self.surface.wl_surface();
        let shader_time = (self.clock.now_unadjusted().as_secs_f64() % 3600.0) as f32;
        let rounded_loc = location.to_physical_precise_round(scale).to_logical(scale);
        let geometry = Rectangle::new(rounded_loc, self.block_out_buffer.size());
        let radius = self.rules.geometry_corner_radius.unwrap_or_default();
        let should_block_out = ctx.target.should_block_out(self.rules.block_out_from);

        let animating = self.open_anim.as_ref().is_some_and(|a| !a.is_done());
        let has_custom_open_shader = animating
            && Shaders::get(ctx.renderer)
                .program(ProgramType::LayerOpen)
                .is_some();

        let anchor = self.surface.cached_state().anchor;
        let layer = self.surface.layer();
        let (slide_x, slide_y, pivot_rel_x, pivot_rel_y, dir_x, dir_y, scale_delta) =
            compute_layer_anim_params(anchor, layer, self.rules.animation_style);

        // Refresh the cached GPU + backdrop snapshot only when dirty or resized/moved.
        let need_snapshot = !self.close_anim_config.off || has_custom_open_shader;
        if !should_block_out
            && need_snapshot
            && geometry.size.w > 1.0
            && geometry.size.h > 1.0
        {
            let snapshot_stale = self.snapshot_dirty.get()
                || self
                    .last_snapshot
                    .borrow()
                    .as_ref()
                    .is_none_or(|s| s.geo_size != geometry.size || s.geo_loc != rounded_loc);
            if snapshot_stale {
                if let Some((tex, buffer_loc)) =
                    capture_surface_texture(ctx.as_gles().renderer, surface, location, scale)
                {
                    let buffer = TextureBuffer::from_texture(
                        ctx.as_gles().renderer,
                        tex,
                        scale,
                        Transform::Normal,
                        Vec::new(),
                    );
                    let backdrop = BackdropSnapshot::capture(
                        surface,
                        Point::new(0., 0.),
                        self.blur_config,
                        radius,
                        self.rules.background_effect.clone(),
                    );
                    *self.last_snapshot.borrow_mut() = Some(LayerSnapshot {
                        buffer,
                        buffer_loc,
                        geo_loc: rounded_loc,
                        geo_size: geometry.size,
                        base_alpha: alpha,
                        pivot_rel: (pivot_rel_x, pivot_rel_y),
                        dir: (dir_x, dir_y),
                        backdrop,
                    });
                    self.snapshot_dirty.set(false);
                }
            }
        }

        if animating {
            let open_anim = self.open_anim.as_ref().unwrap();
            let progress = open_anim.value();
            let clamped_progress = open_anim.clamped_value().clamp(0.0, 1.0);

            if !should_block_out
                && has_custom_open_shader
                && geometry.size.w > 1.0
                && geometry.size.h > 1.0
            {
                if let Some(snap) = self.last_snapshot.borrow().as_ref() {
                    let elem = build_popup_shader_element(
                        ProgramType::LayerOpen,
                        snap.buffer.texture(),
                        snap.buffer_loc,
                        snap.geo_loc,
                        snap.geo_size,
                        scale,
                        alpha,
                        progress,
                        clamped_progress,
                        self.open_random_seed,
                        (pivot_rel_x, pivot_rel_y),
                        (dir_x, dir_y),
                    );
                    push(LayerSurfaceRenderElement::Shader(elem));

                    let anim_scale = (1.0 - scale_delta * (1.0 - progress)).max(0.01);
                    let slide_off = Point::from((
                        dir_x * 10.0 * (1.0 - progress),
                        dir_y * 10.0 * (1.0 - progress),
                    ));
                    let shifted_loc = location + slide_off;
                    let pivot_logical: Point<f64, Logical> = Point::from((
                        shifted_loc.x + geometry.size.w * pivot_rel_x,
                        shifted_loc.y + geometry.size.h * pivot_rel_y,
                    ));
                    let anim_geo_loc = Point::from((
                        pivot_logical.x + (shifted_loc.x - pivot_logical.x) * anim_scale,
                        pivot_logical.y + (shifted_loc.y - pivot_logical.y) * anim_scale,
                    ));
                    let anim_geometry =
                        Rectangle::new(anim_geo_loc, geometry.size.upscale(anim_scale));
                    let bg_alpha =
                        (alpha * smoothstep(0.0, 0.32, clamped_progress as f32)).clamp(0.0, 1.0);
                    background_effect::render_for_tile(
                        ctx.as_gles(),
                        ns,
                        anim_geometry,
                        self.scale,
                        false,
                        surface,
                        Point::new(0., 0.),
                        Scale::from(anim_scale),
                        self.blur_config,
                        radius,
                        &self.rules.background_effect,
                        false,
                        bg_alpha,
                        shader_time,
                        xray_pos.offset(anim_geo_loc - location),
                        &mut |elem| push(elem.into()),
                    );
                    return;
                }
            }

            let anim_scale = (1.0 - scale_delta * (1.0 - progress)).max(0.01);
            let anim_alpha = (alpha * clamped_progress as f32).clamp(0.0, 1.0);
            let slide_off = Point::from((
                slide_x * (1.0 - progress),
                slide_y * (1.0 - progress),
            ));
            let shifted_loc = location + slide_off;
            let shifted_rounded_loc = shifted_loc.to_physical_precise_round(scale).to_logical(scale);
            let pivot_logical = Point::from((
                shifted_loc.x + geometry.size.w * pivot_rel_x,
                shifted_loc.y + geometry.size.h * pivot_rel_y,
            ));
            let pivot_physical = pivot_logical.to_physical_precise_round(scale);

            if should_block_out {
                let elem = SolidColorRenderElement::from_buffer(
                    &self.block_out_buffer,
                    shifted_rounded_loc,
                    anim_alpha,
                    Kind::Unspecified,
                );
                push(elem.into());
            } else {
                push_elements_from_surface_tree(
                    ctx.renderer,
                    surface,
                    shifted_loc.to_physical_precise_round(scale),
                    scale,
                    anim_alpha,
                    Kind::Unspecified,
                    &mut |elem| {
                        if (anim_scale - 1.0).abs() > 1e-4 {
                            let scaled = RescaleRenderElement::from_element(
                                elem,
                                pivot_physical,
                                anim_scale,
                            );
                            push(LayerSurfaceRenderElement::Rescale(scaled));
                        } else {
                            push(elem.into());
                        }
                    },
                );
            }

            let anim_geo_loc = Point::from((
                pivot_logical.x + (shifted_loc.x - pivot_logical.x) * anim_scale,
                pivot_logical.y + (shifted_loc.y - pivot_logical.y) * anim_scale,
            ));
            let anim_geometry = Rectangle::new(anim_geo_loc, geometry.size.upscale(anim_scale));
            background_effect::render_for_tile(
                ctx.as_gles(),
                ns,
                anim_geometry,
                self.scale,
                false,
                surface,
                Point::new(0., 0.),
                Scale::from(anim_scale),
                self.blur_config,
                radius,
                &self.rules.background_effect,
                should_block_out,
                anim_alpha,
                shader_time,
                xray_pos.offset(anim_geo_loc - location),
                &mut |elem| push(elem.into()),
            );
            return;
        }

        if should_block_out {
            // FIXME: take geometry-corner-radius into account.
            let elem = SolidColorRenderElement::from_buffer(
                &self.block_out_buffer,
                rounded_loc,
                alpha,
                Kind::Unspecified,
            );
            push(elem.into());
        } else {
            // Layer surfaces don't have extra geometry like windows.
            let buf_pos = location;
            let surface_effect = self.rules.surface_shader.clone();
            let surface_program = surface_effect
                .as_ref()
                .and_then(|eff| get_or_compile_surface_effect(ctx.renderer, eff));

            push(self.surface_shader_damage.render(geometry).into());
            push_elements_from_surface_tree(
                ctx.renderer,
                surface,
                buf_pos.to_physical_precise_round(scale),
                scale,
                alpha,
                Kind::ScanoutCandidate,
                &mut |elem| {
                    if let (Some(eff), Some(program)) = (&surface_effect, &surface_program) {
                        push(
                            SurfaceShaderRenderElement::new(
                                elem,
                                scale,
                                geometry,
                                program.clone(),
                                eff.clone(),
                                radius.fit_to(geometry.size.w as f32, geometry.size.h as f32),
                                false,
                                shader_time,
                                true,
                                false,
                            )
                            .into(),
                        );
                    } else {
                        push(elem.into());
                    }
                },
            );
        }

        self.shadow
            .render(ctx.renderer, rounded_loc, &mut |elem| push(elem.into()));

        let surface_off = Point::new(0., 0.); // No geometry on layer surfaces.
        let surface_anim_scale = Scale::from(1.);
        background_effect::render_for_tile(
            ctx.as_gles(),
            ns,
            geometry,
            self.scale,
            false,
            surface,
            surface_off,
            surface_anim_scale,
            self.blur_config,
            radius,
            &self.rules.background_effect,
            should_block_out,
            alpha,
            shader_time,
            xray_pos,
            &mut |elem| push(elem.into()),
        );
    }

    pub fn render_popups<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        ns: Option<usize>,
        location: Point<f64, Logical>,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        if ctx.target.should_block_out(self.rules.block_out_from) {
            return;
        }

        let scale = Scale::from(self.scale);
        let alpha = self.rules.opacity.unwrap_or(1.).clamp(0., 1.);

        let bob_offset = self.bob_offset();
        let location = location + bob_offset;
        let xray_pos = xray_pos.offset(bob_offset);

        let surface = self.surface.wl_surface();
        let anchor = self.surface.cached_state().anchor;
        let (slide_x, slide_y, pivot_rel_x, pivot_rel_y, dir_x, dir_y) =
            if anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP) {
                (0.0, 16.0, 0.5, 1.0, 0.0, 1.0)
            } else if anchor.contains(Anchor::LEFT) && !anchor.contains(Anchor::RIGHT) {
                (-16.0, 0.0, 0.0, 0.5, -1.0, 0.0)
            } else if anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT) {
                (16.0, 0.0, 1.0, 0.5, 1.0, 0.0)
            } else {
                (0.0, -16.0, 0.5, 0.0, 0.0, -1.0)
            };

        let has_custom_open_shader = Shaders::get(ctx.renderer)
            .program(ProgramType::PopupOpen)
            .is_some();
        let has_custom_close_shader = Shaders::get(ctx.renderer)
            .program(ProgramType::PopupClose)
            .is_some();
        let shader_time = (self.clock.now_unadjusted().as_secs_f64() % 3600.0) as f32;

        let mut active_popup_ids = HashSet::new();

        for (popup, offset) in PopupManager::popups_for_surface(surface) {
            let popup_rules = match popup {
                PopupKind::Xdg(_) => self.rules.popups.clone(),
                // IME popups aren't affected by rules for regular popups.
                PopupKind::InputMethod(_) => sauce_compositor_config::ResolvedPopupsRules::default(),
            };
            let base_alpha = match popup {
                PopupKind::Xdg(_) => alpha * popup_rules.opacity.unwrap_or(1.).clamp(0., 1.),
                // IME popups aren't affected by the layer opacity.
                PopupKind::InputMethod(_) => 1.,
            };

            let surface = popup.wl_surface();
            let popup_id = surface.id();
            active_popup_ids.insert(popup_id.clone());

            // Configurable XDG popup open animation (spring / easing / off / custom-shader).
            let (progress, clamped_progress, animating, random_seed, needs_snapshot) =
                if matches!(popup, PopupKind::Xdg(_)) {
                    let mut anims = self.popup_open_anims.borrow_mut();
                    let entry = anims.entry(popup_id.clone()).or_insert_with(|| PopupAnimEntry {
                        anim: Animation::new(
                            self.clock.clone(),
                            0.0,
                            1.0,
                            0.0,
                            self.popup_open_anim,
                        ),
                        random_seed: fastrand::f32(),
                        snapshot: None,
                    });
                    let done = entry.anim.is_done();
                    let p = entry.anim.value();
                    let cp = entry.anim.clamped_value().clamp(0.0, 1.0);
                    let geo_sz = popup.geometry().size.to_f64();
                    let want_snap = !self.popup_close_anim.off
                        && done
                        && entry
                            .snapshot
                            .as_ref()
                            .map_or(true, |s| s.geo_size != geo_sz);
                    (p, cp, !done, entry.random_seed, want_snap)
                } else {
                    (1.0, 1.0, false, 0.0, false)
                };

            let popup_geo = popup.geometry();
            let base_geo_loc = location + offset.to_f64();
            let base_geo_size = popup_geo.size.to_f64();
            let base_surface_loc = base_geo_loc - popup_geo.loc.to_f64();
            let surface_off = popup_geo.loc.upscale(-1).to_f64();
            let mut popup_effect = popup_rules.background_effect.clone();
            if popup_effect.xray.is_none() {
                popup_effect.xray = Some(false);
            }
            let popup_radius = popup_rules.geometry_corner_radius.unwrap_or_default();

            // Capture a 1-time GPU texture + backdrop snapshot once settled so closing animates smoothly out.
            if needs_snapshot && base_geo_size.w > 1.0 && base_geo_size.h > 1.0 {
                let mut gles_elems = Vec::new();
                let gles = ctx.as_gles();
                push_elements_from_surface_tree(
                    gles.renderer,
                    surface,
                    base_surface_loc.to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                    &mut |elem| gles_elems.push(elem),
                );
                if !gles_elems.is_empty() {
                    if let Ok((tex, _sync, tex_geo)) = render_to_encompassing_texture(
                        gles.renderer,
                        scale,
                        Transform::Normal,
                        Fourcc::Abgr8888,
                        &gles_elems,
                    ) {
                        let buffer = TextureBuffer::from_texture(
                            gles.renderer,
                            tex,
                            scale,
                            Transform::Normal,
                            Vec::new(),
                        );
                        let buffer_loc = tex_geo.loc.to_f64().to_logical(scale);
                        let backdrop = BackdropSnapshot::capture(
                            surface,
                            surface_off,
                            self.blur_config,
                            popup_radius,
                            popup_effect.clone(),
                        );
                        if let Some(entry) = self.popup_open_anims.borrow_mut().get_mut(&popup_id) {
                            entry.snapshot = Some(PopupSnapshot {
                                buffer,
                                buffer_loc,
                                geo_loc: base_geo_loc,
                                geo_size: base_geo_size,
                                base_alpha,
                                pivot_rel: (pivot_rel_x, pivot_rel_y),
                                dir: (dir_x, dir_y),
                                backdrop,
                            });
                        }
                    }
                }
            }

            let mut used_custom_open = false;
            if animating && has_custom_open_shader && base_geo_size.w > 1.0 && base_geo_size.h > 1.0
            {
                let mut gles_elems = Vec::new();
                let gles = ctx.as_gles();
                push_elements_from_surface_tree(
                    gles.renderer,
                    surface,
                    base_surface_loc.to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                    &mut |elem| gles_elems.push(elem),
                );
                if !gles_elems.is_empty() {
                    if let Ok((tex, _sync, tex_geo)) = render_to_encompassing_texture(
                        gles.renderer,
                        scale,
                        Transform::Normal,
                        Fourcc::Abgr8888,
                        &gles_elems,
                    ) {
                        let buffer_loc = tex_geo.loc.to_f64().to_logical(scale);
                        let elem = build_popup_shader_element(
                            ProgramType::PopupOpen,
                            &tex,
                            buffer_loc,
                            base_geo_loc,
                            base_geo_size,
                            scale,
                            base_alpha,
                            progress,
                            clamped_progress,
                            random_seed,
                            (pivot_rel_x, pivot_rel_y),
                            (dir_x, dir_y),
                        );
                        push(LayerSurfaceRenderElement::Shader(elem));
                        used_custom_open = true;

                        // Seed a close snapshot immediately from the open-animation texture so
                        // closing a popup before its open spring finishes still animates out.
                        if !self.popup_close_anim.off {
                            let need_early_snap = self
                                .popup_open_anims
                                .borrow()
                                .get(&popup_id)
                                .is_some_and(|e| e.snapshot.is_none());
                            if need_early_snap {
                                let buffer = TextureBuffer::from_texture(
                                    gles.renderer,
                                    tex,
                                    scale,
                                    Transform::Normal,
                                    Vec::new(),
                                );
                                let backdrop = BackdropSnapshot::capture(
                                    surface,
                                    surface_off,
                                    self.blur_config,
                                    popup_radius,
                                    popup_effect.clone(),
                                );
                                if let Some(entry) =
                                    self.popup_open_anims.borrow_mut().get_mut(&popup_id)
                                {
                                    entry.snapshot = Some(PopupSnapshot {
                                        buffer,
                                        buffer_loc,
                                        geo_loc: base_geo_loc,
                                        geo_size: base_geo_size,
                                        base_alpha,
                                        pivot_rel: (pivot_rel_x, pivot_rel_y),
                                        dir: (dir_x, dir_y),
                                        backdrop,
                                    });
                                }
                            }
                        }

                        // Keep live backdrop blur/glass/custom shader active in lockstep with
                        // the popup open animation from the true anchor edge.
                        let anim_scale = (0.93 + 0.07 * progress).max(0.01);
                        let slide_off = Point::from((
                            dir_x * 10.0 * (1.0 - progress),
                            dir_y * 10.0 * (1.0 - progress),
                        ));
                        let pivot_logical: Point<f64, Logical> = Point::from((
                            base_geo_loc.x + base_geo_size.w * pivot_rel_x,
                            base_geo_loc.y + base_geo_size.h * pivot_rel_y,
                        ));
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (base_geo_loc.x - pivot_logical.x) * anim_scale,
                            pivot_logical.y + (base_geo_loc.y - pivot_logical.y) * anim_scale,
                        )) + slide_off;
                        let geometry =
                            Rectangle::new(anim_geo_loc, base_geo_size.upscale(anim_scale));
                        let bg_alpha =
                            (base_alpha * smoothstep(0.0, 0.32, clamped_progress as f32))
                                .clamp(0.0, 1.0);
                        let xray_pos = xray_pos.offset(offset.to_f64() + slide_off);
                        background_effect::render_for_tile(
                            ctx.as_gles(),
                            ns,
                            geometry,
                            self.scale,
                            false,
                            surface,
                            surface_off,
                            Scale::from(anim_scale),
                            self.blur_config,
                            popup_radius,
                            &popup_effect,
                            false,
                            bg_alpha,
                            shader_time,
                            xray_pos,
                            &mut |elem| push(elem.into()),
                        );
                    }
                }
            }

            if !used_custom_open {
                let anim_t = clamped_progress;
                let inv = 1.0 - anim_t;
                let anim_scale = if animating { 0.90 + 0.10 * anim_t } else { 1.0 };
                let anim_alpha = if animating {
                    (base_alpha * (anim_t as f32 * 2.2).clamp(0.0, 1.0)).clamp(0.0, 1.0)
                } else {
                    base_alpha
                };
                let slide_off = if animating {
                    Point::from((slide_x * inv, slide_y * inv))
                } else {
                    Point::from((0.0, 0.0))
                };

                let shifted_geo_loc = base_geo_loc + slide_off;
                let pivot_logical = Point::from((
                    shifted_geo_loc.x + base_geo_size.w * pivot_rel_x,
                    shifted_geo_loc.y + base_geo_size.h * pivot_rel_y,
                ));
                let pivot_physical = pivot_logical.to_physical_precise_round(scale);
                let surface_loc = shifted_geo_loc - popup_geo.loc.to_f64();

                let popup_surface_effect = (!animating)
                    .then(|| popup_rules.surface_shader.clone())
                    .flatten();
                let popup_surface_program = popup_surface_effect
                    .as_ref()
                    .and_then(|eff| get_or_compile_surface_effect(ctx.renderer, eff));
                let settled_geo = Rectangle::new(base_geo_loc, base_geo_size);

                push_elements_from_surface_tree(
                    ctx.renderer,
                    surface,
                    surface_loc.to_physical_precise_round(scale),
                    scale,
                    anim_alpha,
                    Kind::ScanoutCandidate,
                    &mut |elem| {
                        if animating {
                            let scaled = RescaleRenderElement::from_element(
                                elem,
                                pivot_physical,
                                anim_scale,
                            );
                            push(LayerSurfaceRenderElement::Rescale(scaled));
                        } else if let (Some(eff), Some(program)) =
                            (&popup_surface_effect, &popup_surface_program)
                        {
                            push(
                                SurfaceShaderRenderElement::new(
                                    elem,
                                    scale,
                                    settled_geo,
                                    program.clone(),
                                    eff.clone(),
                                    popup_radius
                                        .fit_to(base_geo_size.w as f32, base_geo_size.h as f32),
                                    false,
                                    shader_time,
                                    true,
                                    false,
                                )
                                .into(),
                            );
                        } else {
                            push(elem.into());
                        }
                    },
                );

                // Atomic scaled blur geometry synced 1:1 with the animated XDG popup.
                let anim_geo_loc = Point::from((
                    pivot_logical.x + (shifted_geo_loc.x - pivot_logical.x) * anim_scale,
                    pivot_logical.y + (shifted_geo_loc.y - pivot_logical.y) * anim_scale,
                ));
                let geometry = Rectangle::new(anim_geo_loc, base_geo_size.upscale(anim_scale));
                let surface_anim_scale = Scale::from(anim_scale);
                let xray_pos = xray_pos.offset(offset.to_f64() + slide_off);
                background_effect::render_for_tile(
                    ctx.as_gles(),
                    ns,
                    geometry,
                    self.scale,
                    false,
                    surface,
                    surface_off,
                    surface_anim_scale,
                    self.blur_config,
                    popup_radius,
                    &popup_effect,
                    false,
                    anim_alpha,
                    shader_time,
                    xray_pos,
                    &mut |elem| push(elem.into()),
                );
            }
        }

        // Move closed popups' cached snapshots into `closing_popups` for configurable close animation.
        {
            let mut anims = self.popup_open_anims.borrow_mut();
            let mut closing = self.closing_popups.borrow_mut();
            let closed_ids: Vec<ObjectId> = anims
                .keys()
                .filter(|id| !active_popup_ids.contains(*id))
                .cloned()
                .collect();
            for id in closed_ids {
                if let Some(entry) = anims.remove(&id) {
                    if !self.popup_close_anim.off {
                        if let Some(snapshot) = entry.snapshot {
                            closing.push(ClosingPopup {
                                snapshot,
                                anim: Animation::new(
                                    self.clock.clone(),
                                    0.0,
                                    1.0,
                                    0.0,
                                    self.popup_close_anim,
                                ),
                                random_seed: fastrand::f32(),
                            });
                        }
                    }
                }
            }
        }

        // Render active closing popup snapshots (via custom shader if configured, else built-in),
        // keeping live backdrop glass/blur synchronized as the popup glides out.
        {
            let mut closing = self.closing_popups.borrow_mut();
            closing.retain(|c| !c.anim.is_done());
            for c in closing.iter() {
                let progress = c.anim.value();
                let clamped_progress = c.anim.clamped_value().clamp(0.0, 1.0);

                if has_custom_close_shader
                    && c.snapshot.geo_size.w > 1.0
                    && c.snapshot.geo_size.h > 1.0
                {
                    let elem = build_popup_shader_element(
                        ProgramType::PopupClose,
                        c.snapshot.buffer.texture(),
                        c.snapshot.buffer_loc,
                        c.snapshot.geo_loc,
                        c.snapshot.geo_size,
                        scale,
                        c.snapshot.base_alpha,
                        progress,
                        clamped_progress,
                        c.random_seed,
                        c.snapshot.pivot_rel,
                        c.snapshot.dir,
                    );
                    push(LayerSurfaceRenderElement::Shader(elem));

                    if let Some(backdrop) = &c.snapshot.backdrop {
                        let p = clamped_progress;
                        let close_scale = (1.0 - 0.06 * p).max(0.01);
                        let close_slide =
                            Point::from((c.snapshot.dir.0 * 8.0 * p, c.snapshot.dir.1 * 8.0 * p));
                        let pivot_logical: Point<f64, Logical> = Point::from((
                            c.snapshot.geo_loc.x + c.snapshot.geo_size.w * c.snapshot.pivot_rel.0,
                            c.snapshot.geo_loc.y + c.snapshot.geo_size.h * c.snapshot.pivot_rel.1,
                        ));
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (c.snapshot.geo_loc.x - pivot_logical.x) * close_scale,
                            pivot_logical.y + (c.snapshot.geo_loc.y - pivot_logical.y) * close_scale,
                        )) + close_slide;
                        let geometry =
                            Rectangle::new(anim_geo_loc, c.snapshot.geo_size.upscale(close_scale));
                        let bg_alpha = (c.snapshot.base_alpha
                            * (1.0 - smoothstep(0.0, 0.82, p as f32)))
                        .clamp(0.0, 1.0);
                        backdrop.render(
                            ctx.as_gles(),
                            ns,
                            geometry,
                            self.scale,
                            Scale::from(close_scale),
                            bg_alpha,
                            shader_time,
                            xray_pos.offset(close_slide),
                            &mut |elem| push(elem.into()),
                        );
                    }
                } else {
                    let p = clamped_progress;
                    let close_scale = 1.0 - 0.08 * p;
                    let close_alpha = (c.snapshot.base_alpha * (1.0 - p as f32)).clamp(0.0, 1.0);
                    let close_slide = Point::from((slide_x * 0.75 * p, slide_y * 0.75 * p));
                    let shifted_geo = c.snapshot.geo_loc + close_slide;
                    let pivot_logical = Point::from((
                        shifted_geo.x + c.snapshot.geo_size.w * pivot_rel_x,
                        shifted_geo.y + c.snapshot.geo_size.h * pivot_rel_y,
                    ));
                    let pivot_physical = pivot_logical.to_physical_precise_round(scale);
                    let tex_elem = PrimaryGpuTextureRenderElement(
                        TextureRenderElement::from_texture_buffer(
                            c.snapshot.buffer.clone(),
                            c.snapshot.buffer_loc + close_slide,
                            close_alpha,
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    );
                    let scaled =
                        RescaleRenderElement::from_element(tex_elem, pivot_physical, close_scale);
                    push(LayerSurfaceRenderElement::ClosingPopup(scaled));

                    if let Some(backdrop) = &c.snapshot.backdrop {
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (shifted_geo.x - pivot_logical.x) * close_scale,
                            pivot_logical.y + (shifted_geo.y - pivot_logical.y) * close_scale,
                        ));
                        let geometry =
                            Rectangle::new(anim_geo_loc, c.snapshot.geo_size.upscale(close_scale));
                        backdrop.render(
                            ctx.as_gles(),
                            ns,
                            geometry,
                            self.scale,
                            Scale::from(close_scale),
                            close_alpha,
                            shader_time,
                            xray_pos.offset(close_slide),
                            &mut |elem| push(elem.into()),
                        );
                    }
                }
            }
        }
    }
}

impl Drop for MappedLayer {
    fn drop(&mut self) {
        remove_pre_commit_hook(self.surface.wl_surface(), &self.pre_commit_hook);
    }
}
