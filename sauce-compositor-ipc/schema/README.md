# Keybind schema (textproto)

Generated, reviewable schema for the `keybind` config format. Not wired into the compositor yet.

- `keybinds.schemars.json` — JSON Schema exported from the Rust types (`schemars`, feature `json-schema`).
- `gen_proto.py` — turns that schema into `keybinds.proto` and `keybinds.serde-map.json`.
- `keybinds.serde-map.json` — how each proto name maps back to the serde name (`Action` flattened into `BindAction`, `spawn` wrapped as `argv`, unit variants).
- `roundtrip_keybinds.py` — serde JSON → proto → textproto → proto → serde JSON, compared with the original.

Regenerate and check:

```sh
cd sauce-compositor-ipc
SAUCE_SCHEMA_OUT=schema/keybinds.schemars.json cargo test --features json-schema --test schema_export
python3 schema/gen_proto.py schema/keybinds.schemars.json schema
python3 -m grpc_tools.protoc -I schema --descriptor_set_out=schema/keybinds.desc --include_imports schema/keybinds.proto
python3 schema/roundtrip_keybinds.py /path/to/state.json   # needs protobuf + grpcio-tools
```

Format notes:
- Every field is `optional` so absence means "serde default". `Option::None` is absent.
- `Action` variants are reachable directly under `action { ... }`, e.g. `action { move_column_left {} }`.
- `Action::Spawn` / `Action::SpawnSh` collide with `BindAction`, so they are `action_spawn` / `action_spawn_sh`.
- Compact output: one `keybind { ... }` per line (`text_format.MessageToString(as_one_line=True)`).
