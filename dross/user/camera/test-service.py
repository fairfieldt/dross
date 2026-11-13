#!/usr/bin/env python3
"""Run the camera service in a QEMU guest: camera-fake behind the broker, exercised by camera-check.

camera-check streams frames through a view with camera authority, checks that a second client is refused
while one streams, that a view without `camera` cannot reach it, that the status name answers only STATUS,
and that the camera goes off when its client leaves without stopping. The fake camera runs as an init
`service` and exits once before the check starts, so the check also proves init restarts it and its second
registration replaces the first. Build first, from dross/:
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p dross-serviced -p oscar-camera --features oscar-camera/native --bins
"""
import argparse
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

CONF = '''channel camadmin
channel camview
channel camdenied
broker @camadmin=admin/camera @camview=view/check %rules/check=camera:camera,camera/status:camera @camdenied=view/other %rules/other=camera/status:camera
service camera-fake @camadmin=services %quit-after-ms=1500
sleep 3000
native-check camera-check 0 @camview=view @camdenied=denied %frames=45
reboot
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and the guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    modules = [(name, guest.NATIVE / name) for name in ['serviced', 'camera-fake', 'camera-check']]
    machine = guest.Guest(work, CONF, modules=modules, rootfs=False)
    try:
        machine.wait_for(b'camera-check: pass', 90)
        machine.finish(30)
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    for needed in ['camera-fake: quitting for the test', 'service camera-fake: exited with 3', 'service camera-fake: start 2',
                   'without authority: camera refused, status allowed', 'camera-fake: streaming', 'camera-fake: stopped',
                   'camera off after its client left']:
        if needed not in log:
            raise SystemExit(f'missing from the guest log: {needed}')
    if log.count('camera-fake: streaming') != 2 or log.count('camera-fake: stopped') != 2:
        raise SystemExit('expected two streams, each stopped')
    print('camera service: pass;', next(line for line in log.splitlines() if 'frames/s' in line).rsplit('camera-check: ', 1)[1])


if __name__ == '__main__':
    main()
