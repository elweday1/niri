"""Round-trip a full compositor state.json through the generated config schema and textproto.

serde JSON -> proto message -> textproto -> proto message -> serde JSON, compared to the original.
Uses the official protobuf text parser. Driven by config.proto (descriptors) and config.serde-map.json.
"""
import json
import math
import os
import struct
import sys

from google.protobuf import descriptor_pb2, descriptor_pool, message_factory, text_format
from google.protobuf.json_format import MessageToDict, ParseDict

BASE = os.path.dirname(os.path.abspath(__file__))
PKG = 'sauce.compositor.config'
ROOT = 'CompositorState'
MAP = json.load(open(os.path.join(BASE, 'config.serde-map.json')))

fds = descriptor_pb2.FileDescriptorSet()
fds.ParseFromString(open(os.path.join(BASE, 'config.desc'), 'rb').read())
pool = descriptor_pool.DescriptorPool()
for f in fds.file:
    pool.Add(f)

SCALAR_TYPES = ('string', 'bool', 'uint32', 'uint64', 'int32', 'int64', 'float', 'double')


def desc(name):
    return pool.FindMessageTypeByName(f'{PKG}.{name}')


def cls(name):
    return message_factory.GetMessageClass(desc(name))


def is_oneof(name):
    return name in MAP['oneofs']


def enum_to_proto(enum_name, serde_value):
    for pval, sval in MAP['enums'][enum_name].items():
        if sval == serde_value:
            return pval
    raise KeyError(f'{enum_name}: no proto value for {serde_value!r}')


def enum_to_serde(enum_name, pval):
    return MAP['enums'][enum_name][pval]


# ---------- serde -> proto dict ----------
def ser_msg(value, msg_name):
    if is_oneof(msg_name):
        return ser_oneof(value, msg_name)
    out = {}
    for pname, serde_key in MAP['messages'][msg_name].items():
        v = value.get(serde_key)
        if v is None:
            continue
        out[pname] = ser_field(v, desc(msg_name).fields_by_name[pname], msg_name, pname)
    return out


def ser_field(v, fd, owner, pname):
    if fd.message_type is not None and fd.message_type.GetOptions().map_entry:
        vfd = fd.message_type.fields_by_name['value']
        nullable = MAP.get('nullable_map', {}).get(f'{owner}.{pname}')
        out = {}
        for k, x in v.items():
            if nullable:
                out[k] = {} if x is None else {'value': x}
            else:
                out[k] = ser_scalar_or_msg(x, vfd)
        return out
    if fd.is_repeated:
        wrapped = MAP.get('wrapped', {}).get(f'{owner}.{pname}')
        if wrapped:
            return [{wrapped['field']: inner} for inner in v]
        return [ser_scalar_or_msg(x, fd) for x in v]
    return ser_scalar_or_msg(v, fd)


def ser_scalar_or_msg(v, fd):
    if fd.message_type is not None:
        return ser_msg(v, fd.message_type.name)
    if fd.enum_type is not None:
        return enum_to_proto(fd.enum_type.name, v)
    return v


def ser_oneof(value, msg_name):
    members = MAP['oneofs'][msg_name]
    if isinstance(value, str):                       # unit variant of a mixed enum
        for member, info in members.items():
            if info['variant'] == value:
                return {member: {}}
        raise KeyError(f'{msg_name}: unknown unit variant {value!r}')
    (key, payload), = value.items()
    if msg_name == 'BindAction' and key == 'Action':
        (inner_key, inner_payload), = payload.items()
        for member, info in members.items():
            if info['source'] == 'action' and info['variant'] == inner_key:
                return {member: ser_member(inner_payload, info)}
        raise KeyError(f'Action variant {inner_key!r} not mapped')
    for member, info in members.items():
        if info['source'] == 'self' and info['variant'] == key:
            return {member: ser_member(payload, info)}
    raise KeyError(f'{msg_name}: unknown variant {key!r}')


def ser_member(payload, info):
    if info['wrap']:
        return {info['wrap']: payload}
    if info['type'] in SCALAR_TYPES:
        return payload
    return ser_msg(payload, info['type'])


# ---------- proto dict -> serde ----------
def de_msg(d, msg_name):
    if is_oneof(msg_name):
        return de_oneof(d, msg_name)
    out = {}
    for pname, serde_key in MAP['messages'][msg_name].items():
        if pname in d:
            out[serde_key] = de_field(d[pname], desc(msg_name).fields_by_name[pname], msg_name, pname)
    return out


def de_field(v, fd, owner, pname):
    if fd.message_type is not None and fd.message_type.GetOptions().map_entry:
        vfd = fd.message_type.fields_by_name['value']
        nullable = MAP.get('nullable_map', {}).get(f'{owner}.{pname}')
        out = {}
        for k, x in v.items():
            out[k] = (x.get('value') if nullable and 'value' in x else None) if nullable else de_scalar_or_msg(x, vfd)
        return out
    if fd.is_repeated:
        wrapped = MAP.get('wrapped', {}).get(f'{owner}.{pname}')
        if wrapped:
            return [inner.get(wrapped['field'], []) for inner in v]
        return [de_scalar_or_msg(x, fd) for x in v]
    return de_scalar_or_msg(v, fd)


def de_scalar_or_msg(v, fd):
    if fd.message_type is not None:
        return de_msg(v, fd.message_type.name)
    if fd.enum_type is not None:
        return enum_to_serde(fd.enum_type.name, v)
    if fd.type in (fd.TYPE_INT64, fd.TYPE_UINT64):
        return int(v)
    return v


def de_oneof(d, msg_name):
    members = MAP['oneofs'][msg_name]
    (member, payload), = d.items()
    info = members[member]
    if info.get('unit'):
        return info['variant']
    inner = payload[info['wrap']] if info['wrap'] else de_member(payload, info)
    if msg_name == 'BindAction' and info['source'] == 'action':
        return {'Action': {info['variant']: inner}}
    return {info['variant']: inner}


def de_member(payload, info):
    if info['type'] in ('uint64', 'int64'):
        return int(payload)
    if info['type'] in SCALAR_TYPES:
        return payload
    return de_msg(payload, info['type'])


# ---------- comparison ----------
def canon(v):
    """Strip nulls; round floats to 6 significant digits (f32 transport precision)."""
    if isinstance(v, dict):
        out = {k: canon(x) for k, x in v.items() if x is not None}
        return {k: x for k, x in out.items() if x not in ({}, [])}
    if isinstance(v, list):
        return [canon(x) for x in v]
    if isinstance(v, float):
        if v == 0 or not math.isfinite(v):
            return v
        return float(f'{v:.6g}')
    return v


def first_diff(a, b, path='$'):
    if type(a) != type(b):
        return path, a, b
    if isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a or k not in b:
                return f'{path}.{k}', a.get(k, '<missing>'), b.get(k, '<missing>')
            r = first_diff(a[k], b[k], f'{path}.{k}')
            if r:
                return r
        return None
    if isinstance(a, list):
        if len(a) != len(b):
            return f'{path}[len]', len(a), len(b)
        for i, (x, y) in enumerate(zip(a, b)):
            r = first_diff(x, y, f'{path}[{i}]')
            if r:
                return r
        return None
    return None if a == b else (path, a, b)


def load_state(path):
    state = json.load(open(path))
    if 'binds' in state:                       # old key, read through the alias
        state['keybinds'] = state.pop('binds')
    return state


def compact_text(msg):
    """Repeated message entries one per line; everything else pretty-printed."""
    out = []
    for fd, value in msg.ListFields():
        if fd.message_type is not None and fd.message_type.GetOptions().map_entry:
            for k in sorted(value):
                v = value[k]
                inner = text_format.MessageToString(v, as_one_line=True) if hasattr(v, 'DESCRIPTOR') else f'value: {json.dumps(v)}'
                out.append(f'{fd.name} {{ key: {json.dumps(k)} value {{ {inner} }} }}')
        elif fd.is_repeated and fd.message_type is not None:
            for item in value:
                out.append(f'{fd.name} {{ {text_format.MessageToString(item, as_one_line=True)} }}')
        else:
            tmp = type(msg)()
            if fd.is_repeated:
                getattr(tmp, fd.name).extend(value)
            elif fd.message_type is not None:
                getattr(tmp, fd.name).CopyFrom(value)
            else:
                setattr(tmp, fd.name, value)
            out.append(text_format.MessageToString(tmp).rstrip('\n'))
    return '\n'.join(out) + '\n'


def main(src):
    state = load_state(src)
    known = set(MAP['messages'][ROOT].values())
    dropped = sorted(k for k in state if k not in known)
    if dropped:
        print('keys unknown to the committed schema (silently dropped by the committed code):', dropped)
        state = {k: v for k, v in state.items() if k in known}
    msg = cls(ROOT)()
    ParseDict({}, msg)  # sanity: empty root parses
    proto_dict = ser_msg(state, ROOT)
    ParseDict(proto_dict, msg)

    text = compact_text(msg)
    out_path = os.path.join(BASE, 'config.example.txtpb')
    open(out_path, 'w').write(text)

    back_msg = cls(ROOT)()
    text_format.Parse(open(out_path).read(), back_msg)
    back = de_msg(MessageToDict(back_msg, preserving_proto_field_name=True), ROOT)

    ok = canon(back) == canon(state)
    print(f'source={os.path.basename(src)} roundtrip_equal={ok} '
          f'textproto_lines={text.count(chr(10))} textproto_bytes={len(text)}')
    if not ok:
        r = first_diff(canon(state), canon(back))
        print('first difference:', r)
        sys.exit(1)


if __name__ == '__main__':
    main(sys.argv[1])  # usage: roundtrip_config.py <state.json>
