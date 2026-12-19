//! Runtime configuration model for `sauce-compositor`.
//!
//! Zero KDL, zero `knuffel`, zero `miette`. All configuration is constructed from
//! [`sauce_compositor_ipc::CompositorState`] (JSON-RPC or `$XDG_CONFIG_HOME/sauce-compositor/state.json`)
//! with rescue defaults for zero-lockout standalone boot.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sauce_compositor_ipc::CompositorState;

#[macro_use]
pub mod macros;

pub mod animations;
pub mod appearance;
pub mod binds;
pub mod debug;
pub mod error;
pub mod from_state;
pub mod gestures;
pub mod input;
pub mod layer_rule;
pub mod layout;
pub mod misc;
pub mod output;
pub mod recent_windows;
pub mod split;
pub mod textproto;
pub mod utils;
pub mod window_rule;
pub mod workspace;

pub use crate::animations::{Animation, Animations};
pub use crate::appearance::*;
pub use crate::binds::*;
pub use crate::debug::Debug;
pub use crate::error::ConfigError;
pub use crate::split::{has_config, load_config, migrate_legacy};
pub use crate::gestures::Gestures;
pub use crate::input::{Input, ModKey, ScrollMethod, TrackLayout, WarpMouseToFocusMode, Xkb};
pub use crate::layer_rule::{LayerAnimationStyle, LayerRule, LayerRuleAnim};
pub use crate::layout::*;
pub use crate::misc::*;
pub use crate::output::{Output, OutputName, Outputs, Position, Vrr};
pub use crate::recent_windows::{MruDirection, MruFilter, MruPreviews, MruScope, RecentWindows};
pub use crate::utils::FloatOrInt;
pub use crate::window_rule::{
    FloatingPosition, OnXdgActivate, PopupsRule, RelativeTo, ResolvedPopupsRules, WindowRule,
};
pub use crate::workspace::{Workspace, WorkspaceLayoutPart};

#[derive(Debug, Default, PartialEq)]
pub struct Config {
    pub input: Input,
    pub outputs: Outputs,
    pub spawn_at_startup: Vec<SpawnAtStartup>,
    pub spawn_sh_at_startup: Vec<SpawnShAtStartup>,
    pub layout: Layout,
    pub prefer_no_csd: bool,
    pub cursor: Cursor,
    pub screenshot_path: ScreenshotPath,
    pub clipboard: Clipboard,
    pub hotkey_overlay: HotkeyOverlay,
    pub config_notification: ConfigNotification,
    pub animations: Animations,
    pub blur: Blur,
    pub gestures: Gestures,
    pub overview: Overview,
    pub environment: Environment,
    pub xwayland_satellite: XwaylandSatellite,
    pub window_rules: Vec<WindowRule>,
    pub layer_rules: Vec<LayerRule>,
    pub binds: Binds,
    pub switch_events: SwitchBinds,
    pub debug: Debug,
    pub workspaces: Vec<Workspace>,
    pub scratchpads: Vec<sauce_compositor_ipc::ScratchpadConfig>,
    pub gaming_mode: sauce_compositor_ipc::GamingModeConfig,
    pub recent_windows: RecentWindows,
}

impl Config {
    /// Convert a validated [`CompositorState`] into the runtime [`Config`].
    pub fn from_compositor_state(state: &CompositorState) -> Result<Self, ConfigError> {
        from_state::convert_state_to_config(state)
    }

    /// Parse a JSON [`CompositorState`] string and convert it into `(CompositorState, Config)`.
    pub fn from_json_str(json: &str) -> Result<(CompositorState, Self), ConfigError> {
        let state: CompositorState =
            serde_json::from_str(json).map_err(|e| ConfigError(format!("invalid state JSON: {e}")))?;
        let config = Self::from_compositor_state(&state)?;
        Ok((state, config))
    }

    /// Build the rescue default `(CompositorState, Config)`.
    pub fn rescue_defaults() -> (CompositorState, Self) {
        let state = CompositorState::rescue_defaults();
        let config = Self::from_compositor_state(&state)
            .expect("hardcoded rescue defaults must always be valid");
        (state, config)
    }
}

/// Returns `$XDG_CONFIG_HOME/sauce-compositor` (or `$HOME/.config/sauce-compositor`).
pub fn default_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("sauce-compositor");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".config").join("sauce-compositor");
    }
    PathBuf::from("/tmp/sauce-compositor")
}

/// Returns `$XDG_CONFIG_HOME/sauce-compositor/state.json`.
pub fn default_state_path() -> PathBuf {
    default_config_dir().join("state.json")
}

/// Returns `$XDG_CONFIG_HOME/sauce-compositor/init`.
pub fn default_init_script_path() -> PathBuf {
    default_config_dir().join("init")
}

/// Load a [`CompositorState`] from `path` (JSON).
pub fn load_state_file(path: &Path) -> Result<(CompositorState, Config), ConfigError> {
    let text = fs::read_to_string(path)
        .map_err(|e| ConfigError(format!("failed to read {}: {e}", path.display())))?;
    Config::from_json_str(&text)
}

/// Atomically write `state` to `path` via write-to-temp + rename.
pub fn save_state_atomic(path: &Path, state: &CompositorState) -> Result<(), ConfigError> {
    if split::has_split(path) {
        return split::save_split(path, state).map(|_| ());
    }
    state.validate().map_err(ConfigError)?;
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| ConfigError(format!("failed to serialize state: {e}")))?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| ConfigError(format!("failed to create {}: {e}", parent.display())))?;
    }

    let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));
    {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| ConfigError(format!("failed to create {}: {e}", tmp_path.display())))?;
        file.write_all(json.as_bytes())
            .map_err(|e| ConfigError(format!("failed to write {}: {e}", tmp_path.display())))?;
        file.sync_all()
            .map_err(|e| ConfigError(format!("failed to sync {}: {e}", tmp_path.display())))?;
    }
    fs::rename(&tmp_path, path)
        .map_err(|e| ConfigError(format!("failed to rename {} -> {}: {e}", tmp_path.display(), path.display())))?;
    Ok(())
}
