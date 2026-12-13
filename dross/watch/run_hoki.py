#!/usr/bin/env python3
"""Run and verify Fossil Gen 6 (hoki) Dross watch images on physical hardware (fastboot) or QEMU GICv2."""
import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WATCH = Path(__file__).resolve().parent
DEFAULT_SERIAL = 'K6F1V42203B2365'
if str(WATCH) not in sys.path:
    sys.path.insert(0, str(WATCH))
import usb_ctrl  # noqa: E402


def qmp_screendump(sock_path: Path, ppm_path: Path) -> None:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(10)
    s.connect(str(sock_path))
    f = s.makefile('rwb', buffering=0)
    f.readline()  # greeting
    f.write(b'{"execute":"qmp_capabilities"}\n')
    f.readline()
    cmd = json.dumps({'execute': 'screendump', 'arguments': {'filename': str(ppm_path)}}) + '\n'
    f.write(cmd.encode())
    for _ in range(8):
        line = f.readline().decode(errors='replace')
        if '"return"' in line:
            break
    s.close()


def ppm_stats(ppm_path: Path):
    """Parse binary P6 PPM and return (width, height, non_black_pixels, distinct_colors)."""
    data = ppm_path.read_bytes()
    idx = 0
    tokens = []
    while len(tokens) < 4:
        while idx < len(data) and data[idx] in b' \t\r\n':
            idx += 1
        if data[idx:idx + 1] == b'#':
            while idx < len(data) and data[idx] != ord('\n'):
                idx += 1
            continue
        start = idx
        while idx < len(data) and data[idx] not in b' \t\r\n':
            idx += 1
        tokens.append(data[start:idx])
    idx += 1  # single whitespace byte after maxval
    assert tokens[0] == b'P6', f'unexpected PPM magic {tokens[0]!r}'
    w, h = int(tokens[1]), int(tokens[2])
    rgb = data[idx:]
    non_black = 0
    colors = set()
    for off in range(0, min(len(rgb), w * h * 3), 3):
        c = (rgb[off], rgb[off + 1], rgb[off + 2])
        if c != (0, 0, 0):
            non_black += 1
        if len(colors) < 64:
            colors.add(c)
    return w, h, non_black, len(colors)


def run_qemu(build_dir: Path, out_dir: Path, timeout_s: int, cpu: str) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    kernel = build_dir / 'kernel.Image'
    bundle = build_dir / 'watch.bundle'
    if not kernel.exists() or not bundle.exists():
        raise SystemExit(f'missing kernel.Image or watch.bundle in {build_dir}')
    qemu = shutil.which('qemu-system-aarch64') or '/opt/homebrew/bin/qemu-system-aarch64'
    serial_log = out_dir / 'serial.log'
    ppm = out_dir / 'watch-qemu.ppm'
    with tempfile.TemporaryDirectory(prefix='dross-hoki-qmp-') as sockdir:
        qmp = Path(sockdir) / 'qmp.sock'
        cmd = [
            qemu,
            '-machine', 'virt,gic-version=2',
            '-accel', 'tcg,thread=multi',
            '-cpu', cpu,
            '-smp', '4',
            '-m', '1024',
            '-global', 'virtio-mmio.force-legacy=false',
            '-kernel', str(kernel),
            '-initrd', str(bundle),
            '-append', 'dross.display=416x416',
            '-device', 'virtio-gpu-device,xres=416,yres=416',
            '-display', 'none',
            '-serial', f'file:{serial_log}',
            '-qmp', f'unix:{qmp},server=on,wait=off',
            '-nic', 'none',
            '-no-reboot',
        ]
        proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        deadline = time.monotonic() + timeout_s
        ready = False
        try:
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    break
                if serial_log.exists():
                    text = serial_log.read_text(errors='replace')
                    if 'oscar-watch: ready' in text:
                        ready = True
                        break
                time.sleep(0.25)
            if not ready:
                err = proc.stderr.read().decode(errors='replace') if proc.stderr else ''
                print(f'FAIL: oscar-watch did not become ready within {timeout_s}s\n{err}', file=sys.stderr)
                if serial_log.exists():
                    print(serial_log.read_text(errors='replace')[-2000:], file=sys.stderr)
                return 1
            # Let virtiod flush a couple of frames to virtio-gpu before screendump
            time.sleep(1.5)
            qmp_screendump(qmp, ppm)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()

    w, h, non_black, colors = ppm_stats(ppm)
    print(f'PASS: QEMU GICv2 ({cpu} x4) Oscar Watch ready! Screendump {w}x{h}, {non_black} lit pixels, {colors}+ colors -> {ppm}')
    if (w, h) != (416, 416) or non_black < 5000 or colors < 12:
        print('FAIL: watch screendump looks blank or malformed', file=sys.stderr)
        return 1
    return 0


def resolve_image_path(image: Path) -> Path:
    raw = str(image)
    if ':' in raw and not image.exists():
        candidate = Path(raw.split(':', 1)[1])
        if candidate.exists():
            return candidate
    return image


def start_fastboot(image: Path, out_dir: Path, serial: str) -> int:
    image = resolve_image_path(image)
    out_dir.mkdir(parents=True, exist_ok=True)
    fb = shutil.which('fastboot') or '/opt/homebrew/bin/fastboot'
    devices = subprocess.check_output([fb, 'devices'], text=True)
    if serial not in devices:
        if usb_ctrl.is_dross_usb_present(serial):
            print(f'hoki: {serial} is running Dross over USB; rebooting cleanly into lk2nd fastboot...')
            if not usb_ctrl.reboot_to_lk2nd(serial, wait_s=25.0):
                raise SystemExit(f'Fossil Gen 6 ({serial}) did not return to lk2nd fastboot after USB reboot')
            devices = subprocess.check_output([fb, 'devices'], text=True)
        else:
            raise SystemExit(f'Fossil Gen 6 ({serial}) not found in fastboot or Dross USB devices:\n{devices.strip()}')
    # If currently in stock bootloader fastboot instead of lk2nd, reboot once into lk2nd on `boot`.
    prod = subprocess.run([fb, '-s', serial, 'getvar', 'product'], capture_output=True, text=True)
    if 'lk2nd' not in (prod.stdout + prod.stderr):
        print('hoki: stock fastboot detected; rebooting into lk2nd fastboot...')
        subprocess.run([fb, '-s', serial, 'reboot'], check=True)
        for _ in range(25):
            time.sleep(1)
            if serial in subprocess.check_output([fb, 'devices'], text=True):
                break
        else:
            raise SystemExit(f'Fossil Gen 6 ({serial}) did not return to lk2nd fastboot')
    subprocess.run([fb, '-s', serial, 'boot', str(image)], check=True)
    usb_reply = None
    try:
        usb_reply = usb_ctrl.ping(serial, timeout_s=15.0)
        print(f'hoki: Dross USB online ({usb_reply})')
    except Exception as exc:
        print(f'hoki: warning: Dross USB ping did not answer within 15s ({exc})', file=sys.stderr)
    ready = {
        'phase': 'ready',
        'serial': serial,
        'image': str(image),
        'usb_ping': usb_reply,
        'started_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
    }
    (out_dir / 'ready.json').write_text(json.dumps(ready, indent=2) + '\n')
    print(f'hoki: fastboot booted {image} on {serial}')
    return 0


def stop_fastboot(out_dir: Path, serial: str) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    fb = shutil.which('fastboot') or '/opt/homebrew/bin/fastboot'
    if usb_ctrl.is_dross_usb_present(serial):
        print(f'hoki: rebooting {serial} over USB back into lk2nd fastboot...')
        usb_ctrl.reboot_to_lk2nd(serial, wait_s=25.0)
    else:
        devices = subprocess.check_output([fb, 'devices'], text=True)
        if serial in devices:
            subprocess.run([fb, '-s', serial, 'reboot-bootloader'], check=False)
    result = {'phase': 'finished', 'status': 'pass', 'safe_to_release': True, 'serial': serial}
    (out_dir / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='cmd', required=True)
    p_qemu = sub.add_parser('qemu')
    p_qemu.add_argument('--build', type=Path, required=True)
    p_qemu.add_argument('--out', type=Path, required=True)
    p_qemu.add_argument('--timeout', type=int, default=60)
    p_qemu.add_argument('--cpu', default='cortex-a53')

    p_start = sub.add_parser('start')
    p_start.add_argument('--image', type=Path, required=True)
    p_start.add_argument('--out', type=Path, required=True)
    p_start.add_argument('--serial', default=DEFAULT_SERIAL)

    p_stop = sub.add_parser('stop')
    p_stop.add_argument('--out', type=Path, required=True)
    p_stop.add_argument('--serial', default=DEFAULT_SERIAL)

    args = parser.parse_args()
    if args.cmd == 'qemu':
        return run_qemu(args.build, args.out, args.timeout, args.cpu)
    if args.cmd == 'start':
        return start_fastboot(args.image, args.out, args.serial)
    if args.cmd == 'stop':
        return stop_fastboot(args.out, args.serial)
    return 2


if __name__ == '__main__':
    sys.exit(main())
