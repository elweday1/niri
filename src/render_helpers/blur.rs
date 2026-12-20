use std::cmp::max;
use std::ffi::CStr;
use std::iter::{once, zip};
use std::rc::Rc;

use anyhow::{ensure, Context as _};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{ffi, link_program, GlesError, GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Renderer as _, Texture as _};
use smithay::gpu_span_location;
use smithay::utils::{Buffer, Size};

use crate::render_helpers::shaders::Shaders;

#[derive(Debug)]
pub struct Blur {
    program: BlurProgram,
    /// Generation of `program`. A new kernel bumps the generation, so `Blur` is recreated.
    generation: u64,
    /// Context ID of the renderer that created the program and the textures.
    renderer_context_id: ContextId<GlesTexture>,
    /// Output texture followed by intermediate textures, large to small.
    ///
    /// Created lazily and stored here to avoid recreating blur textures frequently.
    textures: Vec<GlesTexture>,
    /// Whether intermediate pyramid levels use linear-light FP16 (`RGBA16F`) textures.
    use_fp16: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct BlurOptions {
    pub passes: u8,
    pub offset: f64,
}

impl From<sauce_compositor_config::Blur> for BlurOptions {
    fn from(config: sauce_compositor_config::Blur) -> Self {
        Self {
            passes: config.passes,
            offset: config.offset,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlurProgram(Rc<BlurProgramInner>);

#[derive(Debug)]
struct BlurProgramInner {
    down: BlurProgramInternal,
    up: BlurProgramInternal,
}

#[derive(Debug)]
struct BlurProgramInternal {
    program: ffi::types::GLuint,
    uniform_tex: ffi::types::GLint,
    uniform_half_pixel: ffi::types::GLint,
    uniform_offset: ffi::types::GLint,
    uniform_pass_flag: ffi::types::GLint,
    attrib_vert: ffi::types::GLint,
}

unsafe fn compile_program(
    gl: &ffi::Gles2,
    src: &str,
    pass_flag_name: &CStr,
) -> Result<BlurProgramInternal, GlesError> {
    let program = unsafe { link_program(gl, include_str!("shaders/blur.vert"), src)? };

    let vert = c"vert";
    let tex = c"tex";
    let half_pixel = c"half_pixel";
    let offset = c"offset";

    Ok(BlurProgramInternal {
        program,
        uniform_tex: gl.GetUniformLocation(program, tex.as_ptr()),
        uniform_half_pixel: gl.GetUniformLocation(program, half_pixel.as_ptr()),
        uniform_offset: gl.GetUniformLocation(program, offset.as_ptr()),
        uniform_pass_flag: gl.GetUniformLocation(program, pass_flag_name.as_ptr()),
        attrib_vert: gl.GetAttribLocation(program, vert.as_ptr()),
    })
}

impl BlurProgram {
    pub fn compile(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        Self::compile_sources(
            renderer,
            include_str!("shaders/blur_down.frag"),
            include_str!("shaders/blur_up.frag"),
        )
    }

    pub fn compile_sources(
        renderer: &mut GlesRenderer,
        down_src: &str,
        up_src: &str,
    ) -> anyhow::Result<Self> {
        renderer
            .with_context(move |gl| unsafe {
                let down = compile_program(gl, down_src, c"is_first_pass")
                    .context("error compiling blur_down shader")?;
                let up = compile_program(gl, up_src, c"is_last_pass")
                    .context("error compiling blur_up shader")?;
                Ok(Self(Rc::new(BlurProgramInner { down, up })))
            })
            .context("error making GL context current")?
    }

    pub fn strong_count(&self) -> usize {
        Rc::strong_count(&self.0)
    }

    pub fn destroy(self, renderer: &mut GlesRenderer) -> Result<(), GlesError> {
        let Ok(inner) = Rc::try_unwrap(self.0) else {
            return Ok(());
        };
        renderer.with_context(move |gl| unsafe {
            gl.DeleteProgram(inner.down.program);
            gl.DeleteProgram(inner.up.program);
        })
    }
}

impl Blur {
    pub fn new(renderer: &mut GlesRenderer) -> Option<Self> {
        crate::render_helpers::shaders::reap_retired_blur_programs(renderer);
        let shaders = Shaders::get(renderer);
        let program = shaders.blur.borrow().clone()?;
        let generation = shaders.blur_generation.get();
        let use_fp16 = shaders.supports_fp16_blur;
        Some(Self {
            program,
            generation,
            renderer_context_id: renderer.context_id(),
            textures: Vec::new(),
            use_fp16,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn uses_fp16(&self) -> bool {
        self.use_fp16
    }

    pub fn ambient_texture(&self) -> Option<GlesTexture> {
        self.textures.last().cloned()
    }

    pub fn context_id(&self) -> ContextId<GlesTexture> {
        self.renderer_context_id.clone()
    }

    pub fn prepare_textures(
        &mut self,
        mut create_texture: impl FnMut(Fourcc, Size<i32, Buffer>) -> Result<GlesTexture, GlesError>,
        source: &GlesTexture,
        options: BlurOptions,
    ) -> anyhow::Result<()> {
        let _span = tracy_client::span!("Blur::prepare_textures");

        let passes = options.passes.clamp(1, 31) as usize;
        let size = source.size();

        if let Some(output) = self.textures.first_mut() {
            let old_size = output.size();
            if old_size != size {
                trace!(
                    "recreating textures: output size changed from {} × {} to {} × {}",
                    old_size.w,
                    old_size.h,
                    size.w,
                    size.h
                );
                self.textures.clear();
            } else if !output.is_unique_reference() {
                debug!("recreating textures: not unique",);
                // We only need to recreate the output texture here, but this case shouldn't really
                // happen anyway, and this is simpler.
                self.textures.clear();
            }
        }

        // Create any missing textures. Level 0 stays 8-bit sRGB; intermediate mip levels use FP16
        // linear optical light when supported so bright highlights never fringe or band.
        let mut w = size.w;
        let mut h = size.h;
        for i in 0..=passes {
            let level_size = Size::new(w, h);
            w = max(1, w / 2);
            h = max(1, h / 2);

            if self.textures.len() > i {
                // This texture already exists.
                continue;
            }

            let format = if i > 0 && self.use_fp16 {
                Fourcc::Abgr16161616f
            } else {
                Fourcc::Abgr8888
            };

            let texture: GlesTexture = match create_texture(format, level_size) {
                Ok(tex) => tex,
                Err(err) if i > 0 && self.use_fp16 => {
                    warn!(
                        "FP16 blur texture creation failed ({err:?}), falling back to 8-bit sRGB"
                    );
                    self.use_fp16 = false;
                    // Rebuild all intermediate mip levels cleanly in 8-bit sRGB.
                    return self.prepare_textures_8bit(create_texture, size, passes);
                }
                Err(err) => return Err(err).context("error creating texture")?,
            };
            self.textures.push(texture);
        }

        // Drop any no longer needed textures.
        self.textures.drain(passes + 1..);

        Ok(())
    }

    fn prepare_textures_8bit(
        &mut self,
        mut create_texture: impl FnMut(Fourcc, Size<i32, Buffer>) -> Result<GlesTexture, GlesError>,
        size: Size<i32, Buffer>,
        passes: usize,
    ) -> anyhow::Result<()> {
        self.textures.clear();
        let mut w = size.w;
        let mut h = size.h;
        for _ in 0..=passes {
            let level_size = Size::new(w, h);
            w = max(1, w / 2);
            h = max(1, h / 2);
            let texture =
                create_texture(Fourcc::Abgr8888, level_size).context("error creating texture")?;
            self.textures.push(texture);
        }
        Ok(())
    }

    pub fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        options: BlurOptions,
    ) -> anyhow::Result<GlesTexture> {
        let _span = tracy_client::span!("Blur::render");
        trace!("rendering blur");

        ensure!(
            renderer.context_id() == self.renderer_context_id,
            "wrong renderer"
        );

        let passes = options.passes.clamp(1, 31) as usize;
        let size = source.size();

        ensure!(
            self.textures.len() == passes + 1,
            "wrong textures len: expected {}, got {}",
            passes + 1,
            self.textures.len()
        );

        let output = &mut self.textures[0];
        ensure!(
            output.size() == size,
            "wrong output texture size: expected {size:?}, got {:?}",
            output.size()
        );

        ensure!(
            output.is_unique_reference(),
            "output texture has a non-unique reference"
        );

        let (cached_fbo, cached_vbo) = {
            let shaders = Shaders::get(renderer);
            (shaders.blur_fbo.get(), shaders.blur_vbo.get())
        };
        let mut allocated_fbo = cached_fbo;
        let mut allocated_vbo = cached_vbo;
        let linear_pipeline = self.use_fp16;

        renderer.with_profiled_context(gpu_span_location!("Blur::render"), |gl| unsafe {
            while gl.GetError() != ffi::NO_ERROR {}

            gl.Disable(ffi::BLEND);
            gl.Disable(ffi::SCISSOR_TEST);

            gl.ActiveTexture(ffi::TEXTURE0);

            if allocated_fbo == 0 {
                gl.GenFramebuffers(1, &mut allocated_fbo as *mut _);
            }
            gl.BindFramebuffer(ffi::FRAMEBUFFER, allocated_fbo);

            if allocated_vbo == 0 {
                let vertices: [f32; 12] =
                    [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0];
                gl.GenBuffers(1, &mut allocated_vbo as *mut _);
                gl.BindBuffer(ffi::ARRAY_BUFFER, allocated_vbo);
                gl.BufferData(
                    ffi::ARRAY_BUFFER,
                    std::mem::size_of_val(&vertices) as _,
                    vertices.as_ptr().cast(),
                    ffi::STATIC_DRAW,
                );
            } else {
                gl.BindBuffer(ffi::ARRAY_BUFFER, allocated_vbo);
            }

            let program = &self.program.0.down;
            gl.UseProgram(program.program);
            gl.Uniform1i(program.uniform_tex, 0);
            gl.Uniform1f(program.uniform_offset, options.offset as f32);

            gl.EnableVertexAttribArray(program.attrib_vert as u32);
            gl.VertexAttribPointer(
                program.attrib_vert as u32,
                2,
                ffi::FLOAT,
                ffi::FALSE,
                0,
                std::ptr::null(),
            );

            let src = once(source).chain(&self.textures[1..]);
            let dst = &self.textures[1..];
            for (idx, (src, dst)) in zip(src, dst).enumerate() {
                let dst_size = dst.size();
                let w = dst_size.w;
                let h = dst_size.h;
                gl.Viewport(0, 0, w, h);

                // During downsampling, half_pixel is half of the destination pixel.
                gl.Uniform2f(program.uniform_half_pixel, 0.5 / w as f32, 0.5 / h as f32);
                gl.Uniform1f(
                    program.uniform_pass_flag,
                    if idx == 0 && linear_pipeline { 1.0 } else { 0.0 },
                );

                let src = src.tex_id();
                let dst = dst.tex_id();

                trace!("drawing down {src} to {dst}");
                gl.FramebufferTexture2D(
                    ffi::FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    dst,
                    0,
                );

                gl.BindTexture(ffi::TEXTURE_2D, src);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_S,
                    ffi::CLAMP_TO_EDGE as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_T,
                    ffi::CLAMP_TO_EDGE as i32,
                );

                gl.DrawArrays(ffi::TRIANGLES, 0, 6);
            }

            gl.DisableVertexAttribArray(program.attrib_vert as u32);

            // Up
            let program = &self.program.0.up;
            gl.UseProgram(program.program);
            gl.Uniform1i(program.uniform_tex, 0);
            gl.Uniform1f(program.uniform_offset, options.offset as f32);

            gl.EnableVertexAttribArray(program.attrib_vert as u32);
            gl.VertexAttribPointer(
                program.attrib_vert as u32,
                2,
                ffi::FLOAT,
                ffi::FALSE,
                0,
                std::ptr::null(),
            );

            let last_up = self.textures.len().saturating_sub(2);
            let src = self.textures.iter().rev();
            let dst = self.textures.iter().rev().skip(1);
            for (idx, (src, dst)) in zip(src, dst).enumerate() {
                let dst_size = dst.size();
                let w = dst_size.w;
                let h = dst_size.h;
                gl.Viewport(0, 0, w, h);

                // During upsampling, half_pixel is half of the source pixel.
                let src_size = src.size();
                let src_w = src_size.w as f32;
                let src_h = src_size.h as f32;
                gl.Uniform2f(program.uniform_half_pixel, 0.5 / src_w, 0.5 / src_h);
                gl.Uniform1f(
                    program.uniform_pass_flag,
                    if idx == last_up && linear_pipeline {
                        1.0
                    } else {
                        0.0
                    },
                );

                let src = src.tex_id();
                let dst = dst.tex_id();

                trace!("drawing up {src} to {dst}");
                gl.FramebufferTexture2D(
                    ffi::FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    dst,
                    0,
                );

                gl.BindTexture(ffi::TEXTURE_2D, src);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_S,
                    ffi::CLAMP_TO_EDGE as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_T,
                    ffi::CLAMP_TO_EDGE as i32,
                );

                gl.DrawArrays(ffi::TRIANGLES, 0, 6);
            }

            gl.DisableVertexAttribArray(program.attrib_vert as u32);
            gl.FramebufferTexture2D(ffi::FRAMEBUFFER, ffi::COLOR_ATTACHMENT0, ffi::TEXTURE_2D, 0, 0);
            gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
            gl.BindFramebuffer(ffi::FRAMEBUFFER, 0);
        })?;

        let shaders = Shaders::get(renderer);
        if cached_fbo == 0 && allocated_fbo != 0 {
            shaders.blur_fbo.set(allocated_fbo);
        }
        if cached_vbo == 0 && allocated_vbo != 0 {
            shaders.blur_vbo.set(allocated_vbo);
        }

        Ok(self.textures[0].clone())
    }
}

/// Name of the user-supplied kernel function. It samples with `sample_linear` and returns one
/// filtered pixel.
const USER_KERNEL_FN: &str = "blur_kernel";

const DOWN_PREFIX: &str = "#version 100

precision highp float;

varying vec2 v_coords;

uniform sampler2D tex;
uniform vec2 half_pixel;
uniform float offset;
uniform float is_first_pass;

vec4 sample_linear(vec2 uv) {
    vec4 c = texture2D(tex, uv);
    if (is_first_pass > 0.5) {
        c.rgb = pow(max(c.rgb, vec3(0.0)), vec3(2.2));
    }
    return c;
}
";

const UP_PREFIX: &str = "#version 100

precision highp float;

varying vec2 v_coords;

uniform sampler2D tex;
uniform vec2 half_pixel;
uniform float offset;
uniform float is_last_pass;

vec4 sample_linear(vec2 uv) {
    return texture2D(tex, uv);
}
";

const DOWN_MAIN: &str = "
void main() {
    gl_FragColor = blur_kernel(v_coords, half_pixel, offset);
}
";

const UP_MAIN: &str = "
void main() {
    vec4 res = blur_kernel(v_coords, half_pixel, offset);
    if (is_last_pass > 0.5) {
        res.rgb = pow(max(res.rgb, vec3(0.0)), vec3(1.0 / 2.2));
    }
    gl_FragColor = res;
}
";

/// Builds the down and up pass fragment shaders around a user blur kernel.
///
/// The kernel must define `vec4 blur_kernel(vec2 uv, vec2 half_pixel, float offset)`. Both
/// passes use it, and the pass structure (linearise on the first pass, gamma-encode on the last)
/// stays with the compositor.
pub fn user_blur_pass_sources(kernel: &str) -> anyhow::Result<(String, String)> {
    ensure!(
        kernel.contains(&format!("vec4 {USER_KERNEL_FN}(")),
        "blur kernel must define `vec4 {USER_KERNEL_FN}(vec2 uv, vec2 half_pixel, float offset)`"
    );
    ensure!(
        !kernel.contains("void main("),
        "blur kernel must not define main(); the compositor provides it"
    );
    let down = format!("{DOWN_PREFIX}\n{kernel}\n{DOWN_MAIN}");
    let up = format!("{UP_PREFIX}\n{kernel}\n{UP_MAIN}");
    Ok((down, up))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL: &str = "vec4 blur_kernel(vec2 uv, vec2 half_pixel, float offset) {
    return sample_linear(uv);
}";

    #[test]
    fn user_kernel_is_wrapped_in_both_passes() {
        let (down, up) = user_blur_pass_sources(KERNEL).unwrap();
        for src in [&down, &up] {
            assert!(src.starts_with("#version 100"));
            assert!(src.contains(KERNEL));
            assert!(src.contains("void main()"));
            assert_eq!(src.matches("vec4 blur_kernel(").count(), 1);
        }
        assert!(down.contains("uniform float is_first_pass;"));
        assert!(!down.contains("is_last_pass"));
        assert!(up.contains("uniform float is_last_pass;"));
        assert!(!up.contains("is_first_pass"));
    }

    #[test]
    fn kernel_without_the_entry_point_is_rejected() {
        let err = user_blur_pass_sources("vec4 other(vec2 uv) { return vec4(1.0); }").unwrap_err();
        assert!(err.to_string().contains("blur_kernel"), "{err}");
    }

    #[test]
    fn kernel_defining_main_is_rejected() {
        let src = format!("{KERNEL}\nvoid main() {{ gl_FragColor = vec4(1.0); }}");
        assert!(user_blur_pass_sources(&src).is_err());
    }
}
