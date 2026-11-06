#!/usr/bin/env python3
"""Host tests for mkboot.py and abl_sim.py. Passing says nothing about OnePlus's ABL, only about our reading of Qualcomm's."""
import gzip
import hashlib
import json
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile
import unittest
import abl_sim
from abl_sim import KERNEL_ADDR, KERNEL_LIMIT, RAMDISK_ADDR, RAMDISK_LIMIT, Rejected, TAGS_ADDR
import fdt
from mkboot import boot_image, build
from no_map import regions
from test_fdt import dump, nop_out

HERE = Path(__file__).parent
DTB = (HERE / 'fixtures/sdm845-oneplus-fajita.dtb').read_bytes()
BUNDLE = b'DROSSRV1' + bytes(4088) + b'payload'


def kernel(size=4096, image_size=None, text_offset=0x80000):
    """A raw Image: header fields only, since nothing here runs it."""
    image = bytearray(size)
    struct.pack_into('<QQQ', image, 8, text_offset, size if image_size is None else image_size, 0xa)
    image[56:60] = b'ARM\x64'
    return bytes(image)


def gz(data):
    return gzip.compress(data, mtime=0)


def good_kernel_blob(dtb=DTB):
    return gz(kernel()) + dtb


def edit_tree(change):
    tree = fdt.parse(DTB)
    change(tree)
    return tree.pack()


def patched(img, **fields):
    """Rewrite header words by name, leaving the rest of the image."""
    offsets = {'kernel_size': 8, 'kernel_addr': 12, 'ramdisk_size': 16, 'ramdisk_addr': 20, 'tags_addr': 32, 'page_size': 36,
               'header_version': 40}
    out = bytearray(img)
    for name, value in fields.items():
        struct.pack_into('<I', out, offsets[name], value)
    return bytes(out)


class RoundTripTests(unittest.TestCase):
    def test_gives_back_the_same_image_and_dtb(self):
        image = kernel(size=8448)[:8192] + bytes(range(256))
        loaded = abl_sim.load(build(image, DTB, BUNDLE), 8)
        self.assertEqual(loaded.image, image)
        self.assertEqual(loaded.appended_dtb, DTB)
        self.assertEqual(loaded.ramdisk, BUNDLE)
        # Undo ABL's edits, and the tree must be fajita's.
        edited, original = fdt.parse(loaded.dtb), fdt.parse(DTB)
        chosen = edited.find('/chosen')
        for name in ('bootargs', 'kaslr-seed', 'linux,initrd-start', 'linux,initrd-end'):
            del chosen.props[name]
        edited.find('/memory').props['reg'] = original.find('/memory').props['reg']
        self.assertEqual(dump(edited.root), dump(original.root))
        self.assertEqual(len(regions(edited)), 22)

    def test_load_json_and_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / 'out'
            abl_sim.write(abl_sim.load(build(kernel(), DTB, BUNDLE), 8), directory)
            self.assertEqual(sorted(p.name for p in directory.iterdir()), ['Image', 'dtb', 'load.json', 'ramdisk'])
            self.assertEqual(json.loads((directory / 'load.json').read_text()), {
                'entry': 0x80080000, 'dtb_addr': 0x83200000, 'initrd_addr': 0x83400000, 'initrd_size': len(BUNDLE),
                'ram': [{'base': 0x80000000, 'size': 2 << 30}, {'base': 0x100000000, 'size': 6 << 30}]})
            self.assertEqual((directory / 'Image').read_bytes(), kernel())
            self.assertEqual((directory / 'ramdisk').read_bytes(), BUNDLE)
            fdt.parse((directory / 'dtb').read_bytes())
            # A second run without a ramdisk leaves none behind.
            abl_sim.write(abl_sim.load(build(kernel(), DTB), 8), directory)
            self.assertFalse((directory / 'ramdisk').exists())
            manifest = json.loads((directory / 'load.json').read_text())
            self.assertIsNone(manifest['initrd_addr'])
            self.assertEqual(manifest['initrd_size'], 0)

    def test_command_lines_run_end_to_end(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / 'module').write_bytes(b'module')
            (directory / 'Image').write_bytes(kernel())
            run = lambda *args: subprocess.run([sys.executable, *map(str, args)], capture_output=True, text=True)
            pack = run(HERE.parent / 'rv64/pack.py', directory / 'bundle', f'init={directory / "module"}')
            self.assertEqual(pack.returncode, 0, pack.stderr)
            made = run(HERE / 'mkboot.py', directory / 'boot.img', '--kernel', directory / 'Image', '--dtb',
                       HERE / 'fixtures/sdm845-oneplus-fajita.dtb', '--ramdisk', directory / 'bundle')
            self.assertEqual(made.returncode, 0, made.stderr)
            loaded = run(HERE / 'abl_sim.py', directory / 'boot.img', directory / 'out', '--ram-gib', '6')
            self.assertEqual(loaded.returncode, 0, loaded.stderr)
            self.assertEqual((directory / 'out/ramdisk').read_bytes(), (directory / 'bundle').read_bytes())
            bad = directory / 'bad.img'
            bad.write_bytes(b'not a boot image')
            refused = run(HERE / 'abl_sim.py', bad, directory / 'none')
            self.assertEqual(refused.returncode, 1)
            self.assertIn('Invalid Boot image Header', refused.stderr)
            self.assertIn('fastboot reports FAILED', refused.stderr)
            self.assertFalse((directory / 'none').exists())
            late = directory / 'late.img'
            late.write_bytes(boot_image(gz(kernel())))
            refused = run(HERE / 'abl_sim.py', late, directory / 'none')
            self.assertIn('the phone disconnects', refused.stderr)


class ImageFormatTests(unittest.TestCase):
    def test_header_is_v1_page_4096_with_the_reference_addresses(self):
        img = build(kernel(), DTB, BUNDLE)
        magic, ksize, kaddr, rsize, raddr, ssize, saddr, tags, page, version, os_version = struct.unpack_from('<8s10I', img)
        self.assertEqual((magic, kaddr, raddr, tags, page, version), (b'ANDROID!', KERNEL_ADDR, RAMDISK_ADDR, TAGS_ADDR, 4096, 1))
        self.assertEqual((rsize, ssize, saddr, os_version), (len(BUNDLE), 0, 0, 0))
        self.assertEqual(struct.unpack_from('<IQI', img, 1632), (0, 0, 1648))
        self.assertEqual(len(img) % 4096, 0)
        self.assertEqual(img[4096:4098], b'\x1f\x8b')
        self.assertEqual(img[4096 + 3], 0)  # No gzip flags, so a plain 10-byte header.
        self.assertEqual(img[4096 + ksize - len(DTB):4096 + ksize], DTB)
        self.assertEqual(img[4096 + (ksize + 4095 & ~4095):][:len(BUNDLE)], BUNDLE)

    def test_id_matches_mkbootimgs_form(self):
        kernel_blob = good_kernel_blob()
        expected = hashlib.sha1()
        for part in (kernel_blob, BUNDLE):
            expected.update(part + struct.pack('<I', len(part)))
        expected.update(bytes(8))
        self.assertEqual(boot_image(kernel_blob, BUNDLE)[576:596], expected.digest())

    def test_builds_are_reproducible(self):
        self.assertEqual(build(kernel(), DTB, BUNDLE), build(kernel(), DTB, BUNDLE))


class MkbootLimitTests(unittest.TestCase):
    def assert_refused(self, text, *args):
        with self.assertRaises(ValueError) as caught:
            build(*args)
        self.assertIn(text, str(caught.exception))

    def test_kernel_image_size_limit(self):
        self.assert_refused('49.5 MiB', kernel(image_size=KERNEL_LIMIT), DTB)
        largest = kernel(image_size=KERNEL_LIMIT - 1)
        self.assertEqual(abl_sim.load(build(largest, DTB), 8).image, largest)

    def test_compressed_blob_limit(self):
        noise = random.Random(1).randbytes(KERNEL_LIMIT - 2048)
        self.assert_refused('gzip Image and DTB', kernel(size=KERNEL_LIMIT - 1)[:64] + noise, DTB)

    def test_dtb_limit(self):
        big = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024)))
        self.assert_refused('2 MiB', kernel(), big)
        no_room = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024 - len(DTB))))
        self.assert_refused('2 MiB', kernel(), no_room)

    def test_ramdisk_limit(self):
        self.assert_refused('35 MiB', kernel(), DTB, BUNDLE + bytes(RAMDISK_LIMIT))
        exact = BUNDLE.ljust(RAMDISK_LIMIT, b'\0')
        self.assertEqual(abl_sim.load(build(kernel(), DTB, exact), 8).ramdisk, exact)

    def test_refuses_what_is_not_an_image_dtb_or_bundle(self):
        self.assert_refused('ARM64 magic', bytes(4096), DTB)
        self.assert_refused('smaller than the file', kernel(image_size=64), DTB)
        with self.assertRaises(fdt.InvalidDTB):
            build(kernel(), b'not a tree'.ljust(64, b'\0'))
        self.assert_refused('module bundle', kernel(), DTB, b'070701')


class RejectionTests(unittest.TestCase):
    def assert_rejected(self, img, function, reason, after_usb):
        with self.assertRaises(Rejected) as caught:
            abl_sim.load(img, 8)
        self.assertIn(function, str(caught.exception))
        self.assertIn(reason, str(caught.exception))
        self.assertEqual(caught.exception.after_usb, after_usb)

    def good(self):
        return boot_image(good_kernel_blob(), BUNDLE)

    def early(self, img, function, reason):
        self.assert_rejected(img, function, reason, False)

    def late(self, img, function, reason):
        self.assert_rejected(img, function, reason, True)

    def test_download_too_large(self):
        self.early(bytes(abl_sim.MAX_DOWNLOAD + 1), 'CmdDownload', 'more than max allowed')

    def test_image_smaller_than_a_header(self):
        self.early(self.good()[:1631], 'CmdBoot', 'Invalid Boot image Header')

    def test_bad_magic(self):
        self.early(b'BNDROID!' + self.good()[8:], 'CheckImageHeader', 'Invalid boot image header')

    def test_zero_sizes(self):
        self.early(patched(self.good(), kernel_size=0), 'CheckImageHeader', 'Invalid image Sizes')
        self.early(patched(self.good(), page_size=0), 'CheckImageHeader', 'Invalid image Sizes')

    def test_page_size_over_4096(self):
        self.early(patched(self.good(), page_size=8192), 'CheckImageHeader', 'Invalid image pagesize')

    def test_integer_overflows(self):
        self.early(patched(self.good(), kernel_size=0xffffffff), 'CheckImageHeader', 'Integer Overflow: Kernel Size')
        self.early(patched(self.good(), ramdisk_size=0xffffffff), 'CheckImageHeader', 'Integer Overflow: Ramdisk Size')
        self.early(patched(self.good(), kernel_size=0xffffefff), 'CheckImageHeader', 'Integer Overflow: Actual Kernel size')
        self.early(patched(self.good(), kernel_size=0x80000000, ramdisk_size=0x80000000), 'CheckImageHeader', 'RamdiskActual')

    def test_incomplete_image(self):
        img = self.good()
        self.early(img[:-4096], 'CmdBoot', 'BootImage is Incomplete')
        self.early(patched(img, ramdisk_size=len(img)), 'CmdBoot', 'BootImage is Incomplete')

    def test_raw_image_finds_no_dtb(self):
        # Not gzip, so GZipPkgCheck leaves the offset at zero: the ARM64 magic passes, then the kernel isn't an FDT.
        self.late(boot_image(kernel() + DTB), 'DTBImgCheckAndAppendDT', 'Appended Device Tree blob not found')

    def test_raw_blob_without_arm64_magic_takes_32_bit_path(self):
        self.late(boot_image(bytes(4096) + DTB), 'GZipPkgCheck', 'AArch32')

    def test_patched_kernel_header_is_not_simulated(self):
        self.late(boot_image(b'UNCOMPRESSED_IMG' + kernel() + DTB), 'GZipPkgCheck', 'UNCOMPRESSED_IMG')

    def test_gzip_without_arm64_magic_takes_32_bit_path(self):
        self.late(boot_image(gz(bytes(4096)) + DTB), 'GZipPkgCheck', 'AArch32')

    def test_decompressed_image_too_short(self):
        self.late(boot_image(gz(bytes(8)) + DTB), 'GZipPkgCheck', 'smaller than image header')

    def test_corrupt_gzip(self):
        blob = bytearray(good_kernel_blob())
        blob[10:30] = bytes(20)
        self.late(boot_image(bytes(blob)), 'decompress', 'Something went wrong')

    def test_truncated_gzip(self):
        self.late(boot_image(gz(kernel(65536))[:40]), 'decompress', 'Something went wrong')

    def test_gzip_header_only(self):
        self.late(boot_image(gz(b'')[:10]), 'decompress', 'not a gzip package')

    def test_unhandled_gzip_flag(self):
        # FEXTRA: the extra field goes to inflate as data. mkboot never sets it.
        data = gz(kernel())
        flagged = bytearray(data[:10]) + struct.pack('<H', 4) + b'junk' + data[10:]
        flagged[3] = 4
        self.late(boot_image(bytes(flagged) + DTB), 'decompress', 'Something went wrong')

    def test_decompressed_output_over_the_limit(self):
        self.late(boot_image(gz(kernel(KERNEL_LIMIT + 4096)) + DTB), 'decompress', 'Output buffer full')

    def test_blob_as_long_as_the_output_space(self):
        self.late(boot_image(gz(kernel()) + DTB + bytes(KERNEL_LIMIT)), 'decompress', 'not enough')

    def test_runtime_image_size_reaches_the_dtb(self):
        self.late(boot_image(gz(kernel(image_size=KERNEL_LIMIT)) + DTB), 'GZipPkgCheck', 'Dtb header can get corrupted')

    def test_no_dtb_appended(self):
        self.late(boot_image(gz(kernel())), 'DTBImgCheckAndAppendDT', 'beyond the kernel size')

    def test_truncated_dtb(self):
        self.late(boot_image(gz(kernel()) + DTB[:-1]), 'DTBImgCheckAndAppendDT', 'beyond the kernel size')

    def test_junk_where_the_dtb_should_be(self):
        self.late(boot_image(gz(kernel()) + bytes(4096)), 'DTBImgCheckAndAppendDT', 'blob not found')

    def test_old_dtb_version_is_not_an_fdt(self):
        bad = bytearray(DTB)
        struct.pack_into('>I', bad, 20, 1)
        self.late(boot_image(gz(kernel()) + bytes(bad)), 'DTBImgCheckAndAppendDT', 'blob not found')
        bad = bytearray(DTB)
        struct.pack_into('>I', bad, 24, 18)
        self.late(boot_image(gz(kernel()) + bytes(bad)), 'DTBImgCheckAndAppendDT', 'blob not found')

    def test_two_dtbs(self):
        self.late(boot_image(gz(kernel()) + DTB + DTB), 'DTBImgCheckAndAppendDT', 'Not the single appended DTB')

    def test_dtb_over_2_mib(self):
        big = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024)))
        self.late(boot_image(gz(kernel()) + big), 'DeviceTreeAppended', 'Tag size is over the limit')

    def test_ramdisk_over_35_mib(self):
        self.late(boot_image(good_kernel_blob(), bytes(RAMDISK_LIMIT + 1)), 'LoadAddrAndDTUpdate', 'Ramdisk size is over')

    def test_ramdisk_at_35_mib_passes(self):
        self.assertEqual(len(abl_sim.load(boot_image(good_kernel_blob(), bytes(RAMDISK_LIMIT)), 8).ramdisk), RAMDISK_LIMIT)

    def test_header_offsets_past_the_tree(self):
        for offset, value in ((32, 1 << 30), (36, 1 << 30), (16, 1 << 30)):
            with self.subTest(offset=offset):
                bad = bytearray(DTB)
                struct.pack_into('>I', bad, offset, value)
                self.late(boot_image(gz(kernel()) + bytes(bad)), 'UpdateDeviceTree', 'Invalid device tree header')

    def test_malformed_tree(self):
        bad = bytearray(DTB)
        struct.pack_into('>I', bad, struct.unpack_from('>I', bad, 8)[0], 77)
        self.late(boot_image(gz(kernel()) + bytes(bad)), 'UpdateDeviceTree', 'malformed tree')

    def test_no_memory_or_chosen(self):
        for path, reason in (('memory@80000000', 'memory node'), ('chosen', 'chosen node')):
            with self.subTest(path=path):
                def drop(tree):
                    tree.root.children = [node for node in tree.root.children if node.name != path]
                self.late(boot_image(gz(kernel()) + edit_tree(drop)), 'UpdateDeviceTree', reason)

    def test_root_cell_rules(self):
        cells = lambda address, size: lambda tree: (tree.root.set('#address-cells', struct.pack('>I', address)),
                                                    tree.root.set('#size-cells', struct.pack('>I', size)))
        for address, size, reason in ((3, 3, 'unsupported'), (0, 2, 'unsupported'), (2, 0, 'unsupported'), (2, 1, 'Mismatch')):
            with self.subTest(address=address, size=size):
                self.late(boot_image(gz(kernel()) + edit_tree(cells(address, size))), 'QueryMemoryCellSize', reason)
        for name in ('#address-cells', '#size-cells'):
            with self.subTest(missing=name):
                dtb = edit_tree(lambda tree: tree.root.props.pop(name))
                self.late(boot_image(gz(kernel()) + dtb), 'QueryMemoryCellSize', name)

    def test_tree_grown_into_the_ramdisk(self):
        near = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024 - len(DTB) - 48)))
        self.assertLessEqual(len(near), abl_sim.DTB_LIMIT)
        self.late(boot_image(gz(kernel()) + near, BUNDLE), 'LoadAddrAndDTUpdate', 'runs into the ramdisk')
        self.assertTrue(abl_sim.load(boot_image(gz(kernel()) + near), 8).dtb)


class WhatAblDoesTests(unittest.TestCase):
    def loaded(self, dtb=DTB, ramdisk=BUNDLE, ram_gib=8, change=None):
        img = boot_image(gz(kernel()) + dtb, ramdisk)
        return abl_sim.load(change(img) if change else img, ram_gib)

    def test_memory_replaced_for_each_ram_size(self):
        for gib, expected in ((6, (0, 0x80000000, 0, 0x80000000, 1, 0, 1, 0)),
                              (8, (0, 0x80000000, 0, 0x80000000, 1, 0, 1, 0x80000000)),
                              (2, (0, 0x80000000, 0, 0x80000000)),
                              (1, (0, 0x80000000, 0, 0x40000000))):
            with self.subTest(gib=gib):
                self.assertEqual(fdt.parse(self.loaded(ram_gib=gib).dtb).find('/memory').cells('reg'), expected)

    def test_one_cell_memory(self):
        def cells(tree):
            tree.root.set('#address-cells', struct.pack('>I', 1))
            tree.root.set('#size-cells', struct.pack('>I', 1))
        memory = fdt.parse(self.loaded(edit_tree(cells), ram_gib=2).dtb).find('/memory')
        self.assertEqual(memory.cells('reg'), (0x80000000, 0x80000000))

    def test_chosen_gets_bootargs_seed_and_initrd_but_no_rng_seed(self):
        chosen = fdt.parse(self.loaded().dtb).find('/chosen')
        self.assertIn('androidboot.verifiedbootstate=orange', chosen.string('bootargs'))
        self.assertEqual(len(chosen.props['kaslr-seed']), 8)
        self.assertNotIn('rng-seed', chosen.props)
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-start'])[0], RAMDISK_ADDR)
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-end'])[0], RAMDISK_ADDR + len(BUNDLE))
        self.assertEqual(chosen.string('stdout-path'), 'serial0:115200n8')
        self.assertEqual(list(chosen.props)[:4], ['linux,initrd-end', 'linux,initrd-start', 'kaslr-seed', 'bootargs'])

    def test_no_ramdisk_no_initrd_properties(self):
        chosen = fdt.parse(self.loaded(ramdisk=b'').dtb).find('/chosen')
        self.assertNotIn('linux,initrd-start', chosen.props)
        self.assertNotIn('linux,initrd-end', chosen.props)

    def test_seed_is_fresh_each_boot(self):
        seed = lambda: fdt.parse(self.loaded().dtb).find('/chosen').props['kaslr-seed']
        self.assertNotEqual(seed(), seed())

    def test_header_cmdline_comes_first_and_is_cut_at_511(self):
        def with_cmdline(text):
            def change(img):
                out = bytearray(img)
                out[64:64 + len(text)] = text
                return bytes(out)
            return change
        bootargs = lambda text: fdt.parse(self.loaded(change=with_cmdline(text)).dtb).find('/chosen').string('bootargs')
        self.assertTrue(bootargs(b'console=x').startswith('console=x androidboot.'))
        self.assertTrue(bootargs(b'a' * 512).startswith('a' * 511 + ' androidboot.'))
        self.assertIn('skip_initramfs', bootargs(b''))
        self.assertNotIn('skip_initramfs', bootargs(b'root=/dev/x'))

    def test_existing_bootargs_stay_ahead_of_a_nul(self):
        dtb = edit_tree(lambda tree: tree.find('/chosen').set('bootargs', b'first\0'))
        chosen = fdt.parse(self.loaded(dtb).dtb).find('/chosen')
        self.assertEqual(chosen.string('bootargs'), 'first')
        self.assertIn(b'\0 androidboot.verifiedbootstate', chosen.props['bootargs'])

    def test_splash_region_gets_the_real_values(self):
        add = lambda reg: lambda tree: tree.find('/reserved-memory').children.append(splash(reg))

        def splash(reg):
            node = fdt.Node('splash_region@0')
            node.set('reg', reg)
            return node
        filled = fdt.parse(self.loaded(edit_tree(add(bytes(16)))).dtb).find('/reserved-memory/splash_region')
        self.assertEqual(filled.cells('reg'), (0, 0x9d400000, 0, 0x02400000))
        # A reg of another size is left alone and the boot goes on.
        kept = fdt.parse(self.loaded(edit_tree(add(bytes(8)))).dtb).find('/reserved-memory/splash_region')
        self.assertEqual(kept.props['reg'], bytes(8))
        # Fajita's own tree has no such node, only splash@9d400000, and it stays as it was.
        tree = fdt.parse(self.loaded().dtb)
        self.assertIsNone(tree.find('/reserved-memory/splash_region'))
        self.assertEqual(tree.find('/reserved-memory/splash').cells('reg'), (0, 0x9d400000, 0, 0x02400000))

    def test_entry_ignores_text_offset_and_header_addresses(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            img = boot_image(gz(kernel(text_offset=0x200000)) + DTB)
            abl_sim.write(abl_sim.load(patched(img, kernel_addr=0x8000, ramdisk_addr=0x1000000, tags_addr=0x100), 8), directory)
            manifest = json.loads((directory / 'load.json').read_text())
            self.assertEqual((manifest['entry'], manifest['dtb_addr']), (0x80080000, 0x83200000))

    def test_version_and_v1_fields_are_not_checked(self):
        for version in (0, 1, 2):
            with self.subTest(version=version):
                self.assertTrue(self.loaded(change=lambda img: patched(img, header_version=version)).image)

    def test_gzip_with_a_name_is_accepted(self):
        data = gz(kernel())
        named = bytearray(data[:10]) + b'Image\0' + data[10:]
        named[3] = 8
        loaded = abl_sim.load(boot_image(bytes(named) + DTB), 8)
        self.assertEqual(loaded.image, kernel())
        self.assertEqual(loaded.appended_dtb, DTB)

    def test_nops_in_the_appended_tree(self):
        dtb = nop_out(nop_out(DTB, '/chosen', 'stdout-path'), '/aliases')
        chosen = fdt.parse(self.loaded(dtb).dtb).find('/chosen')
        self.assertNotIn('stdout-path', chosen.props)
        self.assertIn('bootargs', chosen.props)


if __name__ == '__main__':
    unittest.main()
