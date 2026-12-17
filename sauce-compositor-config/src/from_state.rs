//! Validated conversion from [`sauce_compositor_ipc::CompositorState`] to runtime [`Config`].

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use sauce_compositor_ipc::{
    BindAction, BindSpec, CompositorState, LayerRule as IpcLayerRule, OutputConfig,
    ShaderProgramSpec, ShaderSlot, UniformValue, WindowRule as IpcWindowRule,
};

use crate::appearance::{
    BlockOutFrom, BlockOutKind, BlockOutTarget, Color, CornerRadius, CustomShaderEffect,
    CustomShaderRule, FocusRing, ShaderParam, ShaderParamValue,
};
use crate::binds::{Action, Bind, Binds, BoundAction, Key};
use crate::error::ConfigError;
use crate::input::{FocusFollowsMouse, ModKey, WarpMouseToFocus};
use crate::layer_rule::{LayerRule, Match as LayerMatch};
use crate::layout::{CenterFocusedColumn, PresetSize, Struts};
use crate::misc::{Environment, EnvironmentVariable, SpawnAtStartup};
use crate::output::{Mode, Output, Position, Vrr};
use crate::utils::{FloatOrInt, RegexEq};
use crate::window_rule::{Match as WindowMatch, WindowRule};
use crate::Config;

fn parse_color(s: &str, field: &str) -> Result<Color, ConfigError> {
    s.parse::<Color>()
        .map_err(|e| ConfigError(format!("invalid color for {field} ('{s}'): {e}")))
}

fn parse_mod_key(s: &str) -> Result<ModKey, ConfigError> {
    match s.to_ascii_lowercase().as_str() {
        "super" | "win" | "logo" | "mod4" => Ok(ModKey::Super),
        "alt" | "mod1" => Ok(ModKey::Alt),
        "ctrl" | "control" => Ok(ModKey::Ctrl),
        "shift" => Ok(ModKey::Shift),
        "iso_level3_shift" | "mod5" => Ok(ModKey::IsoLevel3Shift),
        "iso_level5_shift" | "mod3" => Ok(ModKey::IsoLevel5Shift),
        other => Err(ConfigError(format!("unknown input.mod_key '{other}'"))),
    }
}

fn parse_block_out(s: &str) -> Result<BlockOutFrom, ConfigError> {
    let target = match s {
        "screencast" => BlockOutTarget::Screencast,
        "screen-capture" => BlockOutTarget::ScreenCapture,
        other => {
            return Err(ConfigError(format!(
                "invalid block_out_from '{other}' (expected 'screencast' or 'screen-capture')"
            )))
        }
    };
    Ok(BlockOutFrom {
        target,
        kind: BlockOutKind::default(),
    })
}

fn convert_bind(spec: &BindSpec) -> Result<Bind, ConfigError> {
    let key = Key::from_str(&spec.key)
        .map_err(|e| ConfigError(format!("invalid bind key '{}': {e}", spec.key)))?;
    let action = match &spec.action {
        BindAction::Spawn(argv) => Action::Spawn(argv.clone()),
        BindAction::SpawnSh(cmd) => Action::SpawnSh(cmd.clone()),
        BindAction::Emit(topic) => Action::Emit(topic.clone()),
        BindAction::Action(act) => Action::from(act.clone()),
    };
    Ok(Bind {
        key,
        action: BoundAction::Press(action),
        repeat: spec.repeat,
        pass_through: None,
        cooldown: spec.cooldown_ms.map(Duration::from_millis),
        allow_when_locked: spec.allow_when_locked,
        allow_inhibiting: true,
        hotkey_overlay_title: None,
    })
}

fn convert_output(cfg: &OutputConfig) -> Result<Output, ConfigError> {
    let mut out = Output::default();
    out.name = cfg.name.clone();
    out.off = cfg.off;
    out.scale = cfg.scale.map(FloatOrInt);
    if let (Some(x), Some(y)) = (cfg.position_x, cfg.position_y) {
        out.position = Some(Position { x, y });
    }
    if let Some(ref mode_str) = cfg.mode {
        let mode = sauce_compositor_ipc::ConfiguredMode::from_str(mode_str)
            .map_err(|e| ConfigError(format!("invalid output mode '{mode_str}': {e}")))?;
        out.mode = Some(Mode {
            custom: false,
            mode,
        });
    }
    if let Some(ref tr) = cfg.transform {
        out.transform = sauce_compositor_ipc::Transform::from_str(tr)
            .map_err(|e| ConfigError(format!("invalid output transform '{tr}': {e}")))?;
    }
    out.variable_refresh_rate = if cfg.vrr {
        Some(Vrr {
            on_demand: cfg.vrr_on_demand,
        })
    } else {
        None
    };
    if let Some(ref bg) = cfg.background_color {
        out.background_color = Some(parse_color(bg, "output.background_color")?);
    }
    Ok(out)
}

fn convert_window_rule(rule: &IpcWindowRule) -> Result<WindowRule, ConfigError> {
    let mut wr = WindowRule::default();
    if rule.app_id.is_some()
        || rule.title.is_some()
        || rule.is_focused.is_some()
        || rule.is_floating.is_some()
    {
        let mut m = WindowMatch::default();
        if let Some(ref re) = rule.app_id {
            m.app_id = Some(
                RegexEq::from_str(re)
                    .map_err(|e| ConfigError(format!("invalid window_rule.app_id regex '{re}': {e}")))?,
            );
        }
        if let Some(ref re) = rule.title {
            m.title = Some(
                RegexEq::from_str(re)
                    .map_err(|e| ConfigError(format!("invalid window_rule.title regex '{re}': {e}")))?,
            );
        }
        m.is_focused = rule.is_focused;
        m.is_floating = rule.is_floating;
        wr.matches.push(m);
    }
    wr.opacity = rule.opacity;
    wr.geometry_corner_radius = rule.corner_radius.map(CornerRadius::from);
    wr.clip_to_geometry = rule.clip_to_geometry;
    wr.draw_border_with_background = rule.draw_border_with_background;
    wr.open_floating = rule.open_floating;
    wr.open_maximized = rule.open_maximized;
    wr.open_fullscreen = rule.open_fullscreen;
    wr.sticky = rule.sticky;
    wr.above_fullscreen = rule.above_fullscreen;
    wr.default_column_width = rule
        .default_column_width
        .map(|w| crate::DefaultPresetSize(Some(PresetSize::Proportion(w))));
    if let Some(ref b) = rule.block_out_from {
        wr.block_out_from = Some(parse_block_out(b)?);
    }
    Ok(wr)
}

fn convert_layer_rule(rule: &IpcLayerRule) -> Result<LayerRule, ConfigError> {
    let mut lr = LayerRule::default();
    if let Some(ref re) = rule.namespace {
        let mut m = LayerMatch::default();
        m.namespace = Some(
            RegexEq::from_str(re)
                .map_err(|e| ConfigError(format!("invalid layer_rule.namespace regex '{re}': {e}")))?,
        );
        lr.matches.push(m);
    }
    lr.opacity = rule.opacity;
    lr.geometry_corner_radius = rule.corner_radius.map(CornerRadius::from);
    lr.place_within_backdrop = rule.place_within_backdrop;
    if let Some(ref b) = rule.block_out_from {
        lr.block_out_from = Some(parse_block_out(b)?);
    }
    Ok(lr)
}

pub fn convert_state_to_config(state: &CompositorState) -> Result<Config, ConfigError> {
    state.validate().map_err(ConfigError)?;

    let mut config = Config::default();

    // Layout
    let lc = &state.layout;
    config.layout.gaps = lc.gaps;
    config.layout.center_focused_column = match lc.center_focused_column.as_str() {
        "never" => CenterFocusedColumn::Never,
        "always" => CenterFocusedColumn::Always,
        "on-overflow" => CenterFocusedColumn::OnOverflow,
        other => {
            return Err(ConfigError(format!(
                "invalid layout.center_focused_column '{other}'"
            )))
        }
    };
    config.layout.always_center_single_column = lc.always_center_single_column;
    config.layout.default_column_width = lc.default_column_width.map(PresetSize::Proportion);
    if !lc.preset_column_widths.is_empty() {
        config.layout.preset_column_widths = lc
            .preset_column_widths
            .iter()
            .copied()
            .map(PresetSize::Proportion)
            .collect();
    }
    config.layout.focus_ring = FocusRing {
        off: !lc.focus_ring_enabled,
        width: lc.focus_ring_width,
        active_color: parse_color(&lc.focus_ring_active_color, "layout.focus_ring_active_color")?,
        inactive_color: parse_color(
            &lc.focus_ring_inactive_color,
            "layout.focus_ring_inactive_color",
        )?,
        ..FocusRing::default()
    };
    config.layout.border.off = !lc.border_enabled;
    config.layout.border.width = lc.border_width;
    config.layout.border.active_color =
        parse_color(&lc.border_active_color, "layout.border_active_color")?;
    config.layout.border.inactive_color =
        parse_color(&lc.border_inactive_color, "layout.border_inactive_color")?;
    config.layout.shadow.on = lc.shadow_enabled;
    config.layout.shadow.softness = lc.shadow_softness;
    config.layout.shadow.spread = lc.shadow_spread;
    config.layout.shadow.offset.x = FloatOrInt(lc.shadow_offset_x);
    config.layout.shadow.offset.y = FloatOrInt(lc.shadow_offset_y);
    config.layout.shadow.color = parse_color(&lc.shadow_color, "layout.shadow_color")?;
    config.layout.background_color =
        parse_color(&lc.background_color, "layout.background_color")?;
    config.layout.struts = Struts {
        left: FloatOrInt(lc.struts.left),
        right: FloatOrInt(lc.struts.right),
        top: FloatOrInt(lc.struts.top),
        bottom: FloatOrInt(lc.struts.bottom),
    };
    config.layout.tab_indicator.off = !lc.tab_indicator_enabled;
    config.layout.magnetic_snap_px = lc.magnetic_snap_px;

    // Input
    let ic = &state.input;
    config.input.mod_key = ic.mod_key.as_deref().map(parse_mod_key).transpose()?;
    config.input.keyboard.xkb.layout = ic.xkb_layout.clone();
    config.input.keyboard.xkb.variant = ic.xkb_variant.clone();
    config.input.keyboard.xkb.options = ic.xkb_options.clone();
    config.input.keyboard.repeat_delay = ic.repeat_delay;
    config.input.keyboard.repeat_rate = ic.repeat_rate;
    config.input.focus_follows_mouse = ic.focus_follows_mouse.then_some(FocusFollowsMouse {
        outputs_only: None,
        max_scroll_amount: None,
    });
    config.input.warp_mouse_to_focus = ic
        .warp_mouse_to_focus
        .then_some(WarpMouseToFocus { mode: None });
    config.input.touchpad.tap = ic.touchpad_tap;
    config.input.touchpad.natural_scroll = ic.touchpad_natural_scroll;
    config.input.touchpad.dwt = ic.touchpad_dwt;
    config.input.mouse.accel_speed = FloatOrInt(ic.mouse_accel_speed);
    config.input.mouse.natural_scroll = ic.mouse_natural_scroll;

    // Outputs
    for out in &state.outputs {
        config.outputs.0.push(convert_output(out)?);
    }

    // Named workspaces (with hidden flag & per-workspace hybrid layout mode)
    for ws in &state.workspaces {
        config.workspaces.push(crate::workspace::Workspace {
            name: crate::workspace::WorkspaceName(ws.name.clone()),
            open_on_output: Vec::new(),
            layout: None,
            hidden: ws.hidden,
            layout_mode: ws.layout_mode,
        });
    }

    // Scratchpads, Overview & Gaming Mode
    config.scratchpads = state.scratchpads.clone();
    config.overview.carousel_mode = state.overview.carousel_mode;
    config.overview.zoom = state.overview.zoom;
    config.gaming_mode = state.gaming_mode.clone();

    // Window & layer rules
    for rule in &state.window_rules {
        config.window_rules.push(convert_window_rule(rule)?);
    }
    for rule in &state.layer_rules {
        config.layer_rules.push(convert_layer_rule(rule)?);
    }

    // Binds
    let mut binds = Vec::with_capacity(state.binds.len());
    for spec in &state.binds {
        binds.push(convert_bind(spec)?);
    }
    config.binds = Binds(binds);

    // Animations & custom shaders
    config.animations.off = state.animations.off;
    config.animations.slowdown = state.animations.slowdown;
    config.animations.window_open.custom_shader = state.shaders.window_open.clone();
    config.animations.window_close.custom_shader = state.shaders.window_close.clone();
    config.animations.window_resize.custom_shader = state.shaders.window_resize.clone();

    // Wire programmable GLSL shader slots directly into real CustomShaderEffect rules so
    // `shaders::sync_custom_effect_programs(renderer, &config)` compiles and renders them on GPU!
    for (&slot, spec) in &state.shaders.slots {
        if !spec.enabled {
            continue;
        }
        let Some(effect) = convert_shader_slot_to_effect(spec)? else {
            continue;
        };
        match slot {
            ShaderSlot::Backdrop => {
                let mut wr = WindowRule::default();
                wr.background_effect.blur = Some(true);
                wr.background_effect.shader = CustomShaderRule::Set(effect.clone());
                config.window_rules.push(wr);

                let mut lr = LayerRule::default();
                lr.background_effect.blur = Some(true);
                lr.background_effect.shader = CustomShaderRule::Set(effect);
                config.layer_rules.push(lr);
            }
            ShaderSlot::Window | ShaderSlot::ClipMask | ShaderSlot::PostProcess | ShaderSlot::FocusRing => {
                let mut wr = WindowRule::default();
                wr.surface_shader = CustomShaderRule::Set(effect);
                config.window_rules.push(wr);
            }
            ShaderSlot::UnfocusedWindow => {
                let mut wr = WindowRule::default();
                let mut m = WindowMatch::default();
                m.is_focused = Some(false);
                wr.matches.push(m);
                wr.surface_shader = CustomShaderRule::Set(effect);
                config.window_rules.push(wr);
            }
        }
    }

    // Glass / blur
    config.blur.off = !state.glass.enabled;
    config.blur.passes = state.glass.passes;
    config.blur.offset = f64::from(state.glass.offset);
    config.blur.noise = f64::from(state.glass.noise);
    config.blur.saturation = f64::from(state.glass.saturation);

    // Misc
    config.prefer_no_csd = state.prefer_no_csd;
    config.environment = Environment(
        state
            .environment
            .iter()
            .map(|(k, v)| EnvironmentVariable {
                name: k.clone(),
                value: v.clone(),
            })
            .collect(),
    );
    config.spawn_at_startup = state
        .spawn_at_startup
        .iter()
        .cloned()
        .map(|command| SpawnAtStartup { command })
        .collect();

    Ok(config)
}

fn convert_shader_slot_to_effect(
    spec: &ShaderProgramSpec,
) -> Result<Option<CustomShaderEffect>, ConfigError> {
    spec.validate().map_err(ConfigError)?;
    let source = if let Some(ref src) = spec.source {
        src.clone()
    } else if let Some(ref path) = spec.path {
        std::fs::read_to_string(path)
            .map_err(|e| ConfigError(format!("failed to read shader '{path}': {e}")))?
    } else {
        return Ok(None);
    };

    let params: Vec<ShaderParam> = spec
        .uniforms
        .iter()
        .map(|(name, val)| {
            let pv = match *val {
                UniformValue::Float(v) => ShaderParamValue::Float(v),
                UniformValue::Vec2(v) => ShaderParamValue::Vec2(v),
                UniformValue::Vec3(v) => ShaderParamValue::Vec3(v),
                UniformValue::Vec4(v) => ShaderParamValue::Vec4(v),
                UniformValue::Int(v) => ShaderParamValue::Float(v as f32),
            };
            ShaderParam {
                name: name.clone(),
                value: pv,
            }
        })
        .collect();

    let animated = source.contains("niri_time");
    Ok(Some(CustomShaderEffect {
        source: Arc::new(source),
        pad: 0.0,
        animated,
        preserves_alpha: false,
        params: Arc::new(params),
    }))
}
