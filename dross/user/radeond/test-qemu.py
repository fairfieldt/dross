#!/usr/bin/env python3
"""radeond on QEMU's ATI RV100 (`-vga none -device ati-vga,model=rv100`, PCI 1002:5159), in a 112 MB Pentium PC like
the VAIO: boots the bundle tests/qemu.conf makes, and at each `radeond-check: shown` line in the kernel's log takes a
screendump through QEMU's monitor (QMP) and compares it, pixel for pixel, with the pattern radeond-check draws. Runs
on an x86_64 Linux machine with KVM, never under TCG on the Mac; `--accel tcg` runs QEMU's own Pentium there, which
faults on any instruction a Pentium lacks.

  i586/build.sh bundle radeond user/radeond/tests/qemu.conf pcid radeond radeond=radeond-check
  user/radeond/test-qemu.py target/i586/radeond.kernel target/i586/radeond.bundle OUT [--accel kvm|tcg]

With `--bits 16` it checks tests/qemu-16.conf's bundle instead, whose %depth=18 gives the 18-bit panel the VAIO has and
so RGB565 scanout: the pattern as radeond-check writes it (each channel's top bits) and QEMU shows it (those bits
repeated down).

  i586/build.sh bundle radeond16 user/radeond/tests/qemu-16.conf pcid radeond radeond=radeond-check
  user/radeond/test-qemu.py target/i586/radeond16.kernel target/i586/radeond16.bundle OUT --bits 16

The run passes when the three screendumps (after the first PRESENT, after init restarts radeond, after init kills it)
are the pattern, the log has radeond's and the check's lines in order and no failure, and the guest ends through the
debug exit port with the kernel's "ok". OUT gets the kernel's log and the screendumps as PNGs.

What QEMU can't show: its ati-vga takes the mode from the CRTC's display sizes, pitch, offset and pixel format alone.
It ignores the PLL (which reads as 0, so radeond programs it on every run), the sync and blanking timing, the panel
scaler and the palette, has no flat panel, and its video BIOS has none of the tables an ATI BIOS has."""
import argparse
import json
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import time
import zlib

WIDTH, HEIGHT = 1280, 600
# Where radeond puts the surface in QEMU's 16 MiB of video memory, by the pixels' bits: the end of it, in whole tiles.
OFFSETS = {32: 0xd11000, 16: 0xe88000}


def expected(bits):
    """The log's lines that must appear, in this order."""
    at = f'{OFFSETS[bits]:#x}'
    return [
        "radeond: BIOS PLL: ",
        "radeond: no panel; CVT reduced blanking for the graph's size: 1280x600 at 53250 kHz",
        f"radeond: set 1280x600, {bits} bits, pitch 1280, at {at} of 16777216 bytes of video memory",
        "radeond: 1002:5159 at ",
        f"radeond-check: drew the pattern on 1280x600, pitch 1280, {bits} bits, frame 1",
        "radeond-check: shown: the pattern",
        "radeond: stopping, handing over the lease: Ok(())",
        f"radeond: the registers already hold 1280x600 at {at}; run 2 keeps the picture",
        "radeond: resumed the scanout lease, held 1, frame 1",
        "radeond-check: the lease carried over the restart, frame 2",
        "radeond-check: shown: the pattern after a restart",
        f"radeond: the registers already hold 1280x600 at {at}; run 3 keeps the picture",
        "radeond-check: after a crash, the lease ended and a new one holds the same pattern, frame 1",
        "radeond-check: shown: the pattern after a crash",
        "radeond-check: passed",
        "init: all checks passed",
    ]
FAILURES = ["panicked", "radeond: leaving the BIOS's mode", "radeond: no RV100", "check failed"]


def pattern(bits=32):
    """radeond-check's picture as RGB bytes: x in red, y in green, which 256-pixel tile in blue. At 16 bits, what
    QEMU's screendump shows of RGB565: each channel's top 5 or 6 bits, repeated down into the low ones."""
    def level(value, keep):
        if bits == 32:
            return value & 0xff
        top = (value & 0xff) >> (8 - keep)
        return (top << (8 - keep) | top >> (2 * keep - 8)) & 0xff
    rows = []
    for y in range(HEIGHT):
        row = bytearray(WIDTH * 3)
        row[0::3] = bytes(level(x, 5) for x in range(WIDTH))
        row[1::3] = bytes([level(y, 6)]) * WIDTH
        row[2::3] = bytes(level((x >> 8) * 32 + (y >> 8) * 16, 5) for x in range(WIDTH))
        rows.append(bytes(row))
    return b''.join(rows)


def png(path, width, height, pixels):
    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    rows = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    header = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(rows, 9))
                     + chunk(b'IEND', b''))


class Monitor:
    """QEMU's QMP socket: one command at a time, events set aside."""

    def __init__(self, path):
        self.channel = socket.socket(socket.AF_UNIX)
        for _ in range(100):
            try:
                self.channel.connect(str(path))
                break
            except OSError:
                time.sleep(0.05)
        else:
            raise SystemExit('test-qemu.py: QEMU did not open its monitor')
        self.received = b''
        self.message()
        self.command('qmp_capabilities')

    def message(self):
        while b'\n' not in self.received:
            data = self.channel.recv(65536)
            if not data:
                raise SystemExit('test-qemu.py: QEMU closed its monitor')
            self.received += data
        line, _, self.received = self.received.partition(b'\n')
        return json.loads(line)

    def command(self, name, **arguments):
        self.channel.sendall(json.dumps({'execute': name, 'arguments': arguments}).encode() + b'\n')
        while 'event' in (message := self.message()):
            pass
        if 'error' in message:
            raise SystemExit(f'test-qemu.py: {name}: {message["error"]["desc"]}')
        return message['return']


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('kernel', type=Path)
    parser.add_argument('bundle', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--accel', choices=['kvm', 'tcg'], default='kvm')
    parser.add_argument('--bits', type=int, choices=[32, 16], default=32,
                        help="the scanout's pixels: 16 for tests/qemu-16.conf's bundle")
    arguments = parser.parse_args()
    out = arguments.out
    out.mkdir(parents=True, exist_ok=True)
    log = out / f'radeond-{arguments.bits}-{arguments.accel}.serial.log'
    log.write_bytes(b'')
    socket_path = out / 'qmp.sock'
    socket_path.unlink(missing_ok=True)
    qemu = subprocess.Popen(
        ['qemu-system-i386', '-machine', f'pc,accel={arguments.accel}', '-cpu', 'pentium', '-m', '112', '-display', 'none',
         '-vga', 'none', '-device', 'ati-vga,model=rv100', '-serial', f'file:{log}', '-no-reboot',
         '-device', 'isa-debug-exit,iobase=0xf4,iosize=0x04', '-qmp', f'unix:{socket_path},server=on,wait=off',
         '-kernel', str(arguments.kernel), '-initrd', str(arguments.bundle)])
    shows = pattern(arguments.bits)
    problems = []
    try:
        monitor = Monitor(socket_path)
        deadline = time.monotonic() + (120 if arguments.accel == 'kvm' else 600)
        shown = 0
        while qemu.poll() is None:
            if time.monotonic() > deadline:
                problems.append('timed out')
                break
            lines = log.read_bytes().decode(errors='replace').split('\n')[:-1]
            marks = [line for line in lines if 'radeond-check: shown: ' in line]
            if len(marks) > shown:
                shown += 1
                dump = out / f'shown-{shown}-{arguments.bits}-{arguments.accel}.ppm'
                monitor.command('screendump', filename=str(dump))
                fields = re.match(rb'P6\s+(\d+)\s+(\d+)\s+255\s', data := dump.read_bytes())
                width, height, pixels = int(fields[1]), int(fields[2]), data[fields.end():]
                dump.unlink()
                picture = dump.with_suffix('.png')
                png(picture, width, height, pixels)
                what = marks[shown - 1].split('radeond-check: shown: ', 1)[1]
                if (width, height) != (WIDTH, HEIGHT):
                    problems.append(f'{picture.name} ({what}) is {width}x{height}')
                elif pixels != shows:
                    wrong = [i for i in range(WIDTH * HEIGHT) if pixels[i * 3:i * 3 + 3] != shows[i * 3:i * 3 + 3]]
                    first = wrong[0]
                    problems.append(f'{picture.name} ({what}): {len(wrong)} pixels differ, the first at '
                                    f'({first % WIDTH}, {first // WIDTH}): {pixels[first * 3:first * 3 + 3].hex()} '
                                    f'for {shows[first * 3:first * 3 + 3].hex()}')
                else:
                    print(f'test-qemu.py: {picture.name} ({what}): all {WIDTH * HEIGHT} pixels are the pattern')
            time.sleep(0.1)
        status = qemu.wait(10)
    finally:
        if qemu.poll() is None:
            qemu.kill()
        socket_path.unlink(missing_ok=True)
    # The debug exit port gives (value << 1) | 1: 33 for the kernel's "ok".
    if status != 33:
        problems.append(f'QEMU exited with {status}')
    text = log.read_bytes().decode(errors='replace')
    at = 0
    for line in expected(arguments.bits):
        found = text.find(line, at)
        if found < 0:
            problems.append(f'no "{line}" after the log\'s offset {at}')
            break
        at = found + len(line)
    problems += [f'the log has "{mark}"' for mark in FAILURES if mark in text]
    if shown != 3:
        problems.append(f'{shown} screendumps, not 3')
    for problem in problems:
        print(f'test-qemu.py: {problem}', file=sys.stderr)
    print(f'test-qemu.py: {"failed" if problems else "passed"} ({log})')
    sys.exit(1 if problems else 0)


if __name__ == '__main__':
    main()
