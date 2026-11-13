#!/usr/bin/env python3
"""The taskbar's status icons on hallow, with nobody at it: boots a desktop built with `--wifi --screenshot-port PORT`
under an active gpuq lease (aarch64/apple/capture-network.py), then looks at the screen and clicks through
oscar-screenshot on the wired network. Opens each icon's panel, and in the Wi-Fi panel disconnects from the joined
network and joins it again (it's saved, so no password is typed). Pictures and the log go to --out.

    cargo xtask image hallow --out DIR --quake-data DATA -- --address 192.168.0.206/24 --gateway 192.168.0.1 \\
        --filesystem-uuid UUID --wifi --screenshot-port 5999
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
FACE = bytes([0xaa]) * 3


def ask(address, port, click=None, timeout=20):
    """The screen as (width, height, RGB bytes), after an optional click."""
    with socket.create_connection((address, port), timeout=timeout) as client:
        if click:
            client.sendall(b'click %d %d\n' % click)
        client.shutdown(socket.SHUT_WR)
        data = b''
        while chunk := client.recv(1 << 20):
            data += chunk
    magic, width, height, maximum, pixels = data.split(maxsplit=4)
    if magic != b'P6' or maximum != b'255' or len(pixels) != int(width) * int(height) * 3:
        raise RuntimeError('not a picture of the screen')
    return int(width), int(height), pixels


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
    parser.add_argument('--address', default='192.168.0.206')
    parser.add_argument('--also', action='append', default=[], help='another address of the machine to try, as its Wi-Fi one')
    parser.add_argument('--port', type=int, default=5999)
    parser.add_argument('--runtime', type=int, default=170)
    args = parser.parse_args()
    out = args.out.resolve()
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
        def shot(name, click=None):
            nonlocal count
            width, height, pixels = ask(args.address, args.port, click)
            count += 1
            shots.mkdir(parents=True, exist_ok=True)
            png(shots / f'{count:02}-{name}.png', width, height, pixels)
            return width, height, pixels
        # The desktop is up once the screenshot service answers.
        while True:
            if capture.poll() is not None or time.monotonic() > started + 110:
                say('FAIL: the screenshot service never answered')
                return
            try:
                ask(args.address, args.port, timeout=4)
                break
            except (OSError, RuntimeError, ValueError):
                time.sleep(2)
        say(f'screen reachable {time.monotonic() - started:.0f} s after start')
        # Wi-Fi joins a few seconds after the desktop appears.
        time.sleep(15)
        width, height, pixels = shot('desktop')
        def slot(pixels, index):
            return b''.join(pixels[((height - 24 + y) * width + 6 + 22 * index) * 3:][:48] for y in range(16))
        # Three slots: a fourth would sit under the tray's dividing line.
        icons = [index for index in range(3) if len(slot(pixels, index).replace(FACE, b'')) >= 48 and slot(pixels, index)[:3] == FACE]
        say(f'{width}x{height}, tray icons in slots {icons}')
        if icons != [0, 1, 2]:
            say('FAIL: expected three icons (wired, Wi-Fi, battery)')
        at = lambda index: (14 + 22 * index, height - 16)
        wired, wifi, battery = at(0), at(1), at(2)
        before = slot(pixels, 1)
        shot('battery-panel', battery)
        shot('battery-closed', battery)
        shot('network-panel', wired)
        shot('network-closed', wired)
        shot('wifi-panel', wifi)
        # The scan takes a few seconds on a real radio.
        time.sleep(8)
        shot('wifi-networks')
        # The joined network is the first row; its buttons are Forget and Disconnect.
        row, right_button = (60, height - 307), (250, height - 60)
        say(f'panels done {time.monotonic() - started:.0f} s after start')
        shot('wifi-row-chosen', row)
        shot('wifi-disconnected', right_button)
        time.sleep(3)
        _, _, pixels = shot('wifi-after-disconnect')
        say('Wi-Fi icon changed on disconnect' if slot(pixels, 1) != before else 'Wi-Fi icon unchanged after the disconnect click')
        # The network stays chosen, and is saved, so its button is now Join. The click is sent without waiting for a
        # picture, and what follows is watched from outside: a join takes the radio some seconds.
        clicked = time.monotonic()
        try:
            shot('wifi-join', (270, height - 60))
        except OSError as error:
            say(f'no picture with the join click: {error!r}')
        joined = False
        while time.monotonic() < clicked + 45 and capture.poll() is None:
            for address in [args.address, *args.also]:
                try:
                    _, _, pixels = ask(address, args.port, timeout=4)
                except (OSError, RuntimeError, ValueError) as error:
                    say(f'+{time.monotonic() - clicked:.0f} s {address}: {type(error).__name__}')
                    continue
                same = slot(pixels, 1) == before
                say(f'+{time.monotonic() - clicked:.0f} s {address}: answered, Wi-Fi icon {"as when joined" if same else "not joined"}')
                if same and not joined:
                    joined = True
                    width, height, pixels = shot('wifi-after-join')
            if joined:
                break
            time.sleep(3)
        if not joined:
            say('FAIL: the Wi-Fi icon did not return to joined within 45 s of the join click')
        shot('wifi-closed', wifi)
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
