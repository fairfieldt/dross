#!/usr/bin/env python3
"""Host-only preflight/command tests; no UART, JTAG or board is accessed."""
import hashlib
import importlib.util
import io
from pathlib import Path
import os
import pty
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location('run_unmatched', Path(__file__).with_name('run-unmatched.py'))
RUN = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUN)


def image(memory_size=4096):
    payload = bytearray(64)
    struct.pack_into('<QQ', payload, 8, 0x200000, memory_size)
    payload[48:56] = b'RISCV\0\0\0'
    return payload


def bundle(names=(b'init',)):
    data = bytearray(4096 * (len(names) + 1))
    data[:8] = b'DROSSRV1'
    struct.pack_into('<Q', data, 8, len(names))
    for i, name in enumerate(names):
        start = 16 + 80 * i
        data[start:start + len(name)] = name
        struct.pack_into('<QQ', data, start + 64, 4096 * (i + 1), 1)
    return data


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).parent / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class TypedCleanupTests(unittest.TestCase):
    class Console:
        def __init__(self, failure=None, cleanup_failure=None):
            self.writes=[];self.waits=[];self.failure=failure;self.cleanup_failure=cleanup_failure
        def write(self,data): self.writes.append(data)
        def until(self,marker,timeout):
            self.waits.append((marker,timeout))
            if marker==b"CHECK" and self.failure is not None: raise self.failure
            if marker==b"rv64: shutdown unavailable; halted (success)" and self.cleanup_failure is not None: raise self.cleanup_failure
            return marker

    @patch.object(RUN.time, 'sleep')
    def test_success_stops_once(self,sleep):
        c=self.Console();self.assertIn(b'halted (success)',RUN.typed_session(c,['x=>CHECK']))
        self.assertEqual(c.writes,[b'x',b'\r',b'\x04']);self.assertEqual(c.waits[-1][1],60)

    @patch.object(RUN.time, 'sleep')
    def test_assertion_and_timeout_attempt_cleanup_but_preserve_original(self,sleep):
        for error in (AssertionError('callback'),TimeoutError('close wait')):
            c=self.Console(error)
            with self.assertRaises(type(error)) as caught: RUN.typed_session(c,['x=>CHECK'])
            self.assertIs(caught.exception,error);self.assertEqual(c.writes.count(b'\x04'),1)
            self.assertEqual(c.waits[-1],(b'rv64: shutdown unavailable; halted (success)',60))

    @patch.object(RUN.time, 'sleep')
    def test_cleanup_failure_preserves_original(self,sleep):
        original=AssertionError('callback');c=self.Console(original,TimeoutError('halt'))
        with self.assertRaises(AssertionError) as caught: RUN.typed_session(c,['x=>CHECK'])
        self.assertIs(caught.exception,original);self.assertEqual(c.writes.count(b'\x04'),1)

    @patch.object(RUN.time, 'sleep')
    def test_normal_stop_timeout_is_not_retried(self,sleep):
        c=self.Console(cleanup_failure=TimeoutError('halt'))
        with self.assertRaises(TimeoutError): RUN.typed_session(c,['x=>CHECK'])
        self.assertEqual(c.writes.count(b'\x04'),1)


class NetworkBootTests(unittest.TestCase):
    def test_tftp_request_and_options(self):
        serve = load('serve', 'uboot/serve.py')
        request = serve.parse_rrq(b'\x00\x01name\x00octet\x00blksize\x001468\x00windowsize\x00100\x00tsize\x000\x00')
        self.assertEqual(request[:2], ('name', 'octet'))
        self.assertEqual(serve.negotiate(request[2], 5000), (1468, 64, {'blksize': '1468', 'windowsize': '64', 'tsize': '5000'}))
        self.assertIsNone(serve.parse_rrq(b'\0\1name\0'))
        self.assertEqual(serve.block_count(5000, 1468), 4)
        self.assertEqual(serve.block_count(2936, 1468), 3)

    def test_card_writes_stay_in_the_reserved_range_and_on_blank_or_earlier_blocks(self):
        install = load('install', 'uboot/install.py')
        install.check_range(62000000, 200000)
        for lba, count in ((61999999, 2), (62199999, 2), (62000000, 0), (0, 34), (62333919, 33)):
            with self.assertRaises(ValueError):
                install.check_range(lba, count)
        self.assertTrue(install.may_overwrite(bytes(4096)))
        self.assertTrue(install.may_overwrite(image()))
        self.assertFalse(install.may_overwrite(bytes(100) + b'x'))


class StaleUartTests(unittest.TestCase):
    def setUp(self):
        self.board, device = pty.openpty()
        self.addCleanup(os.close, self.board)
        self.log = io.BytesIO()
        self.console = RUN.netboot.Console(os.ttyname(device), self.log)
        self.addCleanup(self.console.close)
        os.close(device)

    def test_stale_failure_text_does_not_fail_the_run(self):
        os.write(self.board, b'rv64: shutdown unavailable; halted (failure)\r\npanic on cpu 1: old\r\n')
        os.write(self.board, b'\r\nU-Boot SPL 2021.01\r\nHit any key to stop autoboot')
        self.console.start_of_boot(2)
        self.assertIn(b'Hit any key', self.console.until(b'Hit any key', 2))
        self.assertNotIn(b'halted (failure)', self.log.getvalue())
        self.assertIn(b'bytes from before this boot dropped', self.log.getvalue())

    def test_stale_success_text_does_not_satisfy_a_marker(self):
        os.write(self.board, b'rv-smoke: PASS\r\nhalted (success)\r\nHit any key\r\n=> \r\n')
        os.write(self.board, b'U-Boot SPL 2021.01\r\n')
        self.console.start_of_boot(2)
        with self.assertRaises(TimeoutError):
            self.console.until(b'rv-smoke: PASS', .3)

    def test_failure_in_this_boot_still_fails(self):
        os.write(self.board, b'U-Boot SPL 2021.01\r\npanic on cpu 1: new\r\n')
        self.console.start_of_boot(2)
        with self.assertRaisesRegex(RuntimeError, 'native failure'):
            self.console.until(b'never', 2)

    def test_no_banner_is_an_error(self):
        os.write(self.board, b'rv-smoke: PASS\r\n')
        with self.assertRaises(TimeoutError):
            self.console.start_of_boot(.3)


class BootHandoffTests(unittest.TestCase):
    def test_split_crc_arrow_is_not_a_bootloader_prompt(self):
        output = bytearray(b"crc32 for 84000000 ... 842d334f ==> ")
        self.assertFalse(RUN.marker_received(output, b"=> "))
        output.extend(b"7")
        self.assertFalse(RUN.marker_received(output, b"=> "))
        output.extend(b"03bee44\r\n")
        self.assertFalse(RUN.marker_received(output, b"=> "))
        output.extend(b"=> ")
        self.assertTrue(RUN.marker_received(output, b"=> "))
        self.assertTrue(RUN.marker_received(b"=> ", b"=> "))
        self.assertFalse(RUN.marker_received(b"==> 703bee44", b"=> "))
        self.assertTrue(RUN.marker_received(b"prefix PASS suffix", b"PASS"))

    def test_boot_commands_preserve_existing_no_initrd_and_use_hex_raw_size(self):
        self.assertEqual(RUN.boot_command().encode() + b'\r', b'booti 0x84000000 - 0x88000000\r')
        self.assertEqual(RUN.boot_command(741376), 'booti 0x84000000 0x90000000:b5000 0x88000000')
        self.assertEqual(RUN.INITRD_LOAD + 741376, 0x900b5000)
        for size in (0, -1, RUN.MAX_INITRD + 1):
            with self.assertRaises(ValueError):
                RUN.boot_command(size)

    def test_input_files_are_bounded_before_read(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / 'large'
            with path.open('wb') as out:
                out.truncate(RUN.MAX_INITRD + 1)
            with patch.object(Path, 'open') as read:
                with self.assertRaises(ValueError):
                    RUN.read_payload(path, RUN.MAX_INITRD, 'initrd')
                read.assert_not_called()
            with self.assertRaises(ValueError):
                RUN.read_payload(root, RUN.MAX_INITRD, 'initrd')

    def test_layout_bounds_and_image_declared_memory_overlap(self):
        RUN.validate_layout(image())
        RUN.validate_layout(image(), RUN.MAX_INITRD)
        for size in (0, -1, RUN.MAX_INITRD + 1):
            with self.assertRaises(ValueError):
                RUN.validate_layout(image(), size)
        with self.assertRaisesRegex(ValueError, 'overlapping'):
            RUN.validate_layout(image(0x4000000), 741376)
        for bad in (bytes(63), image(1)):
            with self.assertRaises(ValueError):
                RUN.validate_layout(bad, 741376)

    def test_bundle_rejects_entropy_and_invalid_ranges(self):
        RUN.validate_bundle(bundle())
        for data in (bundle((b'init', b'entropy.seed')), bundle((b'other',)), bundle((b'init', b'init')), bytes(4096)):
            with self.assertRaises(ValueError):
                RUN.validate_bundle(data)
        for field, value in ((8, 49), (80, 4097), (88, 99999999)):
            data = bundle()
            struct.pack_into('<Q', data, field, value)
            with self.assertRaises(ValueError):
                RUN.validate_bundle(data)
        data = bundle((b'init', b'other'))
        struct.pack_into('<Q', data, 16 + 80 + 64, 4096)
        with self.assertRaisesRegex(ValueError, 'overlapping'):
            RUN.validate_bundle(data)

    def test_evidence_collision_symlink_and_tcl_paths_fail_before_writes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            log = root / 'boot.log'
            paths = RUN.evidence_paths(log, True)
            self.assertEqual(paths[3], root / 'boot.initrd')
            self.assertEqual(paths[4], root / 'boot.server.log')
            self.assertEqual(list(root.iterdir()), [])
            paths[3].symlink_to(root / 'missing')
            with self.assertRaises(FileExistsError):
                RUN.evidence_paths(log, True)
            with self.assertRaises(ValueError):
                RUN.evidence_paths(root / 'boot.Image')
            for text in ('bad{path', 'bad\\path', 'bad\npath'):
                with self.assertRaises(ValueError):
                    RUN.evidence_paths(root / text)

    def test_private_keys_are_refused_before_serving(self):
        RUN.netboot.check_public(b'-----BEGIN PRIVATE KEY----- is just a string in a library', 'Image')
        key = b'-----BEGIN OPENSSH PRIVATE KEY-----\n' + b'A' * 70
        with self.assertRaisesRegex(ValueError, 'private key'):
            RUN.netboot.check_public(b'x' + key, 'Image')

    def test_only_listed_files_in_a_bundles_tar_may_hold_a_key(self):
        key = b'-----BEGIN PRIVATE KEY-----\n' + b'A' * 70
        def tar(*contents):
            out = io.BytesIO()
            with tarfile.open(fileobj=out, mode='w') as archive:
                for i, data in enumerate(contents):
                    info = tarfile.TarInfo(f'file{i}')
                    info.size = len(data)
                    archive.addfile(info, io.BytesIO(data))
            return out.getvalue()
        def packed(module):
            data = bundle()
            data = bytes(data[:4096]) + module
            data = bytearray(data + bytes(-len(data) % 4096))
            struct.pack_into('<QQ', data, 16 + 64, 4096, len(module))
            return bytes(data)
        listed = {hashlib.sha256(key).hexdigest()}
        RUN.netboot.check_public(packed(tar(key, b'other')), 'initrd', listed)
        for data in (packed(tar(key, b'other')), packed(tar(key + b'x'))):
            with self.assertRaisesRegex(ValueError, 'private key'):
                RUN.netboot.check_public(data, 'initrd')
        with self.assertRaisesRegex(ValueError, 'private key'):
            RUN.netboot.check_public(packed(tar(key, key + b'x')), 'initrd', listed)
        with self.assertRaisesRegex(ValueError, 'private key'):
            RUN.netboot.check_public(packed(key), 'initrd', listed)  # Not inside a tar.

    def test_seed_command_and_readback(self):
        seed = bytes(range(1, 33))
        self.assertTrue(RUN.netboot.seed_command(seed).startswith('fdt set /chosen rng-seed [01 02 03 '))
        self.assertTrue(RUN.netboot.seed_command(seed).endswith(' 20]'))
        cells = b' '.join(b'0x' + seed[i:i + 4].hex().encode() for i in range(0, 32, 4))
        self.assertTrue(RUN.netboot.readback_matches(b'rng-seed = <' + cells + b'>', seed))
        self.assertFalse(RUN.netboot.readback_matches(b'rng-seed = <' + cells + b'>', bytes(32)))
        self.assertFalse(RUN.netboot.readback_matches(b'not found', seed))

    def test_only_a_source_that_wont_last_needs_a_copy(self):
        self.assertTrue(RUN.lasts(Path('/Users/me/results/topic/boot.Image')))
        self.assertFalse(RUN.lasts(Path('/tmp/boot.Image')))
        self.assertFalse(RUN.lasts(Path('/Users/me/dross/target/dross-rv64.Image')))

    def test_main_rejects_seeded_bundle_and_existing_snapshot_before_hardware(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            kernel, initrd, log = root / 'kernel.Image', root / 'modules', root / 'run.log'
            kernel.write_bytes(image())
            args = ['run-unmatched.py', str(kernel), '--initrd', str(initrd), '--port', 'unused', '--log', str(log), '--expect', 'PASS']
            with patch.object(sys, 'argv', args), patch.object(RUN.netboot.os, 'open') as uart, patch.object(RUN, 'run_jtag') as jtag:
                initrd.write_bytes(bundle((b'init', b'entropy.seed')))
                with self.assertRaisesRegex(ValueError, 'seedless'):
                    RUN.main()
                initrd.write_bytes(bundle())
                evidence = log.with_suffix('.initrd')
                evidence.write_bytes(b'preserve')
                with self.assertRaises(FileExistsError):
                    RUN.main()
                self.assertEqual(evidence.read_bytes(), b'preserve')
                self.assertFalse(log.with_suffix('.Image').exists())
                uart.assert_not_called()
                jtag.assert_not_called()

    @unittest.skipUnless(shutil.which('tclsh'), 'Tcl interpreter unavailable')
    def test_monitor_script_verifies_and_resumes_on_load_or_verify_failure(self):
        script = RUN.monitor_load_script(Path('/tmp/modules'), RUN.INITRD_LOAD, verify=True)
        for failure in ('load', 'verify', None):
            with self.subTest(failure=failure):
                prefix = 'proc init {} {}; proc targets {args} {}; proc halt {} {}; proc shutdown {} {puts shutdown}; '
                for operation, command in (('load', 'load_image'), ('verify', 'verify_image')):
                    body = 'puts ' + operation
                    if operation == failure:
                        body += '; error {' + operation + ' failed}'
                    prefix += 'proc ' + command + ' {args} {' + body + '}; '
                prefix += 'proc resume {} {puts resumed}; '
                result = subprocess.run(['tclsh'], input=prefix + 'set code [catch {' + script + '} message]; puts [list $code $message]\n', text=True, capture_output=True, check=True)
                expected = ['load']
                if failure != 'load':
                    expected.append('verify')
                expected.append('resumed')
                expected += ['shutdown', '0 {}'] if failure is None else ['1 {' + failure + ' failed}']
                self.assertEqual(result.stdout.splitlines(), expected)
        self.assertIn('verify_image {' + str(Path('/tmp/modules').resolve()) + '} 0x90000000 bin', script)

    def test_monitor_timeout_attempts_private_hart_resume(self):
        calls = []
        def run(command, **kwargs):
            calls.append(command)
            if len(calls) == 1:
                raise subprocess.TimeoutExpired(command, 1)
            return subprocess.CompletedProcess(command, 0)
        with patch.object(RUN.subprocess, 'run', run):
            with self.assertRaises(subprocess.TimeoutExpired):
                RUN.run_jtag('config.cfg', io.BytesIO(), 'load command', 1, resume_on_failure=True)
        self.assertEqual(calls[1][-1], RUN.RESUME_MONITOR)


if __name__ == '__main__':
    unittest.main()
