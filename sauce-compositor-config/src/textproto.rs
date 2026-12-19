//! Textproto encoding of the compositor config.
//!
//! The schema is `sauce-compositor-ipc/schema/config.proto` (generated from the Rust types by
//! `schema/gen_proto.py`). `serde-map.json` next to it records how proto names map back to serde
//! names. Parsing goes through `prost-reflect`, which rejects unknown or mistyped fields. Writing
//! uses our own formatter so map entries come out in a stable (sorted) order.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor, ReflectMessage, Value,
};
use sauce_compositor_ipc::CompositorState;
use serde::Deserialize;
use serde_json::{Map, Number, Value as Json};

use crate::ConfigError;

const DESCRIPTORS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/config.desc"));
const SERDE_MAP: &str = include_str!("../../sauce-compositor-ipc/schema/config.serde-map.json");
const PACKAGE: &str = "sauce.compositor.config";
const ROOT: &str = "CompositorState";

#[derive(Deserialize)]
struct SerdeMap {
    messages: BTreeMap<String, BTreeMap<String, String>>,
    oneofs: BTreeMap<String, BTreeMap<String, OneofMember>>,
    enums: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    wrapped: BTreeMap<String, WrappedList>,
    #[serde(default)]
    nullable_map: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct OneofMember {
    variant: String,
    source: String,
    wrap: Option<String>,
    #[serde(default)]
    unit: bool,
}

#[derive(Deserialize)]
struct WrappedList {
    field: String,
}

struct Schema {
    pool: DescriptorPool,
    map: SerdeMap,
}

fn schema() -> Result<&'static Schema, ConfigError> {
    static SCHEMA: OnceLock<Result<Schema, String>> = OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            let pool = DescriptorPool::decode(DESCRIPTORS).map_err(|e| e.to_string())?;
            let map = serde_json::from_str(SERDE_MAP).map_err(|e| e.to_string())?;
            Ok(Schema { pool, map })
        })
        .as_ref()
        .map_err(|e| ConfigError(format!("config schema failed to load: {e}")))
}

fn message_desc(pool: &DescriptorPool, name: &str) -> Result<MessageDescriptor, ConfigError> {
    pool.get_message_by_name(&format!("{PACKAGE}.{name}"))
        .ok_or_else(|| ConfigError(format!("schema has no message {name}")))
}

fn field(md: &MessageDescriptor, name: &str) -> Result<FieldDescriptor, ConfigError> {
    md.get_field_by_name(name)
        .ok_or_else(|| ConfigError(format!("schema: {} has no field {name}", md.name())))
}

/// Parses a textproto config into a [`CompositorState`].
pub fn parse_state(text: &str) -> Result<CompositorState, ConfigError> {
    let json = parse_partial(text)?;
    serde_json::from_value(json).map_err(|e| ConfigError(format!("config does not match the types: {e}")))
}

/// Parses a textproto file that may hold only some of the config fields. Returns the fields that
/// are present, keyed by their serde names.
pub fn parse_partial(text: &str) -> Result<Json, ConfigError> {
    let s = schema()?;
    let root = message_desc(&s.pool, ROOT)?;
    let msg = DynamicMessage::parse_text_format(root, text)
        .map_err(|e| ConfigError(format!("invalid config textproto: {e}")))?;
    msg_to_json(&msg, ROOT, s)
}

/// Formats a [`CompositorState`] as textproto. Same input always gives the same output.
pub fn format_state(state: &CompositorState) -> Result<String, ConfigError> {
    let json = serde_json::to_value(state).map_err(|e| ConfigError(format!("failed to encode state: {e}")))?;
    format_partial(&json)
}

/// Formats the given fields (serde names, as in [`parse_partial`]) as textproto.
pub fn format_partial(fields: &Json) -> Result<String, ConfigError> {
    let s = schema()?;
    let msg = json_to_msg(fields, ROOT, s)?;
    let mut out = String::new();
    for chunk in fields_text(&msg, false) {
        out.push_str(&chunk);
        out.push('\n');
    }
    Ok(out)
}

// ---------- proto message -> serde JSON ----------

fn msg_to_json(msg: &DynamicMessage, name: &str, s: &Schema) -> Result<Json, ConfigError> {
    if s.map.oneofs.contains_key(name) {
        return oneof_to_json(msg, name, s);
    }
    let mut out = Map::new();
    let Some(fields) = s.map.messages.get(name) else {
        return Err(ConfigError(format!("schema has no serde mapping for {name}")));
    };
    for (pname, serde_key) in fields {
        let fd = field(&msg.descriptor(), pname)?;
        if !msg.has_field(&fd) {
            continue;
        }
        let value = msg.get_field(&fd);
        let json = field_to_json(&value, &fd, name, pname, s)?;
        if let Some(json) = json {
            out.insert(serde_key.clone(), json);
        }
    }
    Ok(Json::Object(out))
}

fn field_to_json(
    value: &Cow<'_, Value>,
    fd: &FieldDescriptor,
    owner: &str,
    pname: &str,
    s: &Schema,
) -> Result<Option<Json>, ConfigError> {
    match value.as_ref() {
        Value::List(items) => {
            if items.is_empty() {
                return Ok(None);
            }
            let wrapped = s.map.wrapped.get(&format!("{owner}.{pname}"));
            let mut arr = Vec::with_capacity(items.len());
            for item in items {
                match (wrapped, item) {
                    (Some(w), Value::Message(inner)) => {
                        let lfd = field(&inner.descriptor(), &w.field)?;
                        let list = inner.get_field(&lfd);
                        arr.push(match list.as_ref() {
                            Value::List(vals) => Json::Array(
                                vals.iter().map(|v| value_to_json(v, &lfd.kind(), s)).collect::<Result<_, _>>()?,
                            ),
                            _ => Json::Array(vec![]),
                        });
                    }
                    _ => arr.push(value_to_json(item, &fd.kind(), s)?),
                }
            }
            Ok(Some(Json::Array(arr)))
        }
        Value::Map(entries) => {
            if entries.is_empty() {
                return Ok(None);
            }
            let nullable = s.map.nullable_map.contains_key(&format!("{owner}.{pname}"));
            let mut out = Map::new();
            let mut keys: Vec<&MapKey> = entries.keys().collect();
            keys.sort_by_key(|k| map_key_string(k));
            for k in keys {
                let v = &entries[k];
                let json = if nullable {
                    match v {
                        Value::Message(inner) => {
                            let vfd = field(&inner.descriptor(), "value")?;
                            if inner.has_field(&vfd) {
                                value_to_json(inner.get_field(&vfd).as_ref(), &vfd.kind(), s)?
                            } else {
                                Json::Null
                            }
                        }
                        _ => Json::Null,
                    }
                } else {
                    value_to_json(v, &map_value_kind(fd), s)?
                };
                out.insert(map_key_string(k), json);
            }
            Ok(Some(Json::Object(out)))
        }
        other => Ok(Some(value_to_json(other, &fd.kind(), s)?)),
    }
}

fn map_key_string(k: &MapKey) -> String {
    match k {
        MapKey::String(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

fn map_value_kind(fd: &FieldDescriptor) -> Kind {
    match fd.kind() {
        Kind::Message(entry) => entry.get_field_by_name("value").map(|f| f.kind()).unwrap_or(Kind::String),
        other => other,
    }
}

fn value_to_json(v: &Value, kind: &Kind, s: &Schema) -> Result<Json, ConfigError> {
    Ok(match (v, kind) {
        (Value::Message(m), Kind::Message(md)) => msg_to_json(m, md.name(), s)?,
        (Value::EnumNumber(n), Kind::Enum(ed)) => {
            let pname = ed
                .get_value(*n)
                .ok_or_else(|| ConfigError(format!("unknown {} value {n}", ed.name())))?
                .name()
                .to_owned();
            let serde = s
                .map
                .enums
                .get(ed.name())
                .and_then(|m| m.get(&pname))
                .ok_or_else(|| ConfigError(format!("no serde name for {pname}")))?;
            Json::String(serde.clone())
        }
        (Value::String(x), _) => Json::String(x.clone()),
        (Value::Bool(x), _) => Json::Bool(*x),
        (Value::I32(x), _) => Json::from(*x),
        (Value::I64(x), _) => Json::from(*x),
        (Value::U32(x), _) => Json::from(*x),
        (Value::U64(x), _) => Json::from(*x),
        (Value::F32(x), _) => float_json(f64::from(*x)),
        (Value::F64(x), _) => float_json(*x),
        (other, _) => return Err(ConfigError(format!("unsupported value in config: {other:?}"))),
    })
}

fn float_json(x: f64) -> Json {
    Number::from_f64(x).map(Json::Number).unwrap_or(Json::Null)
}

fn oneof_to_json(msg: &DynamicMessage, name: &str, s: &Schema) -> Result<Json, ConfigError> {
    let members = &s.map.oneofs[name];
    let md = msg.descriptor();
    for (member, info) in members {
        let fd = field(&md, member)?;
        if !msg.has_field(&fd) {
            continue;
        }
        if info.unit {
            return Ok(Json::String(info.variant.clone()));
        }
        let value = msg.get_field(&fd);
        let payload = match (&info.wrap, value.as_ref()) {
            (Some(wrap), Value::Message(inner)) => {
                let lfd = field(&inner.descriptor(), wrap)?;
                let list = inner.get_field(&lfd);
                match list.as_ref() {
                    Value::List(vals) => Json::Array(
                        vals.iter().map(|v| value_to_json(v, &lfd.kind(), s)).collect::<Result<_, _>>()?,
                    ),
                    other => value_to_json(other, &lfd.kind(), s)?,
                }
            }
            (_, other) => value_to_json(other, &fd.kind(), s)?,
        };
        if name == "BindAction" && info.source == "action" {
            return Ok(serde_json::json!({ "Action": { info.variant.clone(): payload } }));
        }
        return Ok(serde_json::json!({ info.variant.clone(): payload }));
    }
    Err(ConfigError(format!("{name} has no variant set")))
}

// ---------- serde JSON -> proto message ----------

fn json_to_msg(json: &Json, name: &str, s: &Schema) -> Result<DynamicMessage, ConfigError> {
    let md = message_desc(&s.pool, name)?;
    if s.map.oneofs.contains_key(name) {
        return json_to_oneof(json, name, &md, s);
    }
    let mut msg = DynamicMessage::new(md.clone());
    let Some(fields) = s.map.messages.get(name) else {
        return Err(ConfigError(format!("schema has no serde mapping for {name}")));
    };
    let obj = json.as_object().ok_or_else(|| ConfigError(format!("expected an object for {name}")))?;
    if let Some(unknown) = obj.keys().find(|k| !fields.values().any(|serde_key| serde_key == *k)) {
        return Err(ConfigError(format!(
            "{name}.{unknown} is not in the config schema; regenerate sauce-compositor-ipc/schema"
        )));
    }
    for (pname, serde_key) in fields {
        let Some(v) = obj.get(serde_key).filter(|v| !v.is_null()) else {
            continue;
        };
        let fd = field(&md, pname)?;
        let value = json_field_to_value(v, &fd, name, pname, s)?;
        msg.set_field(&fd, value);
    }
    Ok(msg)
}

fn json_field_to_value(v: &Json, fd: &FieldDescriptor, owner: &str, pname: &str, s: &Schema) -> Result<Value, ConfigError> {
    if fd.is_map() {
        let nullable = s.map.nullable_map.get(&format!("{owner}.{pname}")).cloned();
        let entry = match fd.kind() {
            Kind::Message(e) => e,
            _ => return Err(ConfigError(format!("{owner}.{pname} is not a map"))),
        };
        let value_fd = field(&entry, "value")?;
        let obj = v.as_object().ok_or_else(|| ConfigError(format!("{owner}.{pname} must be an object")))?;
        let mut map = HashMap::new();
        for (k, x) in obj {
            let value = match &nullable {
                Some(wrapper) => {
                    let wdesc = message_desc(&s.pool, wrapper)?;
                    let mut w = DynamicMessage::new(wdesc.clone());
                    if !x.is_null() {
                        let wfd = field(&wdesc, "value")?;
                        w.set_field(&wfd, json_to_value(x, &wfd.kind(), s)?);
                    }
                    Value::Message(w)
                }
                None => json_to_value(x, &value_fd.kind(), s)?,
            };
            map.insert(MapKey::String(k.clone()), value);
        }
        return Ok(Value::Map(map));
    }
    if fd.is_list() {
        let arr = v.as_array().ok_or_else(|| ConfigError(format!("{owner}.{pname} must be an array")))?;
        let wrapped = s.map.wrapped.get(&format!("{owner}.{pname}")).map(|w| w.field.clone());
        let mut items = Vec::with_capacity(arr.len());
        for item in arr {
            match wrapped {
                Some(ref inner_field) => {
                    let Kind::Message(wdesc) = fd.kind() else {
                        return Err(ConfigError(format!("{owner}.{pname} is not wrapped")));
                    };
                    let mut w = DynamicMessage::new(wdesc.clone());
                    let inner = item.as_array().ok_or_else(|| ConfigError(format!("{owner}.{pname} items must be arrays")))?;
                    let list_fd = field(&wdesc, inner_field)?;
                    let vals = inner
                        .iter()
                        .map(|x| json_to_value(x, &list_fd.kind(), s))
                        .collect::<Result<Vec<_>, _>>()?;
                    w.set_field(&list_fd, Value::List(vals));
                    items.push(Value::Message(w));
                }
                None => items.push(json_to_value(item, &fd.kind(), s)?),
            }
        }
        return Ok(Value::List(items));
    }
    json_to_value(v, &fd.kind(), s)
}

fn json_to_value(v: &Json, kind: &Kind, s: &Schema) -> Result<Value, ConfigError> {
    let bad = || ConfigError(format!("value {v} does not fit {kind:?}"));
    Ok(match kind {
        Kind::Message(md) => Value::Message(json_to_msg(v, md.name(), s)?),
        Kind::Enum(ed) => {
            let serde = v.as_str().ok_or_else(bad)?;
            let pname = s
                .map
                .enums
                .get(ed.name())
                .and_then(|m| m.iter().find(|(_, sv)| sv.as_str() == serde).map(|(pv, _)| pv.clone()))
                .ok_or_else(|| ConfigError(format!("{serde} is not a {} value", ed.name())))?;
            let number = ed.get_value_by_name(&pname).ok_or_else(bad)?.number();
            Value::EnumNumber(number)
        }
        Kind::String => Value::String(v.as_str().ok_or_else(bad)?.to_owned()),
        Kind::Bool => Value::Bool(v.as_bool().ok_or_else(bad)?),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Value::I32(v.as_i64().ok_or_else(bad)? as i32),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Value::I64(v.as_i64().ok_or_else(bad)?),
        Kind::Uint32 | Kind::Fixed32 => Value::U32(v.as_u64().ok_or_else(bad)? as u32),
        Kind::Uint64 | Kind::Fixed64 => Value::U64(v.as_u64().ok_or_else(bad)?),
        Kind::Float => Value::F32(v.as_f64().ok_or_else(bad)? as f32),
        Kind::Double => Value::F64(v.as_f64().ok_or_else(bad)?),
        Kind::Bytes => return Err(bad()),
    })
}

fn json_to_oneof(json: &Json, name: &str, md: &MessageDescriptor, s: &Schema) -> Result<DynamicMessage, ConfigError> {
    let members = &s.map.oneofs[name];
    let mut msg = DynamicMessage::new(md.clone());
    if let Some(unit) = json.as_str() {
        let (member, _) = members
            .iter()
            .find(|(_, i)| i.unit && i.variant == unit)
            .ok_or_else(|| ConfigError(format!("{unit} is not a {name} variant")))?;
        let fd = field(md, member)?;
        msg.set_field(&fd, Value::Message(DynamicMessage::new(message_of(&fd)?)));
        return Ok(msg);
    }
    let obj = json.as_object().filter(|o| o.len() == 1).ok_or_else(|| ConfigError(format!("{name} must have one variant")))?;
    let (key, payload) = obj.iter().next().unwrap();
    let (member, info, payload) = if name == "BindAction" && key == "Action" {
        let inner = payload.as_object().filter(|o| o.len() == 1).ok_or_else(|| ConfigError("bad Action".into()))?;
        let (ikey, ipayload) = inner.iter().next().unwrap();
        let (m, i) = members
            .iter()
            .find(|(_, i)| i.source == "action" && &i.variant == ikey)
            .ok_or_else(|| ConfigError(format!("unknown Action variant {ikey}")))?;
        (m, i, ipayload)
    } else {
        let (m, i) = members
            .iter()
            .find(|(_, i)| i.source == "self" && &i.variant == key)
            .ok_or_else(|| ConfigError(format!("unknown {name} variant {key}")))?;
        (m, i, payload)
    };
    let fd = field(md, member)?;
    let value = match &info.wrap {
        Some(wrap) => {
            let Kind::Message(wdesc) = fd.kind() else {
                return Err(ConfigError(format!("{member} must be a message")));
            };
            let mut w = DynamicMessage::new(wdesc.clone());
            let list_fd = field(&wdesc, wrap)?;
            let arr = payload.as_array().ok_or_else(|| ConfigError(format!("{member} payload must be an array")))?;
            let vals = arr
                .iter()
                .map(|x| json_to_value(x, &list_fd.kind(), s))
                .collect::<Result<Vec<_>, _>>()?;
            w.set_field(&list_fd, Value::List(vals));
            Value::Message(w)
        }
        None => json_to_value(payload, &fd.kind(), s)?,
    };
    msg.set_field(&fd, value);
    Ok(msg)
}

fn message_of(fd: &FieldDescriptor) -> Result<MessageDescriptor, ConfigError> {
    match fd.kind() {
        Kind::Message(md) => Ok(md),
        _ => Err(ConfigError(format!("{} is not a message", fd.name()))),
    }
}

// ---------- text writer ----------

/// One textproto chunk per field. Repeated entries and map entries are written inline (one per
/// line at the top level); everything nested is multi-line, indented by two spaces.
fn fields_text(msg: &DynamicMessage, inline: bool) -> Vec<String> {
    let mut out = Vec::new();
    for fd in msg.descriptor().fields() {
        if !msg.has_field(&fd) {
            continue;
        }
        let value = msg.get_field(&fd);
        let name = fd.name().to_owned();
        match value.as_ref() {
            Value::List(items) => {
                for item in items {
                    out.push(value_text(&name, item, &fd.kind(), true));
                }
            }
            Value::Map(entries) => {
                let mut keys: Vec<&MapKey> = entries.keys().collect();
                keys.sort_by_key(|k| map_key_string(k));
                for k in keys {
                    let entry = &entries[k];
                    let key = escape(&map_key_string(k));
                    let value_text = match entry {
                        Value::Message(w) => inline_or_block("value", &fields_text(w, true), true),
                        other => inline_or_block("value", &[format!("value: {}", scalar_text(other, &map_value_kind(&fd)))], true),
                    };
                    out.push(format!("{name} {{ key: {key} {value_text} }}"));
                }
            }
            other => out.push(value_text(&name, other, &fd.kind(), inline)),
        }
    }
    out
}

fn value_text(name: &str, value: &Value, kind: &Kind, inline: bool) -> String {
    match value {
        Value::Message(m) => {
            let body = fields_text(m, inline);
            if inline {
                if body.is_empty() {
                    format!("{name} {{}}")
                } else {
                    format!("{name} {{ {} }}", body.join(" "))
                }
            } else if body.is_empty() {
                format!("{name} {{}}")
            } else {
                format!("{name} {{\n{}\n}}", indent(&body.join("\n")))
            }
        }
        scalar => format!("{name}: {}", scalar_text(scalar, kind)),
    }
}

fn inline_or_block(name: &str, body: &[String], inline: bool) -> String {
    if inline {
        if body.is_empty() {
            format!("{name} {{}}")
        } else {
            format!("{name} {{ {} }}", body.join(" "))
        }
    } else {
        format!("{name} {{\n{}\n}}", indent(&body.join("\n")))
    }
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

fn scalar_text(v: &Value, kind: &Kind) -> String {
    match v {
        Value::String(s) => escape(s),
        Value::Bool(b) => b.to_string(),
        Value::I32(x) => x.to_string(),
        Value::I64(x) => x.to_string(),
        Value::U32(x) => x.to_string(),
        Value::U64(x) => x.to_string(),
        Value::F32(x) => float_text(&x.to_string(), x.is_nan(), x.is_infinite(), *x > 0.0),
        Value::F64(x) => float_text(&x.to_string(), x.is_nan(), x.is_infinite(), *x > 0.0),
        Value::EnumNumber(n) => match kind {
            Kind::Enum(ed) => ed.get_value(*n).map(|v| v.name().to_owned()).unwrap_or_else(|| n.to_string()),
            _ => n.to_string(),
        },
        other => format!("{other:?}"),
    }
}

fn float_text(shortest: &str, nan: bool, inf: bool, positive: bool) -> String {
    if nan {
        "nan".into()
    } else if inf {
        if positive { "inf".into() } else { "-inf".into() }
    } else if shortest.contains('.') || shortest.contains('e') {
        shortest.to_owned()
    } else {
        format!("{shortest}.0")
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescue_defaults_roundtrip() {
        let state = CompositorState::rescue_defaults();
        let text = format_state(&state).unwrap();
        assert_eq!(parse_state(&text).unwrap(), state);
    }

    #[test]
    fn parses_keybind_syntax() {
        let text = r#"
keybind { key: "Mod+Space" action { emit: "launcher:toggle" } }
keybind { key: "Mod+H" action { move_column_left {} } repeat: false }
keybind { key: "Mod+1" action { focus_workspace { reference { index: 1 } } } }
keybind { key: "Mod+Tab" action { spawn { argv: "sauce" argv: "next" } } }
"#;
        let state = parse_state(text).unwrap();
        assert_eq!(state.keybinds.len(), 4);
        assert_eq!(state.keybinds[0].key, "Mod+Space");
        assert!(state.keybinds[0].repeat);
        assert!(!state.keybinds[1].repeat);
        assert!(matches!(state.keybinds[1].action, sauce_compositor_ipc::BindAction::Action(_)));
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = parse_state("gaps_typo: 12\n").unwrap_err();
        assert!(err.to_string().contains("gaps_typo"), "{err}");
    }

    #[test]
    fn write_rejects_fields_missing_from_schema() {
        let s = schema().unwrap();
        let json = serde_json::json!({ "keybinds": [], "gestures": { "bindings": [] } });
        let err = json_to_msg(&json, ROOT, s).unwrap_err();
        assert!(err.to_string().contains("gestures"), "{err}");
    }

    #[test]
    fn output_is_deterministic() {
        let state = CompositorState::rescue_defaults();
        assert_eq!(format_state(&state).unwrap(), format_state(&state).unwrap());
    }

    /// Set `SAUCE_TEST_STATE_JSON=/path/to/state.json` to round-trip a real config.
    #[test]
    fn real_state_roundtrip() {
        let Some(path) = std::env::var_os("SAUCE_TEST_STATE_JSON") else {
            return;
        };
        let json = std::fs::read_to_string(path).unwrap();
        let (state, _) = crate::Config::from_json_str(&json).unwrap();
        let text = format_state(&state).unwrap();
        if let Some(out) = std::env::var_os("SAUCE_TEST_TEXT_OUT") {
            std::fs::write(out, &text).unwrap();
        }
        assert_eq!(parse_state(&text).unwrap(), state);
    }
}
