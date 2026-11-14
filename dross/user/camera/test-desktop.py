#!/usr/bin/env python3
"""Run the Camera program on the desktop in a QEMU guest, with camera-fake as the camera.

The launcher starts Camera, the one entry with camera reach, and gives it a `camera` connection from its view.
The camera must stream while the window is open and stop when the session ends and the program is gone. Build first, from dross/:
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p dross-serviced -p oscar-camera --features oscar-camera/native --bins
  cargo build --manifest-path desktop/Cargo.toml --release --target aarch64-unknown-none -p oscar-desktop-native -p oscar-launcher \\
      --features oscar-desktop-native/native,oscar-launcher/native --bins
  cargo build --manifest-path desktop/Cargo.toml --release --target aarch64-unknown-none -p oscar-camera-view --features app --bins
"""
import argparse
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

DESKTOP = ROOT / 'desktop/target/aarch64-unknown-none/release'
FONT = 'NotoSans-Regular.ttf'
CONF = ('channel seat\nchannel launch\nchannel camadmin\nchannel services\n'
        + guest.VIRTIOD.format(extra='@seat=seat @display=display %display-phys=$display-phys '
                                     '%width=$display-width %height=$display-height %stride=$display-stride')
        + 'broker @camadmin=admin/camera @services=view/desktop %rules/desktop=camera:camera,camera/status:camera\n'
        'native camera-fake @camadmin=services\n'
        'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher '
        '%app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n'
        'native oscar-launcher @launch=windowd @services=services @module/oscar-camera-view=module/oscar-camera-view '
        f'@module/{FONT}=file/{FONT} %start=camera\n'
        'sleep 6000\nreboot\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and the guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    modules = [(name, guest.NATIVE / name) for name in ['serviced', 'camera-fake']]
    modules += [(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-camera-view']]
    modules += [(FONT, ROOT / 'desktop/fonts' / FONT)]
    machine = guest.Guest(work, CONF, modules=modules, rootfs=False, arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device', '-display', 'none'])
    try:
        machine.wait_for(b'camera-fake: streaming', 60)
        machine.wait_for(b'camera-fake: stopped', 60)
        machine.finish(60)
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    for needed in ['camera: streaming 640x480', 'camera: first frame shown', 'camera: 30 frames shown']:
        if needed not in log:
            raise SystemExit(f'missing from the guest log: {needed}')
    if log.count('camera-fake: streaming') != 1 or log.index('camera-fake: stopped') < log.index('camera: 30 frames shown'):
        raise SystemExit('expected one stream, stopped after the window went')
    print('camera desktop: pass;', next(line for line in log.splitlines() if '30 frames shown' in line).rsplit('camera: ', 1)[1])


if __name__ == '__main__':
    main()
