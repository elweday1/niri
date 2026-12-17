//! Unit & integration tests for JSON-RPC state management, atomic StatePatch validation,
//! ephemeral preview/revert, atomic save/load roundtrip, rescue defaults, and BindAction::Emit.

use sauce_compositor_config::{load_state_file, Action, BoundAction, Config};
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
    assert!(state.binds.iter().any(|b| b.key == "Super+Return"));
    assert!(state.binds.iter().any(|b| b.key == "Super+Shift+E"));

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
    assert!(state_path.exists());

    let (loaded_state, loaded_cfg) = load_state_file(&state_path).unwrap();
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
        .binds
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
