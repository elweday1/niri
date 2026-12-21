//! Validated conversion from [`sauce_compositor_ipc::CompositorState`] to runtime [`Config`].

use std::path::PathBuf;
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
use crate::layer_rule::{LayerAnimationStyle, LayerRule, LayerRuleAnim, Match as LayerMatch};
use crate::layout::{AutoTab, CenterFocusedColumn, PresetSize, Struts};
use crate::misc::{Environment, EnvironmentVariable};
use crate::output::{Mode, Output, Position, Vrr};
use crate::utils::{expand_home_path, FloatOrInt, RegexEq};
use crate::window_rule::{FloatingPosition, Match as WindowMatch, RelativeTo, VrrRule, WindowRule};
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

fn parse_relative_to(s: &str) -> Result<RelativeTo, ConfigError> {
    match s.to_ascii_lowercase().as_str() {
        "top-left" => Ok(RelativeTo::TopLeft),
        "top-right" => Ok(RelativeTo::TopRight),
        "bottom-left" => Ok(RelativeTo::BottomLeft),
        "bottom-right" => Ok(RelativeTo::BottomRight),
        "top" => Ok(RelativeTo::Top),
        "bottom" => Ok(RelativeTo::Bottom),
        "left" => Ok(RelativeTo::Left),
        "right" => Ok(RelativeTo::Right),
        other => Err(ConfigError(format!(
            "invalid floating_position.relative_to '{other}'"
        ))),
    }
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
        action: if spec.on_release {
            BoundAction::Release(action)
        } else {
            BoundAction::Press(action)
        },
        repeat: spec.repeat,
        pass_through: None,
        cooldown: spec.cooldown_ms.map(Duration::from_millis),
        allow_when_locked: spec.allow_when_locked,
        allow_inhibiting: spec.allow_inhibiting,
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
    if rule.exclude_app_id.is_some() || rule.exclude_title.is_some() {
        let mut ex = WindowMatch::default();
        if let Some(ref re) = rule.exclude_app_id {
            ex.app_id = Some(
                RegexEq::from_str(re)
                    .map_err(|e| ConfigError(format!("invalid window_rule.exclude_app_id regex '{re}': {e}")))?,
            );
        }
        if let Some(ref re) = rule.exclude_title {
            ex.title = Some(
                RegexEq::from_str(re)
                    .map_err(|e| ConfigError(format!("invalid window_rule.exclude_title regex '{re}': {e}")))?,
            );
        }
        wr.excludes.push(ex);
    }
    wr.opacity = rule.opacity;
    if let Some([tl, tr, br, bl]) = rule.corner_radii {
        wr.geometry_corner_radius = Some(CornerRadius {
            top_left: tl,
            top_right: tr,
            bottom_right: br,
            bottom_left: bl,
        });
    } else if let Some(r) = rule.corner_radius {
        wr.geometry_corner_radius = Some(CornerRadius::from(r));
    }
    wr.clip_to_geometry = rule.clip_to_geometry;
    wr.draw_border_with_background = rule.draw_border_with_background;
    wr.tiled_state = rule.tiled_state;
    wr.open_floating = rule.open_floating;
    wr.open_maximized = rule.open_maximized;
    wr.open_fullscreen = rule.open_fullscreen;
    wr.open_focused = rule.open_focused;
    wr.sticky = rule.sticky;
    wr.above_fullscreen = rule.above_fullscreen;
    wr.tab_group = rule.tab_group.clone();
    wr.default_column_width = rule
        .default_column_width
        .map(|w| crate::DefaultPresetSize(Some(PresetSize::Proportion(w))));
    if let Some(ref fp) = rule.floating_position {
        let rel = fp
            .relative_to
            .as_deref()
            .map(parse_relative_to)
            .transpose()?
            .unwrap_or_default();
        wr.default_floating_position = Some(FloatingPosition {
            x: FloatOrInt(fp.x),
            y: FloatOrInt(fp.y),
            relative_to: rel,
        });
    }
    if let Some(ref mode) = rule.vrr_mode {
        wr.variable_refresh_rate = Some(match mode.as_str() {
            "off" => VrrRule::Off,
            "on" => VrrRule::On,
            "fullscreen-only" => VrrRule::FullscreenOnly,
            other => {
                return Err(ConfigError(format!(
                    "invalid window_rule.vrr_mode '{other}'"
                )))
            }
        });
    }
    if let Some(ref b) = rule.block_out_from {
        wr.block_out_from = Some(parse_block_out(b)?);
    }
    wr.background_effect.blur = rule.blur;
    wr.background_effect.xray = rule.xray;
    wr.background_effect.noise = rule.blur_noise.map(FloatOrInt);
    wr.background_effect.saturation = rule.blur_saturation.map(FloatOrInt);
    if let Some(ref spec) = rule.backdrop_shader {
        wr.background_effect.shader = convert_shader_rule(spec)?;
    }
    if let Some(ref spec) = rule.surface_shader {
        wr.surface_shader = convert_shader_rule(spec)?;
    }
    wr.popups.background_effect.blur = rule.popup_blur;
    wr.popups.background_effect.xray = rule.popup_xray;
    if let Some(ref spec) = rule.popup_backdrop_shader {
        wr.popups.background_effect.shader = convert_shader_rule(spec)?;
    }
    match rule.shadow_off {
        Some(true) => wr.shadow.off = true,
        Some(false) => wr.shadow.on = true,
        None => {}
    }
    match rule.border_off {
        Some(true) => wr.border.off = true,
        Some(false) => wr.border.on = true,
        None => {}
    }
    match rule.focus_ring_off {
        Some(true) => wr.focus_ring.off = true,
        Some(false) => wr.focus_ring.on = true,
        None => {}
    }
    Ok(wr)
}

fn convert_layer_rule(rule: &IpcLayerRule) -> Result<LayerRule, ConfigError> {
    let mut lr = LayerRule::default();
    if rule.namespace.is_some() || rule.at_startup.is_some() || rule.layer.is_some() {
        let mut m = LayerMatch::default();
        if let Some(ref re) = rule.namespace {
            m.namespace = Some(
                RegexEq::from_str(re)
                    .map_err(|e| ConfigError(format!("invalid layer_rule.namespace regex '{re}': {e}")))?,
            );
        }
        m.at_startup = rule.at_startup;
        m.layer = rule.layer;
        lr.matches.push(m);
    }
    lr.opacity = rule.opacity;
    if let Some([tl, tr, br, bl]) = rule.corner_radii {
        lr.geometry_corner_radius = Some(CornerRadius {
            top_left: tl,
            top_right: tr,
            bottom_right: br,
            bottom_left: bl,
        });
    } else if let Some(r) = rule.corner_radius {
        lr.geometry_corner_radius = Some(CornerRadius::from(r));
    }
    lr.place_within_backdrop = rule.place_within_backdrop;
    if let Some(ref b) = rule.block_out_from {
        lr.block_out_from = Some(parse_block_out(b)?);
    }
    lr.background_effect.blur = rule.blur;
    lr.background_effect.xray = rule.xray;
    lr.background_effect.noise = rule.blur_noise.map(FloatOrInt);
    lr.background_effect.saturation = rule.blur_saturation.map(FloatOrInt);
    if let Some(ref spec) = rule.backdrop_shader {
        lr.background_effect.shader = convert_shader_rule(spec)?;
    }
    if let Some(ref spec) = rule.surface_shader {
        lr.surface_shader = convert_shader_rule(spec)?;
    }
    lr.popups.background_effect.blur = rule.popup_blur;
    lr.popups.background_effect.xray = rule.popup_xray;
    if let Some(ref spec) = rule.popup_backdrop_shader {
        lr.popups.background_effect.shader = convert_shader_rule(spec)?;
    }
    match rule.shadow_off {
        Some(true) => lr.shadow.off = true,
        Some(false) => lr.shadow.on = true,
        None => {}
    }
    lr.open_animation = rule.open_animation_off.map(|off| {
        let mut anim = LayerRuleAnim::default().0;
        anim.off = off;
        LayerRuleAnim(anim)
    });
    lr.close_animation = rule.close_animation_off.map(|off| {
        let mut anim = LayerRuleAnim::default().0;
        anim.off = off;
        LayerRuleAnim(anim)
    });
    lr.animation_style = rule
        .animation_style
        .as_deref()
        .map(|s| LayerAnimationStyle::from_str(s).map_err(|e| ConfigError(e.to_string())))
        .transpose()?;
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
    config.layout.auto_tab = AutoTab {
        same_app: lc.auto_tab.same_app,
        same_category: lc.auto_tab.same_category,
        on_viewport_full: lc.auto_tab.on_viewport_full,
        with_parent: lc.auto_tab.with_parent,
    };
    config.layout.magnetic_snap_px = lc.magnetic_snap_px;

    // Input
    let ic = &state.input;
    config.input.mod_key = ic.mod_key.as_deref().map(parse_mod_key).transpose()?;
    config.input.mod_key_nested = ic
        .mod_key_nested
        .as_deref()
        .map(parse_mod_key)
        .transpose()?;
    config.input.keyboard.xkb.layout = ic.xkb_layout.clone();
    config.input.keyboard.xkb.variant = ic.xkb_variant.clone();
    config.input.keyboard.xkb.options = ic.xkb_options.clone();
    config.input.keyboard.numlock = ic.keyboard_numlock;
    config.input.keyboard.repeat_delay = ic.repeat_delay;
    config.input.keyboard.repeat_rate = ic.repeat_rate;
    config.input.focus_follows_mouse = ic.focus_follows_mouse.then_some(FocusFollowsMouse {
        outputs_only: None,
        max_scroll_amount: None,
    });
    config.input.warp_mouse_to_focus = ic
        .warp_mouse_to_focus
        .then_some(WarpMouseToFocus { mode: None });
    config.input.workspace_auto_back_and_forth = ic.workspace_auto_back_and_forth;
    config.input.touchpad.tap = ic.touchpad_tap;
    config.input.touchpad.natural_scroll = ic.touchpad_natural_scroll;
    config.input.touchpad.dwt = ic.touchpad_dwt;
    config.input.touchpad.dwtp = ic.touchpad_dwtp;
    config.input.touchpad.left_handed = ic.touchpad_left_handed;
    config.input.touchpad.middle_emulation = ic.touchpad_middle_emulation;
    config.input.touchpad.drag_lock = ic.touchpad_drag_lock;
    config.input.touchpad.accel_speed = FloatOrInt(ic.touchpad_accel_speed);
    config.input.mouse.accel_speed = FloatOrInt(ic.mouse_accel_speed);
    config.input.mouse.natural_scroll = ic.mouse_natural_scroll;
    if let Some(ref theme) = ic.cursor_theme {
        config.cursor.xcursor_theme = theme.clone();
    }
    if let Some(size) = ic.cursor_size {
        config.cursor.xcursor_size = size.min(u8::MAX as u32) as u8;
    }
    config.cursor.hide_when_typing = ic.cursor_hide_when_typing;
    config.gestures.hot_corners.off = ic.hot_corners_off;
    config.gestures.engine = ic.gestures.clone();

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

    // Binds (merge matching Press + Release entries for the same key into BoundAction::Both)
    let mut binds: Vec<Bind> = Vec::with_capacity(state.keybinds.len());
    for spec in &state.keybinds {
        let converted = convert_bind(spec)?;
        if let Some(existing) = binds.iter_mut().find(|b| b.key == converted.key) {
            match (&existing.action, converted.action) {
                (BoundAction::Press(p), BoundAction::Release(r)) => {
                    existing.action = BoundAction::Both {
                        press: p.clone(),
                        release: r,
                    };
                    continue;
                }
                (BoundAction::Release(r), BoundAction::Press(p)) => {
                    existing.action = BoundAction::Both {
                        press: p,
                        release: r.clone(),
                    };
                    existing.repeat = converted.repeat;
                    continue;
                }
                (_, action) => {
                    binds.push(Bind { action, ..converted });
                }
            }
        } else {
            binds.push(converted);
        }
    }
    config.binds = Binds(binds);

    // Animations & custom shaders
    config.animations.off = state.animations.off;
    config.animations.slowdown = state.animations.slowdown;
    if let Some(off) = state.animations.layer_open_off {
        config.animations.layer_open.anim.off = off;
    }
    if let Some(off) = state.animations.layer_close_off {
        config.animations.layer_close.anim.off = off;
    }
    config.animations.window_open.custom_shader = resolve_anim_shader(&state.shaders.window_open)?;
    config.animations.window_close.custom_shader = resolve_anim_shader(&state.shaders.window_close)?;
    config.animations.window_resize.custom_shader = resolve_anim_shader(&state.shaders.window_resize)?;
    config.animations.popup_open.custom_shader = resolve_anim_shader(&state.shaders.popup_open)?;
    config.animations.popup_close.custom_shader = resolve_anim_shader(&state.shaders.popup_close)?;
    config.animations.layer_open.custom_shader = resolve_anim_shader(&state.shaders.layer_open)?;
    config.animations.layer_close.custom_shader = resolve_anim_shader(&state.shaders.layer_close)?;

    // Wire programmable GLSL shader slots directly into real CustomShaderEffect rules so
    // `shaders::sync_custom_effect_programs(renderer, &config)` compiles and renders them on GPU!
    let mut surface_slots: Vec<(ShaderSlot, CustomShaderEffect)> = Vec::new();
    for slot in [
        ShaderSlot::Backdrop,
        ShaderSlot::Window,
        ShaderSlot::FocusRing,
        ShaderSlot::UnfocusedWindow,
        ShaderSlot::PostProcess,
        ShaderSlot::ClipMask,
    ] {
        let Some(spec) = state.shaders.slots.get(&slot) else {
            continue;
        };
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
            ShaderSlot::Window
            | ShaderSlot::FocusRing
            | ShaderSlot::UnfocusedWindow
            | ShaderSlot::PostProcess
            | ShaderSlot::ClipMask
            | ShaderSlot::BlurKernel => {
                // Skip rounding-alpha shaders (e.g. squircle-mask.frag) from the `surface_color`
                // composer, since they define `niri_rounding_alpha` rather than `surface_color`.
                if slot == ShaderSlot::ClipMask
                    && effect.source.contains("niri_rounding_alpha")
                    && !effect.source.contains("surface_color")
                {
                    continue;
                }
                surface_slots.push((slot, effect));
            }
        }
    }

    if surface_slots.len() == 1 {
        let (slot, effect) = surface_slots.pop().unwrap();
        let mut wr = WindowRule::default();
        if slot == ShaderSlot::UnfocusedWindow {
            let mut m = WindowMatch::default();
            m.is_focused = Some(false);
            wr.matches.push(m);
        }
        wr.surface_shader = CustomShaderRule::Set(effect);
        config.window_rules.push(wr);
    } else if surface_slots.len() > 1 {
        let composed = compose_surface_shader_slots(&surface_slots);
        let mut wr = WindowRule::default();
        wr.surface_shader = CustomShaderRule::Set(composed);
        config.window_rules.push(wr);
    }

    config.blur = blur_from_state(state)?;
    config.blur_kernel = blur_kernel_from_state(state)?;

    // Misc
    config.prefer_no_csd = state.layout.prefer_no_csd;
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

    Ok(config)
}

fn resolve_anim_shader(raw: &Option<String>) -> Result<Option<String>, ConfigError> {
    let Some(val) = raw.as_deref() else {
        return Ok(None);
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let looks_like_path = !trimmed.contains('\n')
        && (trimmed.starts_with("~/")
            || trimmed.starts_with('/')
            || trimmed.ends_with(".glsl")
            || trimmed.ends_with(".frag"));
    if looks_like_path {
        let resolved = expand_home_path(PathBuf::from(trimmed));
        let src = std::fs::read_to_string(&resolved).map_err(|e| {
            ConfigError(format!(
                "failed to read animation shader '{}': {e}",
                resolved.display()
            ))
        })?;
        Ok(Some(src))
    } else {
        Ok(Some(val.to_owned()))
    }
}

fn convert_shader_params(spec: &ShaderProgramSpec) -> Vec<ShaderParam> {
    spec.uniforms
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
        .collect()
}

fn convert_shader_rule(spec: &ShaderProgramSpec) -> Result<CustomShaderRule, ConfigError> {
    spec.validate().map_err(ConfigError)?;
    if !spec.enabled {
        return Ok(CustomShaderRule::Off);
    }
    if spec.source.is_some() || spec.path.is_some() {
        return Ok(match convert_shader_slot_to_effect(spec)? {
            Some(effect) => CustomShaderRule::Set(effect),
            None => CustomShaderRule::Unset,
        });
    }
    let params = convert_shader_params(spec);
    let pad = (spec.pad > 0.0).then_some(spec.pad);
    if pad.is_none() && params.is_empty() {
        return Ok(CustomShaderRule::Unset);
    }
    Ok(CustomShaderRule::Patch {
        pad,
        animated: None,
        preserves_alpha: None,
        params,
    })
}

/// Blur tuning is the Backdrop shader slot's uniforms. Without that slot the built-in defaults
/// apply, and a disabled slot turns blur off.
fn blur_from_state(state: &CompositorState) -> Result<crate::appearance::Blur, ConfigError> {
    let mut blur = crate::appearance::Blur::default();
    let Some(spec) = state.shaders.slots.get(&ShaderSlot::Backdrop) else {
        return Ok(blur);
    };
    blur.off = !spec.enabled;
    if let Some(passes) = backdrop_number(spec, "passes")? {
        if passes.fract() != 0.0 || !(0.0..=16.0).contains(&passes) {
            return Err(ConfigError(format!("Backdrop passes must be an integer in 0..=16, got {passes}")));
        }
        blur.passes = passes as u8;
    }
    if let Some(offset) = backdrop_number(spec, "offset")? {
        if !(0.0..=64.0).contains(&offset) {
            return Err(ConfigError(format!("Backdrop offset must be in 0..=64, got {offset}")));
        }
        blur.offset = offset;
    }
    if let Some(noise) = backdrop_number(spec, "noise")? {
        if !(0.0..=1.0).contains(&noise) {
            return Err(ConfigError(format!("Backdrop noise must be in 0..=1, got {noise}")));
        }
        blur.noise = noise;
    }
    if let Some(saturation) = backdrop_number(spec, "saturation")? {
        if !(0.0..=4.0).contains(&saturation) {
            return Err(ConfigError(format!("Backdrop saturation must be in 0..=4, got {saturation}")));
        }
        blur.saturation = saturation;
    }
    Ok(blur)
}

/// GLSL for the blur kernel, from the BlurKernel slot. The renderer checks that it is a valid
/// kernel and falls back to the built-in blur if not.
fn blur_kernel_from_state(state: &CompositorState) -> Result<Option<String>, ConfigError> {
    let Some(spec) = state.shaders.slots.get(&ShaderSlot::BlurKernel) else {
        return Ok(None);
    };
    spec.validate().map_err(ConfigError)?;
    if !spec.enabled {
        return Ok(None);
    }
    if let Some(ref source) = spec.source {
        return Ok(Some(source.clone()));
    }
    if let Some(ref path) = spec.path {
        let resolved = expand_home_path(PathBuf::from(path));
        let text = std::fs::read_to_string(&resolved).map_err(|e| {
            ConfigError(format!("failed to read blur kernel '{}': {e}", resolved.display()))
        })?;
        return Ok(Some(text));
    }
    Ok(None)
}

fn backdrop_number(spec: &ShaderProgramSpec, name: &str) -> Result<Option<f64>, ConfigError> {
    match spec.uniforms.get(name) {
        None => Ok(None),
        Some(sauce_compositor_ipc::UniformValue::Float(v)) => Ok(Some(f64::from(*v))),
        Some(sauce_compositor_ipc::UniformValue::Int(v)) => Ok(Some(f64::from(*v))),
        Some(_) => Err(ConfigError(format!("Backdrop uniform '{name}' must be a number"))),
    }
}

fn convert_shader_slot_to_effect(
    spec: &ShaderProgramSpec,
) -> Result<Option<CustomShaderEffect>, ConfigError> {
    spec.validate().map_err(ConfigError)?;
    let source = if let Some(ref src) = spec.source {
        src.clone()
    } else if let Some(ref path) = spec.path {
        let resolved = expand_home_path(PathBuf::from(path));
        std::fs::read_to_string(&resolved).map_err(|e| {
            ConfigError(format!("failed to read shader '{}': {e}", resolved.display()))
        })?
    } else {
        return Ok(None);
    };

    let params = convert_shader_params(spec);
    let animated = source.contains("niri_time");
    Ok(Some(CustomShaderEffect {
        source: Arc::new(source),
        pad: spec.pad,
        animated,
        preserves_alpha: false,
        params: Arc::new(params),
    }))
}

fn rename_surface_entry_ident(source: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(source.len() + 32);
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            out.push_str(line);
            continue;
        }
        let mut idx = 0;
        let bytes = line.as_bytes();
        let needle = b"surface_color";
        while let Some(rel) = line[idx..].find("surface_color") {
            let pos = idx + rel;
            let end = pos + needle.len();
            let before_ok = pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
            let after_ok = end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
            if before_ok && after_ok {
                out.push_str(&line[idx..pos]);
                out.push_str(replacement);
            } else {
                out.push_str(&line[idx..end]);
            }
            idx = end;
        }
        out.push_str(&line[idx..]);
    }
    out
}

fn compose_surface_shader_slots(slots: &[(ShaderSlot, CustomShaderEffect)]) -> CustomShaderEffect {
    let mut source = String::from("// Composed surface shader pipeline\n");
    let mut pad = 0.0_f32;
    let mut animated = false;
    let mut params: Vec<ShaderParam> = Vec::new();
    let mut calls = String::new();

    for (idx, (slot, eff)) in slots.iter().enumerate() {
        let fn_name = format!("_slot_{idx}_surface_color");
        source.push_str(&rename_surface_entry_ident(&eff.source, &fn_name));
        if !source.ends_with('\n') {
            source.push('\n');
        }
        pad = pad.max(eff.pad);
        animated |= eff.animated;
        for p in eff.params.iter() {
            if let Some(existing) = params.iter_mut().find(|ep| ep.name == p.name) {
                existing.value = p.value;
            } else {
                params.push(p.clone());
            }
        }
        if *slot == ShaderSlot::UnfocusedWindow {
            calls.push_str(&format!(
                "    if (niri_is_focused < 0.5) {{\n        c = {fn_name}(c, coords_geo, size_geo);\n    }}\n"
            ));
        } else {
            calls.push_str(&format!(
                "    c = {fn_name}(c, coords_geo, size_geo);\n"
            ));
        }
    }

    source.push_str("vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) {\n");
    source.push_str("    vec4 c = color;\n");
    source.push_str(&calls);
    source.push_str("    return c;\n");
    source.push_str("}\n");

    CustomShaderEffect {
        source: Arc::new(source),
        pad,
        animated,
        preserves_alpha: false,
        params: Arc::new(params),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sauce_compositor_ipc::{Action as IpcAction, FloatingPositionSpec};
    use std::collections::BTreeMap;

    #[test]
    fn blur_kernel_source_is_carried_into_config() {
        let mut state = CompositorState::rescue_defaults();
        let src = String::from("vec4 blur_kernel(vec2 uv, vec2 h, float o) { return vec4(1.0); }");
        state.shaders.slots.insert(
            ShaderSlot::BlurKernel,
            ShaderProgramSpec {
                source: Some(src.clone()),
                ..Default::default()
            },
        );
        assert_eq!(convert_state_to_config(&state).unwrap().blur_kernel, Some(src));
        state.shaders.slots.get_mut(&ShaderSlot::BlurKernel).unwrap().enabled = false;
        assert_eq!(convert_state_to_config(&state).unwrap().blur_kernel, None);
    }

    #[test]
    fn blur_kernel_slot_adds_no_composite_rules() {
        let before = convert_state_to_config(&CompositorState::rescue_defaults()).unwrap();
        let mut state = CompositorState::rescue_defaults();
        state.shaders.slots.insert(
            ShaderSlot::BlurKernel,
            ShaderProgramSpec {
                source: Some(String::from("vec4 blur_kernel(vec2 uv, vec2 h, float o) { return vec4(1.0); }")),
                ..Default::default()
            },
        );
        let after = convert_state_to_config(&state).unwrap();
        assert_eq!(before.window_rules, after.window_rules);
        assert_eq!(before.layer_rules, after.layer_rules);
    }

    #[test]
    fn converts_release_binds_cursor_touchpad_and_rule_shaders() {
        let mut state = CompositorState::rescue_defaults();
        state.input.mod_key = Some("Super".into());
        state.input.mod_key_nested = Some("Alt".into());
        state.input.keyboard_numlock = true;
        state.input.workspace_auto_back_and_forth = true;
        state.input.touchpad_accel_speed = -0.25;
        state.input.touchpad_left_handed = true;
        state.input.touchpad_dwtp = true;
        state.input.touchpad_middle_emulation = true;
        state.input.touchpad_drag_lock = true;
        state.input.cursor_theme = Some("WhiteSur-cursors".into());
        state.input.cursor_size = Some(44);
        state.input.cursor_hide_when_typing = true;
        state.input.hot_corners_off = true;

        state.keybinds.push(BindSpec {
            key: "Alt".into(),
            action: BindAction::Action(IpcAction::ToggleOverview {}),
            repeat: true,
            on_release: true,
            allow_when_locked: false,
            allow_inhibiting: false,
            cooldown_ms: None,
        });

        let mut base_uniforms = BTreeMap::new();
        base_uniforms.insert("frost".into(), UniformValue::Float(1.0));
        let mut patch_uniforms = BTreeMap::new();
        patch_uniforms.insert("bezel".into(), UniformValue::Float(12.0));

        state.window_rules.push(IpcWindowRule {
            app_id: Some("^dev\\.shell\\.Desktop$".into()),
            exclude_title: Some("^shell-column-chrome:".into()),
            corner_radii: Some([16.0, 16.0, 0.0, 0.0]),
            blur: Some(true),
            xray: Some(false),
            backdrop_shader: Some(ShaderProgramSpec {
                source: Some("vec4 backdrop_color(vec2 c, vec2 s) { return vec4(1.0); }".into()),
                pad: 34.0,
                uniforms: base_uniforms,
                ..Default::default()
            }),
            floating_position: Some(FloatingPositionSpec {
                x: 16.0,
                y: 16.0,
                relative_to: Some("bottom-right".into()),
            }),
            vrr_mode: Some("fullscreen-only".into()),
            shadow_off: Some(true),
            ..Default::default()
        });

        state.layer_rules.push(IpcLayerRule {
            namespace: Some("^shell-bar$".into()),
            at_startup: Some(true),
            backdrop_shader: Some(ShaderProgramSpec {
                pad: 22.0,
                uniforms: patch_uniforms,
                ..Default::default()
            }),
            open_animation_off: Some(true),
            close_animation_off: Some(true),
            shadow_off: Some(true),
            ..Default::default()
        });

        state.shaders.popup_open = Some("vec4 open_color(vec3 coords_geo, vec3 size_geo) { return vec4(1.0); }".into());

        let cfg = Config::from_compositor_state(&state).unwrap();
        assert_eq!(cfg.input.mod_key_nested, Some(ModKey::Alt));
        assert!(cfg.input.keyboard.numlock);
        assert!(cfg.input.workspace_auto_back_and_forth);
        assert_eq!(cfg.input.touchpad.accel_speed.0, -0.25);
        assert!(cfg.input.touchpad.left_handed);
        assert!(cfg.input.touchpad.dwtp);
        assert!(cfg.input.touchpad.middle_emulation);
        assert!(cfg.input.touchpad.drag_lock);
        assert_eq!(cfg.cursor.xcursor_theme, "WhiteSur-cursors");
        assert_eq!(cfg.cursor.xcursor_size, 44);
        assert!(cfg.cursor.hide_when_typing);
        assert!(cfg.gestures.hot_corners.off);

        let release_bind = cfg.binds.0.last().unwrap();
        assert!(matches!(release_bind.action, BoundAction::Release(Action::ToggleOverview)));
        assert!(!release_bind.allow_inhibiting);

        let wr = &cfg.window_rules[0];
        assert_eq!(wr.excludes.len(), 1);
        assert_eq!(
            wr.geometry_corner_radius,
            Some(CornerRadius {
                top_left: 16.0,
                top_right: 16.0,
                bottom_right: 0.0,
                bottom_left: 0.0
            })
        );
        assert_eq!(wr.variable_refresh_rate, Some(VrrRule::FullscreenOnly));
        assert!(wr.shadow.off);
        match &wr.background_effect.shader {
            CustomShaderRule::Set(eff) => assert_eq!(eff.pad, 34.0),
            other => panic!("expected CustomShaderRule::Set, got {other:?}"),
        }

        let lr = &cfg.layer_rules[0];
        assert_eq!(lr.matches[0].at_startup, Some(true));
        assert!(lr.shadow.off);
        match &lr.background_effect.shader {
            CustomShaderRule::Patch { pad, params, .. } => {
                assert_eq!(*pad, Some(22.0));
                assert_eq!(params.len(), 1);
            }
            other => panic!("expected CustomShaderRule::Patch, got {other:?}"),
        }
        assert!(cfg.animations.popup_open.custom_shader.is_some());
    }

    #[test]
    fn composes_multiple_surface_shader_slots_without_overwriting() {
        let mut state = CompositorState::rescue_defaults();
        state.shaders.slots.insert(
            ShaderSlot::ClipMask,
            ShaderProgramSpec {
                source: Some(
                    "vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) { return color * 0.5; }"
                        .into(),
                ),
                enabled: true,
                ..Default::default()
            },
        );
        state.shaders.slots.insert(
            ShaderSlot::UnfocusedWindow,
            ShaderProgramSpec {
                source: Some(
                    "vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) { return vec4(color.rgb * 0.8, color.a); }"
                        .into(),
                ),
                enabled: true,
                ..Default::default()
            },
        );

        let cfg = Config::from_compositor_state(&state).unwrap();
        let composed_rules: Vec<_> = cfg
            .window_rules
            .iter()
            .filter_map(|wr| match &wr.surface_shader {
                CustomShaderRule::Set(eff) => Some(eff),
                _ => None,
            })
            .collect();
        assert_eq!(composed_rules.len(), 1);
        let src = &composed_rules[0].source;
        assert!(src.contains("_slot_0_surface_color("));
        assert!(src.contains("_slot_1_surface_color("));
        assert!(src.contains("if (niri_is_focused < 0.5)"));
        assert!(src.contains("vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo)"));
        // ClipMask should execute after UnfocusedWindow in deterministic order.
        let unfocused_pos = src.find("_slot_0_surface_color(c").unwrap();
        let clip_pos = src.find("_slot_1_surface_color(c").unwrap();
        assert!(unfocused_pos < clip_pos);
    }

    #[test]
    fn merges_press_and_release_binds_on_same_key_into_both() {
        let mut state = CompositorState::default();
        state.keybinds.clear();
        state.keybinds.push(BindSpec {
            key: "Mod+Shift+F23".into(),
            action: BindAction::Spawn(vec![
                "sauce".into(),
                "call".into(),
                "dictation".into(),
                "start".into(),
            ]),
            repeat: false,
            on_release: false,
            allow_when_locked: false,
            allow_inhibiting: false,
            cooldown_ms: None,
        });
        state.keybinds.push(BindSpec {
            key: "Mod+Shift+F23".into(),
            action: BindAction::Spawn(vec![
                "sauce".into(),
                "call".into(),
                "dictation".into(),
                "stop".into(),
            ]),
            repeat: false,
            on_release: true,
            allow_when_locked: false,
            allow_inhibiting: false,
            cooldown_ms: None,
        });

        let cfg = Config::from_compositor_state(&state).unwrap();
        assert_eq!(cfg.binds.0.len(), 1);
        match &cfg.binds.0[0].action {
            BoundAction::Both { press, release } => {
                assert!(matches!(press, Action::Spawn(v) if v.last().map(String::as_str) == Some("start")));
                assert!(matches!(release, Action::Spawn(v) if v.last().map(String::as_str) == Some("stop")));
            }
            other => panic!("expected BoundAction::Both, got {other:?}"),
        }
    }

    #[test]
    fn gestures_config_roundtrips_patches_and_validates() {
        let mut state = CompositorState::rescue_defaults();
        let cfg = Config::from_compositor_state(&state).unwrap();
        assert!(cfg.gestures.engine.enabled);
        assert!(cfg.gestures.engine.bindings.len() >= 10);

        let patch = sauce_compositor_ipc::StatePatch {
            input: Some(sauce_compositor_ipc::InputPatch {
                gestures: Some(sauce_compositor_ipc::GesturesPatch {
                    sensitivity: Some(1.6),
                    deadzone_px: Some(22.0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        state = state.apply_patch(&patch).unwrap();
        let cfg2 = Config::from_compositor_state(&state).unwrap();
        assert_eq!(cfg2.gestures.engine.sensitivity, 1.6);
        assert_eq!(cfg2.gestures.engine.deadzone_px, 22.0);

        let bad_patch = sauce_compositor_ipc::StatePatch {
            input: Some(sauce_compositor_ipc::InputPatch {
                gestures: Some(sauce_compositor_ipc::GesturesPatch {
                    sensitivity: Some(9.0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(state.apply_patch(&bad_patch).is_err());
    }
}
