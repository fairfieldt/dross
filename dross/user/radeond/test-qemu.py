#!/usr/bin/env python3
"""radeond on QEMU's ATI RV100 (`-vga none -device ati-vga,model=rv100`, PCI 1002:5159), in a 112 MB Pentium PC like
the VAIO: boots the bundle tests/qemu.conf makes, and at each `radeond-check: shown` line in the kernel's log takes a
screendump through QEMU's monitor (QMP) and compares it, pixel for pixel, with the pattern radeond-check draws. Runs
on an x86_64 Linux machine with KVM, never under TCG on the Mac; `--accel tcg` runs QEMU's own Pentium there, which
faults on any instruction a Pentium lacks.

  i586/build.sh bundle radeond user/radeond/tests/qemu.conf pcid radeond radeond=radeond-check
  user/radeond/test-qemu.py target/i586/radeond.kernel target/i586/radeond.bundle OUT [--accel kvm|tcg]

The run passes when the nine screendumps (after the first PRESENT; with the hardware cursor at three places; with
the 2D engine's black rectangle and copied tile; with the check's panel of numbers for the machine's camera, at the top
right; after init restarts radeond; after init kills it; after the check releases the display) are the pattern, with
the engine's changes where the check made them, the panel in its colours and the cursor where it says it is, the log has radeond's and the check's lines in order and no failure, and the guest ends through the debug exit
port with the kernel's "ok". OUT gets the kernel's log and the screendumps as PNGs.

The engine's results on the screen show only because radeond rewrites a word of each page the engine wrote there:
QEMU's ati-vga marks the wrong memory changed for a surface not at the start of video memory (ati_2d.c), so its
display would keep the old picture. radeond-check reads every result back besides.

What QEMU can't show: its ati-vga takes the mode from the CRTC's display sizes, pitch, offset and pixel format alone.
It ignores the PLL (which reads as 0, so radeond programs it on every run), the sync and blanking timing, the panel
scaler and the palette, has no flat panel, and its video BIOS has none of the tables an ATI BIOS has.

Nor the cursor's picture: QEMU's cursor is only the 2-bit AND/XOR one (hw/display/ati.c, `ati_cursor_draw_line`), and
radeond sets the 32-bit ARGB one that xf86-video-ati and Linux use. With `guest_hwcursor=true` QEMU draws what it
reads at the cursor's offset as 2-bit pixels, most of them opaque black, in a 64x64 square at the cursor's position,
and starts that square at 0 where radeond moves the image's origin off the left or top edge (it reads CUR_HORZ_VERT_OFF
only to shift its offset). So the test checks where the square is and that it is drawn, which shows the position,
the enable bit and the image's offset, and that every pixel outside it is the pattern; not the shapes' pixels."""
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
CURSOR = 64
# The log's lines that must appear, in this order.
EXPECTED = [
    "radeond: BIOS PLL: ",
    "radeond: no panel; CVT reduced blanking for the graph's size: 1280x600 at 53250 kHz",
    "radeond: set 1280x600, 32 bits, pitch 1280, at 0xd11000 of 16777216 bytes of video memory",
    "radeond: cursor: 7 shapes at 0xcf5000, shown from the window server's first frame",
    "radeond: engine: a heap of 10268 KiB at 0x2ee000, below the cursor; video memory at 0x0 for the engine "
    "(MC_FB_LOCATION 0x0); on QEMU, rewriting a word a page of what it writes on the surface",
    "radeond: 1002:5159 at ",
    "radeond-check: drew the pattern on 1280x600, pitch 1280, frame 1",
    "radeond-check: shown: the pattern, no cursor",
    "radeond-check: shown: the pattern, cursor at 200,100",
    "radeond-check: shown: the pattern, cursor at ",
    "radeond-check: shown: the pattern, cursor at 1000,500",
    "radeond-check: engine: a heap of 10268 KiB, 4 bytes a pixel, offsets in 1024 and pitches in 64 bytes",
    "radeond-check: engine: fills and copies in the heap as the CPU does them, and a fill past it refused",
    "radeond-check: shown: the pattern, the engine's black 200x100 at 300,200 and the top left tile copied to 768,300, "
    "cursor at 1000,500",
    "radeond-check: engine: a 640x480 copy from the heap took ",
    "radeond-check: shown: the pattern and the numbers, cursor at 1000,500",
    "radeond-check: gart: no staging memory (QEMU has no GART",
    "radeond: stopping, handing over the lease: Ok(())",
    "radeond: the registers already hold 1280x600 at 0xd11000; run 2 keeps the picture",
    "radeond: cursor: 7 shapes at 0xcf5000, as the last run left it",
    "radeond: resumed the scanout lease, held 1, frame 1",
    "radeond-check: engine: at work after the restart",
    "radeond-check: the lease carried over the restart, frame 2",
    "radeond-check: shown: the pattern after a restart, cursor at 1000,500",
    "radeond: the registers already hold 1280x600 at 0xd11000; run 3 keeps the picture",
    "radeond: cursor: 7 shapes at 0xcf5000, as the last run left it",
    "radeond-check: engine: at work after the crash",
    "radeond-check: after a crash, the lease ended and a new one holds the same pattern, frame 1",
    "radeond-check: shown: the pattern after a crash, cursor at 1000,500",
    "radeond-check: shown: the pattern after a release, no cursor",
    "radeond-check: passed",
    "init: all checks passed",
]
FAILURES = ["panicked", "radeond: leaving the BIOS's mode", "radeond: no RV100", "check failed", "radeond: no engine",
            "radeond: engine: no progress"]


def pattern():
    """radeond-check's picture as RGB bytes: x in red, y in green, which 256-pixel tile in blue."""
    rows = []
    for y in range(HEIGHT):
        row = bytearray(WIDTH * 3)
        row[0::3] = bytes(x & 0xff for x in range(WIDTH))
        row[1::3] = bytes([y & 0xff]) * WIDTH
        row[2::3] = bytes(((x >> 8) * 32 + (y >> 8) * 16) & 0xff for x in range(WIDTH))
        rows.append(bytes(row))
    return b''.join(rows)


def engine_picture(plain):
    """The pattern with the engine's changes radeond-check makes: the top left 256x256 tile copied to (768, 300), then
    a black 200x100 rectangle at (300, 200)."""
    picture = bytearray(plain)
    for y in range(256):
        start = ((300 + y) * WIDTH + 768) * 3
        picture[start:start + 256 * 3] = plain[y * WIDTH * 3:(y * WIDTH + 256) * 3]
    for y in range(200, 300):
        picture[(y * WIDTH + 300) * 3:(y * WIDTH + 500) * 3] = bytes(200 * 3)
    return bytes(picture)


# The check's panel of numbers (radeond-check's `panel`) on QEMU: three rows at the top right, in black, white and the
# rows' colours (yellow, grey).
PANEL = (WIDTH - 560, 0, WIDTH, 20 + 3 * 70)
PANEL_COLOURS = {bytes.fromhex(c) for c in ('000000', 'ffffff', 'ffff00', '808080')}


def panel(pixels):
    """Why the panel isn't there in a screendump, or None."""
    left, top, right, bottom = PANEL
    seen = {pixels[(y * WIDTH + x) * 3:(y * WIDTH + x) * 3 + 3] for y in range(top, bottom) for x in range(left, right)}
    if seen - PANEL_COLOURS:
        return f'the panel has colours it doesn\'t draw: {sorted(c.hex() for c in seen - PANEL_COLOURS)[:4]}'
    if seen != PANEL_COLOURS:
        return f'the panel lacks {sorted(c.hex() for c in PANEL_COLOURS - seen)}'
    return None


def masked(expected, pixels):
    """The pattern with the panel's pixels as the screendump has them."""
    out = bytearray(expected)
    left, top, right, bottom = PANEL
    for y in range(top, bottom):
        out[(y * WIDTH + left) * 3:(y * WIDTH + right) * 3] = pixels[(y * WIDTH + left) * 3:(y * WIDTH + right) * 3]
    return bytes(out)


def cursor_square(what):
    """Where QEMU draws the cursor for a `shown` line, clipped to the screen, as (left, top, right, bottom); or None."""
    found = re.search(r'cursor at (-?\d+),(-?\d+)', what)
    if not found:
        return None
    # QEMU starts the square at 0 where the image's origin moves off the edge (the docstring).
    left, top = max(int(found[1]), 0), max(int(found[2]), 0)
    return left, top, min(left + CURSOR, WIDTH), min(top + CURSOR, HEIGHT)


def compare(pixels, expected, what):
    """What differs between a screendump and the pattern with the cursor's square where `what` says: nothing, or why."""
    square = cursor_square(what)
    inside = lambda i: square and square[0] <= i % WIDTH < square[2] and square[1] <= i // WIDTH < square[3]
    changed = [i for i in range(WIDTH * HEIGHT) if pixels[i * 3:i * 3 + 3] != expected[i * 3:i * 3 + 3]]
    outside = [i for i in changed if not inside(i)]
    if outside:
        first = outside[0]
        return (f'{len(outside)} pixels outside the cursor differ from the pattern, the first at '
                f'({first % WIDTH}, {first // WIDTH}): {pixels[first * 3:first * 3 + 3].hex()} for '
                f'{expected[first * 3:first * 3 + 3].hex()}')
    if not square:
        return None
    left, top, right, bottom = square
    drawn = {(i % WIDTH, i // WIDTH) for i in changed}
    area = (right - left) * (bottom - top)
    if len(drawn) * 2 < area:
        return f'the cursor drew {len(drawn)} of the {area} pixels of its square at ({left}, {top})'
    # The square's own edges: something drawn in its first and last row and column.
    edges = {'top': any((x, top) in drawn for x in range(left, right)),
             'bottom': any((x, bottom - 1) in drawn for x in range(left, right)),
             'left': any((left, y) in drawn for y in range(top, bottom)),
             'right': any((right - 1, y) in drawn for y in range(top, bottom))}
    missing = [edge for edge, seen in edges.items() if not seen]
    return f'nothing drawn on the {", ".join(missing)} edge of the cursor at ({left}, {top})' if missing else None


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
    arguments = parser.parse_args()
    out = arguments.out
    out.mkdir(parents=True, exist_ok=True)
    log = out / f'radeond-{arguments.accel}.serial.log'
    log.write_bytes(b'')
    socket_path = out / 'qmp.sock'
    socket_path.unlink(missing_ok=True)
    qemu = subprocess.Popen(
        ['qemu-system-i386', '-machine', f'pc,accel={arguments.accel}', '-cpu', 'pentium', '-m', '112', '-display', 'none',
         '-vga', 'none', '-device', 'ati-vga,model=rv100,guest_hwcursor=true', '-serial', f'file:{log}', '-no-reboot',
         '-device', 'isa-debug-exit,iobase=0xf4,iosize=0x04', '-qmp', f'unix:{socket_path},server=on,wait=off',
         '-kernel', str(arguments.kernel), '-initrd', str(arguments.bundle)])
    expected = pattern()
    engine = engine_picture(expected)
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
                dump = out / f'shown-{shown}-{arguments.accel}.ppm'
                monitor.command('screendump', filename=str(dump))
                fields = re.match(rb'P6\s+(\d+)\s+(\d+)\s+255\s', data := dump.read_bytes())
                width, height, pixels = int(fields[1]), int(fields[2]), data[fields.end():]
                dump.unlink()
                picture = dump.with_suffix('.png')
                png(picture, width, height, pixels)
                what = marks[shown - 1].split('radeond-check: shown: ', 1)[1]
                if (width, height) != (WIDTH, HEIGHT):
                    problems.append(f'{picture.name} ({what}) is {width}x{height}')
                elif 'the numbers' in what and (problem := panel(pixels)):
                    problems.append(f'{picture.name} ({what}): {problem}')
                elif problem := compare(pixels, engine if "the engine's" in what
                                        else masked(expected, pixels) if 'the numbers' in what else expected, what):
                    problems.append(f'{picture.name} ({what}): {problem}')
                else:
                    print(f'test-qemu.py: {picture.name} ({what}): the pattern'
                          + (", with the engine's changes" if "the engine's" in what else '')
                          + (f', and the cursor drawn at {cursor_square(what)[:2]}' if cursor_square(what) else ''))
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
    for line in EXPECTED:
        found = text.find(line, at)
        if found < 0:
            problems.append(f'no "{line}" after the log\'s offset {at}')
            break
        at = found + len(line)
    problems += [f'the log has "{mark}"' for mark in FAILURES if mark in text]
    if shown != 9:
        problems.append(f'{shown} screendumps, not 9')
    for problem in problems:
        print(f'test-qemu.py: {problem}', file=sys.stderr)
    print(f'test-qemu.py: {"failed" if problems else "passed"} ({log})')
    sys.exit(1 if problems else 0)


if __name__ == '__main__':
    main()
