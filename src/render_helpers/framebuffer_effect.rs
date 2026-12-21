use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};

use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};
use sauce_compositor_config::{CornerRadius, CustomShaderEffect};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::{Element, Id, RenderElement};
use smithay::backend::renderer::gles::{
    ffi, Capability, GlesError, GlesFrame, GlesRenderer, GlesTexture, Uniform,
};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{Frame as _, FrameContext, Offscreen, Texture as _};
use smithay::gpu_span_location;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};
use crate::render_helpers::background_effect::RenderParams;
use crate::render_helpers::blur::{Blur, BlurOptions};
use crate::render_helpers::renderer::AsGlesFrame as _;
use crate::render_helpers::shaders::{
    get_or_compile_backdrop_effect, mat3_uniform, shader_param_to_uniform, Shaders,
};
use crate::utils::region::TransformedRegion;

#[derive(Debug)]
pub struct FramebufferEffect {
    id: Id,
    commit: Cell<CommitCounter>,
    last_alpha: Cell<f32>,
    last_shader_key: Cell<Option<u64>>,
    shader_uses_time: Arc<AtomicBool>,
}

#[derive(Debug)]
pub struct FramebufferEffectElement {
    id: Id,
    commit: CommitCounter,
    geometry: Rectangle<f64, Logical>,
    clip_geo: Rectangle<f64, Logical>,
    corner_radius: CornerRadius,
    subregion: Option<TransformedRegion>,
    scale: f32,
    alpha: f32,
    time: f32,
    blur_options: Option<BlurOptions>,
    noise: f32,
    saturation: f32,
    custom_shader: Option<CustomShaderEffect>,
    shader_uses_time: Arc<AtomicBool>,
}

#[derive(Debug)]
struct Inner {
    framebuffer: Option<GlesTexture>,
    blur: Option<Blur>,
    intermediate: Option<GlesTexture>,
    ambient: Option<GlesTexture>,
    ambient_is_linear: bool,
    /// Transformed physical rect captured into `framebuffer` (may include custom shader bleed margin).
    capture_rect_t: Rectangle<i32, Physical>,
    /// Transformed physical rect of `clamped_dst` inside `capture_rect_t`.
    dst_rect_t: Rectangle<i32, Physical>,
    /// Reusable storage for subregion-filtered damage rects.
    subregion_damage: Vec<Rectangle<i32, Physical>>,
    /// Reusable storage for per-capsule backdrop shader damage rects.
    capsule_damage: Vec<Rectangle<i32, Physical>>,
}

impl FramebufferEffect {
    pub fn new() -> Self {
        Self {
            id: Id::new(),
            commit: Cell::new(CommitCounter::default()),
            last_alpha: Cell::new(1.0),
            last_shader_key: Cell::new(None),
            shader_uses_time: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn damage(&mut self) {
        let mut c = self.commit.get();
        c.increment();
        self.commit.set(c);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        ns: Option<usize>,
        params: RenderParams,
        blur_options: Option<BlurOptions>,
        noise: f32,
        saturation: f32,
        custom_shader: Option<CustomShaderEffect>,
    ) -> FramebufferEffectElement {
        let (clip_geo, corner_radius) = params
            .clip
            .unwrap_or((params.geometry, CornerRadius::default()));

        let alpha = params.alpha.clamp(0.0, 1.0);
        let shader_key = custom_shader.as_ref().map(|s| s.program_cache_key());
        if shader_key != self.last_shader_key.get() {
            self.last_shader_key.set(shader_key);
            // Seed conservatively from source text until link-time GL reflection runs on first draw.
            let initial_uses_time = custom_shader.as_ref().is_some_and(|s| {
                s.animated
                    && crate::render_helpers::uniform_contract::source_uses_identifier(
                        &s.source,
                        "sauce_time",
                    )
            });
            self.shader_uses_time
                .store(initial_uses_time, Ordering::Relaxed);
        }
        let is_animated = custom_shader.is_some() && self.shader_uses_time.load(Ordering::Relaxed);
        if is_animated || (alpha - self.last_alpha.get()).abs() > 1e-4 {
            let mut c = self.commit.get();
            c.increment();
            self.commit.set(c);
            self.last_alpha.set(alpha);
        }

        let mut id = self.id.clone();
        if let Some(ns) = ns {
            id = id.namespaced(ns);
        }

        FramebufferEffectElement {
            id,
            commit: self.commit.get(),
            geometry: params.geometry,
            clip_geo,
            corner_radius,
            subregion: params.subregion,
            scale: params.scale as f32,
            alpha,
            time: params.time,
            blur_options,
            noise,
            saturation,
            custom_shader,
            shader_uses_time: self.shader_uses_time.clone(),
        }
    }
}

impl FramebufferEffectElement {
    fn compute_uniforms(
        &self,
        crop: Rectangle<f64, Logical>,
        transform: Transform,
    ) -> [Uniform<'static>; 7] {
        let offset = crop.loc - (self.clip_geo.loc - self.geometry.loc);
        let offset = Vec2::new(offset.x as f32, offset.y as f32);
        let crop_size = Vec2::new(crop.size.w as f32, crop.size.h as f32);
        let clip_size = Vec2::new(self.clip_geo.size.w as f32, self.clip_geo.size.h as f32);

        // Our v_coords are [0, 1] inside crop. We want them to be [0, 1] inside clip_geo.
        let input_to_clip_geo =
            Mat3::from_scale(crop_size / clip_size) * Mat3::from_translation(offset / crop_size);

        // Revert the effect of the texture transform.
        let transform_mat = Mat3::from_translation(Vec2::new(0.5, 0.5))
            * transform.matrix()
            * Mat3::from_translation(Vec2::new(-0.5, -0.5));
        let input_to_clip_geo = input_to_clip_geo * transform_mat;

        let clip_geo_size = (self.clip_geo.size.w as f32, self.clip_geo.size.h as f32);

        [
            Uniform::new("sauce_scale", self.scale),
            Uniform::new("geo_size", clip_geo_size),
            Uniform::new("corner_radius", <[f32; 4]>::from(self.corner_radius)),
            mat3_uniform("input_to_geo", input_to_clip_geo),
            Uniform::new("noise", self.noise),
            Uniform::new("saturation", self.saturation),
            Uniform::new("bg_color", [0f32, 0., 0., 0.]),
        ]
    }
}

impl Element for FramebufferEffectElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        // We don't use src for drawing but we can use it to figure out how we were cropped.
        let size = self.geometry.size.to_buffer(1., Transform::Normal);
        Rectangle::from_size(size)
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry.to_physical_precise_round(scale)
    }

    fn is_framebuffer_effect(&self) -> bool {
        true
    }
}

impl RenderElement<GlesRenderer> for FramebufferEffectElement {
    fn capture_framebuffer(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), GlesError> {
        let _span = tracy_client::span!("FramebufferEffectElement::capture_framebuffer");
        let location = gpu_span_location!("FramebufferEffectElement::capture_framebuffer");
        frame.with_gpu_span(location, |frame| {
            let output_rect = Rectangle::from_size(frame.output_size());
            let transform = frame.transformation();

            let supports_blit = frame.capabilities().contains(&Capability::Blit);
            let mut guard = frame.renderer();

            let inner = cache
                .get_or_insert::<RefCell<Inner>, _>(|| RefCell::new(Inner::new(guard.as_mut())));
            let mut inner = inner.borrow_mut();
            let inner = &mut *inner;

            inner.intermediate = None;

            if !supports_blit {
                static WARN: Once = Once::new();
                WARN.call_once(|| {
                    warn!("non-xray background effects disabled: renderer does not support framebuffer blitting");
                });
                return Ok(());
            }

            // We want clamp-to-edge behavior for out-of-bounds pixels. However, glBlitFramebuffer
            // seems to skip out-of-bounds pixels, even though my reading of the docs suggests
            // otherwise (we use GL_LINEAR filter). So, clamp dst to the framebuffer bounds
            // ourselves.
            let clamped_dst = match dst.intersection(output_rect) {
                Some(clamped) => clamped,
                None => return Ok(()),
            };
            let clamp_scale = clamped_dst.size.to_f64() / dst.size.to_f64();

            let dst_t = transform.transform_rect_in(clamped_dst, &output_rect.size);
            let fb_bounds = Rectangle::from_size(transform.transform_size(output_rect.size));
            let pad = self
                .custom_shader
                .as_ref()
                .map(|custom| (custom.pad.clamp(0.0, 64.0) * self.scale).ceil() as i32)
                .unwrap_or(0);
            let capture_t = if pad > 0 {
                Rectangle::from_extremities(
                    Point::new((dst_t.loc.x - pad).max(0), (dst_t.loc.y - pad).max(0)),
                    Point::new(
                        (dst_t.loc.x + dst_t.size.w + pad).min(fb_bounds.size.w),
                        (dst_t.loc.y + dst_t.size.h + pad).min(fb_bounds.size.h),
                    ),
                )
            } else {
                dst_t
            };
            if capture_t.size.w <= 0 || capture_t.size.h <= 0 {
                return Ok(());
            }
            inner.capture_rect_t = capture_t;
            inner.dst_rect_t = dst_t;

            // Compute size from our geometry and scale (plus any Liquid Glass bleed margin).
            let base_size: Size<i32, Physical> = src
                .size
                .to_logical(1., Transform::Normal)
                .upscale(clamp_scale)
                .to_physical_precise_round(self.scale);
            let base_size = transform.transform_size(base_size);
            let size = if pad > 0 {
                let extra_w = (capture_t.size.w - dst_t.size.w).max(0);
                let extra_h = (capture_t.size.h - dst_t.size.h).max(0);
                Size::<i32, Physical>::new(
                    (base_size.w + extra_w).max(1),
                    (base_size.h + extra_h).max(1),
                )
                .to_logical(1)
                .to_buffer(1, Transform::Normal)
            } else {
                base_size.to_logical(1).to_buffer(1, Transform::Normal)
            };

            // Recreate framebuffer if needed.
            if inner
                .framebuffer
                .as_ref()
                .is_some_and(|fb| fb.size() != size)
            {
                inner.framebuffer = None;
            }
            let framebuffer = if let Some(fb) = &inner.framebuffer {
                fb
            } else {
                trace!("creating framebuffer texture sized {} × {}", size.w, size.h);
                let renderer = guard.as_mut();
                let texture = renderer.create_buffer(Fourcc::Abgr8888, size)?;
                inner.framebuffer.insert(texture)
            };

            // Prepare blur textures.
            let mut blur = Option::zip(inner.blur.as_mut(), self.blur_options);
            if let Some((b, options)) = &mut blur {
                let renderer = guard.as_mut();
                if let Err(err) = b.prepare_textures(
                    |fourcc, size| renderer.create_buffer(fourcc, size),
                    framebuffer,
                    *options,
                ) {
                    warn!("error preparing blur textures: {err:?}");
                    blur = None;
                }
            }

            // We can't use renderer.with_context() as that will reset the GlesFrame binding that we
            // want to blit from.
            drop(guard);

            // Blit the framebuffer contents using a persistent per-context GL FBO.
            let cached_fbo = Shaders::get_from_frame(frame).blit_fbo.get();
            let mut allocated_fbo = cached_fbo;
            frame.with_context(|gl| unsafe {
                while gl.GetError() != ffi::NO_ERROR {}

                let mut current_fbo = 0i32;
                gl.GetIntegerv(ffi::DRAW_FRAMEBUFFER_BINDING, &mut current_fbo as *mut _);

                // BlitFramebuffer is affected by the scissor test, we don't want that.
                gl.Disable(ffi::SCISSOR_TEST);

                if allocated_fbo == 0 {
                    gl.GenFramebuffers(1, &mut allocated_fbo as *mut _);
                }
                gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, allocated_fbo);

                gl.FramebufferTexture2D(
                    ffi::DRAW_FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    framebuffer.tex_id(),
                    0,
                );

                gl.BlitFramebuffer(
                    capture_t.loc.x,
                    capture_t.loc.y,
                    capture_t.loc.x + capture_t.size.w,
                    capture_t.loc.y + capture_t.size.h,
                    0,
                    0,
                    size.w,
                    size.h,
                    ffi::COLOR_BUFFER_BIT,
                    ffi::LINEAR,
                );

                // Detach texture so it isn't held by the reusable FBO across frames.
                gl.FramebufferTexture2D(
                    ffi::DRAW_FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    0,
                    0,
                );

                // Restore state set by GlesFrame that we just modified.
                gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, current_fbo as u32);
                gl.Enable(ffi::SCISSOR_TEST);

                if gl.GetError() != ffi::NO_ERROR {
                    Err(GlesError::BlitError)
                } else {
                    Ok(())
                }
            })??;
            if cached_fbo == 0 && allocated_fbo != 0 {
                Shaders::get_from_frame(frame).blit_fbo.set(allocated_fbo);
            }

            // If blur is off, use the unblurred texture.
            if self.blur_options.is_none() {
                inner.intermediate = Some(framebuffer.clone());
                inner.ambient = Some(framebuffer.clone());
                inner.ambient_is_linear = false;
                return Ok(());
            }

            if let Some((blur, options)) = blur {
                let mut guard = frame.renderer();
                let renderer = guard.as_mut();
                match blur.render(renderer, framebuffer, options) {
                    Ok(blurred) => {
                        inner.intermediate = Some(blurred);
                        inner.ambient = blur.ambient_texture();
                        inner.ambient_is_linear = blur.uses_fp16();
                    }
                    Err(err) => {
                        warn!("error rendering blur: {err:?}");
                    }
                }
            }

            Ok(())
        })
    }

    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let Some(cache) = cache else {
            return Ok(());
        };
        let Some(inner) = cache.get::<RefCell<Inner>>() else {
            return Ok(());
        };
        let mut inner = inner.borrow_mut();
        let inner = &mut *inner;

        let Some(texture) = inner.intermediate.clone() else {
            return Ok(());
        };

        // Clamp the same way as in capture_framebuffer().
        let output_rect = Rectangle::from_size(frame.output_size());
        let clamped_dst = match dst.intersection(output_rect) {
            Some(clamped) => clamped,
            None => return Ok(()),
        };
        let clamp_offset = clamped_dst.loc - dst.loc;

        // Adjust src proportionally to the dst clamping.
        let src_loc = src.loc.to_logical(1., Transform::Normal, &src.size);
        let dst_to_src = src.size / dst.size.to_f64();
        let crop = Rectangle::new(
            src_loc + clamp_offset.to_f64().upscale(dst_to_src).to_logical(1.),
            clamped_dst.size.to_f64().upscale(dst_to_src).to_logical(1.),
        );

        // === Pluggable Custom Backdrop Shader Path ===
        if let Some(custom) = &self.custom_shader {
            if let (Some(program), Some(tex_sharp)) = (
                get_or_compile_backdrop_effect(frame, custom),
                inner.framebuffer.clone(),
            ) {
                // Record exact link-time uniform reflection so static shaders never
                // wake the GPU on subsequent frames even if flagged `animated`.
                self.shader_uses_time
                    .store(program.uses_time(), Ordering::Relaxed);
                let clamped_damage = &mut inner.subregion_damage;
                clamped_damage.clear();
                if clamped_dst != dst {
                    let clip_r = Rectangle::new(clamp_offset, clamped_dst.size);
                    for d in damage {
                        if let Some(mut inter) = d.intersection(clip_r) {
                            inter.loc -= clamp_offset;
                            clamped_damage.push(inter);
                        }
                    }
                } else {
                    clamped_damage.extend_from_slice(damage);
                }

                if clamped_damage.is_empty() {
                    return Ok(());
                }

                let capture_t = inner.capture_rect_t;
                let dst_t = inner.dst_rect_t;
                if capture_t.size.w <= 0
                    || capture_t.size.h <= 0
                    || clamped_dst.size.w <= 0
                    || clamped_dst.size.h <= 0
                {
                    return Ok(());
                }

                let to_dst_t = Mat3::from_translation(Vec2::new(0.5, 0.5))
                    * frame.transformation().invert().matrix()
                    * Mat3::from_translation(Vec2::new(-0.5, -0.5));
                let uv_min = Vec2::new(
                    (dst_t.loc.x - capture_t.loc.x) as f32 / capture_t.size.w as f32,
                    (dst_t.loc.y - capture_t.loc.y) as f32 / capture_t.size.h as f32,
                );
                let uv_span = Vec2::new(
                    dst_t.size.w as f32 / capture_t.size.w as f32,
                    dst_t.size.h as f32 / capture_t.size.h as f32,
                );
                let v_to_tex = Mat3::from_translation(uv_min) * Mat3::from_scale(uv_span) * to_dst_t;

                let crop_size =
                    Vec2::new(crop.size.w.max(1e-3) as f32, crop.size.h.max(1e-3) as f32);
                let geo_to_tex_x = (v_to_tex * Vec3::new(1.0 / crop_size.x, 0.0, 0.0)).xy();
                let geo_to_tex_y = (v_to_tex * Vec3::new(0.0, 1.0 / crop_size.y, 0.0)).xy();

                let tex_sz = tex_sharp.size();
                let half_texel = Vec2::new(
                    0.5 / tex_sz.w.max(1) as f32,
                    0.5 / tex_sz.h.max(1) as f32,
                );
                let tex_uv_min = half_texel;
                let tex_uv_max = Vec2::ONE - half_texel;

                let tex_matrix = Mat3::from_scale(Vec2::new(
                    1.0 / clamped_dst.size.w as f32,
                    1.0 / clamped_dst.size.h as f32,
                ));

                let crop_abs_loc = crop.loc + self.geometry.loc;
                let dst_scale = clamped_dst.size.to_f64() / crop.size;

                let mut capsules_buf: Vec<(Rectangle<f64, Logical>, CornerRadius)> = Vec::new();
                if let Some(subregion) = &self.subregion {
                    capsules_buf.extend(subregion.iter_capsules());
                }
                if capsules_buf.is_empty() {
                    capsules_buf.push((self.clip_geo, self.corner_radius));
                }

                let cap_damage = &mut inner.capsule_damage;
                let tex_ambient = inner.ambient.clone().unwrap_or_else(|| texture.clone());
                let ambient_is_linear = if inner.ambient_is_linear {
                    1.0f32
                } else {
                    0.0f32
                };
                let mut uniforms: Vec<Uniform<'static>> =
                    Vec::with_capacity(12 + custom.params.len());
                for (cap_geo, cap_radius) in capsules_buf {
                    if cap_geo.size.w <= 0.5 || cap_geo.size.h <= 0.5 {
                        continue;
                    }

                    let rel_a = cap_geo.loc - crop_abs_loc;
                    let rel_b = rel_a + cap_geo.size.to_point();
                    let ia = Point::new(rel_a.x.max(0.0), rel_a.y.max(0.0));
                    let ib = Point::new(rel_b.x.min(crop.size.w), rel_b.y.min(crop.size.h));
                    if ib.x <= ia.x || ib.y <= ia.y {
                        continue;
                    }

                    let pa: Point<i32, Physical> = ia.to_physical_precise_round(dst_scale);
                    let pb: Point<i32, Physical> = ib.to_physical_precise_round(dst_scale);
                    let cap_phys = Rectangle::from_extremities(
                        Point::new((pa.x - 1).max(0), (pa.y - 1).max(0)),
                        Point::new(
                            (pb.x + 1).min(clamped_dst.size.w),
                            (pb.y + 1).min(clamped_dst.size.h),
                        ),
                    );

                    cap_damage.clear();
                    for d in clamped_damage.iter() {
                        if let Some(inter) = cap_phys.intersection(*d) {
                            cap_damage.push(inter);
                        }
                    }
                    if cap_damage.is_empty() {
                        continue;
                    }

                    let cap_size = Vec2::new(cap_geo.size.w as f32, cap_geo.size.h as f32);
                    let cap_offset = crop_abs_loc - cap_geo.loc;
                    let cap_offset = Vec2::new(cap_offset.x as f32, cap_offset.y as f32);
                    let input_to_geo = Mat3::from_scale(crop_size / cap_size)
                        * Mat3::from_translation(cap_offset / crop_size);
                    let fitted_r = cap_radius.fit_to(cap_size.x, cap_size.y);

                    uniforms.clear();
                    uniforms.push(mat3_uniform("sauce_input_to_geo", input_to_geo));
                    uniforms.push(mat3_uniform("sauce_v_to_tex", v_to_tex));
                    uniforms.push(Uniform::new("sauce_geo_to_tex_x", geo_to_tex_x.to_array()));
                    uniforms.push(Uniform::new("sauce_geo_to_tex_y", geo_to_tex_y.to_array()));
                    uniforms.push(Uniform::new("sauce_geo_size", cap_size.to_array()));
                    uniforms.push(Uniform::new(
                        "sauce_corner_radius",
                        <[f32; 4]>::from(fitted_r),
                    ));
                    uniforms.push(Uniform::new("sauce_tex_uv_min", tex_uv_min.to_array()));
                    uniforms.push(Uniform::new("sauce_tex_uv_max", tex_uv_max.to_array()));
                    uniforms.push(Uniform::new("sauce_time", self.time));
                    uniforms.push(Uniform::new("sauce_noise", self.noise));
                    uniforms.push(Uniform::new("sauce_saturation", self.saturation));
                    let (accent_rgb, light_mode, reactive_energy) =
                        crate::render_helpers::uniform_contract::current_reactive_uniforms();
                    uniforms.push(Uniform::new("sauce_accent_rgb", accent_rgb));
                    uniforms.push(Uniform::new("sauce_light_mode", light_mode));
                    uniforms.push(Uniform::new("sauce_reactive_energy", reactive_energy));
                    uniforms.push(Uniform::new("sauce_ambient_is_linear", ambient_is_linear));
                    for param in custom.params.iter() {
                        uniforms.push(shader_param_to_uniform(param));
                    }

                    program.draw_direct(
                        frame,
                        clamped_dst,
                        cap_damage,
                        tex_matrix,
                        self.scale,
                        self.alpha,
                        &uniforms,
                        &[
                            ("sauce_tex_blur", &texture),
                            ("sauce_tex_sharp", &tex_sharp),
                            ("sauce_tex_ambient", &tex_ambient),
                        ],
                    )?;
                }

                return Ok(());
            }
        }

        // === Standard Frosted Blur Path (unchanged) ===
        // Filter damage by subregion, reusing the stored Vec to avoid allocation.
        let filtered = &mut inner.subregion_damage;
        filtered.clear();

        if let Some(subregion) = &self.subregion {
            // Convert to subregion coordinates.
            let mut sub_crop = src.to_logical(1., Transform::Normal, &src.size);
            sub_crop.loc += self.geometry.loc;
            subregion.filter_damage(sub_crop, dst, damage, filtered);
        } else {
            filtered.extend(damage.iter());
        };

        // Adjust for clamped dst.
        if clamped_dst != dst {
            let r = Rectangle::new(clamp_offset, clamped_dst.size);
            filtered.retain_mut(|d| {
                if let Some(mut crop) = d.intersection(r) {
                    crop.loc -= clamp_offset;
                    *d = crop;
                    true
                } else {
                    false
                }
            });
        }

        if filtered.is_empty() {
            return Ok(());
        }
        let damage = &filtered[..];

        let program = Shaders::get_from_frame(frame).postprocess_and_clip.clone();
        let uniforms = program
            .is_some()
            .then(|| self.compute_uniforms(crop, frame.transformation()));
        let uniforms = uniforms.as_ref().map_or(&[][..], |x| &x[..]);

        frame.render_texture_from_to(
            &texture,
            Rectangle::from_size(texture.size().to_f64()),
            clamped_dst,
            damage,
            &[],
            // The intermediate texture has the same transform as the frame.
            frame.transformation().invert(),
            self.alpha,
            program.as_ref(),
            uniforms,
        )
    }
}

impl<'render> RenderElement<TtyRenderer<'render>> for FramebufferEffectElement {
    fn capture_framebuffer(
        &self,
        frame: &mut TtyFrame<'_, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), TtyRendererError<'render>> {
        let gles_frame = frame.as_gles_frame();
        RenderElement::<GlesRenderer>::capture_framebuffer(&self, gles_frame, src, dst, cache)?;
        Ok(())
    }

    fn draw(
        &self,
        frame: &mut TtyFrame<'_, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        let gles_frame = frame.as_gles_frame();
        RenderElement::<GlesRenderer>::draw(
            &self,
            gles_frame,
            src,
            dst,
            damage,
            opaque_regions,
            cache,
        )?;
        Ok(())
    }
}

impl Inner {
    fn new(renderer: &mut GlesRenderer) -> Self {
        Inner {
            framebuffer: None,
            blur: Blur::new(renderer),
            intermediate: None,
            ambient: None,
            ambient_is_linear: false,
            capture_rect_t: Rectangle::default(),
            dst_rect_t: Rectangle::default(),
            subregion_damage: Vec::new(),
            capsule_damage: Vec::new(),
        }
    }
}
