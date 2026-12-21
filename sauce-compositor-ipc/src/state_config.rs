//! Strongly-typed JSON-RPC configuration and live state structs for `sauce-compositor`.
//!
//! All runtime configuration is represented as pure `serde` JSON structures — zero KDL, zero
//! external parser crates. Supports atomic validated partial updates (`StatePatch`) with
//! ephemeral 60fps preview mode (`ephemeral: true`) and clean revert back to committed state.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Action, Layer};

/// Logical 2D rectangle (used for minimize-to-rect / unminimize-from-rect morphs and layout geometry).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl FromStr for Rect {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() != 4 {
            return Err(format!("expected 'x,y,width,height', got '{s}'"));
        }
        let x: f64 = parts[0].trim().parse().map_err(|_| format!("invalid x in '{s}'"))?;
        let y: f64 = parts[1].trim().parse().map_err(|_| format!("invalid y in '{s}'"))?;
        let width: f64 = parts[2].trim().parse().map_err(|_| format!("invalid width in '{s}'"))?;
        let height: f64 = parts[3].trim().parse().map_err(|_| format!("invalid height in '{s}'"))?;
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
            return Err(format!("invalid rect dimensions in '{s}'"));
        }
        Ok(Self { x, y, width, height })
    }
}

/// Per-workspace hybrid layout mode (`niri` + `biri` + `tiri`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub enum WorkspaceLayoutMode {
    /// Classic Niri horizontal scrollable strip (default).
    #[default]
    ScrollHorizontal,
    /// Portrait-monitor vertical scrollable strip (`biri`).
    ScrollVertical,
    /// BSP / binary split-tree tiling (`tiri`).
    SplitTree,
    /// Freeform floating stage.
    Floating,
}

impl WorkspaceLayoutMode {
    /// Cycle to the next layout mode.
    pub fn next(self) -> Self {
        match self {
            Self::ScrollHorizontal => Self::ScrollVertical,
            Self::ScrollVertical => Self::SplitTree,
            Self::SplitTree => Self::Floating,
            Self::Floating => Self::ScrollHorizontal,
        }
    }
}

impl fmt::Display for WorkspaceLayoutMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScrollHorizontal => f.write_str("scroll-horizontal"),
            Self::ScrollVertical => f.write_str("scroll-vertical"),
            Self::SplitTree => f.write_str("split-tree"),
            Self::Floating => f.write_str("floating"),
        }
    }
}

impl FromStr for WorkspaceLayoutMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "scroll-horizontal" | "scrollhorizontal" | "horizontal" | "niri" => {
                Ok(Self::ScrollHorizontal)
            }
            "scroll-vertical" | "scrollvertical" | "vertical" | "biri" => Ok(Self::ScrollVertical),
            "split-tree" | "splittree" | "bsp" | "tiri" => Ok(Self::SplitTree),
            "floating" | "float" => Ok(Self::Floating),
            other => Err(format!(
                "unknown workspace layout mode '{other}' (expected scroll-horizontal, scroll-vertical, split-tree, or floating)"
            )),
        }
    }
}

/// Slide-in edge for a named scratchpad.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub enum ScratchpadEdge {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
    Center,
}

/// Configuration for a named native spring scratchpad slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ScratchpadConfig {
    pub name: String,
    pub edge: ScratchpadEdge,
    pub width_proportion: f64,
    pub height_proportion: f64,
    pub command: Option<Vec<String>>,
}

impl Default for ScratchpadConfig {
    fn default() -> Self {
        Self {
            name: String::from("term"),
            edge: ScratchpadEdge::Top,
            width_proportion: 0.75,
            height_proportion: 0.55,
            command: None,
        }
    }
}

impl ScratchpadConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err(String::from("scratchpad.name must not be empty"));
        }
        if !self.width_proportion.is_finite()
            || self.width_proportion <= 0.0
            || self.width_proportion > 1.0
        {
            return Err(format!(
                "scratchpad.width_proportion must be in (0, 1], got {}",
                self.width_proportion
            ));
        }
        if !self.height_proportion.is_finite()
            || self.height_proportion <= 0.0
            || self.height_proportion > 1.0
        {
            return Err(format!(
                "scratchpad.height_proportion must be in (0, 1], got {}",
                self.height_proportion
            ));
        }
        Ok(())
    }
}

/// Runtime status of a named scratchpad returned over IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ScratchpadInfo {
    pub name: String,
    pub window_id: Option<u64>,
    pub visible: bool,
    pub edge: ScratchpadEdge,
}

/// Named workspace configuration (supports hidden workspaces and per-workspace layout modes).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct WorkspaceConfig {
    pub name: String,
    pub hidden: bool,
    pub layout_mode: WorkspaceLayoutMode,
}

impl WorkspaceConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err(String::from("workspace.name must not be empty"));
        }
        Ok(())
    }
}

/// Consolidated multi-monitor carousel overview configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct OverviewConfig {
    pub carousel_mode: bool,
    pub zoom: f64,
}

impl Default for OverviewConfig {
    fn default() -> Self {
        Self {
            carousel_mode: false,
            zoom: 0.5,
        }
    }
}

impl OverviewConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.zoom.is_finite() || self.zoom <= 0.05 || self.zoom > 1.0 {
            return Err(format!(
                "overview.zoom must be in (0.05, 1.0], got {}",
                self.zoom
            ));
        }
        Ok(())
    }
}

/// Partial patch for [`OverviewConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct OverviewPatch {
    pub carousel_mode: Option<bool>,
    pub zoom: Option<f64>,
}

impl OverviewPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(z) = self.zoom {
            if !z.is_finite() || z <= 0.05 || z > 1.0 {
                return Err(format!("overview.zoom must be in (0.05, 1.0], got {z}"));
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut OverviewConfig) {
        if let Some(v) = self.carousel_mode {
            target.carousel_mode = v;
        }
        if let Some(v) = self.zoom {
            target.zoom = v;
        }
    }
}

/// Automatic / manual Gaming Mode configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct GamingModeConfig {
    pub auto_detect_fullscreen: bool,
    pub bypass_blur: bool,
    pub bypass_post_fx: bool,
    pub force_vrr: bool,
    pub suppress_gestures: bool,
}

impl Default for GamingModeConfig {
    fn default() -> Self {
        Self {
            auto_detect_fullscreen: true,
            bypass_blur: true,
            bypass_post_fx: true,
            force_vrr: true,
            suppress_gestures: true,
        }
    }
}

/// Partial patch for [`GamingModeConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct GamingModePatch {
    pub auto_detect_fullscreen: Option<bool>,
    pub bypass_blur: Option<bool>,
    pub bypass_post_fx: Option<bool>,
    pub force_vrr: Option<bool>,
    pub suppress_gestures: Option<bool>,
}

impl GamingModePatch {
    pub fn apply_to(&self, target: &mut GamingModeConfig) {
        if let Some(v) = self.auto_detect_fullscreen {
            target.auto_detect_fullscreen = v;
        }
        if let Some(v) = self.bypass_blur {
            target.bypass_blur = v;
        }
        if let Some(v) = self.bypass_post_fx {
            target.bypass_post_fx = v;
        }
        if let Some(v) = self.force_vrr {
            target.force_vrr = v;
        }
        if let Some(v) = self.suppress_gestures {
            target.suppress_gestures = v;
        }
    }
}

/// Full live compositor configuration state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct CompositorState {
    pub layout: LayoutConfig,
    pub input: InputConfig,
    pub outputs: Vec<OutputConfig>,
    pub workspaces: Vec<WorkspaceConfig>,
    pub scratchpads: Vec<ScratchpadConfig>,
    pub overview: OverviewConfig,
    pub gaming_mode: GamingModeConfig,
    pub window_rules: Vec<WindowRule>,
    pub layer_rules: Vec<LayerRule>,
    #[serde(alias = "binds")]
    pub keybinds: Vec<BindSpec>,
    pub shaders: ShaderConfig,
    pub animations: AnimationConfig,
    pub environment: BTreeMap<String, Option<String>>,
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
            workspaces: Vec::new(),
            scratchpads: Vec::new(),
            overview: OverviewConfig::default(),
            gaming_mode: GamingModeConfig::default(),
            window_rules: Vec::new(),
            layer_rules: Vec::new(),
            keybinds: binds,
            shaders: ShaderConfig::default(),
            animations: AnimationConfig::default(),
            environment: BTreeMap::new(),
        }
    }

    /// Validate all fields of this state. Returns `Err(reason)` if any invariant is violated.
    pub fn validate(&self) -> Result<(), String> {
        self.layout.validate()?;
        self.input.validate()?;
        for output in &self.outputs {
            output.validate()?;
        }
        for ws in &self.workspaces {
            ws.validate()?;
        }
        for sp in &self.scratchpads {
            sp.validate()?;
        }
        self.overview.validate()?;
        for rule in &self.window_rules {
            rule.validate()?;
        }
        for rule in &self.layer_rules {
            rule.validate()?;
        }
        for bind in &self.keybinds {
            bind.validate()?;
        }
        self.animations.validate()?;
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
        if let Some(workspaces) = &patch.workspaces {
            next.workspaces = workspaces.clone();
        }
        if let Some(scratchpads) = &patch.scratchpads {
            next.scratchpads = scratchpads.clone();
        }
        if let Some(op) = &patch.overview {
            op.apply_to(&mut next.overview);
        }
        if let Some(gp) = &patch.gaming_mode {
            gp.apply_to(&mut next.gaming_mode);
        }
        if let Some(rules) = &patch.window_rules {
            next.window_rules = rules.clone();
        }
        if let Some(rules) = &patch.layer_rules {
            next.layer_rules = rules.clone();
        }
        if let Some(binds) = &patch.keybinds {
            next.keybinds = binds.clone();
        }
        if let Some(sp) = &patch.shaders {
            sp.apply_to(&mut next.shaders);
        }
        if let Some(ap) = &patch.animations {
            ap.apply_to(&mut next.animations);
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
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct StatePatch {
    pub ephemeral: bool,
    pub layout: Option<LayoutPatch>,
    pub input: Option<InputPatch>,
    pub outputs: Option<Vec<OutputConfig>>,
    pub workspaces: Option<Vec<WorkspaceConfig>>,
    pub scratchpads: Option<Vec<ScratchpadConfig>>,
    pub overview: Option<OverviewPatch>,
    pub gaming_mode: Option<GamingModePatch>,
    pub window_rules: Option<Vec<WindowRule>>,
    pub layer_rules: Option<Vec<LayerRule>>,
    #[serde(alias = "binds")]
    pub keybinds: Option<Vec<BindSpec>>,
    pub shaders: Option<ShaderPatch>,
    pub animations: Option<AnimationPatch>,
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
        if let Some(workspaces) = &self.workspaces {
            for ws in workspaces {
                ws.validate()?;
            }
        }
        if let Some(scratchpads) = &self.scratchpads {
            for sp in scratchpads {
                sp.validate()?;
            }
        }
        if let Some(op) = &self.overview {
            op.validate()?;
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
        if let Some(binds) = &self.keybinds {
            for b in binds {
                b.validate()?;
            }
        }
        if let Some(ap) = &self.animations {
            ap.validate()?;
        }
        Ok(())
    }
}

/// Struts (reserved margins) around workspace edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct StrutsConfig {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

/// Scrollable-tiling layout configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct AutoTabConfig {
    pub same_app: bool,
    pub same_category: bool,
    pub on_viewport_full: bool,
    pub with_parent: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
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
    pub auto_tab: AutoTabConfig,
    pub magnetic_snap_px: f64,
    pub prefer_no_csd: bool,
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
            auto_tab: AutoTabConfig::default(),
            magnetic_snap_px: 12.0,
            prefer_no_csd: true,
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
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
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
    pub auto_tab: Option<AutoTabConfig>,
    pub magnetic_snap_px: Option<f64>,
    pub prefer_no_csd: Option<bool>,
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
        if let Some(v) = self.auto_tab { target.auto_tab = v; }
        if let Some(v) = self.magnetic_snap_px { target.magnetic_snap_px = v; }
        if let Some(v) = self.prefer_no_csd { target.prefer_no_csd = v; }
    }
}

/// Input device and keyboard configuration.
/// Hardware source matched by a gesture binding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GestureDevice {
    Touchpad,
    Touchscreen,
    #[default]
    Any,
}

/// Gesture interaction kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GestureKind {
    #[default]
    Swipe,
    EdgeSwipe,
}

/// Cardinal gesture direction after applying natural-direction / per-binding inversion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GestureDirection {
    Up,
    Down,
    Left,
    #[default]
    Right,
}

/// Screen edge that starts a touchscreen `edge_swipe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GestureEdge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Lifecycle phase emitted on [`crate::Event::Gesture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GesturePhase {
    Begin,
    Update,
    End,
    Cancel,
}

/// Built-in compositor actions bindable to gestures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuiltInGestureAction {
    ViewScroll,
    WorkspaceSwitch,
    OverviewToggle,
    CloseWindow,
    MaximizeColumn,
    ToggleFloating,
    SwitchWorkspaceUp,
    SwitchWorkspaceDown,
    FocusColumnLeft,
    FocusColumnRight,
}

/// Action executed or streamed by a gesture binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GestureAction {
    BuiltIn { action: BuiltInGestureAction },
    Spawn { command: Vec<String> },
    Stream { id: String },
}

/// One customizable swipe or touchscreen edge-swipe binding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct GestureBindSpec {
    pub id: String,
    pub enabled: bool,
    pub device: GestureDevice,
    pub kind: GestureKind,
    pub fingers: u8,
    pub direction: GestureDirection,
    pub edge: Option<GestureEdge>,
    pub action: GestureAction,
    pub invert: bool,
    pub sensitivity: Option<f64>,
    pub threshold: Option<f64>,
}

impl Default for GestureBindSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            device: GestureDevice::Touchpad,
            kind: GestureKind::Swipe,
            fingers: 3,
            direction: GestureDirection::Right,
            edge: None,
            action: GestureAction::BuiltIn {
                action: BuiltInGestureAction::ViewScroll,
            },
            invert: false,
            sensitivity: None,
            threshold: None,
        }
    }
}

impl GestureBindSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err(String::from("gesture binding id must not be empty"));
        }
        if !(1..=4).contains(&self.fingers) {
            return Err(format!(
                "gesture binding '{}': fingers must be in 1..=4, got {}",
                self.id, self.fingers
            ));
        }
        if self.kind == GestureKind::EdgeSwipe && self.edge.is_none() {
            return Err(format!(
                "gesture binding '{}': edge_swipe requires an edge",
                self.id
            ));
        }
        match &self.action {
            GestureAction::Spawn { command } if command.is_empty() || command[0].trim().is_empty() => {
                return Err(format!(
                    "gesture binding '{}': spawn command must not be empty",
                    self.id
                ));
            }
            GestureAction::Stream { id } if id.trim().is_empty() => {
                return Err(format!(
                    "gesture binding '{}': stream id must not be empty",
                    self.id
                ));
            }
            _ => {}
        }
        if let Some(s) = self.sensitivity {
            if !s.is_finite() || !(0.25..=3.0).contains(&s) {
                return Err(format!(
                    "gesture binding '{}': sensitivity must be in 0.25..=3.0, got {s}",
                    self.id
                ));
            }
        }
        if let Some(t) = self.threshold {
            if !t.is_finite() || !(0.15..=0.85).contains(&t) {
                return Err(format!(
                    "gesture binding '{}': threshold must be in 0.15..=0.85, got {t}",
                    self.id
                ));
            }
        }
        Ok(())
    }
}

/// Customizable touchpad swipe and touchscreen edge-swipe engine configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct GesturesConfig {
    pub enabled: bool,
    pub natural_direction: bool,
    pub sensitivity: f64,
    pub deadzone_px: f64,
    pub commit_threshold: f64,
    /// Minimum velocity in normalized progress/sec to commit early on a quick flick.
    pub velocity_threshold: f64,
    /// Dominant/minor axis ratio required to lock swipe direction.
    pub axis_lock_ratio: f64,
    /// Edge capture strip thickness in logical px for touchscreen edge swipes.
    pub edge_zone_px: f64,
    pub bindings: Vec<GestureBindSpec>,
}

impl GesturesConfig {
    pub fn default_bindings() -> Vec<GestureBindSpec> {
        vec![
            GestureBindSpec {
                id: "tp-3f-left".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 3,
                direction: GestureDirection::Left,
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::ViewScroll },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-3f-right".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 3,
                direction: GestureDirection::Right,
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::ViewScroll },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-3f-up".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 3,
                direction: GestureDirection::Up,
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::WorkspaceSwitch },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-3f-down".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 3,
                direction: GestureDirection::Down,
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::WorkspaceSwitch },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-4f-up".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 4,
                direction: GestureDirection::Up,
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::OverviewToggle },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-4f-down".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 4,
                direction: GestureDirection::Down,
                action: GestureAction::Stream { id: "shell:control-center".into() },
                ..Default::default()
            },
            GestureBindSpec {
                id: "tp-4f-left".into(),
                device: GestureDevice::Touchpad,
                kind: GestureKind::Swipe,
                fingers: 4,
                direction: GestureDirection::Left,
                action: GestureAction::Stream { id: "shell:notifications".into() },
                ..Default::default()
            },
            GestureBindSpec {
                id: "ts-edge-bottom".into(),
                device: GestureDevice::Touchscreen,
                kind: GestureKind::EdgeSwipe,
                fingers: 1,
                direction: GestureDirection::Up,
                edge: Some(GestureEdge::Bottom),
                action: GestureAction::BuiltIn { action: BuiltInGestureAction::OverviewToggle },
                ..Default::default()
            },
            GestureBindSpec {
                id: "ts-edge-top".into(),
                device: GestureDevice::Touchscreen,
                kind: GestureKind::EdgeSwipe,
                fingers: 1,
                direction: GestureDirection::Down,
                edge: Some(GestureEdge::Top),
                action: GestureAction::Stream { id: "shell:control-center".into() },
                ..Default::default()
            },
            GestureBindSpec {
                id: "ts-edge-right".into(),
                device: GestureDevice::Touchscreen,
                kind: GestureKind::EdgeSwipe,
                fingers: 1,
                direction: GestureDirection::Left,
                edge: Some(GestureEdge::Right),
                action: GestureAction::Stream { id: "shell:notifications".into() },
                ..Default::default()
            },
        ]
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.sensitivity.is_finite() || !(0.25..=3.0).contains(&self.sensitivity) {
            return Err(format!("input.gestures.sensitivity must be in 0.25..=3.0, got {}", self.sensitivity));
        }
        if !self.deadzone_px.is_finite() || !(4.0..=64.0).contains(&self.deadzone_px) {
            return Err(format!("input.gestures.deadzone_px must be in 4.0..=64.0, got {}", self.deadzone_px));
        }
        if !self.commit_threshold.is_finite() || !(0.15..=0.85).contains(&self.commit_threshold) {
            return Err(format!("input.gestures.commit_threshold must be in 0.15..=0.85, got {}", self.commit_threshold));
        }
        if !self.velocity_threshold.is_finite() || !(0.1..=10.0).contains(&self.velocity_threshold) {
            return Err(format!("input.gestures.velocity_threshold must be in 0.1..=10.0, got {}", self.velocity_threshold));
        }
        if !self.axis_lock_ratio.is_finite() || !(1.0..=3.0).contains(&self.axis_lock_ratio) {
            return Err(format!("input.gestures.axis_lock_ratio must be in 1.0..=3.0, got {}", self.axis_lock_ratio));
        }
        if !self.edge_zone_px.is_finite() || !(8.0..=96.0).contains(&self.edge_zone_px) {
            return Err(format!("input.gestures.edge_zone_px must be in 8.0..=96.0, got {}", self.edge_zone_px));
        }
        for bind in &self.bindings {
            bind.validate()?;
        }
        Ok(())
    }
}

impl Default for GesturesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            natural_direction: true,
            sensitivity: 1.0,
            deadzone_px: 16.0,
            commit_threshold: 0.38,
            velocity_threshold: 1.2,
            axis_lock_ratio: 1.25,
            edge_zone_px: 28.0,
            bindings: Self::default_bindings(),
        }
    }
}

/// Partial patch for [`GesturesConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct GesturesPatch {
    pub enabled: Option<bool>,
    pub natural_direction: Option<bool>,
    pub sensitivity: Option<f64>,
    pub deadzone_px: Option<f64>,
    pub commit_threshold: Option<f64>,
    pub velocity_threshold: Option<f64>,
    pub axis_lock_ratio: Option<f64>,
    pub edge_zone_px: Option<f64>,
    pub bindings: Option<Vec<GestureBindSpec>>,
}

impl GesturesPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(v) = self.sensitivity {
            if !v.is_finite() || !(0.25..=3.0).contains(&v) {
                return Err(format!("input.gestures.sensitivity must be in 0.25..=3.0, got {v}"));
            }
        }
        if let Some(v) = self.deadzone_px {
            if !v.is_finite() || !(4.0..=64.0).contains(&v) {
                return Err(format!("input.gestures.deadzone_px must be in 4.0..=64.0, got {v}"));
            }
        }
        if let Some(v) = self.commit_threshold {
            if !v.is_finite() || !(0.15..=0.85).contains(&v) {
                return Err(format!("input.gestures.commit_threshold must be in 0.15..=0.85, got {v}"));
            }
        }
        if let Some(v) = self.velocity_threshold {
            if !v.is_finite() || !(0.1..=10.0).contains(&v) {
                return Err(format!("input.gestures.velocity_threshold must be in 0.1..=10.0, got {v}"));
            }
        }
        if let Some(v) = self.axis_lock_ratio {
            if !v.is_finite() || !(1.0..=3.0).contains(&v) {
                return Err(format!("input.gestures.axis_lock_ratio must be in 1.0..=3.0, got {v}"));
            }
        }
        if let Some(v) = self.edge_zone_px {
            if !v.is_finite() || !(8.0..=96.0).contains(&v) {
                return Err(format!("input.gestures.edge_zone_px must be in 8.0..=96.0, got {v}"));
            }
        }
        if let Some(ref binds) = self.bindings {
            for b in binds {
                b.validate()?;
            }
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut GesturesConfig) {
        if let Some(v) = self.enabled { target.enabled = v; }
        if let Some(v) = self.natural_direction { target.natural_direction = v; }
        if let Some(v) = self.sensitivity { target.sensitivity = v; }
        if let Some(v) = self.deadzone_px { target.deadzone_px = v; }
        if let Some(v) = self.commit_threshold { target.commit_threshold = v; }
        if let Some(v) = self.velocity_threshold { target.velocity_threshold = v; }
        if let Some(v) = self.axis_lock_ratio { target.axis_lock_ratio = v; }
        if let Some(v) = self.edge_zone_px { target.edge_zone_px = v; }
        if let Some(ref v) = self.bindings { target.bindings = v.clone(); }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    pub mod_key: Option<String>,
    pub mod_key_nested: Option<String>,
    pub xkb_layout: String,
    pub xkb_variant: String,
    pub xkb_options: Option<String>,
    pub keyboard_numlock: bool,
    pub repeat_delay: u16,
    pub repeat_rate: u8,
    pub focus_follows_mouse: bool,
    pub warp_mouse_to_focus: bool,
    pub workspace_auto_back_and_forth: bool,
    pub touchpad_tap: bool,
    pub touchpad_natural_scroll: bool,
    pub touchpad_dwt: bool,
    pub touchpad_dwtp: bool,
    pub touchpad_left_handed: bool,
    pub touchpad_middle_emulation: bool,
    pub touchpad_drag_lock: bool,
    pub touchpad_accel_speed: f64,
    pub mouse_accel_speed: f64,
    pub mouse_natural_scroll: bool,
    pub cursor_theme: Option<String>,
    pub cursor_size: Option<u32>,
    pub cursor_hide_when_typing: bool,
    pub hot_corners_off: bool,
    pub gestures: GesturesConfig,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            mod_key: None,
            mod_key_nested: None,
            xkb_layout: String::new(),
            xkb_variant: String::new(),
            xkb_options: None,
            keyboard_numlock: false,
            repeat_delay: 600,
            repeat_rate: 25,
            focus_follows_mouse: false,
            warp_mouse_to_focus: false,
            workspace_auto_back_and_forth: false,
            touchpad_tap: true,
            touchpad_natural_scroll: true,
            touchpad_dwt: false,
            touchpad_dwtp: false,
            touchpad_left_handed: false,
            touchpad_middle_emulation: false,
            touchpad_drag_lock: false,
            touchpad_accel_speed: 0.0,
            mouse_accel_speed: 0.0,
            mouse_natural_scroll: false,
            cursor_theme: None,
            cursor_size: None,
            cursor_hide_when_typing: false,
            hot_corners_off: false,
            gestures: GesturesConfig::default(),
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
        if !self.touchpad_accel_speed.is_finite()
            || !(-1.0..=1.0).contains(&self.touchpad_accel_speed)
        {
            return Err(format!(
                "input.touchpad_accel_speed must be in -1.0..=1.0, got {}",
                self.touchpad_accel_speed
            ));
        }
        if !self.mouse_accel_speed.is_finite()
            || !(-1.0..=1.0).contains(&self.mouse_accel_speed)
        {
            return Err(format!(
                "input.mouse_accel_speed must be in -1.0..=1.0, got {}",
                self.mouse_accel_speed
            ));
        }
        if let Some(size) = self.cursor_size {
            if size == 0 || size > u8::MAX as u32 {
                return Err(format!("input.cursor_size must be in 1..=255, got {size}"));
            }
        }
        self.gestures.validate()?;
        Ok(())
    }
}

/// Partial patch for [`InputConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct InputPatch {
    pub mod_key: Option<Option<String>>,
    pub mod_key_nested: Option<Option<String>>,
    pub xkb_layout: Option<String>,
    pub xkb_variant: Option<String>,
    pub xkb_options: Option<Option<String>>,
    pub keyboard_numlock: Option<bool>,
    pub repeat_delay: Option<u16>,
    pub repeat_rate: Option<u8>,
    pub focus_follows_mouse: Option<bool>,
    pub warp_mouse_to_focus: Option<bool>,
    pub workspace_auto_back_and_forth: Option<bool>,
    pub touchpad_tap: Option<bool>,
    pub touchpad_natural_scroll: Option<bool>,
    pub touchpad_dwt: Option<bool>,
    pub touchpad_dwtp: Option<bool>,
    pub touchpad_left_handed: Option<bool>,
    pub touchpad_middle_emulation: Option<bool>,
    pub touchpad_drag_lock: Option<bool>,
    pub touchpad_accel_speed: Option<f64>,
    pub mouse_accel_speed: Option<f64>,
    pub mouse_natural_scroll: Option<bool>,
    pub cursor_theme: Option<Option<String>>,
    pub cursor_size: Option<Option<u32>>,
    pub cursor_hide_when_typing: Option<bool>,
    pub hot_corners_off: Option<bool>,
    pub gestures: Option<GesturesPatch>,
}

impl InputPatch {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(0) = self.repeat_delay {
            return Err(String::from("input.repeat_delay must be > 0"));
        }
        if let Some(0) = self.repeat_rate {
            return Err(String::from("input.repeat_rate must be > 0"));
        }
        if let Some(speed) = self.touchpad_accel_speed {
            if !speed.is_finite() || !(-1.0..=1.0).contains(&speed) {
                return Err(format!(
                    "input.touchpad_accel_speed must be in -1.0..=1.0, got {speed}"
                ));
            }
        }
        if let Some(speed) = self.mouse_accel_speed {
            if !speed.is_finite() || !(-1.0..=1.0).contains(&speed) {
                return Err(format!(
                    "input.mouse_accel_speed must be in -1.0..=1.0, got {speed}"
                ));
            }
        }
        if let Some(Some(size)) = self.cursor_size {
            if size == 0 || size > u8::MAX as u32 {
                return Err(format!("input.cursor_size must be in 1..=255, got {size}"));
            }
        }
        if let Some(ref g) = self.gestures {
            g.validate()?;
        }
        Ok(())
    }

    pub fn apply_to(&self, target: &mut InputConfig) {
        if let Some(ref v) = self.mod_key { target.mod_key = v.clone(); }
        if let Some(ref v) = self.mod_key_nested { target.mod_key_nested = v.clone(); }
        if let Some(ref v) = self.xkb_layout { target.xkb_layout = v.clone(); }
        if let Some(ref v) = self.xkb_variant { target.xkb_variant = v.clone(); }
        if let Some(ref v) = self.xkb_options { target.xkb_options = v.clone(); }
        if let Some(v) = self.keyboard_numlock { target.keyboard_numlock = v; }
        if let Some(v) = self.repeat_delay { target.repeat_delay = v; }
        if let Some(v) = self.repeat_rate { target.repeat_rate = v; }
        if let Some(v) = self.focus_follows_mouse { target.focus_follows_mouse = v; }
        if let Some(v) = self.warp_mouse_to_focus { target.warp_mouse_to_focus = v; }
        if let Some(v) = self.workspace_auto_back_and_forth { target.workspace_auto_back_and_forth = v; }
        if let Some(v) = self.touchpad_tap { target.touchpad_tap = v; }
        if let Some(v) = self.touchpad_natural_scroll { target.touchpad_natural_scroll = v; }
        if let Some(v) = self.touchpad_dwt { target.touchpad_dwt = v; }
        if let Some(v) = self.touchpad_dwtp { target.touchpad_dwtp = v; }
        if let Some(v) = self.touchpad_left_handed { target.touchpad_left_handed = v; }
        if let Some(v) = self.touchpad_middle_emulation { target.touchpad_middle_emulation = v; }
        if let Some(v) = self.touchpad_drag_lock { target.touchpad_drag_lock = v; }
        if let Some(v) = self.touchpad_accel_speed { target.touchpad_accel_speed = v; }
        if let Some(v) = self.mouse_accel_speed { target.mouse_accel_speed = v; }
        if let Some(v) = self.mouse_natural_scroll { target.mouse_natural_scroll = v; }
        if let Some(ref v) = self.cursor_theme { target.cursor_theme = v.clone(); }
        if let Some(v) = self.cursor_size { target.cursor_size = v; }
        if let Some(v) = self.cursor_hide_when_typing { target.cursor_hide_when_typing = v; }
        if let Some(v) = self.hot_corners_off { target.hot_corners_off = v; }
        if let Some(ref g) = self.gestures { g.apply_to(&mut target.gestures); }
    }
}

/// Output (monitor) configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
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

/// Initial floating window position override.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct FloatingPositionSpec {
    pub x: f64,
    pub y: f64,
    pub relative_to: Option<String>,
}

impl Default for FloatingPositionSpec {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            relative_to: None,
        }
    }
}

/// Window rule matching and overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct WindowRule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_focused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_floating: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radii: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip_to_geometry: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draw_border_with_background: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiled_state: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_floating: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_maximized: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_fullscreen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_focused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_column_width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floating_position: Option<FloatingPositionSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vrr_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_out_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticky: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub above_fullscreen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xray: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur_noise: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur_saturation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_blur: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_xray: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_backdrop_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_ring_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_group: Option<String>,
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
        if let Some(radii) = self.corner_radii {
            if !radii.iter().all(|r| r.is_finite() && *r >= 0.0) {
                return Err(format!("window_rule.corner_radii must be >= 0, got {radii:?}"));
            }
        }
        if let Some(w) = self.default_column_width {
            if !w.is_finite() || w <= 0.0 || w > 1.0 {
                return Err(format!(
                    "window_rule.default_column_width must be in (0, 1], got {w}"
                ));
            }
        }
        if let Some(ref mode) = self.vrr_mode {
            if !matches!(mode.as_str(), "off" | "on" | "fullscreen-only") {
                return Err(format!(
                    "window_rule.vrr_mode must be 'off', 'on', or 'fullscreen-only', got '{mode}'"
                ));
            }
        }
        if let Some(ref sh) = self.backdrop_shader {
            sh.validate()?;
        }
        if let Some(ref sh) = self.surface_shader {
            sh.validate()?;
        }
        if let Some(ref sh) = self.popup_backdrop_shader {
            sh.validate()?;
        }
        Ok(())
    }
}

/// Layer-shell surface rule matching and overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct LayerRule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_startup: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Layer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radii: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place_within_backdrop: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_out_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xray: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur_noise: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur_saturation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_blur: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_xray: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup_backdrop_shader: Option<ShaderProgramSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_animation_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_animation_off: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation_style: Option<String>,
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
        if let Some(radii) = self.corner_radii {
            if !radii.iter().all(|r| r.is_finite() && *r >= 0.0) {
                return Err(format!("layer_rule.corner_radii must be >= 0, got {radii:?}"));
            }
        }
        if let Some(ref sh) = self.backdrop_shader {
            sh.validate()?;
        }
        if let Some(ref sh) = self.surface_shader {
            sh.validate()?;
        }
        if let Some(ref sh) = self.popup_backdrop_shader {
            sh.validate()?;
        }
        if let Some(ref style) = self.animation_style {
            if !matches!(style.as_str(), "auto" | "scale" | "slide" | "fade") {
                return Err(format!(
                    "layer_rule.animation_style must be 'auto', 'scale', 'slide', or 'fade', got '{style}'"
                ));
            }
        }
        Ok(())
    }
}

/// Action executed when a [`BindSpec`] is triggered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct BindSpec {
    pub key: String,
    pub action: BindAction,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub repeat: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub on_release: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_when_locked: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub allow_inhibiting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_ms: Option<u64>,
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl BindSpec {
    pub fn new(key: impl Into<String>, action: BindAction) -> Self {
        Self {
            key: key.into(),
            action,
            repeat: true,
            on_release: false,
            allow_when_locked: false,
            allow_inhibiting: true,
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

/// Programmable GLSL shader pipeline slot (zero hardcoded aesthetics in compositor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub enum ShaderSlot {
    /// Backdrop blur / vibrancy / refraction pass behind translucent surfaces.
    Backdrop,
    /// Superellipse / SDF clip mask pass.
    ClipMask,
    /// Active/general window surface fragment pass.
    Window,
    /// Unfocused window fragment pass (e.g. dim/desaturate).
    UnfocusedWindow,
    /// Focus ring / border fragment pass.
    FocusRing,
    /// Full-output post-processing pass (e.g. night-light / color grading).
    PostProcess,
    /// Blur kernel: defines `blur_kernel(uv, half_pixel, offset)`, which replaces the built-in
    /// dual-Kawase passes. Not a composite pass.
    BlurKernel,
}

/// Schema for the slot map: one property per slot, keyed by its serialized name.
#[cfg(feature = "json-schema")]
fn shader_slots_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let spec = generator.subschema_for::<ShaderProgramSpec>();
    let properties: serde_json::Map<String, serde_json::Value> = ShaderSlot::ALL
        .iter()
        .map(|slot| {
            let key = serde_json::to_value(slot)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .expect("shader slots serialize as strings");
            (key, serde_json::to_value(&spec).expect("schema serializes"))
        })
        .collect();
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    })
    .try_into()
    .expect("shader slot schema is valid")
}

impl ShaderSlot {
    pub const ALL: [Self; 7] = [
        Self::Backdrop,
        Self::ClipMask,
        Self::Window,
        Self::UnfocusedWindow,
        Self::FocusRing,
        Self::PostProcess,
        Self::BlurKernel,
    ];
}

impl fmt::Display for ShaderSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backdrop => f.write_str("backdrop"),
            Self::ClipMask => f.write_str("clip-mask"),
            Self::Window => f.write_str("window"),
            Self::UnfocusedWindow => f.write_str("unfocused-window"),
            Self::FocusRing => f.write_str("focus-ring"),
            Self::PostProcess => f.write_str("post-process"),
            Self::BlurKernel => f.write_str("blur-kernel"),
        }
    }
}

impl FromStr for ShaderSlot {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "backdrop" => Ok(Self::Backdrop),
            "clip-mask" | "clipmask" => Ok(Self::ClipMask),
            "window" => Ok(Self::Window),
            "unfocused-window" | "unfocusedwindow" => Ok(Self::UnfocusedWindow),
            "focus-ring" | "focusring" => Ok(Self::FocusRing),
            "post-process" | "postprocess" => Ok(Self::PostProcess),
            "blur-kernel" | "blurkernel" => Ok(Self::BlurKernel),
            other => Err(format!(
                "unknown shader slot '{other}' (expected backdrop, clip-mask, window, unfocused-window, focus-ring, post-process, or blur-kernel)"
            )),
        }
    }
}

/// Typed GLSL uniform value pushed over JSON-RPC.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub enum UniformValue {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Int(i32),
}

impl UniformValue {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Float(v) => {
                if !v.is_finite() {
                    return Err(String::from("uniform Float must be finite"));
                }
            }
            Self::Vec2(v) => {
                if !v.iter().all(|x| x.is_finite()) {
                    return Err(String::from("uniform Vec2 components must be finite"));
                }
            }
            Self::Vec3(v) => {
                if !v.iter().all(|x| x.is_finite()) {
                    return Err(String::from("uniform Vec3 components must be finite"));
                }
            }
            Self::Vec4(v) => {
                if !v.iter().all(|x| x.is_finite()) {
                    return Err(String::from("uniform Vec4 components must be finite"));
                }
            }
            Self::Int(_) => {}
        }
        Ok(())
    }
}

impl FromStr for UniformValue {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if let Some(int_str) = trimmed.strip_suffix('i') {
            let v: i32 = int_str
                .parse()
                .map_err(|_| format!("invalid int uniform '{s}'"))?;
            return Ok(Self::Int(v));
        }
        let parts: Vec<&str> = trimmed.split(',').collect();
        match parts.len() {
            1 => {
                let v: f32 = parts[0]
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid float uniform '{s}'"))?;
                Ok(Self::Float(v))
            }
            2 => Ok(Self::Vec2([
                parts[0].trim().parse().map_err(|_| format!("invalid vec2[0] in '{s}'"))?,
                parts[1].trim().parse().map_err(|_| format!("invalid vec2[1] in '{s}'"))?,
            ])),
            3 => Ok(Self::Vec3([
                parts[0].trim().parse().map_err(|_| format!("invalid vec3[0] in '{s}'"))?,
                parts[1].trim().parse().map_err(|_| format!("invalid vec3[1] in '{s}'"))?,
                parts[2].trim().parse().map_err(|_| format!("invalid vec3[2] in '{s}'"))?,
            ])),
            4 => Ok(Self::Vec4([
                parts[0].trim().parse().map_err(|_| format!("invalid vec4[0] in '{s}'"))?,
                parts[1].trim().parse().map_err(|_| format!("invalid vec4[1] in '{s}'"))?,
                parts[2].trim().parse().map_err(|_| format!("invalid vec4[2] in '{s}'"))?,
                parts[3].trim().parse().map_err(|_| format!("invalid vec4[3] in '{s}'"))?,
            ])),
            _ => Err(format!("uniform '{s}' must be 1..=4 comma-separated floats or '<int>i'")),
        }
    }
}

/// Declarative specification for a programmable GLSL shader bound to a [`ShaderSlot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ShaderProgramSpec {
    pub source: Option<String>,
    pub path: Option<String>,
    pub pad: f32,
    pub enabled: bool,
    pub uniforms: BTreeMap<String, UniformValue>,
}

impl Default for ShaderProgramSpec {
    fn default() -> Self {
        Self {
            source: None,
            path: None,
            pad: 0.0,
            enabled: true,
            uniforms: BTreeMap::new(),
        }
    }
}

impl ShaderProgramSpec {
    pub fn validate(&self) -> Result<(), String> {
        if !self.pad.is_finite() || self.pad < 0.0 {
            return Err(format!("shader.pad must be >= 0, got {}", self.pad));
        }
        for (name, val) in &self.uniforms {
            if name.trim().is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(format!("invalid uniform identifier '{name}'"));
            }
            val.validate()?;
        }
        Ok(())
    }
}

/// Runtime status of a programmable shader slot returned over IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ShaderSlotInfo {
    pub slot: ShaderSlot,
    pub enabled: bool,
    pub revision: u64,
    pub uniform_count: usize,
    pub path: Option<String>,
}

/// Custom GLSL shader configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ShaderConfig {
    pub window_open: Option<String>,
    pub window_close: Option<String>,
    pub window_resize: Option<String>,
    pub popup_open: Option<String>,
    pub popup_close: Option<String>,
    pub layer_open: Option<String>,
    pub layer_close: Option<String>,
    pub backdrop: Option<String>,
    pub surface: Option<String>,
    #[cfg_attr(feature = "json-schema", schemars(schema_with = "shader_slots_schema"))]
    pub slots: BTreeMap<ShaderSlot, ShaderProgramSpec>,
}

/// Partial patch for [`ShaderConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct ShaderPatch {
    pub window_open: Option<Option<String>>,
    pub window_close: Option<Option<String>>,
    pub window_resize: Option<Option<String>>,
    pub popup_open: Option<Option<String>>,
    pub popup_close: Option<Option<String>>,
    pub layer_open: Option<Option<String>>,
    pub layer_close: Option<Option<String>>,
    pub backdrop: Option<Option<String>>,
    pub surface: Option<Option<String>>,
    pub slots: Option<BTreeMap<ShaderSlot, Option<ShaderProgramSpec>>>,
}

impl ShaderPatch {
    pub fn apply_to(&self, target: &mut ShaderConfig) {
        if let Some(ref v) = self.window_open { target.window_open = v.clone(); }
        if let Some(ref v) = self.window_close { target.window_close = v.clone(); }
        if let Some(ref v) = self.window_resize { target.window_resize = v.clone(); }
        if let Some(ref v) = self.popup_open { target.popup_open = v.clone(); }
        if let Some(ref v) = self.popup_close { target.popup_close = v.clone(); }
        if let Some(ref v) = self.layer_open { target.layer_open = v.clone(); }
        if let Some(ref v) = self.layer_close { target.layer_close = v.clone(); }
        if let Some(ref v) = self.backdrop { target.backdrop = v.clone(); }
        if let Some(ref v) = self.surface { target.surface = v.clone(); }
        if let Some(ref slots) = self.slots {
            for (slot, maybe_spec) in slots {
                match maybe_spec {
                    Some(spec) => {
                        target.slots.insert(*slot, spec.clone());
                    }
                    None => {
                        target.slots.remove(slot);
                    }
                }
            }
        }
    }
}

/// Animation timing configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct AnimationConfig {
    pub off: bool,
    pub slowdown: f64,
    pub layer_open_off: Option<bool>,
    pub layer_close_off: Option<bool>,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            off: false,
            slowdown: 1.0,
            layer_open_off: None,
            layer_close_off: None,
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
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct AnimationPatch {
    pub off: Option<bool>,
    pub slowdown: Option<f64>,
    pub layer_open_off: Option<Option<bool>>,
    pub layer_close_off: Option<Option<bool>>,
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
        if let Some(v) = self.layer_open_off { target.layer_open_off = v; }
        if let Some(v) = self.layer_close_off { target.layer_close_off = v; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescue_defaults_are_valid_and_include_terminal_and_exit() {
        let state = CompositorState::rescue_defaults();
        assert!(state.validate().is_ok());
        assert!(state.keybinds.iter().any(|b| b.key == "Super+Return"));
        assert!(state.keybinds.iter().any(|b| b.key == "Super+Shift+E"));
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
            ..Default::default()
        };
        let patched = state.apply_patch(&patch).unwrap();
        assert_eq!(patched.layout.gaps, 24.0);
        assert_eq!(patched.layout.focus_ring_active_color, "#ff00aa");
        // Unpatched fields preserved.
        assert_eq!(patched.layout.focus_ring_width, state.layout.focus_ring_width);
        assert_eq!(patched.keybinds, state.keybinds);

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
