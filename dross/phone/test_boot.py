#!/usr/bin/env python3
"""Host tests for mkboot.py and abl_sim.py. They check our offline reading of the 11.1.2.2 ABL, not a phone's behaviour."""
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
from abl_sim import BUDGET, DTB_ROOM, KERNEL_ADDR, Rejected, layout
import fdt
from mkboot import boot_image, build
from no_map import regions
from test_fdt import dump, nop_out
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'rv64'))
from pack import deflate, encode, inflate, unpack  # noqa: E402

HERE = Path(__file__).parent
DTB = (HERE / 'fixtures/sdm845-oneplus-fajita-dross.dtb').read_bytes()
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
        for name in ('bootargs', 'rng-seed', 'kaslr-seed', 'linux,initrd-start', 'linux,initrd-end'):
            del chosen.props[name]
        memory = edited.find('/memory')
        memory.props = {name: value for name, value in memory.props.items() if not name.startswith('ddr_device_')}
        memory.props['reg'] = original.find('/memory').props['reg']
        self.assertEqual(dump(edited.root), dump(original.root))
        self.assertEqual(len(regions(edited)), 23)

    def test_load_json_and_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / 'out'
            abl_sim.write(abl_sim.load(build(kernel(), DTB, BUNDLE), 8), directory)
            self.assertEqual(sorted(p.name for p in directory.iterdir()), ['Image', 'dtb', 'load.json', 'ramdisk'])
            ramdisk_addr, dtb_addr = layout(len(BUNDLE))
            self.assertEqual(json.loads((directory / 'load.json').read_text()), {
                'kernel': 'Image', 'kernel_entry': 0x80080000, 'dtb': 'dtb', 'dtb_addr': dtb_addr, 'initrd': 'ramdisk',
                'initrd_addr': ramdisk_addr, 'ram': [{'base': 0x80000000, 'size': 2 << 30}, {'base': 0x100000000, 'size': 6 << 30}]})
            self.assertEqual((directory / 'Image').read_bytes(), kernel())
            self.assertEqual((directory / 'ramdisk').read_bytes(), BUNDLE)
            fdt.parse((directory / 'dtb').read_bytes())
            # A second run without a ramdisk leaves none behind, and names none.
            abl_sim.write(abl_sim.load(build(kernel(), DTB), 8), directory)
            self.assertFalse((directory / 'ramdisk').exists())
            manifest = json.loads((directory / 'load.json').read_text())
            self.assertNotIn('initrd', manifest)
            self.assertNotIn('initrd_addr', manifest)
            self.assertEqual(manifest['dtb_addr'], 0x853fe000)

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
            self.assertIn(f'x0 {layout((directory / "bundle").stat().st_size)[1]:#x}', loaded.stdout)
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
        self.assertEqual((magic, kaddr, (raddr, tags), page, version), (b'ANDROID!', KERNEL_ADDR, layout(len(BUNDLE)), 4096, 1))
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


class LayoutTests(unittest.TestCase):
    def test_addresses_follow_the_ramdisk(self):
        self.assertEqual(layout(0), (0x855ff000, 0x853fe000))
        self.assertEqual(layout(1), (0x855fe000, 0x853fd000))
        self.assertEqual(layout(4096), (0x855fe000, 0x853fd000))
        self.assertEqual(layout(0xf2320b), (0x846db000, 0x844da000))  # Stock's ramdisk, per the OTA.
        self.assertEqual(layout(0x5000000), (0x805ff000, 0x803fe000))

    def test_budget(self):
        self.assertEqual(BUDGET, 0x537e000)

    def test_x0_is_not_2_mib_aligned(self):
        for size in (0, 1, 0xf2320b, 0x5000000):
            self.assertNotEqual(layout(size)[1] % 0x200000, 0)
            self.assertEqual(layout(size)[1] % 4096, 0)

    def test_no_ramdisk(self):
        loaded = abl_sim.load(build(kernel(), DTB), 8)
        self.assertEqual((loaded.dtb_addr, loaded.ramdisk_addr, loaded.ramdisk), (0x853fe000, 0x855ff000, b''))

    def test_large_ramdisk_moves_the_tree_down(self):
        ramdisk = BUNDLE.ljust(0x5000000, b'\0')
        loaded = abl_sim.load(build(kernel(), DTB, ramdisk), 8)
        self.assertEqual((loaded.dtb_addr, loaded.ramdisk_addr), (0x803fe000, 0x805ff000))
        self.assertEqual(loaded.ramdisk, ramdisk)
        chosen = fdt.parse(loaded.dtb).find('/chosen')
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-start'])[0], 0x805ff000)
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-end'])[0], 0x805ff000 + 0x5000000)

    def test_ramdisk_over_the_old_35_mib_limit_is_fine(self):
        ramdisk = BUNDLE.ljust(36 * 1024 * 1024, b'\0')
        self.assertEqual(abl_sim.load(build(kernel(), DTB, ramdisk), 8).ramdisk, ramdisk)

    def test_kernel_over_the_old_49_5_mib_limit_is_fine(self):
        big = kernel(image_size=0x3200000)
        self.assertEqual(abl_sim.load(build(big, DTB), 8).image, big)



class MkbootLimitTests(unittest.TestCase):
    def assert_refused(self, text, *args):
        with self.assertRaises(ValueError) as caught:
            build(*args)
        self.assertIn(text, str(caught.exception))

    def test_image_size_and_ramdisk_share_the_budget(self):
        self.assert_refused('83.49 MiB', kernel(image_size=BUDGET + 1), DTB)
        largest = kernel(image_size=BUDGET)
        self.assertEqual(abl_sim.load(build(largest, DTB), 8).image, largest)
        ramdisk = BUNDLE.ljust(0x1000000, b'\0')
        self.assert_refused('83.49 MiB', kernel(image_size=BUDGET - 0x1000000 + 1), DTB, ramdisk)
        fits = kernel(image_size=BUDGET - 0x1000000)
        self.assertEqual(abl_sim.load(build(fits, DTB, ramdisk), 8).image, fits)

    def test_ramdisk_rounds_up_against_the_budget(self):
        ramdisk = BUNDLE.ljust(0x1000001, b'\0')
        self.assert_refused('83.49 MiB', kernel(image_size=BUDGET - 0x1000000), DTB, ramdisk)

    def test_compressed_blob_limit(self):
        noise = random.Random(1).randbytes(BUDGET - 2048)
        self.assert_refused('gzip Image and DTB', kernel(size=BUDGET)[:64] + noise, DTB)

    def test_dtb_limit(self):
        big = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024)))
        self.assert_refused('2 MiB', kernel(), big)
        no_room = edit_tree(lambda tree: tree.root.set('padding', bytes(2 * 1024 * 1024 - len(DTB))))
        self.assert_refused('2 MiB', kernel(), no_room)

    def test_bootargs_in_the_tree(self):
        self.assert_refused('bootargs', kernel(), edit_tree(lambda tree: tree.find('/chosen').set('bootargs', b'x\0')))

    def test_refuses_what_is_not_an_image_dtb_or_bundle(self):
        self.assert_refused('ARM64 magic', bytes(4096), DTB)
        self.assert_refused('smaller than the file', kernel(image_size=64), DTB)
        with self.assertRaises(fdt.InvalidDTB):
            build(kernel(), b'not a tree'.ljust(64, b'\0'))
        self.assert_refused('module bundle', kernel(), DTB, b'070701')

    def test_takes_a_deflated_bundle(self):
        # build_enchilada.py packs with --deflate: the phones' boot_a is 64 MiB.
        bundle = encode([('init', b'\x7fELF' * 3000), ('init.conf', b'sleep 1\n')])
        packed = deflate(bundle)
        self.assertEqual((packed[:8], len(packed) % 4096), (b'DROSSRZ1', 0))
        self.assertLess(len(packed), len(bundle))
        self.assertEqual(inflate(packed), bundle)
        self.assertEqual(unpack(packed)['init.conf'], b'sleep 1\n')
        self.assertEqual(abl_sim.load(build(kernel(), DTB, packed), 8).ramdisk, packed)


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
        self.late(boot_image(kernel() + DTB), 'DTBImgCheckAndAppendDT', 'DTB offset is NULL. Error: Device Tree blob not found')

    def test_raw_blob_without_arm64_magic_takes_32_bit_path(self):
        self.late(boot_image(bytes(4096) + DTB), 'GZipPkgCheck', 'AArch32')

    def test_patched_kernel_header_is_not_simulated(self):
        self.late(boot_image(b'UNCOMPRESSED_IMG' + kernel() + DTB), 'GZipPkgCheck', 'matches on IDs')

    def test_headers_past_v1_are_not_simulated(self):
        for version in (2, 3):
            with self.subTest(version=version):
                self.late(patched(self.good(), header_version=version), 'BootLinux', 'matches on IDs')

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
        self.late(boot_image(gz(kernel(BUDGET + 4096)) + DTB), 'decompress', 'Output buffer full')

    def test_blob_as_long_as_the_output_space(self):
        self.late(boot_image(gz(kernel()) + DTB + bytes(BUDGET)), 'decompress', 'not enough')

    def test_runtime_image_size_reaches_the_dtb(self):
        self.late(boot_image(gz(kernel(image_size=BUDGET + 1)) + DTB), 'GZipPkgCheck', 'DTB header can get corrupted')
        self.assertTrue(abl_sim.load(boot_image(gz(kernel(image_size=BUDGET)) + DTB), 8).image)

    def test_ramdisk_shrinks_what_the_image_may_reach(self):
        ramdisk = bytes(0x1000000)
        img = boot_image(gz(kernel(image_size=BUDGET - 0x1000000 + 1)) + DTB, ramdisk)
        self.late(img, 'GZipPkgCheck', 'DTB header can get corrupted')
        self.assertTrue(abl_sim.load(boot_image(gz(kernel(image_size=BUDGET - 0x1000000)) + DTB, ramdisk), 8).image)

    def test_ramdisk_leaves_no_space_for_the_kernel(self):
        self.late(boot_image(good_kernel_blob(), bytes(BUDGET)), 'BootLinux', 'Not Enough space left')
        self.assertTrue(abl_sim.load(boot_image(good_kernel_blob(), bytes(BUDGET - 0x100000)), 8).image)

    def test_no_dtb_appended(self):
        self.late(boot_image(gz(kernel())), 'DTBImgCheckAndAppendDT', 'beyond the image size')

    def test_truncated_dtb(self):
        self.late(boot_image(gz(kernel()) + DTB[:-1]), 'DTBImgCheckAndAppendDT', 'beyond the image size')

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

    def test_dtb_over_its_room(self):
        big = edit_tree(lambda tree: tree.root.set('padding', bytes(DTB_ROOM + 4096)))
        self.late(boot_image(gz(kernel()) + big), 'DeviceTreeAppended', 'Tag size is over the limit')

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
        near = edit_tree(lambda tree: tree.root.set('padding', bytes(DTB_ROOM + 4096 - len(DTB) - 48)))
        self.assertLessEqual(len(near), DTB_ROOM + 4096)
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

    def test_chosen_gets_bootargs_seeds_and_initrd(self):
        chosen = fdt.parse(self.loaded().dtb).find('/chosen')
        ramdisk_addr = layout(len(BUNDLE))[0]
        self.assertIn('androidboot.verifiedbootstate=orange', chosen.string('bootargs'))
        self.assertEqual(len(chosen.props['kaslr-seed']), 8)
        self.assertEqual(len(chosen.props['rng-seed']), 512)
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-start'])[0], ramdisk_addr)
        self.assertEqual(struct.unpack('>Q', chosen.props['linux,initrd-end'])[0], ramdisk_addr + len(BUNDLE))
        self.assertEqual(chosen.string('stdout-path'), 'serial0:115200n8')
        self.assertEqual(list(chosen.props)[:5], ['linux,initrd-end', 'linux,initrd-start', 'kaslr-seed', 'rng-seed', 'bootargs'])

    def test_memory_gets_ddr_details(self):
        memory = fdt.parse(self.loaded().dtb).find('/memory')
        self.assertEqual(memory.cells('ddr_device_type'), (7,))
        for name in ('ddr_device_rank_ch0', 'ddr_device_rank_ch1', 'ddr_device_hbb_ch0_rank0', 'ddr_device_hbb_ch0_rank1',
                     'ddr_device_hbb_ch1_rank0', 'ddr_device_hbb_ch1_rank1'):
            self.assertEqual(len(memory.props[name]), 4, name)
        self.assertEqual(memory.string('device_type'), 'memory')

    def test_no_ramdisk_no_initrd_properties(self):
        chosen = fdt.parse(self.loaded(ramdisk=b'').dtb).find('/chosen')
        self.assertNotIn('linux,initrd-start', chosen.props)
        self.assertNotIn('linux,initrd-end', chosen.props)

    def test_seed_is_fresh_each_boot(self):
        seed = lambda: fdt.parse(self.loaded().dtb).find('/chosen').props
        first, second = seed(), seed()
        self.assertNotEqual(first['kaslr-seed'], second['kaslr-seed'])
        self.assertNotEqual(first['rng-seed'], second['rng-seed'])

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
            self.assertEqual((manifest['kernel_entry'], manifest['dtb_addr']), (0x80080000, 0x853fe000))

    def test_v0_and_v1_both_load(self):
        for version in (0, 1):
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
