"""Generate a proto3 schema (+ serde name map) from a schemars JSON Schema.

Input:  schemars JSON Schema for a root type (e.g. BindSpec).
Output: <out>.proto and <out>.serde-map.json

Mapping rules (serde JSON <-> proto):
  struct            -> message; every field is `optional` (or `repeated` / `map`)
  unit-only enum    -> proto enum (value names kept verbatim; UNSPECIFIED = 0 added)
  externally tagged -> message with `oneof`; member = snake_case(variant)
                       payload message = <Enum><Variant> (flat, package-level)
  BindAction        -> flattened: its own Spawn/SpawnSh/Emit plus every Action variant
                       become members of one oneof. Spawn/SpawnSh/Emit payloads get
                       explicit wrapper messages (argv / command / topic).
                       Action's own Spawn/SpawnSh collide, so they become action_spawn /
                       action_spawn_sh.
"""
import json
import re
import sys

ROOT = 'CompositorState'
FLATTEN = {'BindAction': {
    # tuple variants -> wrapper messages with a named field
    'Spawn': ('spawn', 'SpawnArgs', [('argv', 'repeated', 'string')]),
}}
FLATTEN_SCALAR = {'SpawnSh': 'spawn_sh', 'Emit': 'emit'}
PACKAGE = 'sauce.compositor.config'
SCALARS = {
    'boolean': 'bool', 'string': 'string',
}


def snake(name):
    s = re.sub(r'(?<=[a-z0-9])(?=[A-Z])', '_', name)
    s = re.sub(r'(?<=[A-Z])(?=[A-Z][a-z])', '_', s)
    return s.lower()


def comment(text, indent=''):
    out = []
    for line in text.strip().split('\n'):
        out.append((indent + '// ' + line).rstrip() if line.strip() else indent + '//')
    return out


def ref_name(ref):
    return ref.split('/')[-1]


class Gen:
    def __init__(self, schema):
        self.defs = schema.get('$defs', {})
        self.root = schema
        self.messages = []      # list of (name, text)
        self.enums = []         # list of (name, text)
        self.done = set()
        self.serde_map = {'root': ROOT, 'messages': {}, 'enums': {}, 'oneofs': {}}
        self.action_collisions = {'Spawn': 'action_spawn', 'SpawnSh': 'action_spawn_sh'}

    # ---- type mapping ----
    def proto_scalar(self, node):
        t = node.get('type')
        if isinstance(t, list):
            t = [x for x in t if x != 'null']
            t = t[0] if len(t) == 1 else None
        fmt = node.get('format', '')
        if t == 'boolean':
            return 'bool'
        if t == 'string':
            return 'string'
        if t == 'number':
            return 'double' if fmt == 'double' else 'float'
        if t == 'integer':
            if fmt in ('uint8', 'uint16', 'uint32', 'uint'):
                return 'uint32'
            if fmt == 'uint64':
                return 'uint64'
            if fmt in ('int8', 'int16', 'int32'):
                return 'int32'
            if fmt == 'int64':
                return 'int64'
            return 'int64'
        return None

    def field_type(self, node, owner, fname):
        """Return (label, proto_type) for a property schema."""
        if '$ref' in node:
            target = ref_name(node['$ref'])
            self.visit(target)
            return 'optional', target
        if node.get('type') == 'array' and node['items'].get('type') == 'array':
            wrap = f'{owner}{self.cap(fname)}Item'
            inner = node['items']['items']
            self.messages.append((wrap, f'message {wrap} {{\n  repeated {self.scalar_of(inner, owner, fname)} argv = 1;\n}}'))
            self.serde_map.setdefault('wrapped', {})[f'{owner}.{snake(fname)}'] = {'message': wrap, 'field': 'argv'}
            return 'repeated', wrap
        if 'anyOf' in node or 'oneOf' in node and 'enum' not in node:
            alts = [a for a in node.get('anyOf', node.get('oneOf', [])) if a.get('type') != 'null']
            if len(alts) == 1:
                return self.field_type(alts[0], owner, fname)
        t = node.get('type')
        if isinstance(t, list) and 'null' in t:
            inner = dict(node)
            inner['type'] = [x for x in t if x != 'null'][0] if len([x for x in t if x != 'null']) == 1 else t
            return self.field_type(inner, owner, fname)
        if t == 'array':
            label, typ = self.field_type(node['items'], owner, fname)
            return 'repeated', typ
        if t == 'object' and 'additionalProperties' in node:
            val = node['additionalProperties']
            vt_type = val.get('type')
            if isinstance(vt_type, list) and 'null' in vt_type:
                wrap = f'{owner}{self.cap(fname)}Value'
                scalar = self.scalar_of(val, owner, fname)
                self.messages.append((wrap, f'message {wrap} {{\n  optional {scalar} value = 1;\n}}'))
                self.serde_map.setdefault('nullable_map', {})[f'{owner}.{snake(fname)}'] = wrap
                return 'map', f'string, {wrap}'
            vt_label, vt = self.field_type(val, owner, fname)
            return 'map', f'string, {vt}'
        if 'enum' in node and 'oneOf' not in node:
            inline = f'{owner}{self.cap(fname)}'
            self.emit_unit_enum(inline, node)
            return 'optional', inline
        if 'oneOf' in node and self.is_unit_enum(node):
            inline = f'{owner}{self.cap(fname)}'
            self.emit_unit_enum(inline, node)
            return 'optional', inline
        scalar = self.proto_scalar(node)
        if scalar:
            return 'optional', scalar
        raise SystemExit(f'unhandled node in {owner}.{fname}: {json.dumps(node)[:200]}')

    def scalar_of(self, node, owner, fname):
        if isinstance(node.get('type'), list):
            node = dict(node, type=[x for x in node['type'] if x != 'null'][0])
        t = self.proto_scalar(node)
        if t is None:
            raise SystemExit(f'expected scalar in {owner}.{fname}: {json.dumps(node)[:160]}')
        return t

    @staticmethod
    def cap(s):
        return s[:1].upper() + s[1:]

    @staticmethod
    def is_unit_enum(defn):
        return all('const' in v or 'enum' in v for v in defn.get('oneOf', []))

    # ---- emitters ----
    def visit(self, name):
        if name in self.done:
            return
        self.done.add(name)
        defn = self.root if name == ROOT else self.defs[name]
        if ('enum' in defn and 'oneOf' not in defn) or (self.is_unit_enum(defn) and 'oneOf' in defn):
            self.emit_unit_enum(name, defn)
        elif 'oneOf' in defn:
            self.emit_tagged_enum(name, defn)
        elif defn.get('type') == 'object' or 'properties' in defn:
            self.emit_struct(name, defn)
        else:
            raise SystemExit(f'unhandled def {name}')

    def emit_unit_enum(self, name, defn):
        if name in self.done and any(n == name for n, _ in self.enums):
            return
        self.done.add(name)
        values = []
        if 'enum' in defn and 'oneOf' not in defn:
            values = [(v, '') for v in defn['enum']]
        else:
            for v in defn['oneOf']:
                val = v.get('const', (v.get('enum') or [None])[0])
                values.append((val, v.get('description', '')))
        lines = []
        if defn.get('description'):
            lines += comment(defn['description'])
        prefix = snake(name).upper()
        lines.append(f'enum {name} {{')
        lines.append(f'  {prefix}_UNSPECIFIED = 0;')
        mapping = {}
        for i, (val, desc) in enumerate(values, 1):
            if desc:
                lines += comment(desc, '  ')
            pval = f'{prefix}_{snake(val).upper()}'
            mapping[pval] = val
            lines.append(f'  {pval} = {i};')
        lines.append('}')
        self.enums.append((name, '\n'.join(lines)))
        self.serde_map['enums'][name] = mapping

    def emit_struct(self, name, defn):
        lines = []
        if defn.get('description'):
            lines += comment(defn['description'])
        lines.append(f'message {name} {{')
        n = 0
        props = defn.get('properties', {})
        fmap = {}
        for fname, fnode in props.items():
            n += 1
            label, typ = self.field_type(fnode, name, fname)
            desc = fnode.get('description', '')
            if desc:
                lines += comment(desc, '  ')
            pname = snake(fname)
            if label == 'repeated' and pname.endswith('s') and not pname.endswith('ss'):
                pname = pname[:-1]
            if label == 'map':
                lines.append(f'  map<{typ}> {pname} = {n};')
            elif label == 'repeated':
                lines.append(f'  repeated {typ} {pname} = {n};')
            else:
                lines.append(f'  optional {typ} {pname} = {n};')
            fmap[pname] = fname
        lines.append('}')
        self.messages.append((name, '\n'.join(lines)))
        self.serde_map['messages'][name] = fmap

    def emit_tagged_enum(self, name, defn):
        flatten = FLATTEN.get(name)
        members = []   # (proto_member, serde_variant, payload_msg_name)
        unit_members = set()
        wrapped_members = set()
        body_msgs = []
        for v in defn['oneOf']:
            if '$ref' in v:
                raise SystemExit(f'bare ref variant in {name}')
            if 'const' in v:
                cname = v['const']
                msg_name = f'{name}{cname}'
                self.messages.append((msg_name, f'message {msg_name} {{}}'))
                members.append((snake(cname), cname, msg_name))
                unit_members.add(snake(cname))
                continue
            vname = next(iter(v['properties']))
            payload = v['properties'][vname]
            desc = v.get('description', '')
            if flatten and '$ref' in payload and ref_name(payload['$ref']) == 'Action':
                for av in self.defs['Action']['oneOf']:
                    aname = next(iter(av['properties']))
                    apayload = av['properties'][aname]
                    msg_name = f'Action{aname}'
                    self.emit_struct(msg_name, apayload)
                    member = snake(aname)
                    if aname in self.action_collisions:
                        member = self.action_collisions[aname]
                    members.append((member, aname, msg_name))
                self.done.add('Action')
                continue
            if flatten and vname in FLATTEN_SCALAR:
                members.append((FLATTEN_SCALAR[vname], vname, 'string'))
                continue
            if flatten and vname in flatten:
                member, msg, fields = flatten[vname]
                fl = ['message ' + msg + ' {']
                for i, (fn, lab, ty) in enumerate(fields, 1):
                    fl.append(f'  {lab} {ty} {fn} = {i};')
                fl.append('}')
                body_msgs.append('\n'.join(fl))
                members.append((member, vname, msg))
                continue
            payload_name = f'{name}{vname}'
            if '$ref' in payload:
                # newtype variant wrapping a named def
                raise SystemExit(f'newtype ref variant {name}.{vname} not supported yet')
            if payload.get('type') == 'object' or 'properties' in payload:
                self.emit_struct(payload_name, payload)
                member = snake(vname)
                if flatten and vname in self.action_collisions:
                    member = self.action_collisions[vname]
                members.append((member, vname, payload_name))
            elif self.proto_scalar(payload):
                member = snake(vname)
                if flatten and vname in self.action_collisions:
                    member = self.action_collisions[vname]
                members.append((member, vname, self.proto_scalar(payload)))
            elif payload.get('type') == 'array' and self.proto_scalar(payload['items']):
                msg_name = f'{name}{vname}'
                self.messages.append((msg_name, f'message {msg_name} {{\n  repeated {self.proto_scalar(payload["items"])} values = 1;\n}}'))
                members.append((snake(vname), vname, msg_name))
                wrapped_members.add(snake(vname))
            else:
                raise SystemExit(f'unsupported payload {name}.{vname}: {payload}')
        lines = []
        if defn.get('description'):
            lines += comment(defn['description'])
        lines.append(f'message {name} {{')
        lines.append('  oneof kind {')
        for i, (member, vname, msg) in enumerate(members, 1):
            lines.append(f'    {msg} {member} = {i};')
        lines.append('  }')
        lines.append('}')
        self.messages.extend([(m.split()[1], m) for m in body_msgs])
        self.messages.append((name, '\n'.join(lines)))
        self.serde_map['oneofs'][name] = {
            member: {'variant': vname, 'type': msg,
                     'source': 'action' if (flatten and msg.startswith('Action')) else 'self',
                     'wrap': 'argv' if (flatten and member == 'spawn') else ('values' if member in wrapped_members else None),
                     'unit': member in unit_members}
            for member, vname, msg in members}

    def render(self):
        out = [f'// Generated by gen_proto.py from the schemars schema of {ROOT}. Do not edit.',
               'syntax = "proto3";', '', f'package {PACKAGE};', '']
        for _, t in self.enums:
            out.append(t + '\n')
        for _, t in self.messages:
            out.append(t + '\n')
        return '\n'.join(out)


def main():
    src, out_dir = sys.argv[1], sys.argv[2]
    schema = json.load(open(src))
    g = Gen(schema)
    g.visit(ROOT)
    open(f'{out_dir}/config.proto', 'w').write(g.render())
    json.dump(g.serde_map, open(f'{out_dir}/config.serde-map.json', 'w'), indent=1)
    print('messages', len(g.messages), 'enums', len(g.enums))


if __name__ == '__main__':
    main()
