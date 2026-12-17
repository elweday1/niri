//! Generic programmable GLSL shader pipeline and GPU backdrop luminance probe registry.
//!
//! ZERO hardcoded aesthetics: all visual effects (blur/glass, superellipse masks, night-light,
//! focus dim, animated focus rings) are supplied externally as GLSL fragment shaders + typed
//! uniforms over JSON-RPC.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use sauce_compositor_ipc::{
    GamingModeConfig, Rect, ShaderProgramSpec, ShaderSlot, ShaderSlotInfo, UniformValue,
};

/// Hysteresis thresholds so light/dark backdrop pills never flicker near 0.5 luminance.
pub const LUMINANCE_HIGH_THRESHOLD: f32 = 0.55;
pub const LUMINANCE_LOW_THRESHOLD: f32 = 0.45;
pub const LUMINANCE_DELTA_EPSILON: f32 = 0.02;

/// A validated, loaded shader program bound to a [`ShaderSlot`].
#[derive(Debug, Clone)]
pub struct LoadedShader {
    pub spec: ShaderProgramSpec,
    pub resolved_source: String,
    pub revision: u64,
}

/// Validates GLSL fragment shader source before compilation/upload.
///
/// Rejects empty sources, null bytes, unbalanced braces/parentheses, and sources missing a
/// GLSL entry point (`main` or effect function), ensuring malformed GLSL never crashes the
/// compositor and preserves the prior working shader.
pub fn validate_glsl_source(source: &str) -> Result<(), String> {
    if source.trim().is_empty() {
        return Err(String::from("GLSL shader source is empty"));
    }
    if source.contains('\0') {
        return Err(String::from("GLSL shader source contains NUL byte"));
    }

    let mut brace_depth: i32 = 0;
    let mut paren_depth: i32 = 0;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let nxt = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        if in_line_comment {
            if c == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if c == b'*' && nxt == b'/' {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if c == b'/' && nxt == b'/' {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if c == b'/' && nxt == b'*' {
            in_block_comment = true;
            i += 2;
            continue;
        }
        match c {
            b'{' => brace_depth += 1,
            b'}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err(String::from("GLSL syntax error: unmatched '}'"));
                }
            }
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return Err(String::from("GLSL syntax error: unmatched ')'"));
                }
            }
            _ => {}
        }
        i += 1;
    }

    if in_block_comment {
        return Err(String::from("GLSL syntax error: unterminated block comment"));
    }
    if brace_depth != 0 {
        return Err(format!(
            "GLSL syntax error: unbalanced braces (depth {brace_depth})"
        ));
    }
    if paren_depth != 0 {
        return Err(format!(
            "GLSL syntax error: unbalanced parentheses (depth {paren_depth})"
        ));
    }

    let has_entry = source.contains("void main")
        || source.contains("vec4 ")
        || source.contains("float ");
    if !has_entry {
        return Err(String::from(
            "GLSL syntax error: missing entry point (`void main()` or shader function)",
        ));
    }

    Ok(())
}

/// Resolve a [`ShaderProgramSpec`]'s GLSL source from inline `source` or filesystem `path`.
pub fn resolve_shader_source(spec: &ShaderProgramSpec) -> Result<String, String> {
    spec.validate()?;
    if let Some(ref src) = spec.source {
        validate_glsl_source(src)?;
        return Ok(src.clone());
    }
    if let Some(ref path) = spec.path {
        let p = sauce_compositor_config::utils::expand_home_path(Path::new(path).to_path_buf());
        let src = fs::read_to_string(&p)
            .map_err(|e| format!("failed to read shader file '{}': {e}", p.display()))?;
        validate_glsl_source(&src)?;
        return Ok(src);
    }
    Err(String::from(
        "ShaderProgramSpec must provide either `source` or `path`",
    ))
}

/// Generic 6-slot programmable GLSL shader pipeline.
#[derive(Debug, Default, Clone)]
pub struct ShaderPipeline {
    slots: BTreeMap<ShaderSlot, LoadedShader>,
    revisions: BTreeMap<ShaderSlot, u64>,
}

impl ShaderPipeline {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_revision(&mut self, slot: ShaderSlot) -> u64 {
        let rev = self.revisions.entry(slot).or_insert(0);
        *rev += 1;
        *rev
    }

    /// Validate and bind `spec` to `slot`.
    ///
    /// On error, the previous shader in `slot` is preserved untouched.
    pub fn set_slot(&mut self, slot: ShaderSlot, spec: ShaderProgramSpec) -> Result<u64, String> {
        let resolved_source = resolve_shader_source(&spec)?;
        let revision = self.next_revision(slot);
        self.slots.insert(
            slot,
            LoadedShader {
                spec,
                resolved_source,
                revision,
            },
        );
        Ok(revision)
    }

    /// Remove any shader bound to `slot`, returning its new revision number.
    pub fn clear_slot(&mut self, slot: ShaderSlot) -> u64 {
        self.slots.remove(&slot);
        self.next_revision(slot)
    }

    /// Synchronize all 6 slots from a [`sauce_compositor_ipc::ShaderConfig`] map.
    ///
    /// Returns a list of `(slot, err)` for any invalid shaders (preserving prior valid shaders).
    pub fn sync_from_map(
        &mut self,
        specs: &BTreeMap<ShaderSlot, ShaderProgramSpec>,
    ) -> Vec<(ShaderSlot, String)> {
        let mut errors = Vec::new();
        for &slot in &ShaderSlot::ALL {
            match specs.get(&slot) {
                Some(spec) => {
                    let changed = self
                        .slots
                        .get(&slot)
                        .is_none_or(|loaded| &loaded.spec != spec);
                    if changed {
                        if let Err(err) = self.set_slot(slot, spec.clone()) {
                            errors.push((slot, err));
                        }
                    }
                }
                None => {
                    if self.slots.contains_key(&slot) {
                        self.clear_slot(slot);
                    }
                }
            }
        }
        errors
    }

    pub fn get(&self, slot: ShaderSlot) -> Option<&LoadedShader> {
        self.slots.get(&slot)
    }

    /// Returns whether `slot` should execute on the current frame, respecting Gaming Mode bypass.
    pub fn is_slot_active(
        &self,
        slot: ShaderSlot,
        gaming_mode_active: bool,
        gaming_cfg: &GamingModeConfig,
    ) -> bool {
        let Some(loaded) = self.slots.get(&slot) else {
            return false;
        };
        if !loaded.spec.enabled {
            return false;
        }
        if gaming_mode_active {
            match slot {
                ShaderSlot::Backdrop if gaming_cfg.bypass_blur => return false,
                ShaderSlot::PostProcess | ShaderSlot::Window if gaming_cfg.bypass_post_fx => {
                    return false
                }
                _ => {}
            }
        }
        true
    }

    /// List status of all 6 pipeline slots.
    pub fn list_slots(&self) -> Vec<ShaderSlotInfo> {
        ShaderSlot::ALL
            .iter()
            .map(|&slot| match self.slots.get(&slot) {
                Some(loaded) => ShaderSlotInfo {
                    slot,
                    enabled: loaded.spec.enabled,
                    revision: loaded.revision,
                    uniform_count: loaded.spec.uniforms.len(),
                    path: loaded.spec.path.clone(),
                },
                None => ShaderSlotInfo {
                    slot,
                    enabled: false,
                    revision: self.revisions.get(&slot).copied().unwrap_or(0),
                    uniform_count: 0,
                    path: None,
                },
            })
            .collect()
    }

    /// Build spring-interpolated standard uniforms exposed to layer-surface & popover shaders.
    pub fn layer_surface_uniforms(
        opacity: f32,
        blur_progress: f32,
    ) -> BTreeMap<String, UniformValue> {
        let mut map = BTreeMap::new();
        map.insert(
            String::from("u_opacity"),
            UniformValue::Float(opacity.clamp(0.0, 1.0)),
        );
        map.insert(
            String::from("u_blur_progress"),
            UniformValue::Float(blur_progress.clamp(0.0, 1.0)),
        );
        map
    }
}

/// Opt-in GPU backdrop luminance probe entry with hysteresis filtering.
#[derive(Debug, Clone)]
pub struct LuminanceProbeEntry {
    pub rect: Rect,
    pub luminance: f32,
    pub is_light: bool,
    pub initialized: bool,
}

/// Registry of opt-in backdrop luminance probes (pure measurement, zero theme policy).
#[derive(Debug, Default, Clone)]
pub struct BackdropLuminanceProbeRegistry {
    probes: BTreeMap<String, LuminanceProbeEntry>,
}

impl BackdropLuminanceProbeRegistry {
    pub fn register(&mut self, id: String, rect: Rect) -> Result<(), String> {
        if id.trim().is_empty() {
            return Err(String::from("luminance probe id must not be empty"));
        }
        if !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            return Err(String::from("luminance probe rect must have positive size"));
        }
        self.probes.insert(
            id,
            LuminanceProbeEntry {
                rect,
                luminance: 0.0,
                is_light: false,
                initialized: false,
            },
        );
        Ok(())
    }

    pub fn unregister(&mut self, id: &str) -> bool {
        self.probes.remove(id).is_some()
    }

    pub fn get(&self, id: &str) -> Option<&LuminanceProbeEntry> {
        self.probes.get(id)
    }

    pub fn len(&self) -> usize {
        self.probes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.probes.is_empty()
    }

    /// Record a measured relative luminance in `[0.0, 1.0]` for probe `id`.
    ///
    /// Applies hysteresis (`0.45..0.55`) to `is_light` so shells never flicker at mid-gray.
    /// Returns `Some((luminance, is_light))` when an event should be emitted.
    pub fn sample(&mut self, id: &str, raw_luminance: f32) -> Option<(f32, bool)> {
        let entry = self.probes.get_mut(id)?;
        let lum = raw_luminance.clamp(0.0, 1.0);
        let next_light = if !entry.initialized {
            lum >= 0.5
        } else if entry.is_light {
            lum >= LUMINANCE_LOW_THRESHOLD
        } else {
            lum >= LUMINANCE_HIGH_THRESHOLD
        };

        let changed = !entry.initialized
            || next_light != entry.is_light
            || (lum - entry.luminance).abs() >= LUMINANCE_DELTA_EPSILON;

        if changed {
            entry.luminance = lum;
            entry.is_light = next_light;
            entry.initialized = true;
            Some((lum, next_light))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_FRAG: &str = r#"
        precision mediump float;
        uniform float u_opacity;
        void main() {
            gl_FragColor = vec4(1.0, 1.0, 1.0, u_opacity);
        }
    "#;

    #[test]
    fn shader_pipeline_loads_validates_and_preserves_prior_on_bad_glsl() {
        let mut pipe = ShaderPipeline::new();
        let mut uniforms = BTreeMap::new();
        uniforms.insert("u_blur".into(), UniformValue::Float(1.5));
        uniforms.insert("u_tint".into(), UniformValue::Vec4([0.1, 0.2, 0.3, 0.8]));
        uniforms.insert("u_passes".into(), UniformValue::Int(3));

        let rev1 = pipe
            .set_slot(
                ShaderSlot::Backdrop,
                ShaderProgramSpec {
                    source: Some(VALID_FRAG.into()),
                    path: None,
                    enabled: true,
                    uniforms,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rev1, 1);

        // Bad GLSL (unbalanced brace) must fail AND preserve rev1.
        let bad = pipe.set_slot(
            ShaderSlot::Backdrop,
            ShaderProgramSpec {
                source: Some("void main() { gl_FragColor = vec4(1.0);".into()),
                ..Default::default()
            },
        );
        assert!(bad.is_err());
        assert_eq!(pipe.get(ShaderSlot::Backdrop).unwrap().revision, 1);

        // Clear slot increments revision and removes shader.
        let rev2 = pipe.clear_slot(ShaderSlot::Backdrop);
        assert_eq!(rev2, 2);
        assert!(pipe.get(ShaderSlot::Backdrop).is_none());
    }

    #[test]
    fn shader_pipeline_respects_gaming_mode_bypass_flags() {
        let mut pipe = ShaderPipeline::new();
        for slot in [ShaderSlot::Backdrop, ShaderSlot::PostProcess, ShaderSlot::FocusRing] {
            pipe.set_slot(
                slot,
                ShaderProgramSpec {
                    source: Some(VALID_FRAG.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        }

        let gm = GamingModeConfig {
            auto_detect_fullscreen: true,
            bypass_blur: true,
            bypass_post_fx: true,
            force_vrr: true,
            suppress_gestures: true,
        };

        assert!(pipe.is_slot_active(ShaderSlot::Backdrop, false, &gm));
        assert!(!pipe.is_slot_active(ShaderSlot::Backdrop, true, &gm));
        assert!(!pipe.is_slot_active(ShaderSlot::PostProcess, true, &gm));
        assert!(pipe.is_slot_active(ShaderSlot::FocusRing, true, &gm));
    }

    #[test]
    fn luminance_probe_hysteresis_prevents_flicker_near_half() {
        let mut reg = BackdropLuminanceProbeRegistry::default();
        reg.register(
            "top-bar".into(),
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 36.0,
            },
        )
        .unwrap();

        // Starts dark at 0.30
        assert_eq!(reg.sample("top-bar", 0.30), Some((0.30, false)));
        // 0.52 is below HIGH threshold (0.55) -> stays dark!
        assert_eq!(reg.sample("top-bar", 0.52), Some((0.52, false)));
        // 0.60 crosses HIGH threshold -> flips to light!
        assert_eq!(reg.sample("top-bar", 0.60), Some((0.60, true)));
        // 0.48 is above LOW threshold (0.45) -> stays light!
        assert_eq!(reg.sample("top-bar", 0.48), Some((0.48, true)));
        // 0.40 crosses LOW threshold -> flips back to dark!
        assert_eq!(reg.sample("top-bar", 0.40), Some((0.40, false)));
    }

    #[test]
    fn all_five_reference_glsl_shaders_exist_and_validate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let files = [
            "liquid-glass.frag",
            "squircle-mask.frag",
            "night-light.frag",
            "focus-dim.frag",
            "focus-ring-glow.frag",
        ];
        let mut pipe = ShaderPipeline::new();
        for (idx, name) in files.iter().enumerate() {
            let path = root.join(name);
            assert!(path.is_file(), "missing reference shader {}", path.display());
            let slot = ShaderSlot::ALL[idx];
            pipe.set_slot(
                slot,
                ShaderProgramSpec {
                    source: None,
                    path: Some(path.display().to_string()),
                    enabled: true,
                    uniforms: BTreeMap::new(),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("shader {} failed validation: {e}", name));
        }
    }
}
