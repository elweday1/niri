use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use glam::Mat3;
use sauce_compositor_config::{Config, CustomShaderEffect, CustomShaderRule, ShaderParam, ShaderParamValue};
use smithay::backend::renderer::gles::{
    ffi, Capability, GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformName,
    UniformType, UniformValue,
};
use smithay::backend::renderer::FrameContext as _;

use super::renderer::NiriRenderer;
use super::shader_element::ShaderProgram;
use crate::render_helpers::blur::{user_blur_pass_sources, BlurProgram};
use crate::render_helpers::uniform_contract::FrameUniforms;

pub struct Shaders {
    pub border: Option<ShaderProgram>,
    pub shadow: Option<ShaderProgram>,
    pub clipped_surface: Option<GlesTexProgram>,
    pub postprocess_and_clip: Option<GlesTexProgram>,
    pub resize: Option<ShaderProgram>,
    pub gradient_fade: Option<GlesTexProgram>,
    pub blur: RefCell<Option<BlurProgram>>,
    pub blur_generation: Cell<u64>,
    /// Superseded blur programs kept alive until every `Blur` holding an `Rc` drops it.
    pub retired_blur: RefCell<Vec<BlurProgram>>,
    /// Kernel source the current `blur` program was built from; `None` for the built-in blur.
    pub blur_kernel_source: RefCell<Option<String>>,
    pub custom_resize: RefCell<Option<ShaderProgram>>,
    pub custom_close: RefCell<Option<ShaderProgram>>,
    pub custom_open: RefCell<Option<ShaderProgram>>,
    pub custom_popup_close: RefCell<Option<ShaderProgram>>,
    pub custom_popup_open: RefCell<Option<ShaderProgram>>,
    pub custom_layer_close: RefCell<Option<ShaderProgram>>,
    pub custom_layer_open: RefCell<Option<ShaderProgram>>,
    pub custom_backdrop_effects: RefCell<HashMap<u64, Option<ShaderProgram>>>,
    pub custom_surface_effects: RefCell<HashMap<u64, Option<GlesTexProgram>>>,
    /// Persistent reusable GL FBO handle for `FramebufferEffectElement` blits (avoids per-frame Gen/Delete).
    pub blit_fbo: Cell<u32>,
    /// Persistent reusable GL FBO and quad VBO for Dual-Kawase `Blur::render`.
    pub blur_fbo: Cell<u32>,
    pub blur_vbo: Cell<u32>,
    /// Whether `Fourcc::Abgr16161616f` (`RGBA16F`) linear-light blur pyramid textures are supported and FBO-complete.
    pub supports_fp16_blur: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum ProgramType {
    Border,
    Shadow,
    Resize,
    Close,
    Open,
    PopupClose,
    PopupOpen,
    LayerClose,
    LayerOpen,
}

impl Shaders {
    fn compile(renderer: &mut GlesRenderer) -> Self {
        let _span = tracy_client::span!("Shaders::compile");

        let mut border_uniforms = vec![
            UniformName::new("colorspace", UniformType::_1f),
            UniformName::new("hue_interpolation", UniformType::_1f),
            UniformName::new("color_from", UniformType::_4f),
            UniformName::new("color_to", UniformType::_4f),
            UniformName::new("grad_offset", UniformType::_2f),
            UniformName::new("grad_width", UniformType::_1f),
            UniformName::new("grad_vec", UniformType::_2f),
            UniformName::new("input_to_geo", UniformType::Matrix3x3),
            UniformName::new("geo_size", UniformType::_2f),
            UniformName::new("outer_radius", UniformType::_4f),
            UniformName::new("border_width", UniformType::_1f),
        ];
        border_uniforms.extend(FrameUniforms::state_uniform_names());

        let border = ShaderProgram::compile(
            renderer,
            concat!(
                include_str!("border.frag"),
                include_str!("rounding_alpha.frag")
            ),
            &border_uniforms,
            &[],
        )
        .map_err(|err| {
            warn!("error compiling border shader: {err:?}");
        })
        .ok();

        let mut shadow_uniforms = vec![
            UniformName::new("shadow_color", UniformType::_4f),
            UniformName::new("sigma", UniformType::_1f),
            UniformName::new("input_to_geo", UniformType::Matrix3x3),
            UniformName::new("geo_size", UniformType::_2f),
            UniformName::new("corner_radius", UniformType::_4f),
            UniformName::new("window_input_to_geo", UniformType::Matrix3x3),
            UniformName::new("window_geo_size", UniformType::_2f),
            UniformName::new("window_corner_radius", UniformType::_4f),
        ];
        shadow_uniforms.extend(FrameUniforms::state_uniform_names());

        let shadow = ShaderProgram::compile(
            renderer,
            concat!(
                include_str!("shadow.frag"),
                include_str!("rounding_alpha.frag")
            ),
            &shadow_uniforms,
            &[],
        )
        .map_err(|err| {
            warn!("error compiling shadow shader: {err:?}");
        })
        .ok();

        let clipped_surface = renderer
            .compile_custom_texture_shader(
                concat!(
                    include_str!("clipped_surface.frag"),
                    include_str!("rounding_alpha.frag"),
                    "\nvec4 postprocess(vec4 color) { return color; }",
                ),
                &[
                    UniformName::new("sauce_scale", UniformType::_1f),
                    UniformName::new("geo_size", UniformType::_2f),
                    UniformName::new("corner_radius", UniformType::_4f),
                    UniformName::new("input_to_geo", UniformType::Matrix3x3),
                ],
            )
            .map_err(|err| {
                warn!("error compiling clipped surface shader: {err:?}");
            })
            .ok();

        let postprocess_and_clip = renderer
            .compile_custom_texture_shader(
                concat!(
                    include_str!("clipped_surface.frag"),
                    include_str!("rounding_alpha.frag"),
                    include_str!("postprocess.frag"),
                ),
                &[
                    UniformName::new("sauce_scale", UniformType::_1f),
                    UniformName::new("geo_size", UniformType::_2f),
                    UniformName::new("corner_radius", UniformType::_4f),
                    UniformName::new("input_to_geo", UniformType::Matrix3x3),
                    UniformName::new("noise", UniformType::_1f),
                    UniformName::new("saturation", UniformType::_1f),
                    UniformName::new("bg_color", UniformType::_4f),
                ],
            )
            .map_err(|err| {
                warn!("error compiling postprocess_and_clip shader: {err:?}");
            })
            .ok();

        let resize = compile_resize_program(renderer, include_str!("resize.frag"))
            .map_err(|err| {
                warn!("error compiling resize shader: {err:?}");
            })
            .ok();

        let gradient_fade = renderer
            .compile_custom_texture_shader(
                include_str!("gradient_fade.frag"),
                &[UniformName::new("cutoff", UniformType::_2f)],
            )
            .map_err(|err| {
                warn!("error compiling gradient fade shader: {err:?}");
            })
            .ok();

        let blur = BlurProgram::compile(renderer)
            .map_err(|err| {
                warn!("error compiling blur shaders: {err:?}");
            })
            .ok();

        let supports_fp16_blur = probe_fp16_fbo_support(renderer);

        Self {
            border,
            shadow,
            clipped_surface,
            postprocess_and_clip,
            resize,
            gradient_fade,
            blur: RefCell::new(blur),
            blur_generation: Cell::new(0),
            retired_blur: RefCell::new(Vec::new()),
            blur_kernel_source: RefCell::new(None),
            custom_resize: RefCell::new(None),
            custom_close: RefCell::new(None),
            custom_open: RefCell::new(None),
            custom_popup_close: RefCell::new(None),
            custom_popup_open: RefCell::new(None),
            custom_layer_close: RefCell::new(None),
            custom_layer_open: RefCell::new(None),
            custom_backdrop_effects: RefCell::new(HashMap::new()),
            custom_surface_effects: RefCell::new(HashMap::new()),
            blit_fbo: Cell::new(0),
            blur_fbo: Cell::new(0),
            blur_vbo: Cell::new(0),
            supports_fp16_blur,
        }
    }

    pub fn get_from_frame<'a>(frame: &'a mut GlesFrame<'_, '_>) -> &'a Self {
        let data = frame.egl_context().user_data();
        data.get()
            .expect("shaders::init() must be called when creating the renderer")
    }

    pub fn get(renderer: &mut impl NiriRenderer) -> &Self {
        let renderer = renderer.as_gles_renderer();
        let data = renderer.egl_context().user_data();
        data.get()
            .expect("shaders::init() must be called when creating the renderer")
    }

    pub fn replace_custom_resize_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_resize.replace(program)
    }

    pub fn replace_custom_close_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_close.replace(program)
    }

    pub fn replace_custom_open_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_open.replace(program)
    }

    pub fn replace_custom_popup_close_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_popup_close.replace(program)
    }

    pub fn replace_custom_popup_open_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_popup_open.replace(program)
    }

    pub fn replace_custom_layer_close_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_layer_close.replace(program)
    }

    pub fn replace_custom_layer_open_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_layer_open.replace(program)
    }

    pub fn program(&self, program: ProgramType) -> Option<ShaderProgram> {
        match program {
            ProgramType::Border => self.border.clone(),
            ProgramType::Shadow => self.shadow.clone(),
            ProgramType::Resize => self
                .custom_resize
                .borrow()
                .clone()
                .or_else(|| self.resize.clone()),
            ProgramType::Close => self.custom_close.borrow().clone(),
            ProgramType::Open => self.custom_open.borrow().clone(),
            ProgramType::PopupClose => self.custom_popup_close.borrow().clone(),
            ProgramType::PopupOpen => self.custom_popup_open.borrow().clone(),
            ProgramType::LayerClose => self.custom_layer_close.borrow().clone(),
            ProgramType::LayerOpen => self.custom_layer_open.borrow().clone(),
        }
    }
}

pub fn init(renderer: &mut GlesRenderer) {
    let shaders = Shaders::compile(renderer);
    let data = renderer.egl_context().user_data();
    if !data.insert_if_missing(|| shaders) {
        error!("shaders were already compiled");
    }
}

fn compile_resize_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("resize_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("resize_epilogue.frag"));
    program.push_str(include_str!("rounding_alpha.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("sauce_input_to_curr_geo", UniformType::Matrix3x3),
            UniformName::new("sauce_curr_geo_to_prev_geo", UniformType::Matrix3x3),
            UniformName::new("sauce_curr_geo_to_next_geo", UniformType::Matrix3x3),
            UniformName::new("sauce_curr_geo_size", UniformType::_2f),
            UniformName::new("sauce_geo_to_tex_prev", UniformType::Matrix3x3),
            UniformName::new("sauce_geo_to_tex_next", UniformType::Matrix3x3),
            UniformName::new("sauce_progress", UniformType::_1f),
            UniformName::new("sauce_clamped_progress", UniformType::_1f),
            UniformName::new("sauce_corner_radius", UniformType::_4f),
            UniformName::new("sauce_clip_to_geometry", UniformType::_1f),
        ],
        &["sauce_tex_prev", "sauce_tex_next"],
    )
}

pub fn set_custom_resize_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_resize_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom resize shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_resize_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom resize shader: {err:?}");
        }
    }
}

fn compile_close_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("close_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("close_epilogue.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("sauce_input_to_geo", UniformType::Matrix3x3),
            UniformName::new("sauce_geo_size", UniformType::_2f),
            UniformName::new("sauce_geo_to_tex", UniformType::Matrix3x3),
            UniformName::new("sauce_progress", UniformType::_1f),
            UniformName::new("sauce_clamped_progress", UniformType::_1f),
            UniformName::new("sauce_random_seed", UniformType::_1f),
            UniformName::new("sauce_popup_pivot", UniformType::_2f),
            UniformName::new("sauce_popup_dir", UniformType::_2f),
            UniformName::new("sauce_origin_rect", UniformType::_4f),
            UniformName::new("sauce_has_origin", UniformType::_1f),
        ],
        &["sauce_tex"],
    )
}

pub fn set_custom_close_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_close_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom close shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_close_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom close shader: {err:?}");
        }
    }
}

fn compile_open_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("open_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("open_epilogue.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("sauce_input_to_geo", UniformType::Matrix3x3),
            UniformName::new("sauce_geo_size", UniformType::_2f),
            UniformName::new("sauce_geo_to_tex", UniformType::Matrix3x3),
            UniformName::new("sauce_progress", UniformType::_1f),
            UniformName::new("sauce_clamped_progress", UniformType::_1f),
            UniformName::new("sauce_random_seed", UniformType::_1f),
            UniformName::new("sauce_popup_pivot", UniformType::_2f),
            UniformName::new("sauce_popup_dir", UniformType::_2f),
            UniformName::new("sauce_origin_rect", UniformType::_4f),
            UniformName::new("sauce_has_origin", UniformType::_1f),
        ],
        &["sauce_tex"],
    )
}

pub fn set_custom_open_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_open_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom open shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_open_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom open shader: {err:?}");
        }
    }
}

pub fn set_custom_popup_close_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_close_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom popup close shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_popup_close_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom popup close shader: {err:?}");
        }
    }
}

pub fn set_custom_popup_open_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_open_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom popup open shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_popup_open_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom popup open shader: {err:?}");
        }
    }
}

fn replace_transition_shader(
    renderer: &mut GlesRenderer,
    src: Option<&str>,
    label: &str,
    compile: fn(&mut GlesRenderer, &str) -> Result<ShaderProgram, GlesError>,
    replace: fn(&Shaders, Option<ShaderProgram>) -> Option<ShaderProgram>,
) {
    let program = if let Some(src) = src {
        match compile(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom {label} shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = replace(Shaders::get(renderer), program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom {label} shader: {err:?}");
        }
    }
}

pub fn set_custom_layer_close_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    replace_transition_shader(
        renderer,
        src,
        "layer close",
        compile_close_program,
        Shaders::replace_custom_layer_close_program,
    );
}

pub fn set_custom_layer_open_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    replace_transition_shader(
        renderer,
        src,
        "layer open",
        compile_open_program,
        Shaders::replace_custom_layer_open_program,
    );
}

pub fn shader_param_to_uniform(param: &ShaderParam) -> Uniform<'static> {
    let name: Cow<'static, str> = Cow::Owned(param.name.clone());
    match param.value {
        ShaderParamValue::Float(v) => Uniform::new(name, v),
        ShaderParamValue::Vec2(v) => Uniform::new(name, v),
        ShaderParamValue::Vec3(v) => Uniform::new(name, v),
        ShaderParamValue::Vec4(v) => Uniform::new(name, v),
    }
}

fn shader_param_uniform_name(param: &ShaderParam) -> UniformName<'static> {
    let ty = match param.value {
        ShaderParamValue::Float(_) => UniformType::_1f,
        ShaderParamValue::Vec2(_) => UniformType::_2f,
        ShaderParamValue::Vec3(_) => UniformType::_3f,
        ShaderParamValue::Vec4(_) => UniformType::_4f,
    };
    UniformName::new(param.name.clone(), ty)
}

fn shader_declares_uniform(src: &str, name: &str) -> bool {
    for raw_line in src.lines() {
        let line = raw_line.split("//").next().unwrap_or("");
        let mut tokens = line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|t| !t.is_empty());
        if tokens.next() != Some("uniform") {
            continue;
        }
        // Skip optional precision qualifier (`highp`, `mediump`, `lowp`) and GLSL type name.
        for tok in tokens {
            if tok == name {
                return true;
            }
        }
    }
    false
}

fn build_param_uniform_decls(src: &str, params: &[ShaderParam]) -> String {
    let mut decls = String::new();
    for p in params {
        if !shader_declares_uniform(src, &p.name) {
            decls.push_str("uniform ");
            decls.push_str(p.value.glsl_type());
            decls.push(' ');
            decls.push_str(&p.name);
            decls.push_str(";\n");
        }
    }
    decls
}

fn compile_backdrop_effect_program(
    renderer: &mut GlesRenderer,
    effect: &CustomShaderEffect,
) -> Result<ShaderProgram, GlesError> {
    let mut program = String::with_capacity(
        include_str!("backdrop_prelude.frag").len()
            + effect.source.len()
            + include_str!("backdrop_epilogue.frag").len()
            + 256,
    );
    program.push_str(include_str!("backdrop_prelude.frag"));
    program.push_str(&build_param_uniform_decls(&effect.source, &effect.params));
    program.push_str(&effect.source);
    program.push_str(include_str!("backdrop_epilogue.frag"));

    let mut uniforms = vec![
        UniformName::new("sauce_input_to_geo", UniformType::Matrix3x3),
        UniformName::new("sauce_v_to_tex", UniformType::Matrix3x3),
        UniformName::new("sauce_geo_to_tex_x", UniformType::_2f),
        UniformName::new("sauce_geo_to_tex_y", UniformType::_2f),
        UniformName::new("sauce_geo_size", UniformType::_2f),
        UniformName::new("sauce_corner_radius", UniformType::_4f),
        UniformName::new("sauce_tex_uv_min", UniformType::_2f),
        UniformName::new("sauce_tex_uv_max", UniformType::_2f),
        UniformName::new("sauce_time", UniformType::_1f),
        UniformName::new("sauce_noise", UniformType::_1f),
        UniformName::new("sauce_saturation", UniformType::_1f),
        UniformName::new("sauce_accent_rgb", UniformType::_3f),
        UniformName::new("sauce_light_mode", UniformType::_1f),
        UniformName::new("sauce_reactive_energy", UniformType::_1f),
        UniformName::new("sauce_ambient_is_linear", UniformType::_1f),
    ];
    for param in effect.params.iter() {
        uniforms.push(shader_param_uniform_name(param));
    }

    ShaderProgram::compile(
        renderer,
        &program,
        &uniforms,
        &["sauce_tex_blur", "sauce_tex_sharp", "sauce_tex_ambient"],
    )
}

fn probe_fp16_fbo_support(renderer: &mut GlesRenderer) -> bool {
    if !renderer.capabilities().contains(&Capability::_10Bit) {
        return false;
    }

    let ok = renderer.with_context(|gl| unsafe {
        while gl.GetError() != ffi::NO_ERROR {}

        let mut tex = 0u32;
        let mut fbo = 0u32;
        let mut prev_fbo = 0i32;
        gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut prev_fbo);

        gl.GenTextures(1, &mut tex);
        gl.BindTexture(ffi::TEXTURE_2D, tex);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
        gl.TexImage2D(
            ffi::TEXTURE_2D,
            0,
            ffi::RGBA16F as i32,
            2,
            2,
            0,
            ffi::RGBA,
            ffi::HALF_FLOAT,
            std::ptr::null(),
        );

        gl.GenFramebuffers(1, &mut fbo);
        gl.BindFramebuffer(ffi::FRAMEBUFFER, fbo);
        gl.FramebufferTexture2D(
            ffi::FRAMEBUFFER,
            ffi::COLOR_ATTACHMENT0,
            ffi::TEXTURE_2D,
            tex,
            0,
        );

        let complete =
            gl.CheckFramebufferStatus(ffi::FRAMEBUFFER) == ffi::FRAMEBUFFER_COMPLETE;
        let err = gl.GetError();

        gl.FramebufferTexture2D(
            ffi::FRAMEBUFFER,
            ffi::COLOR_ATTACHMENT0,
            ffi::TEXTURE_2D,
            0,
            0,
        );
        gl.BindFramebuffer(ffi::FRAMEBUFFER, prev_fbo as u32);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
        gl.DeleteFramebuffers(1, &fbo);
        gl.DeleteTextures(1, &tex);

        complete && err == ffi::NO_ERROR
    });

    ok.unwrap_or(false)
}

fn compile_surface_effect_program(
    renderer: &mut GlesRenderer,
    effect: &CustomShaderEffect,
) -> Result<GlesTexProgram, GlesError> {
    let mut program = String::with_capacity(
        include_str!("surface_prelude.frag").len()
            + effect.source.len()
            + include_str!("surface_epilogue.frag").len()
            + include_str!("rounding_alpha.frag").len()
            + 256,
    );
    program.push_str(include_str!("surface_prelude.frag"));
    program.push_str(&build_param_uniform_decls(&effect.source, &effect.params));
    program.push_str(&effect.source);
    program.push_str(include_str!("surface_epilogue.frag"));
    program.push_str(include_str!("rounding_alpha.frag"));

    let mut uniforms = vec![
        UniformName::new("sauce_scale", UniformType::_1f),
        UniformName::new("sauce_geo_size", UniformType::_2f),
        UniformName::new("sauce_corner_radius", UniformType::_4f),
        UniformName::new("sauce_input_to_geo", UniformType::Matrix3x3),
        UniformName::new("sauce_geo_to_tex_x", UniformType::_2f),
        UniformName::new("sauce_geo_to_tex_y", UniformType::_2f),
        UniformName::new("sauce_clip_to_geometry", UniformType::_1f),
    ];
    uniforms.extend(FrameUniforms::state_uniform_names());
    for param in effect.params.iter() {
        uniforms.push(shader_param_uniform_name(param));
    }

    renderer.compile_custom_texture_shader(&program, &uniforms)
}

/// Look up (or lazily compile and cache) a custom backdrop shader for `effect`.
pub fn get_or_compile_backdrop_effect(
    frame: &mut GlesFrame<'_, '_>,
    effect: &CustomShaderEffect,
) -> Option<ShaderProgram> {
    let key = effect.program_cache_key();
    {
        let shaders = Shaders::get_from_frame(frame);
        if let Some(cached) = shaders.custom_backdrop_effects.borrow().get(&key) {
            return cached.clone();
        }
    }

    let compiled = {
        let mut guard = frame.renderer();
        match compile_backdrop_effect_program(guard.as_mut(), effect) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom backdrop shader: {err:?}");
                None
            }
        }
    };

    Shaders::get_from_frame(frame)
        .custom_backdrop_effects
        .borrow_mut()
        .insert(key, compiled.clone());
    compiled
}

/// Look up (or lazily compile and cache) a custom surface shader for `effect`.
pub fn get_or_compile_surface_effect(
    renderer: &mut impl NiriRenderer,
    effect: &CustomShaderEffect,
) -> Option<GlesTexProgram> {
    let renderer = renderer.as_gles_renderer();
    let key = effect.program_cache_key();
    if let Some(cached) = Shaders::get(renderer)
        .custom_surface_effects
        .borrow()
        .get(&key)
    {
        return cached.clone();
    }

    let compiled = match compile_surface_effect_program(renderer, effect) {
        Ok(program) => Some(program),
        Err(err) => {
            warn!("error compiling custom surface shader: {err:?}");
            None
        }
    };

    Shaders::get(renderer)
        .custom_surface_effects
        .borrow_mut()
        .insert(key, compiled.clone());
    compiled
}

/// Destroy any retired blur programs that are no longer referenced by any `Blur` instance.
pub fn reap_retired_blur_programs(renderer: &mut GlesRenderer) {
    let to_destroy: Vec<BlurProgram> = {
        let shaders = Shaders::get(renderer);
        let mut retired = shaders.retired_blur.borrow_mut();
        if retired.is_empty() {
            return;
        }
        let mut ready = Vec::new();
        let mut i = 0;
        while i < retired.len() {
            if retired[i].strong_count() == 1 {
                ready.push(retired.swap_remove(i));
            } else {
                i += 1;
            }
        }
        ready
    };

    for program in to_destroy {
        if let Err(err) = program.destroy(renderer) {
            warn!("error destroying retired blur program: {err:?}");
        }
    }
}

/// Pre-compile all custom backdrop/surface shaders referenced in `config` and destroy stale
/// GPU programs from previous config reloads so live shader iteration leaks zero GL objects.
/// Swaps the blur program for one built from a user kernel, or back to the built-in blur. A kernel
/// that fails to compile keeps the built-in blur.
pub fn sync_blur_kernel(renderer: &mut GlesRenderer, kernel: Option<&str>) {
    reap_retired_blur_programs(renderer);

    let current = Shaders::get(renderer).blur_kernel_source.borrow().clone();
    if current.as_deref() == kernel {
        return;
    }

    let user = kernel.map(|src| {
        user_blur_pass_sources(src)
            .and_then(|(down, up)| BlurProgram::compile_sources(renderer, &down, &up))
    });
    let program = match user {
        Some(Ok(program)) => Some(program),
        Some(Err(err)) => {
            warn!("blur kernel rejected, using the built-in blur: {err:?}");
            BlurProgram::compile(renderer).ok()
        }
        None => BlurProgram::compile(renderer).ok(),
    };

    {
        let shaders = Shaders::get(renderer);
        *shaders.blur_kernel_source.borrow_mut() = kernel.map(str::to_owned);
        if let Some(program) = program {
            if let Some(prev) = shaders.blur.replace(Some(program)) {
                shaders.retired_blur.borrow_mut().push(prev);
            }
            shaders.blur_generation.set(shaders.blur_generation.get() + 1);
        }
    }

    reap_retired_blur_programs(renderer);
}

pub fn sync_custom_effect_programs(renderer: &mut GlesRenderer, config: &Config) {
    sync_blur_kernel(renderer, config.blur_kernel.as_deref());

    let mut backdrop_effects: HashMap<u64, CustomShaderEffect> = HashMap::new();
    let mut surface_effects: HashMap<u64, CustomShaderEffect> = HashMap::new();

    let collect_rule = |rule: &CustomShaderRule, dst: &mut HashMap<u64, CustomShaderEffect>| {
        if let CustomShaderRule::Set(eff) = rule {
            dst.entry(eff.program_cache_key())
                .or_insert_with(|| eff.clone());
        }
    };

    for wr in &config.window_rules {
        collect_rule(&wr.background_effect.shader, &mut backdrop_effects);
        collect_rule(&wr.popups.background_effect.shader, &mut backdrop_effects);
        collect_rule(&wr.surface_shader, &mut surface_effects);
        collect_rule(&wr.popups.surface_shader, &mut surface_effects);
    }
    for lr in &config.layer_rules {
        collect_rule(&lr.background_effect.shader, &mut backdrop_effects);
        collect_rule(&lr.popups.background_effect.shader, &mut backdrop_effects);
        collect_rule(&lr.surface_shader, &mut surface_effects);
        collect_rule(&lr.popups.surface_shader, &mut surface_effects);
    }

    // Collect keys that exist in cache but are no longer referenced by any base rule.
    // Note: patched rule variants (if any) re-compile lazily on first render; pruning on
    // reload guarantees edited shader files never accumulate stale GPU programs.
    let active_backdrop_keys: HashSet<u64> = backdrop_effects.keys().copied().collect();
    let stale_backdrop: Vec<ShaderProgram> = {
        let shaders = Shaders::get(renderer);
        let mut cache = shaders.custom_backdrop_effects.borrow_mut();
        let stale_keys: Vec<u64> = cache
            .keys()
            .copied()
            .filter(|k| !active_backdrop_keys.contains(k))
            .collect();
        stale_keys
            .into_iter()
            .filter_map(|k| cache.remove(&k).flatten())
            .collect()
    };
    for prev in stale_backdrop {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying stale custom backdrop shader: {err:?}");
        }
    }

    // Prune stale surface programs (GlesTexProgram is refcounted & cleaned up on drop).
    let active_surface_keys: HashSet<u64> = surface_effects.keys().copied().collect();
    {
        let shaders = Shaders::get(renderer);
        shaders
            .custom_surface_effects
            .borrow_mut()
            .retain(|k, _| active_surface_keys.contains(k));
    }

    // Pre-compile any new backdrop programs.
    for (key, effect) in backdrop_effects {
        let already = Shaders::get(renderer)
            .custom_backdrop_effects
            .borrow()
            .contains_key(&key);
        if !already {
            let compiled = match compile_backdrop_effect_program(renderer, &effect) {
                Ok(p) => Some(p),
                Err(err) => {
                    warn!("error compiling custom backdrop shader: {err:?}");
                    None
                }
            };
            Shaders::get(renderer)
                .custom_backdrop_effects
                .borrow_mut()
                .insert(key, compiled);
        }
    }

    // Pre-compile any new surface programs.
    for (key, effect) in surface_effects {
        let already = Shaders::get(renderer)
            .custom_surface_effects
            .borrow()
            .contains_key(&key);
        if !already {
            let compiled = match compile_surface_effect_program(renderer, &effect) {
                Ok(p) => Some(p),
                Err(err) => {
                    warn!("error compiling custom surface shader: {err:?}");
                    None
                }
            };
            Shaders::get(renderer)
                .custom_surface_effects
                .borrow_mut()
                .insert(key, compiled);
        }
    }
}

pub fn mat3_uniform(name: &str, mat: Mat3) -> Uniform<'_> {
    Uniform::new(
        name,
        UniformValue::Matrix3x3 {
            matrices: vec![mat.to_cols_array()],
            transpose: false,
        },
    )
}
