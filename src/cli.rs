use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use clap_complete::Shell;
use sauce_compositor_ipc::{Action, OutputAction};

use crate::utils::version;

#[derive(Parser)]
#[command(author, version = version(), about, long_about = None)]
#[command(args_conflicts_with_subcommands = true)]
#[command(subcommand_value_name = "SUBCOMMAND")]
#[command(subcommand_help_heading = "Subcommands")]
pub struct Cli {
    /// Path to JSON state file (default: `$XDG_CONFIG_HOME/sauce-compositor/state.json`).
    ///
    /// Can also be set with `SAUCE_COMPOSITOR_STATE`.
    #[arg(short, long)]
    pub config: Option<PathBuf>,
    /// Run in isolated headless mode (virtual output, no DRM/winit display required).
    #[arg(long)]
    pub headless: bool,
    /// Import environment globally to systemd and D-Bus, run D-Bus services.
    #[arg(long)]
    pub session: bool,
    /// Command to run upon compositor startup.
    #[arg(last = true)]
    pub command: Vec<OsString>,

    #[command(subcommand)]
    pub subcommand: Option<Sub>,
}

#[derive(Subcommand)]
pub enum Sub {
    /// Communicate with the running sauce-compositor instance over JSON-RPC IPC.
    #[command(visible_alias = "msg")]
    Ctl {
        #[command(subcommand)]
        msg: Msg,
        /// Format output as JSON.
        #[arg(short, long)]
        json: bool,
        /// Print the IPC request as JSON instead of sending it.
        #[arg(long)]
        print_request: bool,
    },
    /// Validate a JSON state file.
    Validate {
        /// Path to JSON state file (default: `$XDG_CONFIG_HOME/sauce-compositor/state.json`).
        #[arg(short, long)]
        config: Option<PathBuf>,
    },
    /// Cause a panic to check if the backtraces are good.
    Panic,
    /// Generate shell completions.
    Completions { shell: CompletionShell },
}

#[derive(Subcommand)]
pub enum Msg {
    /// Return the full live compositor state as JSON.
    GetState,
    /// Atomically apply a partial JSON StatePatch.
    Patch {
        /// JSON string representing a StatePatch (or `-` to read from stdin).
        json_patch: String,
        /// Apply as an ephemeral 60fps preview (zero disk writes, revertible via `revert`).
        #[arg(long)]
        ephemeral: bool,
    },
    /// Atomically replace the full compositor state from a JSON string or file path.
    Apply {
        /// Inline JSON object or path to a JSON state file.
        json_or_file: String,
    },
    /// Atomically persist the current committed state to `$XDG_CONFIG_HOME/sauce-compositor/state.json`.
    Save,
    /// Revert any active ephemeral preview back to the last committed state.
    Revert,
    /// Add, replace, or remove a keybind at runtime.
    Bind {
        /// Key combination string (e.g. `"Super+Space"`).
        key: String,
        /// Remove the keybind instead of adding it.
        #[arg(long)]
        remove: bool,
        /// Emit a custom IPC event topic (`BindAction::Emit`).
        #[arg(long)]
        emit: Option<String>,
        /// Spawn a shell command (`BindAction::SpawnSh`).
        #[arg(long)]
        spawn_sh: Option<String>,
        /// Raw JSON `BindAction` (e.g. `'{"Spawn":["foot"]}'`).
        #[arg(long)]
        action_json: Option<String>,
    },
    /// Add a window rule or layer rule at runtime (JSON).
    Rule {
        /// JSON `WindowRule` object.
        #[arg(long)]
        window: Option<String>,
        /// JSON `LayerRule` object.
        #[arg(long)]
        layer: Option<String>,
    },
    /// Set the per-workspace hybrid layout mode (`scroll-horizontal`, `scroll-vertical`, `split-tree`, `floating`).
    SetWorkspaceLayout {
        /// Layout mode.
        #[arg(value_enum)]
        mode: sauce_compositor_ipc::WorkspaceLayoutMode,
        /// Optional workspace reference (index or name).
        #[arg(long)]
        reference: Option<sauce_compositor_ipc::WorkspaceReferenceArg>,
    },
    /// Cycle the active workspace's hybrid layout mode.
    CycleWorkspaceLayout {
        /// Optional workspace reference.
        #[arg(long)]
        reference: Option<sauce_compositor_ipc::WorkspaceReferenceArg>,
    },
    /// Toggle a named native spring scratchpad.
    ToggleScratchpad {
        /// Scratchpad slot name.
        name: String,
    },
    /// List all configured and active named scratchpads.
    ListScratchpads,
    /// Set or clear Gaming Mode (`on`, `off`, `auto`).
    SetGamingMode {
        /// `on`, `off`, or `auto` (default: `auto`).
        #[arg(default_value = "auto")]
        mode: String,
    },
    /// Query current Gaming Mode status.
    GamingMode,
    /// Toggle touchpad disable-while-typing (DWT) at runtime.
    ToggleDwt,
    /// Explicitly set touchpad disable-while-typing (DWT) at runtime.
    SetDwt {
        /// `true` or `false`.
        enabled: bool,
    },
    /// Manage programmable GLSL shader slots (`set`, `clear`, `list`).
    Shader {
        #[command(subcommand)]
        cmd: ShaderCmd,
    },
    /// Manage opt-in GPU backdrop luminance probes (`register`, `unregister`).
    LuminanceProbe {
        #[command(subcommand)]
        cmd: LuminanceProbeCmd,
    },
    /// List connected outputs.
    Outputs,
    /// List workspaces.
    Workspaces,
    /// List open windows.
    Windows,
    /// List open layer-shell surfaces.
    Layers,
    /// Get the configured keyboard layouts.
    KeyboardLayouts,
    /// Print information about the focused output.
    FocusedOutput,
    /// Print information about the focused window.
    FocusedWindow,
    /// Pick a window with the mouse and print information about it.
    PickWindow,
    /// Pick a color from the screen with the mouse.
    PickColor,
    /// Perform an action.
    Action {
        #[command(subcommand)]
        action: Action,
    },
    /// Change output configuration temporarily.
    Output {
        /// Output name.
        #[arg()]
        output: String,
        /// Configuration to apply.
        #[command(subcommand)]
        action: OutputAction,
    },
    /// Subscribe to the live NDJSON event stream from the compositor.
    #[command(visible_alias = "event-stream")]
    Subscribe,
    /// Print the version of the running instance.
    Version,
    /// Request an error from the running instance.
    RequestError,
    /// Print the overview state.
    OverviewState,
    /// List screencasts.
    Casts,
    /// Register a temporary launch-origin rectangle for an upcoming window open.
    RegisterLaunchOrigin {
        /// Optional xdg-activation-v1 token string.
        #[arg(long)]
        token: Option<String>,
        /// Optional application ID fallback.
        #[arg(long)]
        app_id: Option<String>,
        /// Optional output connector name.
        #[arg(long)]
        output: Option<String>,
        /// Logical X coordinate relative to the output.
        #[arg(long, allow_hyphen_values = true)]
        x: f64,
        /// Logical Y coordinate relative to the output.
        #[arg(long, allow_hyphen_values = true)]
        y: f64,
        /// Logical width of the origin rectangle.
        #[arg(long)]
        width: f64,
        /// Logical height of the origin rectangle.
        #[arg(long)]
        height: f64,
        /// Time-to-live in milliseconds before the hint expires (default: 5000).
        #[arg(long)]
        ttl_ms: Option<u32>,
    },
    /// Set a persistent origin rectangle for an app_id (e.g., dock icon bounds).
    SetAppOrigin {
        /// Application ID.
        #[arg(long)]
        app_id: String,
        /// Optional output connector name.
        #[arg(long)]
        output: Option<String>,
        /// Logical X coordinate relative to the output.
        #[arg(long, allow_hyphen_values = true)]
        x: f64,
        /// Logical Y coordinate relative to the output.
        #[arg(long, allow_hyphen_values = true)]
        y: f64,
        /// Logical width of the origin rectangle.
        #[arg(long)]
        width: f64,
        /// Logical height of the origin rectangle.
        #[arg(long)]
        height: f64,
    },
    /// Clear a persistent origin rectangle for an app_id.
    ClearAppOrigin {
        /// Application ID.
        #[arg(long)]
        app_id: String,
        /// Optional output connector name.
        #[arg(long)]
        output: Option<String>,
    },
    /// Send a raw JSON request to the compositor, reading from stdin.
    RawRequest,
}

#[derive(Subcommand)]
pub enum ShaderCmd {
    /// Load/hot-reload a GLSL shader and optional uniforms into a pipeline slot.
    Set {
        /// Target shader slot (`backdrop`, `clip-mask`, `window`, `unfocused-window`, `focus-ring`, `post-process`).
        #[arg(value_enum)]
        slot: sauce_compositor_ipc::ShaderSlot,
        /// Path to a `.frag`/`.glsl` file on disk.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Inline GLSL fragment shader source.
        #[arg(long)]
        source: Option<String>,
        /// Uniform assignment in `name=value` form (e.g. `--uniform u_strength=0.6`, repeatable).
        #[arg(long = "uniform")]
        uniforms: Vec<String>,
        /// Load in disabled state.
        #[arg(long)]
        disabled: bool,
    },
    /// Unload/clear a shader slot.
    Clear {
        /// Target shader slot.
        #[arg(value_enum)]
        slot: sauce_compositor_ipc::ShaderSlot,
    },
    /// List all 6 shader slots and their active status.
    List,
}

#[derive(Subcommand)]
pub enum LuminanceProbeCmd {
    /// Register an opt-in luminance probe for a logical screen rect (`x,y,width,height`).
    Register {
        /// Unique probe ID.
        id: String,
        /// Logical rect (`x,y,width,height`).
        rect: sauce_compositor_ipc::Rect,
    },
    /// Unregister a luminance probe by ID.
    Unregister {
        /// Probe ID.
        id: String,
    },
}

#[derive(Clone, Debug, clap::ValueEnum)]
pub enum CompletionShell {
    Bash,
    Elvish,
    Fish,
    PowerShell,
    Zsh,
    Nushell,
}

impl TryFrom<CompletionShell> for Shell {
    type Error = &'static str;

    fn try_from(shell: CompletionShell) -> Result<Self, Self::Error> {
        match shell {
            CompletionShell::Bash => Ok(Shell::Bash),
            CompletionShell::Elvish => Ok(Shell::Elvish),
            CompletionShell::Fish => Ok(Shell::Fish),
            CompletionShell::PowerShell => Ok(Shell::PowerShell),
            CompletionShell::Zsh => Ok(Shell::Zsh),
            CompletionShell::Nushell => Err("Nushell should be handled separately"),
        }
    }
}
