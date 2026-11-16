#!/usr/bin/env python3
"""The taskbar's status icons on hallow, with nobody at it: boots a desktop built with `--wifi --screenshot-port PORT`
under an active gpuq lease (aarch64/apple/capture-network.py), then looks at the screen and clicks through
oscar-screenshot on the wired network. Opens each icon's panel, and in the Wi-Fi panel disconnects from the joined
network and joins it again (it's saved, so no password is typed). Pictures and the log go to --out.

    cargo xtask image hallow --out DIR --quake-data DATA -- --filesystem-uuid UUID --wifi --screenshot-port 5999
    desktop/tray/test-hallow.py --ticket N --inputs ../target/NAME --out ../results/NAME
"""
import argparse
from pathlib import Path
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64/apple'))
import hallow_host
FACE = bytes([0xaa]) * 3


def ask(address, port, crop=None, timeout=20):
    """The screen, or the part of it in `crop` (x, y, width, height), as (width, height, RGB bytes)."""
    with socket.create_connection((address, port), timeout=timeout) as client:
        if crop:
            client.sendall(b'crop %d %d %d %d\n' % crop)
        client.shutdown(socket.SHUT_WR)
        data = b''
        while chunk := client.recv(1 << 20):
            data += chunk
    magic, width, height, maximum, pixels = data.split(maxsplit=4)
    if magic != b'P6' or maximum != b'255' or len(pixels) != int(width) * int(height) * 3:
        raise RuntimeError('not a picture of the screen')
    return int(width), int(height), pixels


def tap(address, port, at, timeout=15):
    """A click with no picture back. True once the machine says it's done."""
    with socket.create_connection((address, port), timeout=timeout) as client:
        client.sendall(b'tap %d %d\n' % at)
        client.shutdown(socket.SHUT_WR)
        return client.recv(16).startswith(b'ok')


def png(path, width, height, pixels):
    rows = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(rows, 6)) + chunk(b'IEND', b''))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--inputs', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--address', help="default: the image's pinned wired address, else hallow's wired one once "
                        'it answers (hallow_host): the Wi-Fi steps take Wi-Fi down')
    parser.add_argument('--port', type=int, default=5999)
    parser.add_argument('--runtime', type=int, default=300)
    args = parser.parse_args()
    out = args.out.resolve()
    args.address = args.address or hallow_host.pinned((args.inputs / 'init.conf').read_text())
    capture = subprocess.Popen([sys.executable, str(ROOT / 'aarch64/apple/capture-network.py'), '--ticket', str(args.ticket),
                                '--inputs', str(args.inputs.resolve()), '--out', str(out), '--runtime', str(args.runtime),
                                '--no-camera', '--smc-session'], cwd=ROOT.parent)
    notes = []
    def say(text):
        print(text, flush=True)
        notes.append(text)
    def steps():
        started = time.monotonic()
        shots = out / 'screens'
        count = 0
        def shot(name, click=None, part=None):
            """A picture, of `part` of the screen if given, after an optional click. The click is sent once; the picture is asked for until it comes, as
            the wired network here can be slow or away for a while."""
            nonlocal count
            if click:
                for attempt in range(6):
                    try:
                        if tap(args.address, args.port, click):
                            break
                    except OSError as error:
                        # Not connected or not answered: it may or may not have been applied, which the picture shows.
                        say(f'{name}: tap {type(error).__name__}')
                        if not isinstance(error, (ConnectionRefusedError, socket.timeout)) and attempt:
                            break
                        time.sleep(3)
                time.sleep(1.5)
            for attempt in range(8):
                try:
                    width, height, pixels = ask(args.address, args.port, part, timeout=60)
                    break
                except (OSError, RuntimeError, ValueError) as error:
                    say(f'{name}: picture {type(error).__name__}')
                    time.sleep(4)
            else:
                raise RuntimeError(f'no picture for {name}')
            count += 1
            shots.mkdir(parents=True, exist_ok=True)
            png(shots / f'{count:02}-{name}.png', width, height, pixels)
            say(f'{name} at {time.monotonic() - started:.0f} s')
            return width, height, pixels
        # The desktop is up once the screenshot service answers.
        while True:
            if capture.poll() is not None or time.monotonic() > started + 110:
                say('FAIL: the screenshot service never answered')
                return
            try:
                args.address = args.address or hallow_host.wired()
                if args.address:
                    ask(args.address, args.port, timeout=4)
                    break
            except (OSError, RuntimeError, ValueError):
                pass
            time.sleep(2)
        say(f'screen reachable {time.monotonic() - started:.0f} s after start')
        # Wi-Fi joins a few seconds after the desktop appears.
        time.sleep(15)
        width, height, _ = shot('desktop')
        # From here on only the corner a step is about: whole pictures take this link many seconds each.
        left, right = (0, height - 440, 340, 440), (width - 340, height - 440, 340, 440)
        _, _, pixels = shot('tray', part=left)
        def slot(pixels, index):
            return b''.join(pixels[((440 - 24 + y) * 340 + 6 + 22 * index) * 3:][:48] for y in range(16))
        # Three slots: a fourth would sit under the tray's dividing line.
        icons = [index for index in range(3) if len(slot(pixels, index).replace(FACE, b'')) >= 48 and slot(pixels, index)[:3] == FACE]
        say(f'{width}x{height}, tray icons in slots {icons}')
        if icons != [0, 1, 2]:
            say('FAIL: expected three icons (wired, Wi-Fi, battery)')
        at = lambda index: (14 + 22 * index, height - 16)
        wired, wifi, battery = at(0), at(1), at(2)
        before = slot(pixels, 1)
        shot('wifi-panel', wifi, left)
        # The scan takes a few seconds on a real radio.
        time.sleep(8)
        shot('wifi-networks', part=left)
        # The joined network is the first row; its buttons are Forget and Disconnect.
        row, right_button = (60, height - 307), (250, height - 60)
        say(f'panels done {time.monotonic() - started:.0f} s after start')
        shot('wifi-row-chosen', row, left)
        shot('wifi-disconnected', right_button, left)
        time.sleep(3)
        _, _, pixels = shot('wifi-after-disconnect', part=left)
        say('Wi-Fi icon changed on disconnect' if slot(pixels, 1) != before else 'Wi-Fi icon unchanged after the disconnect click')
        # The network stays chosen, and is saved, so its button is now Join. The click is sent without waiting for a
        # picture, and what follows is watched from outside: a join takes the radio some seconds.
        shot('wifi-join', (270, height - 60), left)
        time.sleep(12)
        _, _, pixels = shot('wifi-after-join', part=left)
        say('Wi-Fi icon as when joined, after joining again' if slot(pixels, 1) == before else 'FAIL: Wi-Fi icon not as when joined, 12 s after the join click')
        shot('wifi-closed', wifi, left)
        shot('battery-panel', battery, left)
        shot('battery-closed', battery, left)
        shot('network-panel', wired, left)
        shot('network-closed', wired, left)
        # The clock, in local time, and its list of time zones.
        clock = (width - 36, height - 16)
        shot('time-zones', clock, right)
        shot('time-zones-closed', clock, right)
        say(f'steps done {time.monotonic() - started:.0f} s after start')
    def guarded():
        try:
            steps()
        except Exception as error:
            say(f'FAIL: {error!r}')
    worker = threading.Thread(target=guarded)
    worker.start()
    status = capture.wait()
    worker.join()
    (out / 'tray-steps.txt').write_text('\n'.join(notes) + '\n')
    logs = sorted(out.glob('network-log-*.log'))
    tray = [line for line in (logs[-1].read_text(errors='replace').splitlines() if logs else []) if 'tray:' in line or 'screenshot:' in line]
    (out / 'tray-log.txt').write_text('\n'.join(tray) + '\n')
    print('\n'.join(tray))
    sys.exit(status or any(note.startswith('FAIL') for note in notes))


if __name__ == '__main__':
    main()
