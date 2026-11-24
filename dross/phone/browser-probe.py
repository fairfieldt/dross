#!/usr/bin/env python3
"""Inspect a finite browser image (and optionally one saved USB console). Host files only.

This deliberately has no staging, boot or dispatch mode. A matching console does not
identify a later SSH connection or prove that a particular launch presented a frame.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

import abl_sim
import fdt
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'rv64'))
import pack


class Failed(ValueError):
    pass


def checked(data, name, artifacts):
    row = artifacts[name]
    if len(data) != row['bytes'] or hashlib.sha256(data).hexdigest() != row['sha256']:
        raise Failed(f'{name}: embedded bytes differ from build record')


def inspect(image, record):
    data = image.read_bytes()
    rows = record['artifacts']
    checked(data, 'dross-enchilada.img', rows)
    loaded = abl_sim.load(data, 8)
    checked(loaded.image, 'dross.Image', rows)
    checked(loaded.appended_dtb, 'dross-enchilada.dtb', rows)
    checked(loaded.ramdisk, 'native.bundle', rows)
    chosen = fdt.parse(loaded.appended_dtb).find('/chosen')
    if record['board'] != 'enchilada' or chosen is None or {
            k: v for k, v in chosen.props.items() if k.startswith('dross,')
    } != {'dross,native-probe-watchdog': b'', 'dross,usb-session-ms': (180000).to_bytes(4, 'big')}:
        raise Failed('not the expected finite browser probe descriptor')
    mods = pack.unpack(loaded.ramdisk)
    for name in ('init.conf', 'rootfs.tar'):
        checked(mods[name], name, rows)
    for name in ('init', 'ufsd', 'fsd', 'dwc3d', 'unixd', 'oscar-launcher'):
        checked(mods[name], name + '.elf', rows)
    conf = mods['init.conf'].decode()
    if conf != record['config']:
        raise Failed('embedded init.conf and record differ')
    commands = [line.split() for line in conf.splitlines() if line.strip() and not line.lstrip().startswith('#')]
    def one(service, token):
        found = [c for c in commands if c[:2] == service.split()]
        return len(found) == 1 and token in found[0]
    if not (one('service ufsd', '%disk-preserve=1') and one('service fsd', '%uuid=0f5ca7d1-5c00-4d15-8000-70686f6e6521')
            and one('native dwc3d', '%usb-session-ms=180000') and one('native dwc3d', '%usb-until-ms=191000')
            and one('service oscar-launcher', '@module/apps.conf=apps')
            and commands[-3:] == [['wait', 'usbdone', '192000'], ['sleep', '300'], ['reboot']]):
        raise Failed('expected preserving service graph not found')
    for cmd in commands:
        bad = any(w.startswith(('%disk-fresh=', '%replace=', '%writable=', '%modem-start=')) or
                  w in ('btd', 'phone-btd', 'modemd', 'phone-modemd', 'qcom-wland', 'boot-slots',
                        '/etc/linux-root.sh') for w in cmd)
        # %format on the display is a pixel format; on fsd it can format a filesystem.
        if bad or cmd[0] == 'send' or (cmd[:2] == ['service', 'fsd'] and any(w.startswith('%format=') for w in cmd)):
            raise Failed('unexpected active service or storage operation')
    browser = [line.split() for line in mods['apps.conf'].decode().splitlines() if line.split()[:1] == ['browser']]
    if len(browser) != 1 or browser[0][1:3] != ['oscar-browser-window', 'native']:
        raise Failed('no unique bundled Browser entry')
    epoch = mods['boot-epoch'].decode('ascii')
    if not re.fullmatch('[1-9][0-9]{8,10}', epoch):
        raise Failed('invalid bundle epoch')
    return epoch


def check_console(text, epoch):
    records = [m[1] for m in re.finditer(r'^\[ *\d+\.\d+\] ([^\r\n]+)\r?$', text, re.M)]
    epochs = [r for r in records if r.startswith('boot: UTC epoch ')]
    if epochs != [f'boot: UTC epoch {epoch} from bundle']:
        raise Failed('missing, different or multiple boot epochs')
    guard = 'qcom-probe-guard: armed fixed15/18; only completed touch polls pet, for 60 s'
    allowed = 'qcom-usb: session of 180000 ms allowed: pets only while host frames move'
    if (any(r.startswith(('qcom-probe-guard: normal use', 'qcom-probe-guard: refusing finite boot')) for r in records)
            or records.count(guard) != 1 or records.count(allowed) != 1
            or not records.index(epochs[0]) < records.index(guard) < records.index(allowed)):
        raise Failed('no single matching armed finite session')
    return records


def check_presentation(records, tag):
    if not re.fullmatch(r'[a-f0-9]{16}', tag):
        raise Failed('invalid embedded check ID')
    markers = ['unixd: busybox: OSCAR_FILE_CHECK_' + tag, 'unixd: busybox: VOICE_NEGATIVE_REJECTED',
               'unixd: busybox: VOICE_POSITIVE_BEGIN', 'unixd: busybox: browser launch acknowledged',
               'unixd: busybox: VOICE_ACK_RETURNED']
    if any(records.count(m) != 1 for m in markers):
        raise Failed('incomplete or duplicated file check')
    indices = [records.index(m) for m in markers]
    requests = [i for i, r in enumerate(records) if re.fullmatch(r'oscar-launcher: launcher: open browser from a shell \(pid [0-9]+\)', r)]
    frames = [i for i, r in enumerate(records) if re.fullmatch(r'oscar-browser-window: browser: presented frames=[1-9][0-9]*', r)]
    if (indices != sorted(indices) or len(requests) != 1 or not indices[2] < requests[0] < indices[3]
            or not frames or min(frames) <= requests[0]):
        raise Failed('no fresh Browser presentation attributable to the command')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--image', required=True, type=Path)
    p.add_argument('--record', required=True, type=Path)
    p.add_argument('--console', type=Path, help='one saved console file, never rejoined')
    a = p.parse_args()
    record = json.loads(a.record.read_bytes())
    epoch = inspect(a.image, record)
    print(f'Embedded browser probe epoch {epoch}; static inspection only.')
    if a.console is not None:
        records = check_console(a.console.read_text(errors='replace'), epoch)
        print('Console has the expected boot epoch and finite guard/session sequence.')
        if 'file_check' in record:
            check_presentation(records, record['file_check'])
            print('Embedded utterance acknowledged; Browser presented a fresh frame.')


if __name__ == '__main__':
    try:
        main()
    except (ValueError, KeyError, OSError, abl_sim.Rejected) as exc:
        sys.exit(f'browser-probe: {exc}')
