#!/usr/bin/env python3
"""Host tests for the phone's FDT reader and editor, on fajita's tree and on small trees with NOPs."""
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
import fdt

FIXTURE = Path(__file__).parent / 'fixtures/sdm845-oneplus-fajita.dtb'
DROSS_FIXTURE = Path(__file__).parent / 'fixtures/sdm845-oneplus-fajita-dross.dtb'
DTC = shutil.which('dtc') or '/opt/homebrew/bin/dtc'


def dump(node):
    return node.name, list(node.props.items()), [dump(child) for child in node.children]


def assemble(tokens, strings=b''):
    """A v17 blob from raw structure words and bytes."""
    tree = b''.join(struct.pack('>I', t) if isinstance(t, int) else t for t in tokens)
    return struct.pack('>10I', fdt.MAGIC, 56 + len(tree) + len(strings), 56, 56 + len(tree), 40, 17, 16, 0, len(strings),
                       len(tree)) + bytes(16) + tree + strings


def small(nop=()):
    """Root with two properties and two children. Words listed in nop go in at the structure's token boundaries."""
    prop = lambda offset, value: [fdt.PROP, len(value), offset, value.ljust((len(value) + 3) & ~3, b'\0')]
    tokens = [[fdt.BEGIN_NODE, b'\0\0\0\0'], prop(0, b'abcd'), prop(2, b'x'),
              [fdt.BEGIN_NODE, b'one\0'], prop(0, b'y'), [fdt.END_NODE],
              [fdt.BEGIN_NODE, b'two@1\0\0\0'], [fdt.END_NODE], [fdt.END_NODE], [fdt.END]]
    words = []
    for i, token in enumerate(tokens):
        if i in nop:
            words.append(fdt.NOP)
        words.extend(token)
    return assemble(words, b'a\0b\0')


def nop_out(blob, path, name=None):
    """Overwrite one property or node with NOPs, as libfdt's fdt_nop_property and fdt_nop_node do."""
    data = bytearray(blob)
    off_tree, off_strings = struct.unpack_from('>II', data, 8)
    at, stack, starts = off_tree, [], {}
    while True:
        start = at
        token = struct.unpack_from('>I', data, at)[0]
        at += 4
        if token == fdt.BEGIN_NODE:
            end = data.index(b'\0', at)
            stack.append(data[at:end].decode())
            at = (end + 4) & ~3
            starts[tuple(stack)] = start
        elif token == fdt.END_NODE:
            if name is None and '/'.join(stack) == path:
                data[starts[tuple(stack)]:at] = struct.pack('>I', fdt.NOP) * ((at - starts[tuple(stack)]) // 4)
                return bytes(data)
            stack.pop()
        elif token == fdt.PROP:
            size, offset = struct.unpack_from('>II', data, at)
            at += 8 + ((size + 3) & ~3)
            end = data.index(b'\0', off_strings + offset)
            if '/'.join(stack) == path and data[off_strings + offset:end].decode() == name:
                data[start:at] = struct.pack('>I', fdt.NOP) * ((at - start) // 4)
                return bytes(data)
        elif token == fdt.END:
            raise KeyError(path)


class FixtureTests(unittest.TestCase):
    def test_fixtures_match_their_provenance(self):
        for path in (FIXTURE, DROSS_FIXTURE):
            recorded = (path.parent / (path.name + '.provenance')).read_text()
            self.assertIn(f'sha256: {hashlib.sha256(path.read_bytes()).hexdigest()}', recorded)
        self.assertIn('linux commit: 5619b098e2fb', (FIXTURE.parent / (FIXTURE.name + '.provenance')).read_text())

    def test_reads_fajita(self):
        tree = fdt.parse(FIXTURE.read_bytes())
        self.assertEqual(tree.root.string('model'), 'OnePlus 6T')
        self.assertEqual(tree.root.cells('qcom,board-id'), (8, 0, 18801, 41))
        self.assertEqual(tree.root.cells('qcom,msm-id'), (321, 0x20001))
        self.assertEqual(tree.find('/memory').name, 'memory@80000000')
        self.assertEqual(tree.find('/memory').cells('reg'), (0, 0x80000000, 0, 0))
        self.assertEqual(tree.find('/chosen').string('stdout-path'), 'serial0:115200n8')
        self.assertIsNone(tree.find('/chosen/nothing'))
        self.assertIs(tree.find('/'), tree.root)

    def test_pack_keeps_the_tree(self):
        original = fdt.parse(FIXTURE.read_bytes())
        packed = original.pack()
        self.assertEqual(dump(fdt.parse(packed).root), dump(original.root))
        self.assertEqual(fdt.parse(packed).reservations, original.reservations)

    @unittest.skipUnless(Path(DTC).exists(), 'dtc not installed')
    def test_dtc_reads_what_pack_writes(self):
        decompile = lambda path: subprocess.run([DTC, '-q', '-I', 'dtb', '-O', 'dts', str(path)], check=True,
                                                capture_output=True).stdout
        self.assertIn(b'stock-pil-span@96500000', decompile(DROSS_FIXTURE))
        with tempfile.NamedTemporaryFile() as out:
            out.write(fdt.parse(FIXTURE.read_bytes()).pack())
            out.flush()
            self.assertEqual(decompile(out.name), decompile(FIXTURE))


class NopTests(unittest.TestCase):
    def test_nop_at_every_token_boundary(self):
        plain = dump(fdt.parse(small()).root)
        for at in range(10):
            with self.subTest(before_token=at):
                self.assertEqual(dump(fdt.parse(small({at})).root), plain)
        self.assertEqual(dump(fdt.parse(small(set(range(10)))).root), plain)

    def test_pack_leaves_nops_out(self):
        self.assertEqual(fdt.parse(small({1, 3, 6})).pack(), fdt.parse(small()).pack())

    def test_nopped_properties_and_nodes_are_gone_from_fajita(self):
        # The same four cases that broke the kernel's fdt crate: node before /chosen, property in /chosen and the root, late node.
        blob = FIXTURE.read_bytes()
        original = fdt.parse(blob)
        for path, name in (('/aliases', None), ('/chosen', 'stdout-path'), ('', 'qcom,board-id'), ('/timer', None)):
            with self.subTest(path=path, name=name):
                tree = fdt.parse(nop_out(blob, path, name))
                if name is None:
                    self.assertIsNone(tree.find(path))
                    self.assertEqual(len(tree.root.children), len(original.root.children) - 1)
                else:
                    self.assertNotIn(name, tree.find(path).props)
                self.assertEqual(tree.find('/memory').cells('reg'), (0, 0x80000000, 0, 0))
                self.assertEqual(len(tree.find('/reserved-memory').children), 25)


class EditTests(unittest.TestCase):
    def test_new_properties_go_first_and_replacements_stay_put(self):
        tree = fdt.parse(small())
        tree.root.set('new', b'1234')
        tree.root.set('a', b'zzzz')
        updated = fdt.parse(tree.pack())
        self.assertEqual(list(updated.root.props), ['new', 'a', 'b'])
        self.assertEqual(updated.root.props['a'], b'zzzz')
        self.assertEqual(updated.root.props['new'], b'1234')

    def test_reservations_survive(self):
        tree = fdt.parse(small())
        tree.reservations.append((0x80000000, 0x1000))
        self.assertEqual(fdt.parse(tree.pack()).reservations, [(0x80000000, 0x1000)])


class RejectionTests(unittest.TestCase):
    def test_truncated(self):
        blob = small()
        for n in range(len(blob)):
            with self.assertRaises(fdt.InvalidDTB):
                fdt.parse(blob[:n])

    def test_malformed_headers_and_tokens(self):
        blob = small()
        for offset, value in ((0, 0), (4, 0xffffffff), (8, 0xffffffff), (12, 0xffffffff), (20, 16), (56, 0xffffffff)):
            with self.subTest(offset=offset):
                bad = bytearray(blob)
                struct.pack_into('>I', bad, offset, value)
                with self.assertRaises(fdt.InvalidDTB):
                    fdt.parse(bad)

    def test_malformed_structure(self):
        begin, end = [fdt.BEGIN_NODE, bytes(4)], [fdt.END_NODE]
        prop = [fdt.PROP, 4, 0, b'abcd']
        child = [fdt.BEGIN_NODE, b'one\0'] + end
        for name, tokens in (('no end', begin + end),
                             ('unbalanced', begin + [fdt.END]),
                             ('extra end', begin + end + end + [fdt.END]),
                             ('two roots', begin + end + begin + end + [fdt.END]),
                             ('named root', [fdt.BEGIN_NODE, b'one\0'] + end + [fdt.END]),
                             ('property after child', begin + child + prop + end + [fdt.END]),
                             ('duplicate property', begin + prop + prop + end + [fdt.END]),
                             ('duplicate node', begin + child + child + end + [fdt.END]),
                             ('property outside a node', [fdt.PROP, 4, 0, b'abcd'] + begin + end + [fdt.END]),
                             ('string offset past the block', begin + [fdt.PROP, 4, 99, b'abcd'] + end + [fdt.END]),
                             ('unknown token', begin + [5] + end + [fdt.END])):
            with self.subTest(name):
                with self.assertRaises(fdt.InvalidDTB):
                    fdt.parse(assemble(tokens, b'a\0'))


if __name__ == '__main__':
    unittest.main()
