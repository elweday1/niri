//! Unit & integration tests for JSON-RPC state management, atomic StatePatch validation,
//! ephemeral preview/revert, atomic save/load roundtrip, rescue defaults, and BindAction::Emit.

use sauce_compositor_config::{Action, BoundAction, Config};
use sauce_compositor_ipc::{
    BindAction, BindSpec, CompositorState, GlassPatch, LayerRule, LayoutPatch, StatePatch,
    WindowRule,
};

use super::Fixture;

#[test]
fn rescue_defaults_boot_cleanly_with_terminal_and_exit_binds() {
    let (state, config) = Config::rescue_defaults();
    assert!(state.validate().is_ok());
    assert!(config.binds.0.len() >= 2);
    assert!(state.keybinds.iter().any(|b| b.key == "Super+Return"));
    assert!(state.keybinds.iter().any(|b| b.key == "Super+Shift+E"));

    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    assert_eq!(f.niri().config.borrow().layout.gaps, 16.0);
}

#[test]
fn ephemeral_patch_updates_live_config_without_disk_writes_and_reverts_cleanly() {
    let tmp_dir = std::env::temp_dir().join(format!("sauce-test-ephemeral-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let state_path = tmp_dir.join("state.json");

    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;
    f.niri().state_path = state_path.clone();

    // Apply ephemeral preview patch.
    let preview_patch = StatePatch {
        ephemeral: true,
        layout: Some(LayoutPatch {
            gaps: Some(42.0),
            focus_ring_width: Some(8.0),
            ..Default::default()
        }),
        glass: Some(GlassPatch {
            passes: Some(6),
            ..Default::default()
        }),
        ..Default::default()
    };
    f.niri_state().apply_state_patch(preview_patch).unwrap();

    // Live config & current_compositor_state reflect the preview, committed does NOT, disk NOT touched.
    assert_eq!(f.niri().config.borrow().layout.gaps, 42.0);
    assert_eq!(f.niri().config.borrow().layout.focus_ring.width, 8.0);
    assert_eq!(f.niri().config.borrow().blur.passes, 6);
    assert_eq!(f.niri_state().current_compositor_state().layout.gaps, 42.0);
    assert_eq!(f.niri().committed_state.layout.gaps, 16.0);
    assert!(!state_path.exists());

    // Revert restores committed state cleanly.
    f.niri_state().revert_ephemeral_state().unwrap();
    assert_eq!(f.niri().config.borrow().layout.gaps, 16.0);
    assert_eq!(f.niri().config.borrow().blur.passes, 3);
    assert!(f.niri().preview_state.is_none());
    assert!(!state_path.exists());
}

#[test]
fn invalid_patch_is_rejected_atomically_without_mutating_live_state() {
    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;

    let bad_patch = StatePatch {
        ephemeral: false,
        layout: Some(LayoutPatch {
            gaps: Some(24.0),
            focus_ring_active_color: Some("not-a-valid-color!!!".to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let err = f.niri_state().apply_state_patch(bad_patch).unwrap_err();
    assert!(err.contains("invalid color"), "unexpected error: {err}");
    // Gaps must NOT have been partially updated to 24.0.
    assert_eq!(f.niri().config.borrow().layout.gaps, 16.0);
    assert_eq!(f.niri().committed_state.layout.gaps, 16.0);
}

#[test]
fn committed_patch_save_and_load_atomic_roundtrip() {
    let tmp_dir = std::env::temp_dir().join(format!("sauce-test-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let state_path = tmp_dir.join("state.json");

    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;
    f.niri().state_path = state_path.clone();

    let commit_patch = StatePatch {
        ephemeral: false,
        layout: Some(LayoutPatch {
            gaps: Some(28.0),
            border_enabled: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    };
    f.niri_state().apply_state_patch(commit_patch).unwrap();
    let saved_path = f.niri_state().save_committed_state().unwrap();
    assert_eq!(saved_path, state_path.display().to_string());
    assert!(tmp_dir.join("layout.json").exists());

    let (loaded_state, loaded_cfg) = sauce_compositor_config::load_config(&state_path).unwrap();
    assert_eq!(loaded_state.layout.gaps, 28.0);
    assert!(loaded_state.layout.border_enabled);
    assert_eq!(loaded_cfg.layout.gaps, 28.0);
    assert!(!loaded_cfg.layout.border.off);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn runtime_bind_emit_and_rules_update_live_config() {
    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;

    // Add an event-emitting keybind (`BindAction::Emit`).
    f.niri_state()
        .add_bind(BindSpec::new(
            "Super+Space",
            BindAction::Emit("launcher.toggle".to_owned()),
        ))
        .unwrap();

    {
        let cfg = f.niri().config.borrow();
        assert!(cfg.binds.0.iter().any(|b| matches!(
            &b.action,
            BoundAction::Press(Action::Emit(topic)) if topic == "launcher.toggle"
        )));
    }

    // Remove it cleanly.
    f.niri_state().remove_bind("Super+Space").unwrap();
    assert!(!f
        .niri()
        .committed_state
        .keybinds
        .iter()
        .any(|b| b.key == "Super+Space"));

    // Add window rule & layer rule at runtime.
    f.niri_state()
        .add_window_rule(WindowRule {
            app_id: Some("^foot$".to_owned()),
            corner_radius: Some(12.0),
            ..Default::default()
        })
        .unwrap();
    f.niri_state()
        .add_layer_rule(LayerRule {
            namespace: Some("^sauce-bar$".to_owned()),
            opacity: Some(0.95),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(f.niri().config.borrow().window_rules.len(), 1);
    assert_eq!(f.niri().config.borrow().layer_rules.len(), 1);

    // Apply full state replacement.
    let mut fresh = CompositorState::rescue_defaults();
    fresh.layout.gaps = 12.0;
    f.niri_state().apply_full_state(fresh).unwrap();
    assert_eq!(f.niri().config.borrow().layout.gaps, 12.0);
    assert_eq!(f.niri().config.borrow().window_rules.len(), 0);
}

#[test]
fn phase2_sticky_above_fullscreen_and_minimize_roundtrip() {
    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;

    let cid = f.add_client();
    let win = f.client(cid).create_window();
    let surf = win.surface.clone();
    win.commit();
    f.roundtrip(cid);
    {
        let w = f.client(cid).window(&surf);
        w.attach_new_buffer();
        w.set_size(400, 300);
        w.ack_last_and_commit();
    }
    f.double_roundtrip(cid);

    let wid = f.niri().layout.focus().expect("focused window").id().get();

    // Toggle sticky and above-fullscreen.
    f.niri_state().set_window_sticky(Some(wid), Some(true));
    f.niri_state().toggle_window_above_fullscreen(Some(wid));
    {
        let focused = f.niri().layout.focus().unwrap();
        assert!(focused.is_sticky());
        assert!(focused.above_fullscreen());
    }

    // Minimize-to-rect and restore.
    let dock_rect = sauce_compositor_ipc::Rect {
        x: 900.0,
        y: 1040.0,
        width: 48.0,
        height: 36.0,
    };
    f.niri_state().minimize_window(Some(wid), Some(dock_rect));
    assert!(f.niri().minimized_windows.contains_key(&wid));
    assert!(f.niri().layout.focus().unwrap().is_minimized());

    f.niri_state().unminimize_window(wid, Some(dock_rect));
    assert!(!f.niri().minimized_windows.contains_key(&wid));
    assert!(!f.niri().layout.focus().unwrap().is_minimized());
}

#[test]
fn phase2_hybrid_workspace_layout_scratchpads_dwt_and_gaming_mode() {
    let mut state = CompositorState::rescue_defaults();
    state.workspaces.push(sauce_compositor_ipc::WorkspaceConfig {
        name: String::from("vault"),
        hidden: true,
        layout_mode: sauce_compositor_ipc::WorkspaceLayoutMode::SplitTree,
    });
    state.scratchpads.push(sauce_compositor_ipc::ScratchpadConfig {
        name: String::from("term"),
        edge: sauce_compositor_ipc::ScratchpadEdge::Top,
        width_proportion: 0.7,
        height_proportion: 0.5,
        command: None,
    });
    state.overview.carousel_mode = true;
    state.overview.zoom = 0.6;

    let config = Config::from_compositor_state(&state).unwrap();
    assert!(config.overview.carousel_mode);
    assert_eq!(config.overview.zoom, 0.6);

    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state.clone();
    f.niri().scratchpads.sync_configs(&state.scratchpads);

    // Hybrid workspace layout mode switching & cycling.
    f.niri_state()
        .set_workspace_layout(sauce_compositor_ipc::WorkspaceLayoutMode::SplitTree, None);
    assert_eq!(
        f.niri().layout.active_workspace().unwrap().layout_mode(),
        sauce_compositor_ipc::WorkspaceLayoutMode::SplitTree
    );
    f.niri_state().cycle_workspace_layout(None);
    assert_eq!(
        f.niri().layout.active_workspace().unwrap().layout_mode(),
        sauce_compositor_ipc::WorkspaceLayoutMode::Floating
    );
    f.niri_state().cycle_workspace_layout(None);
    assert_eq!(
        f.niri().layout.active_workspace().unwrap().layout_mode(),
        sauce_compositor_ipc::WorkspaceLayoutMode::ScrollHorizontal
    );

    // Scratchpad toggle & list.
    assert_eq!(f.niri_state().list_scratchpads().len(), 1);
    assert!(!f.niri_state().list_scratchpads()[0].visible);
    f.niri_state().toggle_scratchpad(String::from("term"));
    assert!(f.niri_state().list_scratchpads()[0].visible);
    f.niri_state().toggle_scratchpad(String::from("term"));
    assert!(!f.niri_state().list_scratchpads()[0].visible);

    // Runtime DWT toggle.
    f.niri_state().set_dwt(true);
    assert_eq!(f.niri().dwt_override, Some(true));
    f.niri_state().toggle_dwt();
    assert_eq!(f.niri().dwt_override, Some(false));

    // Gaming Mode manual override & auto reset.
    f.niri_state().set_gaming_mode(Some(true));
    assert!(f.niri().gaming_mode.active);
    f.niri_state().set_gaming_mode(Some(false));
    assert!(!f.niri().gaming_mode.active);
    f.niri_state().set_gaming_mode(None);
    assert!(!f.niri().gaming_mode.active);
}

#[test]
fn phase3_shader_pipeline_ephemeral_preview_revert_and_luminance_probes() {
    use std::collections::BTreeMap;
    use sauce_compositor_ipc::{Rect, ShaderPatch, ShaderProgramSpec, ShaderSlot, UniformValue};

    let (state, config) = Config::rescue_defaults();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1920, 1080));
    f.niri().committed_state = state;

    let valid_src = "void main() { gl_FragColor = vec4(1.0); }".to_owned();
    let mut uniforms = BTreeMap::new();
    uniforms.insert("u_refraction".into(), UniformValue::Float(0.01));

    // Set committed shader on Backdrop slot.
    f.niri_state()
        .set_shader_slot(
            ShaderSlot::Backdrop,
            ShaderProgramSpec {
                source: Some(valid_src.clone()),
                path: None,
                enabled: true,
                uniforms,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(f.niri().shader_pipeline.get(ShaderSlot::Backdrop).unwrap().revision, 1);

    // Invalid GLSL must fail and preserve revision 1.
    let bad = f.niri_state().set_shader_slot(
        ShaderSlot::Backdrop,
        ShaderProgramSpec {
            source: Some("void main() { broken".into()),
            ..Default::default()
        },
    );
    assert!(bad.is_err());
    assert_eq!(f.niri().shader_pipeline.get(ShaderSlot::Backdrop).unwrap().revision, 1);

    // Ephemeral patch updates PostProcess slot, then revert clears it cleanly.
    let mut patch_slots = BTreeMap::new();
    patch_slots.insert(
        ShaderSlot::PostProcess,
        Some(ShaderProgramSpec {
            source: Some(valid_src),
            path: None,
            enabled: true,
            uniforms: BTreeMap::new(),
            ..Default::default()
        }),
    );
    f.niri_state()
        .apply_state_patch(StatePatch {
            ephemeral: true,
            shaders: Some(ShaderPatch {
                slots: Some(patch_slots),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(f.niri().shader_pipeline.get(ShaderSlot::PostProcess).is_some());

    f.niri_state().revert_ephemeral_state().unwrap();
    assert!(f.niri().shader_pipeline.get(ShaderSlot::PostProcess).is_none());
    assert!(f.niri().shader_pipeline.get(ShaderSlot::Backdrop).is_some());

    // Luminance probe register, sample, unregister.
    f.niri_state()
        .register_luminance_probe(
            "pill".into(),
            Rect {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 36.0,
            },
        )
        .unwrap();
    f.niri_state().record_luminance_sample("pill", 0.72);
    assert!(f.niri().luminance_probes.get("pill").unwrap().is_light);
    f.niri_state().unregister_luminance_probe("pill").unwrap();
    assert!(f.niri().luminance_probes.is_empty());

    // Clear Backdrop shader.
    f.niri_state().clear_shader_slot(ShaderSlot::Backdrop);
    assert!(f.niri().shader_pipeline.get(ShaderSlot::Backdrop).is_none());
}
