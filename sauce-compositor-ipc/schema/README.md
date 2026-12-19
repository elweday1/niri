# Config schema (textproto)

Generated schema for the compositor config (`CompositorState`), ready for a textproto
on-disk format. Not wired into the compositor yet.

Files:

- `config.schemars.json` — JSON Schema exported from the Rust types (`schemars`, feature `json-schema`).
- `gen_proto.py` — turns that schema into `config.proto` and `config.serde-map.json`.
- `config.proto` — the proto3 schema. Generated, do not edit.
- `config.serde-map.json` — how each proto name maps back to the serde name.
- `roundtrip_config.py` — serde JSON → proto → textproto → proto → serde JSON, compared with the original.

Regenerate and check (from `sauce-compositor-ipc/`):

```sh
SAUCE_CONFIG_SCHEMA_OUT=schema/config.schemars.json cargo test --features json-schema --test schema_export
python3 schema/gen_proto.py schema/config.schemars.json schema
python3 -m grpc_tools.protoc -I schema --descriptor_set_out=schema/config.desc --include_imports schema/config.proto
python3 schema/roundtrip_config.py /path/to/state.json   # needs protobuf and grpcio-tools
```

Format rules:

- Every field is `optional`. Absent means "serde default". `Option::None` is absent.
- Repeated fields use singular names: `keybind { }`, `window_rule { }`, `layer_rule { }`.
- Enum values are prefixed with the enum name: `SCRATCHPAD_EDGE_TOP`.
- `Action` is flattened into `BindAction`: `action { move_column_left {} }`.
- `Action::Spawn` / `Action::SpawnSh` collide with `BindAction`, so they are `action_spawn` / `action_spawn_sh`.
- `spawn { argv: ... }` wraps the argv list; `Vec<Vec<String>>` uses a wrapper with `argv`.
- Tuple variants with an array payload (`UniformValue::Vec2`) use a `values` wrapper.
- `BTreeMap<_, Option<_>>` values use a `value` wrapper, so `None` survives.
- Empty repeated fields and empty maps are absent. Rust must use `#[serde(default)]` for them.

Known limits of this schema:

- It reflects the **committed** Rust code. Fields in uncommitted work (for example `gestures`) are not in it, and `state.json` keys the committed code does not know are dropped silently. The round trip reports them.
- Map entries are sorted by key in the textproto output.
- Floats are compared at 6 significant digits, since protobuf `float` is 32-bit.
