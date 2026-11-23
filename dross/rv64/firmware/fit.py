"""Just enough of the flattened device tree format to swap one image in a U-Boot FIT (the Unmatched's u-boot.itb).

parse() and serialize() round-trip a blob byte for byte (check before trusting an edit); replace_image() swaps one
image's data, inline or external, and recomputes its hash nodes."""
import hashlib
import struct
import zlib

MAGIC = 0xd00dfeed
BEGIN, END, PROP, NOP, FINISH = 1, 2, 3, 4, 9


class Node:
    def __init__(self, name):
        self.name, self.props, self.children = name, [], []

    def get(self, name):
        return next((v for k, v in self.props if k == name), None)

    def set(self, name, value):
        for i, (k, _) in enumerate(self.props):
            if k == name:
                self.props[i] = (name, value)
                return
        self.props.append((name, value))

    def child(self, name):
        return next((c for c in self.children if c.name == name), None)


def align(n):
    return (n + 3) & ~3


def parse(blob):
    """(header fields, root, trailing data after the tree, memory reservations)."""
    magic, total, off_struct, off_strings, off_rsv, version, last_comp, boot_cpu, size_strings, size_struct = \
        struct.unpack_from('>10I', blob)
    if magic != MAGIC:
        raise ValueError('not a flattened device tree')
    strings = blob[off_strings:off_strings + size_strings]
    rsv, at = [], off_rsv
    while True:
        address, size = struct.unpack_from('>QQ', blob, at)
        at += 16
        if address == size == 0:
            break
        rsv.append((address, size))
    at, stack, root = off_struct, [], None
    while True:
        token, = struct.unpack_from('>I', blob, at)
        at += 4
        if token == BEGIN:
            end = blob.index(b'\0', at)
            node = Node(blob[at:end].decode())
            at = align(end + 1)
            if stack:
                stack[-1].children.append(node)
            else:
                root = node
            stack.append(node)
        elif token == END:
            stack.pop()
        elif token == PROP:
            length, name_off = struct.unpack_from('>II', blob, at)
            at += 8
            name = strings[name_off:strings.index(b'\0', name_off)].decode()
            stack[-1].props.append((name, bytes(blob[at:at + length])))
            at = align(at + length)
        elif token == NOP:
            continue
        elif token == FINISH:
            break
        else:
            raise ValueError(f'bad token {token}')
    header = dict(version=version, last_comp=last_comp, boot_cpu=boot_cpu)
    return header, root, bytes(blob[total:]), rsv


def serialize(header, root, rsv=(), strings_order=None):
    """The tree as U-Boot's mkimage lays it out: header, reservations, structure, strings."""
    names = list(strings_order or [])
    def walk(node):
        for k, _ in node.props:
            if k not in names:
                names.append(k)
        for c in node.children:
            walk(c)
    walk(root)
    strings, offsets = b'', {}
    for name in names:
        offsets[name] = len(strings)
        strings += name.encode() + b'\0'
    out = bytearray()
    def emit(node):
        out.extend(struct.pack('>I', BEGIN))
        name = node.name.encode() + b'\0'
        out.extend(name + b'\0' * (align(len(name)) - len(name)))
        for k, v in node.props:
            out.extend(struct.pack('>III', PROP, len(v), offsets[k]))
            out.extend(v + b'\0' * (align(len(v)) - len(v)))
        for c in node.children:
            emit(c)
        out.extend(struct.pack('>I', END))
    emit(root)
    out.extend(struct.pack('>I', FINISH))
    off_rsv = 40
    rsv_bytes = b''.join(struct.pack('>QQ', a, s) for a, s in rsv) + struct.pack('>QQ', 0, 0)
    off_struct = off_rsv + len(rsv_bytes)
    off_strings = off_struct + len(out)
    total = off_strings + len(strings)
    head = struct.pack('>10I', MAGIC, total, off_struct, off_strings, off_rsv, header['version'], header['last_comp'],
                       header['boot_cpu'], len(strings), len(out))
    return head + rsv_bytes + bytes(out) + strings


def string_order(blob):
    """The order of names in a blob's strings block, so a re-serialized tree keeps it."""
    _, _, _, off_strings, _, _, _, _, size_strings, _ = struct.unpack_from('>10I', blob)
    return [s.decode() for s in blob[off_strings:off_strings + size_strings].split(b'\0')[:-1]]


def roundtrip(blob):
    header, root, trailing, rsv = parse(blob)
    return serialize(header, root, rsv, string_order(blob)) + trailing


def u32(value):
    return struct.unpack('>I', value)[0]


def image_data(blob, node):
    """An image's bytes, inline (`data`) or external (`data-offset`/`data-position` and `data-size`)."""
    if node.get('data') is not None:
        return node.get('data')
    size = u32(node.get('data-size'))
    if node.get('data-position') is not None:
        start = u32(node.get('data-position'))
    else:
        start = align(u32(blob[4:8])) + u32(node.get('data-offset'))
    return blob[start:start + size]


def hash_value(algo, data):
    if algo == 'crc32':
        return struct.pack('>I', zlib.crc32(data) & 0xffffffff)
    return hashlib.new(algo, data).digest()


def replace_image(blob, name, data):
    """The FIT with image `name`'s data replaced and its hashes recomputed; external data is repacked after the tree
    in the order the original kept it."""
    header, root, trailing, rsv = parse(blob)
    images = root.child('images')
    target = images.child(name)
    if target is None:
        raise KeyError(f'no image {name}; images: {[c.name for c in images.children]}')
    external = target.get('data') is None
    contents = {c.name: image_data(blob, c) for c in images.children}
    contents[name] = data
    for c in images.children:
        for h in c.children:
            if h.name.startswith('hash') and h.get('algo') is not None:
                h.set('value', hash_value(h.get('algo').rstrip(b'\0').decode(), contents[c.name]))
    if not external:
        target.set('data', data)
        return serialize(header, root, rsv, string_order(blob)) + trailing
    if any(c.get('data-position') is not None for c in images.children):
        raise ValueError('absolute data-position images: not handled')
    order = sorted(images.children, key=lambda c: u32(c.get('data-offset')))
    offset = 0
    for c in order:
        c.set('data-offset', struct.pack('>I', offset))
        c.set('data-size', struct.pack('>I', len(contents[c.name])))
        offset += align(len(contents[c.name]))
    tree = serialize(header, root, rsv, string_order(blob))
    out = bytearray(tree + b'\0' * (align(len(tree)) - len(tree)))
    for c in order:
        d = contents[c.name]
        out.extend(d + b'\0' * (align(len(d)) - len(d)))
    return bytes(out)


def describe(blob):
    _, root, _, _ = parse(blob)
    lines = []
    for c in root.child('images').children:
        fields = {k: (v.rstrip(b'\0').decode(errors='replace') if k in ('type', 'os', 'arch', 'compression', 'description')
                      else v.hex()) for k, v in c.props if k != 'data'}
        lines.append(f'{c.name}: {len(image_data(blob, c))} bytes {fields}')
    conf = root.child('configurations')
    if conf:
        lines.append(f"configurations default={conf.get('default')}: " +
                     '; '.join(f'{c.name} {dict((k, v.rstrip(bytes(1)).decode(errors="replace")) for k, v in c.props)}'
                               for c in conf.children))
    return '\n'.join(lines)
