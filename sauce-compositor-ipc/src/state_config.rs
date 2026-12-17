//! Strongly-typed JSON-RPC configuration and live state structs for `sauce-compositor`.
//!
//! All runtime configuration is represented as pure `serde` JSON structures — zero KDL, zero
//! external parser crates. Supports atomic validated partial updates (`StatePatch`) with
//! ephemeral 60fps preview mode (`ephemeral: true`) and clean revert back to committed state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Action;

/// Full live compositor configuration state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompositorState {
    pub layout: LayoutConfig,
    pub input: InputConfig,
    pub outputs: Vec<OutputConfig>,
    pub window_rules: Vec<WindowRule>,
    pub layer_rules: Vec<LayerRule>,
    pub binds: Vec<BindSpec>,
    pub shaders: ShaderConfig,
    pub animations: AnimationConfig,
    pub glass: GlassConfig,
    pub prefer_no_csd: bool,
    pub environment: BTreeMap<String, Option<String>>,
    pub spawn_at_startup: Vec<Vec<String>>,
}

impl Default for CompositorState {
    fn default() -> Self {
        Self::rescue_defaults()
    }
}

impl CompositorState {
    /// Minimal zero-lockout standalone rescue defaults (~20 lines of essential bindings).
    ///
    /// Guarantees the user can always open a terminal, navigate/close windows, and exit
    /// cleanly even if no `state.json` or `init` script exists yet.
    pub fn rescue_defaults() -> Self {
        let terminal_cmd = "exec \"${TERMINAL:-$(command -v foot || command -v ghostty || command -v kitty || command -v alacritty || echo sh)}\"";
        let binds = vec![
            BindSpec::new("Super+Return", BindAction::SpawnSh(terminal_cmd.to_owned())),
            BindSpec::new("Super+Shift+E", BindAction::Action(Action::Quit { skip_confirmation: true })),
            BindSpec::new("Super+Q", BindAction::Action(Action::CloseWindow { id: None })),
            BindSpec::new("Super+H", BindAction::Action(Action::FocusColumnLeft {})),
            BindSpec::new("Super+L", BindAction::Action(Action::FocusColumnRight {})),
            BindSpec::new("Super+J", BindAction::Action(Action::FocusWindowDown {})),
            BindSpec::new("Super+K", BindAction::Action(Action::FocusWindowUp {})),
            BindSpec::new("Super+O", BindAction::Action(Action::ToggleOverview {})),
        ];

        Self {
            layout: LayoutConfig::default(),
            input: InputConfig::default(),
            outputs: Vec::new(),
            window_rules: Vec::new(),
            layer_rules: Vec::new(),
            binds,
            shaders: ShaderConfig::default(),
            animations: AnimationConfig::default(),
            glass: GlassConfig::default(),
            prefer_no_csd: true,
            environment: BTreeMap::new(),
            spawn_at_startup: Vec::new(),
        }
    }

    /// Validate all fields of this state. Returns `Err(reason)` if any invariant is violated.
    pub fn validate(&self) -> Result<(), String> {
        self.layout.validate()?;
        self.input.validate()?;
        for output in &self.outputs {
            output.validate()?;
        }
        for rule in &self.window_rules {
            rule.validate()?;
        }
        for rule in &self.layer_rules {
            rule.validate()?;
        }
        for bind in &self.binds {
            bind.validate()?;
        }
        self.animations.validate()?;
        self.glass.validate()?;
        Ok(())
    }

    /// Atomically validate and apply a [`StatePatch`], returning the updated [`CompositorState`].
    ///
    /// If validation fails, `Err` is returned and `self` is never modified.
    pub fn apply_patch(&self, patch: &StatePatch) -> Result<Self, String> {
        patch.validate()?;
        let mut next = self.clone();

        if let Some(lp) = &patch.layout {
            lp.apply_to(&mut next.layout);
        }
        if let Some(ip) = &patch.input {
            ip.apply_to(&mut next.input);
        }
        if let Some(outputs) = &patch.outputs {
            next.outputs = outputs.clone();
        }
        if let Some(rules) = &patch.window_rules {
            next.window_rules = rules.clone();
        }
        if let Some(rules) = &patch.layer_rules {
            next.layer_rules = rules.clone();
        }
        if let Some(binds) = &patch.binds {
            next.binds = binds.clone();
        }
        if let Some(sp) = &patch.shaders {
            sp.apply_to(&mut next.shaders);
        }
        if let Some(ap) = &patch.animations {
            ap.apply_to(&mut next.animations);
        }
        if let Some(gp) = &patch.glass {
            gp.apply_to(&mut next.glass);
        }
        if let Some(prefer_no_csd) = patch.prefer_no_csd {
            next.prefer_no_csd = prefer_no_csd;
        }
        if let Some(env) = &patch.environment {
            for (k, v) in env {
                next.environment.insert(k.clone(), v.clone());
            }
        }

        next.validate()?;
        Ok(next)
    }
}

/// Partial atomic state update sent over JSON-RPC (`patch`).
///
/// When `ephemeral` is `true`, the compositor applies the patch live (suitable for 60fps
/// interactive previews) without modifying the committed state or touching disk; a subsequent
/// `RevertState` restores the last committed state cleanly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatePatch {
    pub ephemeral: bool,
    pub layout: Option<LayoutPatch>,
    pub input: Option<InputPatch>,
    pub outputs: Option<Vec<OutputConfig>>,
    pub window_rules: Option<Vec<WindowRule>>,
    pub layer_rules: Option<Vec<LayerRule>>,
    pub binds: Option<Vec<BindSpec>>,
    pub shaders: Option<ShaderPatch>,
    pub animations: Option<AnimationPatch>,
    pub glass: Option<GlassPatch>,
    pub prefer_no_csd: Option<bool>,
    pub environment: Option<BTreeMap<String, Option<String>>>,
}

impl StatePatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(lp) = &self.layout {
            lp.validate()?;
        }
        if let Some(ip) = &self.input {
            ip.validate()?;
        }
        if let Some(outputs) = &self.outputs {
            for o in outputs {
                o.validate()?;
            }
        }
        if let Some(rules) = &self.window_rules {
            for r in rules {
                r.validate()?;
            }
        }
        if let Some(rules) = &self.layer_rules {
            for r in rules {
                r.validate()?;
            }
        }
        if let Some(binds) = &self.binds {
            for b in binds {
                b.validate()?;
            }
        }
        if let Some(ap) = &self.animations {
            ap.validate()?;
        }
        if let Some(gp) = &self.glass {
            gp.validate()?;
        }
        Ok(())
    }
}

/// Struts (reserved margins) around workspace edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StrutsConfig {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

/// Scrollable-tiling layout configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub gaps: f64,
    pub center_focused_column: String,
    pub always_center_single_column: bool,
    pub default_column_width: Option<f64>,
    pub preset_column_widths: Vec<f64>,
    pub focus_ring_enabled: bool,
    pub focus_ring_width: f64,
    pub focus_ring_active_color: String,
    pub focus_ring_inactive_color: String,
    pub border_enabled: bool,
    pub border_width: f64,
    pub border_active_color: String,
    pub border_inactive_color: String,
    pub shadow_enabled: bool,
    pub shadow_softness: f64,
    pub shadow_spread: f64,
    pub shadow_offset_x: f64,
    pub shadow_offset_y: f64,
    pub shadow_color: String,
    pub background_color: String,
    pub struts: StrutsConfig,
    pub tab_indicator_enabled: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            gaps: 16.0,
            center_focused_column: String::from("never"),
            always_center_single_column: false,
            default_column_width: None,
            preset_column_widths: vec![1.0 / 3.0, 0.5, 2.0 / 3.0],
            focus_ring_enabled: true,
            focus_ring_width: 4.0,
            focus_ring_active_color: String::from("#7fc8ff"),
            focus_ring_inactive_color: String::from("#505050"),
            border_enabled: false,
            border_width: 4.0,
            border_active_color: String::from("#ffc87f"),
            border_inactive_color: String::from("#505050"),
            shadow_enabled: false,
            shadow_softness: 30.0,
            shadow_spread: 5.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 5.0,
            shadow_color: String::from("#00000070"),
            background_color: String::from("#1a1b26"),
            struts: StrutsConfig::default(),
            tab_indicator_enabled: true,
        }
    }
}

impl LayoutConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.gaps.is_finite() || self.gaps < 0.0 || self.gaps > 512.0 {
            return Err(format!("layout.gaps must be in 0..=512, got {}", self.gaps));
        }
        if !matches!(
            self.center_focused_column.as_str(),
            "never" | "always" | "on-overflow"
        ) {
            return Err(format!(
                "layout.center_focused_column must be 'never', 'always', or 'on-overflow', got '{}'",
                self.center_focused_column
            ));
        }
        if let Some(w) = self.default_column_width {
            if !w.is_finite() || w <= 0.0 || w > 1.0 {
                return Err(format!(
                    "layout.default_column_width must be in (0, 1], got {w}"
                ));
            }
        }
        if !self.focus_ring_width.is_finite() || self.focus_ring_width < 0.0 {
            return Err(format!(
                "layout.focus_ring_width must be >= 0, got {}",
                self.focus_ring_width
            ));
        }
        if !self.border_width.is_finite() || self.border_width < 0.0 {
            return Err(format!(
                "layout.border_width must be >= 0, got {}",
                self.border_width
            ));
        }
        if !self.shadow_softness.is_finite() || self.shadow_softness < 0.0 {
            return Err(format!(
                "layout.shadow_softness must be >= 0, got {}",
                self.shadow_softness
            ));
        }
        Ok(())
    }
}

/// Partial patch for [`LayoutConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutPatch {
    pub gaps: Option<f64>,
    pub center_focused_column: Option<String>,
    pub always_center_single_column: Option<bool>,
    pub default_column_width: Option<Option<f64>>,
    pub preset_column_widths: Option<Vec<f64>>,
    pub focus_ring_enabled: Option<bool>,
    pub focus_ring_width: Option<f64>,
    pub focus_ring_active_color: Option<String>,
    pub focus_ring_inactive_color: Option<String>,
    pub border_enabled: Option<bool>,
    pub border_width: Option<f64>,
    pub border_active_color: Option<String>,
    pub border_inactive_color: Option<String>,
    pub shadow_enabled: Option<bool>,
    pub shadow_softness: Option<f64>,
    pub shadow_spread: Option<f64>,
    pub shadow_offset_x: Option<f64>,
    pub shadow_offset_y: Option<f64>,
    pub shadow_color: Option<String>,
    pub background_color: Option<String>,
    pub struts: Option<StrutsConfig>,
    pub tab_indicator_enabled: Option<bool>,
}

impl LayoutPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(gaps) = self.gaps {
            if !gaps.is_finite() || !(0.0..=512.0).contains(&gaps) {
                return Err(format!("layout.gaps must be in 0..=512, got {gaps}"));
            }
        }
        if let Some(ref c) = self.center_focused_column {
            if !matches!(c.as_str(), "never" | "always" | "on-overflow") {
                return Err(format!(
                    "layout.center_focused_column must be 'never', 'always', or 'on-overflow', got '{c}'"
                ));
            }
        }
        if let Some(Some(w)) = self.default_column_width {
            if !w.is_finite() || w <= 0.0 || w > 1.0 {
                return Err(format!(
                    "layout.default_column_width must be in (0, 1], got {w}"
                ));
            }
        }
        if let Some(w) = self.focus_ring_width {
            if !w.is_finite() || w < 0.0 {
                return Err(format!("layout.focus_ring_width must be >= 0, got {w}"));
            }
        }
        if let Some(w) = self.border_width {
            if !w.is_finite() || w < 0.0 {
                return Err(format!("layout.border_width must be >= 0, got {w}"));
            }
        }
        if let Some(s) = self.shadow_softness {
            if !s.is_finite() || s < 0.0 {
                return Err(format!("layout.shadow_softness must be >= 0, got {s}"));
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut LayoutConfig) {
        if let Some(v) = self.gaps { target.gaps = v; }
        if let Some(ref v) = self.center_focused_column { target.center_focused_column = v.clone(); }
        if let Some(v) = self.always_center_single_column { target.always_center_single_column = v; }
        if let Some(v) = self.default_column_width { target.default_column_width = v; }
        if let Some(ref v) = self.preset_column_widths { target.preset_column_widths = v.clone(); }
        if let Some(v) = self.focus_ring_enabled { target.focus_ring_enabled = v; }
        if let Some(v) = self.focus_ring_width { target.focus_ring_width = v; }
        if let Some(ref v) = self.focus_ring_active_color { target.focus_ring_active_color = v.clone(); }
        if let Some(ref v) = self.focus_ring_inactive_color { target.focus_ring_inactive_color = v.clone(); }
        if let Some(v) = self.border_enabled { target.border_enabled = v; }
        if let Some(v) = self.border_width { target.border_width = v; }
        if let Some(ref v) = self.border_active_color { target.border_active_color = v.clone(); }
        if let Some(ref v) = self.border_inactive_color { target.border_inactive_color = v.clone(); }
        if let Some(v) = self.shadow_enabled { target.shadow_enabled = v; }
        if let Some(v) = self.shadow_softness { target.shadow_softness = v; }
        if let Some(v) = self.shadow_spread { target.shadow_spread = v; }
        if let Some(v) = self.shadow_offset_x { target.shadow_offset_x = v; }
        if let Some(v) = self.shadow_offset_y { target.shadow_offset_y = v; }
        if let Some(ref v) = self.shadow_color { target.shadow_color = v.clone(); }
        if let Some(ref v) = self.background_color { target.background_color = v.clone(); }
        if let Some(v) = self.struts { target.struts = v; }
        if let Some(v) = self.tab_indicator_enabled { target.tab_indicator_enabled = v; }
    }
}

/// Input device and keyboard configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputConfig {
    pub mod_key: Option<String>,
    pub xkb_layout: String,
    pub xkb_variant: String,
    pub xkb_options: Option<String>,
    pub repeat_delay: u16,
    pub repeat_rate: u8,
    pub focus_follows_mouse: bool,
    pub warp_mouse_to_focus: bool,
    pub touchpad_tap: bool,
    pub touchpad_natural_scroll: bool,
    pub touchpad_dwt: bool,
    pub mouse_accel_speed: f64,
    pub mouse_natural_scroll: bool,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            mod_key: None,
            xkb_layout: String::new(),
            xkb_variant: String::new(),
            xkb_options: None,
            repeat_delay: 600,
            repeat_rate: 25,
            focus_follows_mouse: false,
            warp_mouse_to_focus: false,
            touchpad_tap: true,
            touchpad_natural_scroll: true,
            touchpad_dwt: false,
            mouse_accel_speed: 0.0,
            mouse_natural_scroll: false,
        }
    }
}

impl InputConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.repeat_delay == 0 {
            return Err(String::from("input.repeat_delay must be > 0"));
        }
        if self.repeat_rate == 0 {
            return Err(String::from("input.repeat_rate must be > 0"));
        }
        if !self.mouse_accel_speed.is_finite()
            || !(-1.0..=1.0).contains(&self.mouse_accel_speed)
        {
            return Err(format!(
                "input.mouse_accel_speed must be in -1.0..=1.0, got {}",
                self.mouse_accel_speed
            ));
        }
        Ok(())
    }
}

/// Partial patch for [`InputConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputPatch {
    pub mod_key: Option<Option<String>>,
    pub xkb_layout: Option<String>,
    pub xkb_variant: Option<String>,
    pub xkb_options: Option<Option<String>>,
    pub repeat_delay: Option<u16>,
    pub repeat_rate: Option<u8>,
    pub focus_follows_mouse: Option<bool>,
    pub warp_mouse_to_focus: Option<bool>,
    pub touchpad_tap: Option<bool>,
    pub touchpad_natural_scroll: Option<bool>,
    pub touchpad_dwt: Option<bool>,
    pub mouse_accel_speed: Option<f64>,
    pub mouse_natural_scroll: Option<bool>,
}

impl InputPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(0) = self.repeat_delay {
            return Err(String::from("input.repeat_delay must be > 0"));
        }
        if let Some(0) = self.repeat_rate {
            return Err(String::from("input.repeat_rate must be > 0"));
        }
        if let Some(speed) = self.mouse_accel_speed {
            if !speed.is_finite() || !(-1.0..=1.0).contains(&speed) {
                return Err(format!(
                    "input.mouse_accel_speed must be in -1.0..=1.0, got {speed}"
                ));
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut InputConfig) {
        if let Some(ref v) = self.mod_key { target.mod_key = v.clone(); }
        if let Some(ref v) = self.xkb_layout { target.xkb_layout = v.clone(); }
        if let Some(ref v) = self.xkb_variant { target.xkb_variant = v.clone(); }
        if let Some(ref v) = self.xkb_options { target.xkb_options = v.clone(); }
        if let Some(v) = self.repeat_delay { target.repeat_delay = v; }
        if let Some(v) = self.repeat_rate { target.repeat_rate = v; }
        if let Some(v) = self.focus_follows_mouse { target.focus_follows_mouse = v; }
        if let Some(v) = self.warp_mouse_to_focus { target.warp_mouse_to_focus = v; }
        if let Some(v) = self.touchpad_tap { target.touchpad_tap = v; }
        if let Some(v) = self.touchpad_natural_scroll { target.touchpad_natural_scroll = v; }
        if let Some(v) = self.touchpad_dwt { target.touchpad_dwt = v; }
        if let Some(v) = self.mouse_accel_speed { target.mouse_accel_speed = v; }
        if let Some(v) = self.mouse_natural_scroll { target.mouse_natural_scroll = v; }
    }
}

/// Output (monitor) configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub name: String,
    pub off: bool,
    pub mode: Option<String>,
    pub scale: Option<f64>,
    pub transform: Option<String>,
    pub position_x: Option<i32>,
    pub position_y: Option<i32>,
    pub vrr: bool,
    pub vrr_on_demand: bool,
    pub background_color: Option<String>,
}

impl OutputConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err(String::from("output.name must not be empty"));
        }
        if let Some(scale) = self.scale {
            if !scale.is_finite() || scale <= 0.0 || scale > 10.0 {
                return Err(format!("output.scale must be in (0, 10], got {scale}"));
            }
        }
        Ok(())
    }
}

/// Window rule matching and overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowRule {
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub is_focused: Option<bool>,
    pub is_floating: Option<bool>,
    pub opacity: Option<f32>,
    pub corner_radius: Option<f32>,
    pub clip_to_geometry: Option<bool>,
    pub draw_border_with_background: Option<bool>,
    pub open_floating: Option<bool>,
    pub open_maximized: Option<bool>,
    pub open_fullscreen: Option<bool>,
    pub default_column_width: Option<f64>,
    pub block_out_from: Option<String>,
}

impl WindowRule {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(op) = self.opacity {
            if !op.is_finite() || !(0.0..=1.0).contains(&op) {
                return Err(format!("window_rule.opacity must be in 0..=1, got {op}"));
            }
        }
        if let Some(r) = self.corner_radius {
            if !r.is_finite() || r < 0.0 {
                return Err(format!("window_rule.corner_radius must be >= 0, got {r}"));
            }
        }
        if let Some(w) = self.default_column_width {
            if !w.is_finite() || w <= 0.0 || w > 1.0 {
                return Err(format!(
                    "window_rule.default_column_width must be in (0, 1], got {w}"
                ));
            }
        }
        Ok(())
    }
}

/// Layer-shell surface rule matching and overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerRule {
    pub namespace: Option<String>,
    pub opacity: Option<f32>,
    pub corner_radius: Option<f32>,
    pub place_within_backdrop: Option<bool>,
    pub block_out_from: Option<String>,
}

impl LayerRule {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(op) = self.opacity {
            if !op.is_finite() || !(0.0..=1.0).contains(&op) {
                return Err(format!("layer_rule.opacity must be in 0..=1, got {op}"));
            }
        }
        if let Some(r) = self.corner_radius {
            if !r.is_finite() || r < 0.0 {
                return Err(format!("layer_rule.corner_radius must be >= 0, got {r}"));
            }
        }
        Ok(())
    }
}

/// Action executed when a [`BindSpec`] is triggered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BindAction {
    /// Execute a command directly (argv).
    Spawn(Vec<String>),
    /// Execute a command via `sh -c`.
    SpawnSh(String),
    /// Emit `Event::CustomBindTriggered { topic }` on the IPC event stream.
    Emit(String),
    /// Run a built-in compositor [`Action`].
    Action(Action),
}

/// Declarative keybind specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BindSpec {
    pub key: String,
    pub action: BindAction,
    #[serde(default = "default_true")]
    pub repeat: bool,
    #[serde(default)]
    pub allow_when_locked: bool,
    #[serde(default)]
    pub cooldown_ms: Option<u64>,
}

fn default_true() -> bool {
    true
}

impl BindSpec {
    pub fn new(key: impl Into<String>, action: BindAction) -> Self {
        Self {
            key: key.into(),
            action,
            repeat: true,
            allow_when_locked: false,
            cooldown_ms: None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.key.trim().is_empty() {
            return Err(String::from("bind.key must not be empty"));
        }
        match &self.action {
            BindAction::Spawn(argv) if argv.is_empty() => {
                return Err(String::from("bind.action.Spawn argv must not be empty"));
            }
            BindAction::Emit(topic) if topic.trim().is_empty() => {
                return Err(String::from("bind.action.Emit topic must not be empty"));
            }
            _ => {}
        }
        Ok(())
    }
}

/// Custom GLSL shader configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShaderConfig {
    pub window_open: Option<String>,
    pub window_close: Option<String>,
    pub window_resize: Option<String>,
    pub backdrop: Option<String>,
    pub surface: Option<String>,
}

/// Partial patch for [`ShaderConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShaderPatch {
    pub window_open: Option<Option<String>>,
    pub window_close: Option<Option<String>>,
    pub window_resize: Option<Option<String>>,
    pub backdrop: Option<Option<String>>,
    pub surface: Option<Option<String>>,
}

impl ShaderPatch {
    pub fn apply_to(&self, target: &mut ShaderConfig) {
        if let Some(ref v) = self.window_open { target.window_open = v.clone(); }
        if let Some(ref v) = self.window_close { target.window_close = v.clone(); }
        if let Some(ref v) = self.window_resize { target.window_resize = v.clone(); }
        if let Some(ref v) = self.backdrop { target.backdrop = v.clone(); }
        if let Some(ref v) = self.surface { target.surface = v.clone(); }
    }
}

/// Animation timing configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimationConfig {
    pub off: bool,
    pub slowdown: f64,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            off: false,
            slowdown: 1.0,
        }
    }
}

impl AnimationConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.slowdown.is_finite() || !(0.0..=100.0).contains(&self.slowdown) {
            return Err(format!(
                "animations.slowdown must be in 0..=100, got {}",
                self.slowdown
            ));
        }
        Ok(())
    }
}

/// Partial patch for [`AnimationConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimationPatch {
    pub off: Option<bool>,
    pub slowdown: Option<f64>,
}

impl AnimationPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(s) = self.slowdown {
            if !s.is_finite() || !(0.0..=100.0).contains(&s) {
                return Err(format!("animations.slowdown must be in 0..=100, got {s}"));
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut AnimationConfig) {
        if let Some(v) = self.off { target.off = v; }
        if let Some(v) = self.slowdown { target.slowdown = v; }
    }
}

/// Background blur / glass effect configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassConfig {
    pub enabled: bool,
    pub passes: u8,
    pub offset: f32,
    pub noise: f32,
    pub saturation: f32,
}

impl Default for GlassConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            passes: 3,
            offset: 3.0,
            noise: 0.02,
            saturation: 1.5,
        }
    }
}

impl GlassConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.passes > 16 {
            return Err(format!("glass.passes must be <= 16, got {}", self.passes));
        }
        if !self.offset.is_finite() || !(0.0..=64.0).contains(&self.offset) {
            return Err(format!("glass.offset must be in 0..=64, got {}", self.offset));
        }
        if !self.noise.is_finite() || !(0.0..=1.0).contains(&self.noise) {
            return Err(format!("glass.noise must be in 0..=1, got {}", self.noise));
        }
        if !self.saturation.is_finite() || !(0.0..=4.0).contains(&self.saturation) {
            return Err(format!(
                "glass.saturation must be in 0..=4, got {}",
                self.saturation
            ));
        }
        Ok(())
    }
}

/// Partial patch for [`GlassConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassPatch {
    pub enabled: Option<bool>,
    pub passes: Option<u8>,
    pub offset: Option<f32>,
    pub noise: Option<f32>,
    pub saturation: Option<f32>,
}

impl GlassPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(p) = self.passes {
            if p > 16 {
                return Err(format!("glass.passes must be <= 16, got {p}"));
            }
        }
        if let Some(o) = self.offset {
            if !o.is_finite() || !(0.0..=64.0).contains(&o) {
                return Err(format!("glass.offset must be in 0..=64, got {o}"));
            }
        }
        if let Some(n) = self.noise {
            if !n.is_finite() || !(0.0..=1.0).contains(&n) {
                return Err(format!("glass.noise must be in 0..=1, got {n}"));
            }
        }
        if let Some(s) = self.saturation {
            if !s.is_finite() || !(0.0..=4.0).contains(&s) {
                return Err(format!("glass.saturation must be in 0..=4, got {s}"));
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut GlassConfig) {
        if let Some(v) = self.enabled { target.enabled = v; }
        if let Some(v) = self.passes { target.passes = v; }
        if let Some(v) = self.offset { target.offset = v; }
        if let Some(v) = self.noise { target.noise = v; }
        if let Some(v) = self.saturation { target.saturation = v; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescue_defaults_are_valid_and_include_terminal_and_exit() {
        let state = CompositorState::rescue_defaults();
        assert!(state.validate().is_ok());
        assert!(state.binds.iter().any(|b| b.key == "Super+Return"));
        assert!(state.binds.iter().any(|b| b.key == "Super+Shift+E"));
    }

    #[test]
    fn state_patch_atomic_validation_rejects_invalid_without_mutating() {
        let state = CompositorState::rescue_defaults();
        let bad_patch = StatePatch {
            ephemeral: true,
            layout: Some(LayoutPatch {
                gaps: Some(-5.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(state.apply_patch(&bad_patch).is_err());
        assert_eq!(state.layout.gaps, 16.0);
    }

    #[test]
    fn state_patch_applies_partial_fields_and_roundtrips_json() {
        let state = CompositorState::rescue_defaults();
        let patch = StatePatch {
            ephemeral: true,
            layout: Some(LayoutPatch {
                gaps: Some(24.0),
                focus_ring_active_color: Some("#ff00aa".to_owned()),
                ..Default::default()
            }),
            glass: Some(GlassPatch {
                passes: Some(5),
                noise: Some(0.05),
                ..Default::default()
            }),
            ..Default::default()
        };
        let patched = state.apply_patch(&patch).unwrap();
        assert_eq!(patched.layout.gaps, 24.0);
        assert_eq!(patched.layout.focus_ring_active_color, "#ff00aa");
        assert_eq!(patched.glass.passes, 5);
        assert_eq!(patched.glass.noise, 0.05);
        // Unpatched fields preserved.
        assert_eq!(patched.layout.focus_ring_width, state.layout.focus_ring_width);
        assert_eq!(patched.binds, state.binds);

        let json = serde_json::to_string_pretty(&patched).unwrap();
        let parsed: CompositorState = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, patched);
    }

    #[test]
    fn bind_action_emit_validates_non_empty_topic() {
        let ok = BindSpec::new("Super+Space", BindAction::Emit("launcher.toggle".into()));
        assert!(ok.validate().is_ok());

        let bad = BindSpec::new("Super+Space", BindAction::Emit("   ".into()));
        assert!(bad.validate().is_err());
    }
}
