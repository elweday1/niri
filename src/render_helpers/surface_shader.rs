use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};
use sauce_compositor_config::{CornerRadius, CustomShaderEffect};
use smithay::backend::renderer::buffer_y_inverted;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use super::renderer::{AsGlesFrame as _, NiriRenderer};
use super::shaders::{mat3_uniform, shader_param_to_uniform};
use super::uniform_contract::{FrameUniforms, CONTRACT_V1_STATE_UNIFORM_NAMES};
use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};

/// Renders a Wayland surface through a user-provided hot-reloadable GLSL fragment shader
/// (`surface-shader` in `window-rule`, `layer-rule`, or `popups`), optionally applying
/// rounded-corner geometry clipping in the same single GPU pass.
#[derive(Debug)]
pub struct SurfaceShaderRenderElement<R: NiriRenderer> {
    inner: WaylandSurfaceRenderElement<R>,
    program: GlesTexProgram,
    effect: CustomShaderEffect,
    corner_radius: CornerRadius,
    geometry: Rectangle<f64, Logical>,
    clip_to_geometry: bool,
    scale: f32,
    frame_uniforms: FrameUniforms,
}

impl<R: NiriRenderer> SurfaceShaderRenderElement<R> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        elem: WaylandSurfaceRenderElement<R>,
        scale: Scale<f64>,
        geometry: Rectangle<f64, Logical>,
        program: GlesTexProgram,
        effect: CustomShaderEffect,
        corner_radius: CornerRadius,
        clip_to_geometry: bool,
        time: f32,
        is_focused: bool,
        is_urgent: bool,
    ) -> Self {
        let geo_w = (geometry.size.w as f32).max(1.0);
        let geo_h = (geometry.size.h as f32).max(1.0);
        Self {
            inner: elem,
            program,
            effect,
            corner_radius,
            geometry,
            clip_to_geometry,
            scale: scale.x as f32,
            frame_uniforms: FrameUniforms {
                focused: is_focused,
                urgent: is_urgent,
                time,
                size: [geo_w, geo_h],
                ..FrameUniforms::default()
            },
        }
    }

    pub fn with_frame_uniforms(mut self, frame_uniforms: FrameUniforms) -> Self {
        self.frame_uniforms = frame_uniforms;
        self
    }

    fn compute_uniforms(&self) -> Vec<Uniform<'static>> {
        let scale = Scale::from(f64::from(self.scale));
        let elem_geo = self.inner.geometry(scale);

        let elem_geo_loc = Vec2::new(elem_geo.loc.x as f32, elem_geo.loc.y as f32);
        let elem_geo_size = Vec2::new(
            (elem_geo.size.w as f32).max(1.0),
            (elem_geo.size.h as f32).max(1.0),
        );

        let geo = self.geometry.to_physical_precise_round(scale);
        let geo_loc = Vec2::new(geo.loc.x, geo.loc.y);
        let geo_size_phys = Vec2::new(geo.size.w.max(1.0), geo.size.h.max(1.0));

        let buf_size = self.inner.buffer_size();
        let buf_size = Vec2::new(
            (buf_size.w as f32).max(1.0),
            (buf_size.h as f32).max(1.0),
        );

        let view = self.inner.view();
        let src_loc = Vec2::new(view.src.loc.x as f32, view.src.loc.y as f32);
        let src_size = Vec2::new(
            (view.src.size.w as f32).max(1e-3),
            (view.src.size.h as f32).max(1e-3),
        );

        let transform = match self.inner.transform() {
            Transform::_90 => Transform::_270,
            Transform::_270 => Transform::_90,
            x => x,
        };
        let transform_matrix = Mat3::from_translation(Vec2::new(0.5, 0.5))
            * transform.matrix()
            * Mat3::from_translation(-Vec2::new(0.5, 0.5));

        let y_invert = if buffer_y_inverted(self.inner.buffer()).unwrap_or(false) {
            Mat3::from_translation(Vec2::new(0., 1.)) * Mat3::from_scale(Vec2::new(1., -1.))
        } else {
            Mat3::IDENTITY
        };

        let input_to_geo = transform_matrix
            * Mat3::from_scale(elem_geo_size / geo_size_phys)
            * Mat3::from_translation((elem_geo_loc - geo_loc) / elem_geo_size)
            * Mat3::from_scale(buf_size / src_size)
            * Mat3::from_translation(-src_loc / buf_size)
            * y_invert;

        let geo_w = (self.geometry.size.w as f32).max(1.0);
        let geo_h = (self.geometry.size.h as f32).max(1.0);
        let geo_to_input = if input_to_geo.determinant().abs() > 1e-8 {
            input_to_geo.inverse()
        } else {
            Mat3::IDENTITY
        };
        let geo_to_tex_x = (geo_to_input * Vec3::new(1.0 / geo_w, 0.0, 0.0)).xy();
        let geo_to_tex_y = (geo_to_input * Vec3::new(0.0, 1.0 / geo_h, 0.0)).xy();

        let mut uniforms =
            Vec::with_capacity(7 + CONTRACT_V1_STATE_UNIFORM_NAMES.len() + self.effect.params.len());
        uniforms.push(Uniform::new("sauce_scale", self.scale));
        uniforms.push(Uniform::new("sauce_geo_size", [geo_w, geo_h]));
        uniforms.push(Uniform::new(
            "sauce_corner_radius",
            <[f32; 4]>::from(self.corner_radius),
        ));
        uniforms.push(mat3_uniform("sauce_input_to_geo", input_to_geo));
        uniforms.push(Uniform::new("sauce_geo_to_tex_x", geo_to_tex_x.to_array()));
        uniforms.push(Uniform::new("sauce_geo_to_tex_y", geo_to_tex_y.to_array()));
        uniforms.push(Uniform::new(
            "sauce_clip_to_geometry",
            if self.clip_to_geometry { 1.0f32 } else { 0.0f32 },
        ));
        self.frame_uniforms.push_state_uniforms(&mut uniforms);
        for param in self.effect.params.iter() {
            uniforms.push(shader_param_to_uniform(param));
        }
        uniforms
    }
}

impl<R: NiriRenderer> Element for SurfaceShaderRenderElement<R> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        // Only repaint every frame when the shader actually reads `sauce_time`;
        // static shaders preserve incremental surface damage.
        if self.effect.animated
            && crate::render_helpers::uniform_contract::source_uses_identifier(
                &self.effect.source,
                "sauce_time",
            )
        {
            let size = self.inner.geometry(scale).size;
            return DamageSet::from_slice(&[Rectangle::from_size(size)]);
        }

        let damage = self.inner.damage_since(scale, commit);
        if self.clip_to_geometry {
            let mut geo = self.geometry.to_physical_precise_round(scale);
            geo.loc -= self.geometry(scale).loc;
            damage
                .into_iter()
                .filter_map(|rect| rect.intersection(geo))
                .collect()
        } else {
            damage
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // Custom surface shaders may modulate alpha unless they explicitly opt into `preserves-alpha`.
        if !self.effect.preserves_alpha {
            return OpaqueRegions::default();
        }

        let regions = self.inner.opaque_regions(scale);
        if !self.clip_to_geometry {
            return regions;
        }

        let mut geo = self.geometry.to_physical_precise_round(scale);
        geo.loc -= self.geometry(scale).loc;
        let regions = regions
            .into_iter()
            .filter_map(|rect| rect.intersection(geo));

        if self.corner_radius == CornerRadius::default() {
            regions.collect()
        } else {
            let tl = f64::from(self.corner_radius.top_left);
            let tr = f64::from(self.corner_radius.top_right);
            let br = f64::from(self.corner_radius.bottom_right);
            let bl = f64::from(self.corner_radius.bottom_left);
            let g = self.geometry;
            let corners = [
                Rectangle::new(g.loc, Size::from((tl, tl))),
                Rectangle::new(
                    Point::from((g.loc.x + g.size.w - tr, g.loc.y)),
                    Size::from((tr, tr)),
                ),
                Rectangle::new(
                    Point::from((g.loc.x + g.size.w - br, g.loc.y + g.size.h - br)),
                    Size::from((br, br)),
                ),
                Rectangle::new(
                    Point::from((g.loc.x, g.loc.y + g.size.h - bl)),
                    Size::from((bl, bl)),
                ),
            ];
            let elem_loc = self.geometry(scale).loc;
            let corners = corners.into_iter().map(|rect| {
                let mut rect = rect.to_physical_precise_up(scale);
                rect.loc -= elem_loc;
                rect
            });
            OpaqueRegions::from_slice(&Rectangle::subtract_rects_many(regions, corners))
        }
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        // Prevent direct scanout from bypassing the custom fragment shader.
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for SurfaceShaderRenderElement<GlesRenderer> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.override_default_tex_program(self.program.clone(), self.compute_uniforms());
        RenderElement::<GlesRenderer>::draw(
            &self.inner,
            frame,
            src,
            dst,
            damage,
            opaque_regions,
            cache,
        )?;
        frame.clear_tex_program_override();
        Ok(())
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

impl<'render> RenderElement<TtyRenderer<'render>>
    for SurfaceShaderRenderElement<TtyRenderer<'render>>
{
    fn draw(
        &self,
        frame: &mut TtyFrame<'render, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        frame
            .as_gles_frame()
            .override_default_tex_program(self.program.clone(), self.compute_uniforms());
        RenderElement::draw(&self.inner, frame, src, dst, damage, opaque_regions, cache)?;
        frame.as_gles_frame().clear_tex_program_override();
        Ok(())
    }

    fn underlying_storage(
        &self,
        _renderer: &mut TtyRenderer<'render>,
    ) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
