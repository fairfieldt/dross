"""Read and edit flattened device trees for the phone's boot image tools.

Validates as rv64/fdt_entropy.py does, but parses into nodes because ABL's edits touch most of /chosen and /memory.
FDT_NOP may appear between any tokens; pack() leaves them out, and rebuilds the blocks in the order fdt_pack leaves them.
"""
import struct

MAGIC = 0xd00dfeed
MAX_DTB = 0x200000 + 4096  # The room ABL leaves below the ramdisk.
BEGIN_NODE, END_NODE, PROP, NOP, END = 1, 2, 3, 4, 9


class InvalidDTB(ValueError):
    pass


def _word(blob, offset, limit):
    if offset < 0 or offset + 4 > limit:
        raise InvalidDTB('truncated FDT word')
    return struct.unpack_from('>I', blob, offset)[0]


def _cstring(blob, start, limit):
    if not 0 <= start < limit:
        raise InvalidDTB('invalid FDT string offset')
    end = blob.find(b'\0', start, limit)
    if end < 0:
        raise InvalidDTB('unterminated FDT string')
    try:
        return bytes(blob[start:end]).decode('ascii'), end + 1
    except UnicodeDecodeError:
        raise InvalidDTB('invalid FDT string') from None


class Node:
    def __init__(self, name):
        self.name, self.props, self.children = name, {}, []

    def set(self, name, value):
        """Replace in place, or add first in the node, where libfdt's fdt_add_property puts a new property."""
        if name in self.props:
            self.props[name] = bytes(value)
        else:
            self.props = {name: bytes(value), **self.props}

    def child(self, name):
        """The first child named as libfdt's fdt_nodename_eq_ does: 'memory' also finds 'memory@80000000'."""
        for node in self.children:
            if node.name == name or ('@' not in name and node.name.startswith(name + '@')):
                return node
        return None

    def cells(self, name):
        value = self.props[name]
        if len(value) % 4:
            raise InvalidDTB(f'{name} is not a list of cells')
        return struct.unpack(f'>{len(value) // 4}I', value)

    def string(self, name):
        return self.props[name].split(b'\0', 1)[0].decode('ascii')


class Fdt:
    def __init__(self, root, reservations=(), boot_cpu=0):
        self.root, self.reservations, self.boot_cpu = root, list(reservations), boot_cpu

    def find(self, path):
        node = self.root
        for part in filter(None, path.split('/')):
            node = node.child(part)
            if node is None:
                return None
        return node

    def pack(self):
        tree, strings, offsets = bytearray(), bytearray(), {}

        def emit(node):
            tree.extend(struct.pack('>I', BEGIN_NODE) + node.name.encode('ascii') + b'\0')
            tree.extend(bytes(-len(tree) % 4))
            for name, value in node.props.items():
                if name not in offsets:
                    offsets[name] = len(strings)
                    strings.extend(name.encode('ascii') + b'\0')
                tree.extend(struct.pack('>III', PROP, len(value), offsets[name]) + value)
                tree.extend(bytes(-len(tree) % 4))
            for child in node.children:
                emit(child)
            tree.extend(struct.pack('>I', END_NODE))

        emit(self.root)
        tree.extend(struct.pack('>I', END))
        reserves = b''.join(struct.pack('>QQ', *entry) for entry in self.reservations) + bytes(16)
        off_tree = 40 + len(reserves)
        off_strings = off_tree + len(tree)
        return struct.pack('>10I', MAGIC, off_strings + len(strings), off_tree, off_strings, 40, 17, 16, self.boot_cpu,
                           len(strings), len(tree)) + reserves + tree + strings


def parse(blob):
    if not 40 <= len(blob) <= MAX_DTB:
        raise InvalidDTB('invalid FDT size')
    magic, total, tree, strings, reserves, version, compatible, cpu, nstrings, ntree = struct.unpack_from('>10I', blob)
    if magic != MAGIC or not 40 <= total <= len(blob) or version != 17 or compatible > 17:
        raise InvalidDTB('invalid FDT header')
    if any(blob[total:]) or tree < 40 or strings < 40 or reserves < 40 or tree % 4 or reserves % 8:
        raise InvalidDTB('invalid FDT ranges')
    if tree + ntree > total or strings + nstrings > total:
        raise InvalidDTB('invalid FDT block size')
    reservations, rend = [], reserves
    while True:
        if rend + 16 > total:
            raise InvalidDTB('truncated FDT reservations')
        entry = struct.unpack_from('>QQ', blob, rend)
        rend += 16
        if entry == (0, 0):
            break
        reservations.append(entry)
    ranges = [(0, 40), (reserves, rend), (tree, tree + ntree), (strings, strings + nstrings)]
    if any(a < d and c < b for i, (a, b) in enumerate(ranges) for c, d in ranges[i + 1:]):
        raise InvalidDTB('overlapping FDT blocks')
    at, finish = tree, tree + ntree
    root, stack, ended = None, [], False
    while at < finish:
        token = _word(blob, at, finish)
        at += 4
        if token == BEGIN_NODE:
            name, at = _cstring(blob, at, finish)
            at = (at + 3) & ~3
            if '/' in name or (not stack and (name or root is not None)) or len(stack) >= 64 or at > finish:
                raise InvalidDTB('invalid FDT node')
            node = Node(name)
            if stack:
                if any(sibling.name == name for sibling in stack[-1].children):
                    raise InvalidDTB('duplicate FDT node')
                stack[-1].children.append(node)
            else:
                root = node
            stack.append(node)
        elif token == END_NODE:
            if not stack:
                raise InvalidDTB('unbalanced FDT node')
            stack.pop()
        elif token == PROP:
            if not stack or stack[-1].children:
                raise InvalidDTB('invalid FDT property order')
            size = _word(blob, at, finish)
            name_offset = _word(blob, at + 4, finish)
            at += 8
            if at + size > finish or name_offset >= nstrings:
                raise InvalidDTB('invalid FDT property range')
            name, _ = _cstring(blob, strings + name_offset, strings + nstrings)
            if name in stack[-1].props:
                raise InvalidDTB('duplicate FDT property')
            stack[-1].props[name] = bytes(blob[at:at + size])
            at = (at + size + 3) & ~3
            if at > finish:
                raise InvalidDTB('invalid FDT property padding')
        elif token == NOP:
            pass
        elif token == END:
            if stack or root is None or any(blob[at:finish]):
                raise InvalidDTB('invalid FDT end')
            ended = True
            break
        else:
            raise InvalidDTB('invalid FDT token')
    if not ended:
        raise InvalidDTB('missing FDT end')
    return Fdt(root, reservations, cpu)
