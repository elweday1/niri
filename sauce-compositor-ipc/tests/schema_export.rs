//! Exports the JSON Schema of the keybind types for `schema/gen_proto.py`.
//!
//! Run: `SAUCE_SCHEMA_OUT=schema/keybinds.schemars.json cargo test -p sauce-compositor-ipc \
//!       --features json-schema --test schema_export`

#![cfg(feature = "json-schema")]

#[test]
fn export_keybind_schema() {
    let Some(out) = std::env::var_os("SAUCE_SCHEMA_OUT") else {
        return;
    };
    let schema = schemars::schema_for!(sauce_compositor_ipc::BindSpec);
    std::fs::write(out, serde_json::to_string_pretty(&schema).unwrap()).unwrap();
}

#[test]
fn export_config_schema() {
    let Some(out) = std::env::var_os("SAUCE_CONFIG_SCHEMA_OUT") else {
        return;
    };
    let schema = schemars::schema_for!(sauce_compositor_ipc::CompositorState);
    std::fs::write(out, serde_json::to_string_pretty(&schema).unwrap()).unwrap();
}
