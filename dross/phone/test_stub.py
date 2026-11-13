#!/usr/bin/env python3
"""Run the first-contact stub on stock QEMU virt under HVF and read back what it drew. Nothing here shows a phone would.

virt's RAM covers 0x9d400000 with -m 2G. virt answers PSCI on hvc, so most cases run a copy with that one instruction
changed. The phone's image has no hvc in it, and runs unchanged under virtualization=on, where virt answers on smc.
"""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import abl_sim
from mkboot import build

HERE = Path(__file__).parent
BOARD = os.environ.get('DROSS_PHONE_BOARD', 'fajita')
if BOARD not in ('fajita', 'enchilada'):
    raise ValueError('DROSS_PHONE_BOARD must be fajita or enchilada')
IMAGE = HERE.parent / ('target/phone-stub-enchilada.Image' if BOARD == 'enchilada' else 'target/phone-stub.Image')
DTB = (HERE / 'fixtures/sdm845-oneplus-fajita-dross.dtb').read_bytes()
QEMU = shutil.which('qemu-system-aarch64')
FRAMEBUFFER, WIDTH, HEIGHT, STRIDE = 0x9d400000, 1080, 2280 if BOARD == 'enchilada' else 2340, 4320
SIZE = HEIGHT * STRIDE
SCALE, CELL, LEFT, TOP = 5, 30, 75, (HEIGHT - 35) // 2
BACKGROUND, FAULT, NO_RESET = struct.pack('<I', 0xff006080), struct.pack('<I', 0xffa00000), struct.pack('<I', 0xffa000a0)
TEXT = struct.pack('<I', 0xffffffff)
SMC, HVC = 0xd4000003, 0xd4000002
DELAY = 10
SHIM_ADDR = 0x9c000000
BL_FIRST_CONTACT = 0x5c  # Where entry calls first_contact.
SOURCE = (HERE / 'stub/src/main.rs').read_text()
FONT = [bytes(int(value, 16) for value in row.split(', ')) for row in re.findall(r'^    \[(0x.*)\],$', SOURCE, re.M)]


def swap_word(image, old, new):
    words = [at for at in range(0, len(image) & ~3, 4) if struct.unpack_from('<I', image, at)[0] == old]
    assert len(words) == 1, words
    patched = bytearray(image)
    struct.pack_into('<I', patched, words[0], new)
    return bytes(patched), words[0]


def hvc_copy(image):
    return swap_word(image, SMC, HVC)[0]


def render(background, text):
    frame = bytearray(background * (WIDTH * HEIGHT))
    for i, char in enumerate(text):
        if char == ' ':
            continue
        for row, bits in enumerate(FONT[int(char, 16)]):
            for column in range(5):
                if bits >> (4 - column) & 1:
                    for y in range(SCALE):
                        at = (TOP + row * SCALE + y) * STRIDE + (LEFT + i * CELL + column * SCALE) * 4
                        frame[at:at + SCALE * 4] = TEXT * SCALE
    return bytes(frame)


def read_text(frame):
    """The line of hex, if the frame is exactly one background with that line at its place, and nothing else."""
    if len(frame) != SIZE:
        return None
    text = ''
    for cell in range((WIDTH - LEFT) // CELL):
        at = lambda row, column: (TOP + row * SCALE) * STRIDE + (LEFT + cell * CELL + column * SCALE) * 4
        bits = bytes(sum((frame[at(row, column):at(row, column) + 4] == TEXT) << (4 - column) for column in range(5))
                     for row in range(7))
        text += '%X' % FONT.index(bits) if bits in FONT else ' '
    text = text.rstrip()
    return text if text and frame == render(frame[:4], text) else None


class Run:
    """One guest, with its monitor."""

    def __init__(self, directory, name, image, addr, machine='virt,gic-version=3', dtb=None):
        directory = Path(directory)
        self.frame_path, self.socket_path = directory / f'{name}.frame', directory / f'{name}.mon'
        (directory / f'{name}.image').write_bytes(image)
        loader = [f'loader,file={directory / f"{name}.image"},addr={addr:#x},force-raw=on']
        shim = directory / f'{name}.shim'
        dtb_addr = 0
        if dtb:
            dtb_addr, dtb_path = dtb
            loader.append(f'loader,file={dtb_path},addr={dtb_addr:#x},force-raw=on')
        # ldr x0, =dtb; ldr x1, =image; br x1. -device loader sets PC and no other register, so this stands in for ABL.
        shim.write_bytes(struct.pack('<IIIIQQ', 0x58000080, 0x580000a1, 0xd61f0020, 0xd503201f, dtb_addr, addr))
        loader += [f'loader,file={shim},addr={SHIM_ADDR:#x},force-raw=on', f'loader,addr={SHIM_ADDR:#x},cpu-num=0']
        command = [QEMU, '-machine', machine, '-accel', 'hvf', '-cpu', 'host', '-m', '2G', '-smp', '1', '-display', 'none',
                   '-serial', 'null', '-nic', 'none', '-no-reboot', '-monitor', f'unix:{self.socket_path},server,nowait']
        for device in loader:
            command += ['-device', device]
        self.started = time.monotonic()
        log = directory / f'{name}.log'
        with log.open('wb') as stderr:
            self.child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr)
        self.monitor = socket.socket(socket.AF_UNIX)
        self.monitor.settimeout(5)
        for _ in range(100):
            try:
                self.monitor.connect(str(self.socket_path))
                break
            except OSError:
                time.sleep(.05)
        else:
            self.close()
            raise RuntimeError(f'QEMU did not start: {log.read_text()}')
        self.command('')

    def command(self, text):
        self.monitor.sendall(text.encode() + b'\n' if text else b'')
        seen = b''
        while b'(qemu) ' not in seen:
            seen += self.monitor.recv(65536)

    def read(self, addr, size):
        self.frame_path.unlink(missing_ok=True)
        self.command(f'pmemsave {addr:#x} {size} "{self.frame_path}"')
        return self.frame_path.read_bytes()

    def wait_for(self, background, timeout=25):
        """The frame, once it holds this background and a complete line. Returns (pixels, the 16 bytes after them, text)."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            data = self.read(FRAMEBUFFER, SIZE + 16)
            if data[:4] == background:
                text = read_text(data[:SIZE])
                if text:
                    return data[:SIZE], data[SIZE:], text
            time.sleep(.2)
        raise TimeoutError(f'no complete frame with background {background.hex()}')

    def wait_exit(self, timeout):
        code = self.child.wait(timeout)
        self.seconds = time.monotonic() - self.started
        return code

    def still_running_after(self, seconds):
        time.sleep(seconds)
        return self.child.poll() is None

    def close(self):
        self.child.kill()
        self.child.wait()
        self.monitor.close()


def normal_run(directory, name, image, addr, machine='virt,gic-version=3', dtb=None, background=BACKGROUND):
    run = Run(directory, name, image, addr, machine, dtb)
    try:
        frame, after, text = run.wait_for(background)
        return {'frame': frame, 'after': after, 'text': text, 'exit': run.wait_exit(DELAY + 15), 'seconds': run.seconds}
    finally:
        run.close()


def probe_run(directory):
    """The same registers from separate code: mrs each, stp them to memory, spin. Returns the words as the stub orders them."""
    code = struct.pack('<9I', 0xd5380001, 0xd53800a2, 0xd53b0023, 0xd5384244,  # midr, mpidr, ctr, currentel into x1 to x4.
                       0xd2b38200, 0xa9000801, 0xa9011003,  # movz x0, #0x9c100000; stp x1, x2, [x0]; stp x3, x4, [x0, #16].
                       0x14000000, 0xd503201f)  # b .
    run = Run(directory, 'probe', code, 0x80080000)
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            midr, mpidr, ctr, current_el = struct.unpack('<4Q', run.read(0x9c100000, 32))
            if midr:
                return [current_el, midr, mpidr, ctr]
            time.sleep(.05)
        raise TimeoutError('probe wrote nothing')
    finally:
        run.close()


def pipeline_run(directory, image):
    """The phone's path: mkboot, abl_sim, then QEMU places what load.json says."""
    out = Path(directory) / 'loaded'
    abl_sim.write(abl_sim.load(build(image, DTB), 8), out)
    manifest = json.loads((out / 'load.json').read_text())
    result = normal_run(directory, 'pipeline', (out / manifest['kernel']).read_bytes(), manifest['kernel_entry'],
                        dtb=(manifest['dtb_addr'], out / manifest['dtb']))
    return {**result, 'manifest': manifest}


def hold_run(directory, name, image, addr, background, hold=DELAY + 2):
    """A stub whose reset doesn't happen: the frame it ends on, and whether QEMU is still up after."""
    run = Run(directory, name, image, addr)
    try:
        frame, _, text = run.wait_for(background)
        return {'frame': frame, 'text': text, 'running': run.still_running_after(hold)}
    finally:
        run.close()


@unittest.skipUnless(sys.platform == 'darwin' and QEMU, 'needs QEMU under HVF')
class StubOnQemuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        subprocess.run([HERE / 'stub/build.sh', BOARD], check=True, capture_output=True)
        cls.phone = IMAGE.read_bytes()
        cls.virt = hvc_copy(cls.phone)
        faulting = bytearray(cls.virt)
        assert struct.unpack_from('<I', faulting, BL_FIRST_CONTACT)[0] >> 26 == 0b100101
        struct.pack_into('<I', faulting, BL_FIRST_CONTACT, 0)  # udf #0, so the vectors catch it.
        no_such_call, _ = swap_word(cls.virt, 0xd2800120, 0xd2801fe0)  # movz x0, #9 becomes #0xff, unknown to PSCI.
        cls.directory = tempfile.TemporaryDirectory(prefix='stub', dir='/tmp')
        where = cls.directory.name
        with ThreadPoolExecutor(8) as pool:
            cls.probe = pool.submit(probe_run, where)
            cls.pipeline = pool.submit(pipeline_run, where, cls.virt)
            cls.low = pool.submit(normal_run, where, 'low', cls.virt, 0x40201000)
            cls.odd = pool.submit(normal_run, where, 'odd', cls.virt, 0x7fff3000)
            cls.smc_el2 = pool.submit(normal_run, where, 'smc-el2', cls.phone, 0x80080000, 'virt,gic-version=3,virtualization=on')
            cls.smc_undefined = pool.submit(hold_run, where, 'smc-virt', cls.phone, 0x80080000, FAULT)
            cls.fault = pool.submit(normal_run, where, 'fault', bytes(faulting), 0x80080000, background=FAULT)
            cls.no_reset = pool.submit(hold_run, where, 'no-reset', no_such_call, 0x80080000, NO_RESET)
        for name in ('probe', 'pipeline', 'low', 'odd', 'smc_el2', 'smc_undefined', 'fault', 'no_reset'):
            setattr(cls, name, getattr(cls, name).result())

    @classmethod
    def tearDownClass(cls):
        cls.directory.cleanup()

    def fields(self, text):
        return [int(field, 16) for field in text.split()]

    def test_fills_the_frame_and_stops_at_its_end(self):
        result = self.pipeline
        self.assertEqual(result['frame'][:4], BACKGROUND)
        self.assertEqual(result['after'], bytes(16))

    def test_values_match_a_separate_read_of_the_registers(self):
        self.assertEqual([len(field) for field in self.pipeline['text'].split()], [2, 8, 10, 8])
        self.assertEqual(self.fields(self.pipeline['text']), self.probe)
        current_el, midr, mpidr, ctr = self.probe
        self.assertEqual(current_el, 0x4)  # EL1 under HVF, the level the phone is expected to enter at.
        self.assertEqual(midr >> 24, 0x61)  # Apple's implementer code, as HVF shows it.
        self.assertEqual(mpidr & 0xff00ffffff, 0)  # virt's CPU 0.

    def test_runs_from_any_4k_address_and_resets_after_the_delay(self):
        for name, result in (('0x80080000', self.pipeline), ('0x40201000', self.low), ('0x7fff3000', self.odd)):
            with self.subTest(name):
                self.assertEqual(result['text'], self.pipeline['text'])
                self.assertEqual(result['exit'], 0)
                self.assertGreaterEqual(result['seconds'], DELAY)
                self.assertLess(result['seconds'], DELAY + 15)

    def test_load_json_drove_the_pipeline_run(self):
        self.assertEqual(self.pipeline['manifest']['kernel_entry'], 0x80080000)
        self.assertEqual(self.pipeline['manifest']['dtb_addr'], 0x853fe000)

    def test_phone_image_has_smc_and_no_hvc(self):
        words = struct.unpack(f'<{len(self.phone) // 4}I', self.phone[:len(self.phone) & ~3])
        self.assertEqual(words.count(SMC), 1)
        self.assertEqual([word for word in words if word & 0xffe0001f == HVC], [])

    def test_phone_image_resets_where_virt_answers_on_smc(self):
        self.assertEqual(self.fields(self.smc_el2['text'])[0], 0x8)  # QEMU enters at EL2 here. Not the phone's entry level.
        self.assertEqual(self.smc_el2['exit'], 0)
        self.assertGreaterEqual(self.smc_el2['seconds'], DELAY)

    def test_phone_image_does_not_reset_where_virt_answers_on_hvc_only(self):
        # QEMU makes this smc undefined, so the vectors report it. If the image used hvc, QEMU would have exited.
        esr, elr, far = self.fields(self.smc_undefined['text'])
        self.assertEqual(esr >> 26, 0)
        self.assertEqual(struct.unpack_from('<I', self.phone, elr - 0x80080000)[0], SMC)
        self.assertTrue(self.smc_undefined['running'])

    def test_fault_shows_where_and_then_resets(self):
        esr, elr, far = self.fields(self.fault['text'])
        self.assertEqual(esr >> 26, 0)
        self.assertEqual(elr, 0x80080000 + BL_FIRST_CONTACT)
        self.assertEqual(self.fault['exit'], 0)
        self.assertGreaterEqual(self.fault['seconds'], DELAY)

    def test_refused_reset_shows_the_error_and_holds(self):
        self.assertEqual(self.no_reset['text'], 'F' * 16)  # PSCI NOT_SUPPORTED.
        self.assertTrue(self.no_reset['running'])


if __name__ == '__main__':
    unittest.main()
