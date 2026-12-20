//! Exports the JSON Schema of the compositor config to `schema/config.schemars.json`.
//!
//! Run: `SAUCE_CONFIG_SCHEMA_OUT=schema/config.schemars.json cargo test -p sauce-compositor-ipc \
//!       --features json-schema --test schema_export`

#![cfg(feature = "json-schema")]

#[test]
fn export_config_schema() {
    let Some(out) = std::env::var_os("SAUCE_CONFIG_SCHEMA_OUT") else {
        return;
    };
    let schema = schemars::schema_for!(sauce_compositor_ipc::CompositorState);
    std::fs::write(out, serde_json::to_string_pretty(&schema).unwrap()).unwrap();
}
