//! Multi-file JSON layout for the compositor config.
//!
//! The config is a set of JSON files in one directory next to `state.json`, grouped by topic.
//! Each file is a partial `CompositorState`. Missing files mean defaults. Only files whose
//! content changed are rewritten, and every write is atomic (temp file + rename).

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use sauce_compositor_ipc::CompositorState;
use serde_json::{Map, Value as Json};

use crate::{Config, ConfigError};

/// One file of the split layout and the serde keys it holds.
pub struct Part {
    pub file: &'static str,
    pub keys: &'static [&'static str],
}

pub const PARTS: &[Part] = &[
    Part { file: "keybinds.json", keys: &["keybinds"] },
    Part { file: "rules.json", keys: &["window_rules", "layer_rules"] },
    Part { file: "layout.json", keys: &["layout", "input", "overview", "gaming_mode"] },
    Part { file: "appearance.json", keys: &["shaders", "animations"] },
    Part { file: "outputs.json", keys: &["outputs"] },
    Part { file: "session.json", keys: &["workspaces", "scratchpads", "environment"] },
];

/// Keys of the legacy `state.json` that are still understood on load.
const LEGACY_ALIASES: &[&str] = &["binds"];

/// Keys that were removed from the config. They are dropped when migrating, not refused.
const RETIRED_KEYS: &[&str] = &["spawn_at_startup"];

/// Top-level keys that moved into another section. Migration moves the value.
const MOVED_KEYS: &[&str] = &["prefer_no_csd", "glass"];

fn root_of(json_path: &Path) -> PathBuf {
    json_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

/// True when any file of the layout exists next to `json_path`.
pub fn has_split(json_path: &Path) -> bool {
    let root = root_of(json_path);
    PARTS.iter().any(|p| root.join(p.file).is_file())
}

/// True when there is anything to load: the split layout, or a legacy `state.json`.
pub fn has_config(json_path: &Path) -> bool {
    has_split(json_path) || json_path.is_file()
}

/// Loads the multi-file layout. Missing files fall back to defaults; a field in the wrong file is
/// an error, so a keybind can't quietly end up in `layout.txtpb`.
pub fn load_split(json_path: &Path) -> Result<CompositorState, ConfigError> {
    let root = root_of(json_path);
    let mut merged = Map::new();
    for part in PARTS {
        let path = root.join(part.file);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(ConfigError(format!("failed to read {}: {e}", path.display()))),
        };
        let Json::Object(fields) = serde_json::from_str::<Json>(&text)
            .map_err(|e| ConfigError(format!("{}: invalid JSON: {e}", path.display())))?
        else {
            return Err(ConfigError(format!("{}: expected an object", path.display())));
        };
        for (key, value) in fields {
            if !part.keys.contains(&key.as_str()) {
                return Err(ConfigError(format!("{}: {key} does not belong in this file", path.display())));
            }
            merged.insert(key, value);
        }
    }
    serde_json::from_value(Json::Object(merged))
        .map_err(|e| ConfigError(format!("split config does not match the types: {e}")))
}

/// Writes `state` to the split layout, rewriting only the files whose content changed.
/// Returns the paths that were written.
pub fn save_split(json_path: &Path, state: &CompositorState) -> Result<Vec<PathBuf>, ConfigError> {
    if json_path.is_file() {
        return Err(ConfigError(format!(
            "refusing to save: {} has not been migrated, and saving now would hide it on the next boot",
            json_path.display()
        )));
    }
    write_split(json_path, state)
}

fn write_split(json_path: &Path, state: &CompositorState) -> Result<Vec<PathBuf>, ConfigError> {
    state.validate().map_err(ConfigError)?;
    let root = root_of(json_path);
    let full = serde_json::to_value(state).map_err(|e| ConfigError(format!("failed to encode state: {e}")))?;
    let Json::Object(all) = full else {
        return Err(ConfigError("state did not encode as an object".into()));
    };

    let covered: HashSet<&str> = PARTS.iter().flat_map(|p| p.keys.iter().copied()).collect();
    if let Some(key) = all.keys().find(|k| !covered.contains(k.as_str())) {
        return Err(ConfigError(format!("{key} has no split file; add it to split::PARTS")));
    }

    let mut written = Vec::new();
    for part in PARTS {
        let fields: Map<String, Json> = part
            .keys
            .iter()
            .filter_map(|k| all.get(*k).map(|v| ((*k).to_owned(), v.clone())))
            .collect();
        let mut fields = Json::Object(fields);
        strip_nulls(&mut fields);
        let text = serde_json::to_string_pretty(&fields)
            .map_err(|e| ConfigError(format!("failed to encode {}: {e}", part.file)))?
            + "\n";
        let path = root.join(part.file);
        if fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        write_atomic(&path, &text)?;
        written.push(path);
    }
    Ok(written)
}

/// One-time migration of a legacy `state.json` into the split layout. The JSON file is kept as
/// `state.json.migrated`. Refuses (without writing anything) when the JSON has keys the committed
/// code does not know, since migrating would drop them. Returns `Ok(false)` when there is nothing
/// to migrate.
pub fn migrate_legacy(json_path: &Path) -> Result<bool, ConfigError> {
    if has_split(json_path) || !json_path.is_file() {
        return Ok(false);
    }
    let text = fs::read_to_string(json_path)
        .map_err(|e| ConfigError(format!("failed to read {}: {e}", json_path.display())))?;
    let raw: Json = serde_json::from_str(&text).map_err(|e| ConfigError(format!("invalid state JSON: {e}")))?;
    let known: HashSet<&str> = PARTS
        .iter()
        .flat_map(|p| p.keys.iter().copied())
        .chain(LEGACY_ALIASES.iter().copied())
        .chain(RETIRED_KEYS.iter().copied())
        .chain(MOVED_KEYS.iter().copied())
        .collect();
    let mut unknown: Vec<&str> = raw
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys())
        .map(String::as_str)
        .filter(|k| !known.contains(k))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(ConfigError(format!(
            "not migrating {}: keys the committed config does not know: {}",
            json_path.display(),
            unknown.join(", ")
        )));
    }
    let mut migrated = raw;
    if let Some(obj) = migrated.as_object_mut() {
        for key in RETIRED_KEYS {
            obj.remove(*key);
        }
        if let Some(value) = obj.remove("prefer_no_csd") {
            let layout = obj.entry("layout").or_insert_with(|| Json::Object(Map::new()));
            if let Some(layout) = layout.as_object_mut() {
                layout.entry("prefer_no_csd").or_insert(value);
            }
        }
        if let Some(glass) = obj.remove("glass") {
            let shaders = obj.entry("shaders").or_insert_with(|| Json::Object(Map::new()));
            if let Some(shaders) = shaders.as_object_mut() {
                let slots = shaders.entry("slots").or_insert_with(|| Json::Object(Map::new()));
                if let Some(slots) = slots.as_object_mut() {
                    slots.entry("Backdrop").or_insert_with(|| backdrop_from_glass(&glass));
                }
            }
        }
    }
    let migrated = serde_json::to_string(&migrated).map_err(|e| ConfigError(format!("failed to encode state: {e}")))?;
    let (state, _) = Config::from_json_str(&migrated)?;
    write_split(json_path, &state)?;
    fs::rename(json_path, json_path.with_extension("json.migrated"))
        .map_err(|e| ConfigError(format!("migrated, but could not rename {}: {e}", json_path.display())))?;
    Ok(true)
}

/// Moves the retired `glass` section into the Backdrop shader slot's uniforms, so the tuning
/// carries over.
fn backdrop_from_glass(glass: &Json) -> Json {
    let field = |key: &str, default: Json| glass.get(key).cloned().unwrap_or(default);
    serde_json::json!({
        "source": null,
        "path": null,
        "pad": 0.0,
        "enabled": field("enabled", Json::Bool(true)),
        "uniforms": {
            "passes": { "Int": field("passes", Json::from(3)) },
            "offset": { "Float": field("offset", Json::from(3.0)) },
            "noise": { "Float": field("noise", Json::from(0.02)) },
            "saturation": { "Float": field("saturation", Json::from(1.5)) }
        }
    })
}

/// Loads whichever layout is present: the split files when any exist, else `state.json`.
pub fn load_config(json_path: &Path) -> Result<(CompositorState, Config), ConfigError> {
    if has_split(json_path) {
        let state = load_split(json_path)?;
        let config = Config::from_compositor_state(&state)?;
        return Ok((state, config));
    }
    crate::load_state_file(json_path)
}

/// Removes `null` values, so unset options are left out of the files. Missing keys load as the
/// same default, so the file means the same thing.
fn strip_nulls(value: &mut Json) {
    match value {
        Json::Object(map) => {
            map.retain(|_, v| !v.is_null());
            map.values_mut().for_each(strip_nulls);
        }
        Json::Array(items) => items.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError(format!("failed to create {}: {e}", parent.display())))?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = fs::File::create(&tmp).map_err(|e| ConfigError(format!("failed to create {}: {e}", tmp.display())))?;
        file.write_all(text.as_bytes())
            .map_err(|e| ConfigError(format!("failed to write {}: {e}", tmp.display())))?;
        file.sync_all().map_err(|e| ConfigError(format!("failed to sync {}: {e}", tmp.display())))?;
    }
    fs::rename(&tmp, path).map_err(|e| ConfigError(format!("failed to rename {} -> {}: {e}", tmp.display(), path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sauce-split-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn every_state_key_is_in_exactly_one_part() {
        let full = serde_json::to_value(CompositorState::rescue_defaults()).unwrap();
        for key in full.as_object().unwrap().keys() {
            let count = PARTS.iter().filter(|p| p.keys.contains(&key.as_str())).count();
            assert_eq!(count, 1, "{key} is in {count} split files");
        }
    }

    #[test]
    fn save_then_load_roundtrips() {
        let dir = tmp_dir("roundtrip");
        let json = dir.join("state.json");
        let state = CompositorState::rescue_defaults();
        save_split(&json, &state).unwrap();
        assert_eq!(load_split(&json).unwrap(), state);
    }

    #[test]
    fn saving_unchanged_state_writes_nothing() {
        let dir = tmp_dir("unchanged");
        let json = dir.join("state.json");
        let state = CompositorState::rescue_defaults();
        save_split(&json, &state).unwrap();
        assert!(save_split(&json, &state).unwrap().is_empty());
    }

    #[test]
    fn keybind_change_rewrites_only_keybinds() {
        let dir = tmp_dir("minimal");
        let json = dir.join("state.json");
        let mut state = CompositorState::rescue_defaults();
        save_split(&json, &state).unwrap();
        state.keybinds.push(sauce_compositor_ipc::BindSpec::new(
            "Mod+Q2",
            sauce_compositor_ipc::BindAction::Emit("x:y".into()),
        ));
        let written = save_split(&json, &state).unwrap();
        assert_eq!(written.len(), 1);
        assert!(written[0].ends_with("keybinds.json"));
    }

    #[test]
    fn field_in_wrong_file_is_rejected() {
        let dir = tmp_dir("misplaced");
        let json = dir.join("state.json");
        fs::write(dir.join("keybinds.json"), r#"{"layout": {}}"#).unwrap();
        let err = load_split(&json).unwrap_err();
        assert!(err.to_string().contains("does not belong"), "{err}");
    }

    #[test]
    fn save_refuses_while_legacy_json_is_unmigrated() {
        let dir = tmp_dir("unmigrated");
        let json = dir.join("state.json");
        fs::write(&json, "{}").unwrap();
        let err = save_split(&json, &CompositorState::rescue_defaults()).unwrap_err();
        assert!(err.to_string().contains("not been migrated"), "{err}");
        assert!(!dir.join("keybinds.json").exists());
    }

    #[test]
    fn glass_moves_into_backdrop_uniforms_and_spawn_is_dropped() {
        let dir = tmp_dir("glass");
        let json = dir.join("state.json");
        fs::write(
            &json,
            r#"{"glass": {"enabled": true, "passes": 2, "offset": 1.65, "noise": 0.02, "saturation": 1.5}, "spawn_at_startup": [["foo"]]}"#,
        )
        .unwrap();
        assert!(migrate_legacy(&json).unwrap());
        let (_, config) = load_config(&json).unwrap();
        assert_eq!(config.blur.passes, 2);
        assert!((config.blur.offset - 1.65).abs() < 1e-6);
        assert!(!config.blur.off);
    }

    #[test]
    fn migration_refuses_unknown_keys_and_writes_nothing() {
        let dir = tmp_dir("refuse");
        let json = dir.join("state.json");
        fs::write(&json, r#"{"gestures": {"bindings": []}}"#).unwrap();
        let err = migrate_legacy(&json).unwrap_err();
        assert!(err.to_string().contains("gestures"), "{err}");
        assert!(!dir.join("keybinds.json").exists());
        assert!(json.is_file());
    }

    /// Set `SAUCE_TEST_STATE_JSON=/path/to/state.json` to migrate a real config in a temp dir.
    #[test]
    fn real_state_migrates_and_loads_identically() {
        let Some(src) = std::env::var_os("SAUCE_TEST_STATE_JSON") else {
            return;
        };
        let dir = tmp_dir("real");
        let json = dir.join("state.json");
        let text = fs::read_to_string(src).unwrap();
        let mut raw: Json = serde_json::from_str(&text).unwrap();
        raw.as_object_mut().unwrap().remove("gestures");
        fs::write(&json, serde_json::to_string(&raw).unwrap()).unwrap();

        assert!(migrate_legacy(&json).unwrap());
        assert!(dir.join("state.json.migrated").is_file());
        assert!(!json.exists());
        let glass_passes = raw["glass"]["passes"].as_u64().unwrap();
        let (mut loaded, loaded_cfg) = load_config(&json).unwrap();
        assert_eq!(u64::from(loaded_cfg.blur.passes), glass_passes);
        // Glass moved into the Backdrop slot during migration; compare everything else.
        loaded.shaders.slots.remove(&sauce_compositor_ipc::ShaderSlot::Backdrop);
        let obj = raw.as_object_mut().unwrap();
        obj.remove("glass");
        obj.remove("spawn_at_startup");
        if let Some(prefer) = obj.remove("prefer_no_csd") {
            obj.entry("layout").or_insert_with(|| Json::Object(Map::new()))
                .as_object_mut().unwrap().insert("prefer_no_csd".into(), prefer);
        }
        let (expected, _) = Config::from_json_str(&serde_json::to_string(&raw).unwrap()).unwrap();
        assert_eq!(loaded, expected);
    }
}

