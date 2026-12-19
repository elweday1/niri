"""Round-trip real serde keybinds through the generated proto schema and textproto.

serde JSON -> proto dict -> textproto text -> proto -> proto dict -> serde JSON
Compares against the original, after filling BindSpec's serde defaults on both sides.
"""
import json
import os
import sys

from google.protobuf import descriptor_pb2, descriptor_pool, message_factory, text_format
from google.protobuf.json_format import MessageToDict, ParseDict

BASE = os.path.dirname(os.path.abspath(__file__))
PKG = 'sauce.compositor.config'
MAP = json.load(open(f'{BASE}/keybinds.serde-map.json'))

fds = descriptor_pb2.FileDescriptorSet()
fds.ParseFromString(open(f'{BASE}/keybinds.desc', 'rb').read())
pool = descriptor_pool.DescriptorPool()
for f in fds.file:
    pool.Add(f)
factory = message_factory.MessageFactory(pool)


def desc(name):
    return pool.FindMessageTypeByName(f'{PKG}.{name}')


def proto_cls(name):
    return message_factory.GetMessageClass(desc(name))


def is_oneof_msg(name):
    return name in MAP['oneofs']


# ---------- serde -> proto dict ----------
def ser_msg(value, msg_name):
    if is_oneof_msg(msg_name):
        return ser_oneof(value, msg_name)
    smap = MAP['messages'][msg_name]          # snake -> serde key
    out = {}
    for snake, serde_key in smap.items():
        v = value.get(serde_key)
        if v is None:
            continue
        fd = desc(msg_name).fields_by_name[snake]
        out[snake] = ser_field(v, fd)
    return out


def ser_field(v, fd):
    if fd.is_repeated:
        return [ser_scalar_or_msg(x, fd) for x in v]
    return ser_scalar_or_msg(v, fd)


def ser_scalar_or_msg(v, fd):
    if fd.message_type is not None:
        return ser_msg(v, fd.message_type.name)
    return v  # enum names and scalars pass through verbatim


def ser_oneof(value, msg_name):
    members = MAP['oneofs'][msg_name]
    if isinstance(value, str):                 # unit variant of a mixed enum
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
    if info['type'] in ('string', 'bool', 'uint32', 'uint64', 'int32', 'int64', 'float', 'double'):
        return payload
    return ser_msg(payload, info['type'])


# ---------- proto dict -> serde ----------
def de_msg(d, msg_name):
    if is_oneof_msg(msg_name):
        return de_oneof(d, msg_name)
    smap = MAP['messages'][msg_name]
    out = {}
    for snake, serde_key in smap.items():
        if snake in d:
            fd = desc(msg_name).fields_by_name[snake]
            out[serde_key] = de_field(d[snake], fd)
    return out


def de_field(v, fd):
    if fd.is_repeated:
        return [de_scalar_or_msg(x, fd) for x in v]
    return de_scalar_or_msg(v, fd)


def de_scalar_or_msg(v, fd):
    if fd.message_type is not None:
        return de_msg(v, fd.message_type.name)
    if fd.type in (fd.TYPE_INT64, fd.TYPE_UINT64):
        return int(v)
    return v


def de_oneof(d, msg_name):
    members = MAP['oneofs'][msg_name]
    (member, payload), = d.items()
    info = members[member]
    if info.get('unit'):
        return info['variant']
    if info['wrap']:
        inner = payload[info['wrap']]
    else:
        inner = de_member_payload(payload, info)
    if msg_name == 'BindAction' and info['source'] == 'action':
        return {'Action': {info['variant']: inner}}
    return {info['variant']: inner}


def de_member_payload(payload, info):
    if info['type'] in ('uint64', 'int64'):
        return int(payload)
    if info['type'] in ('string', 'bool', 'uint32', 'int32', 'float', 'double'):
        return payload
    return de_msg(payload, info['type'])


# ---------- defaults (serde defaults of BindSpec) ----------
BIND_DEFAULTS = {'repeat': True, 'on_release': False, 'allow_when_locked': False,
                 'allow_inhibiting': True, 'cooldown_ms': None}


def strip_nulls(v):
    if isinstance(v, dict):
        return {k: strip_nulls(x) for k, x in v.items() if x is not None}
    if isinstance(v, list):
        return [strip_nulls(x) for x in v]
    return v


def normalize(b):
    out = dict(strip_nulls(b))
    for k, v in BIND_DEFAULTS.items():
        if k == 'cooldown_ms':
            out.pop(k, None)
        else:
            out.setdefault(k, v)
    return out


def main(src_path):
    state = json.load(open(src_path))
    original_key = 'binds' if 'binds' in state else 'keybinds'
    original = [normalize(b) for b in state[original_key]]

    # 1. serde -> proto message (via the generated descriptors)
    wrapper = {'keybind': [ser_msg(b, 'BindSpec') for b in state[original_key]]}
    msg = proto_cls('Keybinds')()
    ParseDict(wrapper, msg)

    # 2. proto -> textproto file
    text = text_format.MessageToString(msg)
    open(f'{BASE}/keybinds.txtpb', 'w').write(text)
    write_compact(msg, f'{BASE}/keybinds.compact.txtpb')
    text = open(f'{BASE}/keybinds.compact.txtpb').read()

    # 3. textproto -> proto -> serde
    msg2 = proto_cls('Keybinds')()
    text_format.Parse(open(f'{BASE}/keybinds.compact.txtpb').read(), msg2)
    d = MessageToDict(msg2, preserving_proto_field_name=True)
    back = [normalize(de_msg(x, 'BindSpec')) for x in d.get('keybind', [])]

    ok = back == original
    print(f'source={src_path.split("/")[-1]} key={original_key} binds={len(original)} '
          f'roundtrip_equal={ok} textproto_lines={text.count(chr(10))} bytes={len(text)}')
    if not ok:
        for i, (a, b) in enumerate(zip(original, back)):
            if a != b:
                print('FIRST DIFF at', i)
                print(' original:', json.dumps(a))
                print(' back    :', json.dumps(b))
                break
        print('lengths', len(original), len(back))
        sys.exit(1)




def write_compact(msg, path):
    """One keybind per line: `keybind { ... }` with fields on one line."""
    lines = [text_format.MessageToString(kb, as_one_line=True) for kb in msg.keybind]
    with open(path, 'w') as f:
        for ln in lines:
            f.write('keybind { ' + ln + ' }\n')
    return lines

if __name__ == '__main__':
    main(sys.argv[1])  # usage: roundtrip_keybinds.py <state.json>
