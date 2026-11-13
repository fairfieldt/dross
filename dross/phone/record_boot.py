#!/usr/bin/env python3
"""Record one finite handset RAM boot and require authorized ADB to return.

The image must already include fresh entropy and a tested reset path. A host
timeout cannot recover a hung kernel. No partition is flashed by this tool.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time
import abl_sim


def main():
    p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('--serial', required=True)
    p.add_argument('--image', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True, help='New evidence directory in the primary results tree')
    p.add_argument('--frames', type=Path, required=True, help='New disposable frame directory under target')
    p.add_argument('--seconds', type=int, default=100, help='How long to record (the raw video is always full frame)')
    p.add_argument('--whole-frame', action='store_true',
                   help='Write whole-frame stills rotated as before, instead of the phone named in camera-views.json')
    a = p.parse_args()
    views = json.loads((Path(__file__).resolve().parent / 'camera-views.json').read_text())
    if a.whole_frame:
        view, still = None, 'transpose=2'
    else:
        view = views.get(a.serial)
        if view is None:
            p.error(f'no camera view for {a.serial} in camera-views.json; add one or pass --whole-frame')
        x, y, w, h = view['crop']
        turn = {0: [], 90: ['transpose=1'], 180: ['hflip', 'vflip'], 270: ['transpose=2']}[view['rotate']]
        still = ','.join([f'crop={w}:{h}:{x}:{y}'] + turn)
    abl_sim.load(a.image.read_bytes(), 8)
    if a.out.exists() or a.frames.exists():
        p.error('output directories must be new; evidence is never overwritten')
    state = subprocess.check_output(['adb', '-s', a.serial, 'get-state'], text=True, timeout=10).strip()
    if state != 'device':
        p.error('authorized ADB is required before starting')
    a.out.mkdir(parents=True)
    a.frames.mkdir(parents=True)
    events = {'image_sha256': hashlib.sha256(a.image.read_bytes()).hexdigest(),
              'serial': a.serial, 'camera_view': view, 'usb_drop_observed': False,
              'first_return': None, 'return': None}
    with (a.out / 'camera.log').open('w') as camera_log, (a.out / 'boot.log').open('w') as boot_log:
        camera = subprocess.Popen([
            'ffmpeg', '-hide_banner', '-loglevel', 'warning', '-f', 'avfoundation',
            '-pixel_format', 'uyvy422', '-framerate', '30', '-video_size', '1920x1080',
            '-i', 'C922 Pro Stream Webcam:none', '-t', str(a.seconds), '-c:v', 'libx264',
            '-preset', 'ultrafast', '-crf', '20', str(a.out / 'camera.mkv'),
            '-t', str(a.seconds), '-vf', 'fps=1,' + still, '-q:v', '2',
            str(a.frames / 'frame-%03d.jpg')],
            stdin=subprocess.PIPE, stdout=camera_log, stderr=camera_log)
        try:
            for _ in range(100):
                if list(a.frames.glob('*.jpg')):
                    break
                if camera.poll() is not None:
                    raise RuntimeError('camera exited; image not sent')
                time.sleep(.1)
            else:
                raise RuntimeError('camera not ready; image not sent')
            print('Camera recording; rebooting to bootloader', flush=True)
            subprocess.run(['adb', '-s', a.serial, 'reboot', 'bootloader'], check=True, timeout=15)
            for _ in range(40):
                if a.serial in subprocess.check_output(['fastboot', 'devices'], text=True, timeout=5):
                    break
                time.sleep(.5)
            else:
                raise RuntimeError('fastboot did not appear; image not sent')
            result = subprocess.run([sys.executable, str(Path(__file__).with_name('run.py')),
                '-s', a.serial, 'boot', str(a.image)], capture_output=True, text=True, timeout=45)
            boot_log.write(result.stdout + result.stderr)
            boot_log.flush()
            print(result.stdout + result.stderr, flush=True)
            if result.returncode:
                raise RuntimeError('RAM boot was not accepted; see boot.log')
            # run.py itself waits for the initial fastboot disconnect. Do not
            # mistake a lingering pre-disconnect interface for a returned phone.
            events['usb_drop_observed'] = 'OKAY, and USB dropped.' in result.stdout
            start = time.monotonic()
            for _ in range(160):
                adb = subprocess.check_output(['adb', 'devices'], text=True, timeout=5)
                fastboot = subprocess.check_output(['fastboot', 'devices'], text=True, timeout=5)
                if events['usb_drop_observed'] and (a.serial in adb or a.serial in fastboot):
                    sample = {'elapsed_s': round(time.monotonic() - start, 2),
                              'adb': adb, 'fastboot': fastboot}
                    if events['first_return'] is None:
                        events['first_return'] = sample
                        print('USB returned; waiting for authorized ADB', flush=True)
                    # Android can briefly enumerate as authorizing/offline
                    # before completing the existing RSA handshake. Preserve
                    # that observation while waiting within the same bound.
                    if f'{a.serial}\tdevice' in adb or a.serial in fastboot:
                        events['return'] = sample
                        print(json.dumps(sample), flush=True)
                        time.sleep(3)
                        break
                time.sleep(.5)
        finally:
            if camera.poll() is None:
                camera.stdin.write(b'q\n')
                camera.stdin.flush()
                camera.wait(timeout=10)
            (a.out / 'return.json').write_text(json.dumps(events, indent=2) + '\n')
    returned = events['return']
    return 0 if returned and f'{a.serial}\tdevice' in returned['adb'] else 1


if __name__ == '__main__':
    sys.exit(main())
