//! Versioned shader uniform contract (Phase 1 of CHROME_PROPOSAL.md).
//!
//! Defines a single, stable set of live window/frame uniforms passed to
//! decoration and surface shaders so chrome can react to focus, urgency,
//! minimization, floating state, workspace index, cursor proximity, time,
//! gestures, transitions, geometry size, and workspace density.
//!
//! Adding a field is backward compatible within a major contract version.
//! Changing or removing a field requires bumping `UNIFORM_CONTRACT_VERSION`.

use smithay::backend::renderer::gles::{Uniform, UniformName, UniformType};

/// Public version of the shader uniform contract.
pub const UNIFORM_CONTRACT_VERSION: u32 = 1;

/// Live per-window uniform state matching Uniform Contract v1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameUniforms {
    /// Window currently has keyboard focus (`niri_is_focused`: 0.0 or 1.0).
    pub focused: bool,
    /// Window has requested attention (`niri_is_urgent`: 0.0 or 1.0).
    pub urgent: bool,
    /// Window is minimized or hidden in a drawer (`niri_is_minimized`: 0.0 or 1.0).
    pub minimized: bool,
    /// Window is floating rather than tiled (`niri_is_floating`: 0.0 or 1.0).
    pub floating: bool,
    /// Zero-based index of the window's workspace (`niri_workspace_index`).
    pub workspace_index: i32,
    /// Euclidean distance from cursor to nearest window edge in logical px; 0.0 when inside.
    pub cursor_distance: f32,
    /// Monotonic seconds since compositor start (`niri_time`).
    pub time: f32,
    /// Active gesture progress in `0.0..=1.0` (`niri_gesture_progress`).
    pub gesture_progress: f32,
    /// Active drawer/window transition progress in `0.0..=1.0` (`niri_transition_progress`).
    pub transition_progress: f32,
    /// Window logical size `[width, height]` (`niri_geo_size`).
    pub size: [f32; 2],
    /// Adaptive density in `0.0..=1.0` derived from maximized state and crowding (`niri_density`).
    pub density: f32,
}

impl Default for FrameUniforms {
    fn default() -> Self {
        Self {
            focused: false,
            urgent: false,
            minimized: false,
            floating: false,
            workspace_index: 0,
            cursor_distance: f32::MAX,
            time: 0.0,
            gesture_progress: 0.0,
            transition_progress: 0.0,
            size: [0.0, 0.0],
            density: 0.0,
        }
    }
}

/// Ordered list of uniform declarations for shaders that do NOT already define `niri_geo_size`.
pub const CONTRACT_V1_STATE_UNIFORM_NAMES: &[(&str, UniformType)] = &[
    ("niri_time", UniformType::_1f),
    ("niri_is_focused", UniformType::_1f),
    ("niri_is_urgent", UniformType::_1f),
    ("niri_is_minimized", UniformType::_1f),
    ("niri_is_floating", UniformType::_1f),
    ("niri_workspace_index", UniformType::_1f),
    ("niri_cursor_distance", UniformType::_1f),
    ("niri_gesture_progress", UniformType::_1f),
    ("niri_transition_progress", UniformType::_1f),
    ("niri_density", UniformType::_1f),
];

impl FrameUniforms {
    /// Returns the GLSL `UniformName` declarations for the state fields of contract v1.
    ///
    /// Callers that also want `niri_geo_size` declare it separately (surface shaders already
    /// include it; border and shadow shaders already declare `geo_size`).
    pub fn state_uniform_names() -> Vec<UniformName<'static>> {
        CONTRACT_V1_STATE_UNIFORM_NAMES
            .iter()
            .map(|(name, ty)| UniformName::new(*name, *ty))
            .collect()
    }

    /// Returns the full contract v1 uniform declarations including `niri_geo_size`.
    pub fn all_uniform_names() -> Vec<UniformName<'static>> {
        let mut names = Vec::with_capacity(CONTRACT_V1_STATE_UNIFORM_NAMES.len() + 1);
        names.push(UniformName::new("niri_geo_size", UniformType::_2f));
        names.extend(Self::state_uniform_names());
        names
    }

    /// Serializes the state fields of contract v1 (excluding `niri_geo_size`).
    pub fn push_state_uniforms(&self, out: &mut Vec<Uniform<'static>>) {
        let dist = if self.cursor_distance.is_finite() {
            self.cursor_distance.max(0.0)
        } else {
            1.0e6
        };
        out.push(Uniform::new("niri_time", self.time));
        out.push(Uniform::new(
            "niri_is_focused",
            if self.focused { 1.0f32 } else { 0.0f32 },
        ));
        out.push(Uniform::new(
            "niri_is_urgent",
            if self.urgent { 1.0f32 } else { 0.0f32 },
        ));
        out.push(Uniform::new(
            "niri_is_minimized",
            if self.minimized { 1.0f32 } else { 0.0f32 },
        ));
        out.push(Uniform::new(
            "niri_is_floating",
            if self.floating { 1.0f32 } else { 0.0f32 },
        ));
        out.push(Uniform::new(
            "niri_workspace_index",
            self.workspace_index as f32,
        ));
        out.push(Uniform::new("niri_cursor_distance", dist));
        out.push(Uniform::new(
            "niri_gesture_progress",
            self.gesture_progress.clamp(0.0, 1.0),
        ));
        out.push(Uniform::new(
            "niri_transition_progress",
            self.transition_progress.clamp(0.0, 1.0),
        ));
        out.push(Uniform::new("niri_density", self.density.clamp(0.0, 1.0)));
    }

    /// Serializes the full contract v1 uniform set including `niri_geo_size`.
    pub fn to_uniforms(&self) -> Vec<Uniform<'static>> {
        let mut out = Vec::with_capacity(CONTRACT_V1_STATE_UNIFORM_NAMES.len() + 1);
        out.push(Uniform::new(
            "niri_geo_size",
            [self.size[0].max(0.0), self.size[1].max(0.0)],
        ));
        self.push_state_uniforms(&mut out);
        out
    }

    /// Returns the GLSL uniform declarations block for `#version 100` fragment shaders.
    pub fn glsl_state_decls() -> &'static str {
        "\
uniform float niri_time;
uniform float niri_is_focused;
uniform float niri_is_urgent;
uniform float niri_is_minimized;
uniform float niri_is_floating;
uniform float niri_workspace_index;
uniform float niri_cursor_distance;
uniform float niri_gesture_progress;
uniform float niri_transition_progress;
uniform float niri_density;
"
    }
}

/// Computes Euclidean distance in logical pixels from `cursor` to the nearest edge of the
/// axis-aligned rectangle `[rect_loc, rect_loc + rect_size]`. Returns `0.0` when inside.
pub fn compute_cursor_distance(cursor: [f32; 2], rect_loc: [f32; 2], rect_size: [f32; 2]) -> f32 {
    let min_x = rect_loc[0];
    let min_y = rect_loc[1];
    let max_x = min_x + rect_size[0].max(0.0);
    let max_y = min_y + rect_size[1].max(0.0);
    let dx = (min_x - cursor[0]).max(0.0).max(cursor[0] - max_x);
    let dy = (min_y - cursor[1]).max(0.0).max(cursor[1] - max_y);
    (dx * dx + dy * dy).sqrt()
}

/// Computes adaptive chrome density in `0.0..=1.0`.
///
/// Maximized windows always yield `1.0`. Otherwise density ramps smoothly from `0.0`
/// (single window) up to `1.0` as the workspace fills with visible windows.
pub fn compute_density(is_maximized: bool, visible_window_count: usize) -> f32 {
    if is_maximized {
        return 1.0;
    }
    if visible_window_count <= 1 {
        return 0.0;
    }
    // 2 windows -> 0.25, 3 -> 0.50, 4 -> 0.75, 5+ -> 1.0
    ((visible_window_count - 1) as f32 / 4.0).clamp(0.0, 1.0)
}

/// Returns `true` if GLSL `source` references `ident` as a standalone identifier
/// outside of `//` line comments and `/* ... */` block comments.
///
/// Used as a conservative fallback for shader handles whose underlying GL program
/// is opaque (e.g. Smithay's `GlesTexProgram`), avoiding per-frame damage when a
/// shader is flagged `animated` but never actually reads `niri_time`.
pub fn source_uses_identifier(source: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = source.as_bytes();
    let ident_bytes = ident.as_bytes();
    let mut i = 0;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    let is_ident_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    while i < bytes.len() {
        if in_line_comment {
            if bytes[i] == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                in_line_comment = true;
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
        }
        if bytes[i..].starts_with(ident_bytes) {
            let before_ok = i == 0 || !is_ident_char(bytes[i - 1]);
            let end = i + ident_bytes.len();
            let after_ok = end == bytes.len() || !is_ident_char(bytes[end]);
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_version_is_one() {
        assert_eq!(UNIFORM_CONTRACT_VERSION, 1);
    }

    #[test]
    fn state_uniform_names_match_emitted_uniforms() {
        let f = FrameUniforms {
            focused: true,
            urgent: false,
            minimized: true,
            floating: true,
            workspace_index: 3,
            cursor_distance: 12.5,
            time: 42.0,
            gesture_progress: 1.8,
            transition_progress: -0.3,
            size: [800.0, 600.0],
            density: 2.0,
        };
        let mut emitted = Vec::new();
        f.push_state_uniforms(&mut emitted);
        let names = FrameUniforms::state_uniform_names();
        assert_eq!(names.len(), emitted.len());
        for (decl, val) in names.iter().zip(emitted.iter()) {
            assert_eq!(decl.name.as_ref(), val.name.as_ref());
        }
    }

    #[test]
    fn glsl_decls_cover_every_state_uniform() {
        let decls = FrameUniforms::glsl_state_decls();
        for (name, _) in CONTRACT_V1_STATE_UNIFORM_NAMES {
            assert!(
                decls.contains(&format!("uniform float {name};")),
                "missing GLSL decl for {name}"
            );
        }
    }

    #[test]
    fn cursor_distance_handles_inside_edge_and_corner() {
        assert_eq!(
            compute_cursor_distance([50.0, 50.0], [10.0, 20.0], [100.0, 80.0]),
            0.0
        );
        assert_eq!(
            compute_cursor_distance([0.0, 50.0], [10.0, 20.0], [100.0, 80.0]),
            10.0
        );
        assert_eq!(
            compute_cursor_distance([113.0, 104.0], [10.0, 20.0], [100.0, 80.0]),
            5.0
        );
    }

    #[test]
    fn density_ramps_and_clamps() {
        assert_eq!(compute_density(true, 1), 1.0);
        assert_eq!(compute_density(false, 0), 0.0);
        assert_eq!(compute_density(false, 1), 0.0);
        assert_eq!(compute_density(false, 2), 0.25);
        assert_eq!(compute_density(false, 5), 1.0);
        assert_eq!(compute_density(false, 12), 1.0);
    }

    #[test]
    fn source_uses_identifier_ignores_comments_and_substrings() {
        assert!(!source_uses_identifier("// niri_time comment\nvoid main() {}", "niri_time"));
        assert!(!source_uses_identifier("/* niri_time block */\nvoid main() {}", "niri_time"));
        assert!(!source_uses_identifier("float my_niri_time_val = 1.0;", "niri_time"));
        assert!(source_uses_identifier("float t = sin(niri_time * 2.0);", "niri_time"));
    }
}
