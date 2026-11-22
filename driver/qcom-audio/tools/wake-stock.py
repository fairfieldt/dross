#!/usr/bin/env python3
"""Inventory *offline* OOS 11.1.2.2 vendor and modem partitions. No phone access.
Only accepts the two board-matched pairs. Emits JSON digests and routing metadata,
not redistributable firmware, calibration, sound models or microphone data.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
from xml.etree import ElementTree as ET

# Full partitions checked against the original OTA payload manifest on extraction.
PINS = {
    'enchilada': ('f479660d77246cf058c8ff6ae91c65f4f132d3590d1b40840a91acb9e23fbcc7',
                  'ae9de0b5fedfb0ce721a4d2a7881fcf7ac02b3c445d8599c9977d290b5748398'),
    'fajita': ('a4930bcafbbc94835cb910960935bd45738f4ddf31917d4500b884fb4e14beee',
               'da4617ef186a36fc17eb07a5a24dc830ad3d4bd67839d007ca132070b72a8cf1'),
}


def inventory(board, vendor, modem):
    def digest(path):
        with path.open('rb') as f:
            return hashlib.file_digest(f, 'sha256').hexdigest()

    hashes = digest(vendor), digest(modem)
    if hashes != PINS[board]:
        raise ValueError('not the board-matched, pinned pair of vendor and modem images')

    def cat(path):
        # debugfs can exit successfully for missing files, check its output too.
        b = subprocess.check_output([os.environ.get('DEBUGFS', 'debugfs'), '-R', 'cat ' + path, vendor],
                                    stderr=subprocess.DEVNULL)
        if not b:
            raise ValueError('empty/missing vendor file: ' + path)
        files[path] = hashlib.sha256(b).hexdigest()
        return b

    def params(node):
        return {k: v for item in node.findall('param') for k, v in item.attrib.items()}

    files = {}
    platform = ET.fromstring(cat('/etc/sound_trigger_platform_info.xml'))
    mixer = ET.fromstring(cat('/etc/sound_trigger_mixer_paths_wcd9340.xml'))
    ipc = ET.fromstring(cat('/etc/graphite_ipc_platform_info.xml'))
    props = dict(line.split('=', 1) for line in cat('/build.prop').decode().splitlines()
                 if '=' in line and not line.startswith('#'))
    for prefix in ('lib', 'lib64'):
        cat(f'/{prefix}/hw/sound_trigger.primary.sdm845.so')
        for lib in ('libgcs.so', 'libgcs-calwrapper.so', 'libgcs-ipc.so', 'liblistensoundmodel2.so'):
            cat(f'/{prefix}/{lib}')
    for profile in ('MTP', 'QRD'):
        for name in ('Codec', 'General', 'Global', 'Handset'):
            cat(f'/etc/acdbdata/{profile}/{profile}_{name}_cal.acdb')
    for name in ('mdt', 'b01', 'b03', 'b05', 'b06', 'b07', 'b09', 'b11', 'b13', 'b15', 'b16', 'b18', 'b20'):
        path = '::/image/cpe_9340.' + name
        b = subprocess.check_output(['mtype', '-i', modem, path])
        files[path] = hashlib.sha256(b).hexdigest()
    return dict(board=board, fingerprint=props['ro.vendor.build.fingerprint'],
                vendor_sha256=hashes[0], modem_sha256=hashes[1], files=files,
                channels=[n.attrib for n in ipc.findall('glink_channel')],
                acdb=params(platform.find('acdb_ids')),
                profiles=[dict(params=params(n), gcs=[params(g) for g in n.findall('gcs_usecase')])
                          for n in platform.findall('sound_model_config')],
                cpe_handset=[n.attrib for n in mixer.findall("path[@name='listen-cpe-handset-mic']/ctl")])


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('board', choices=PINS)
    p.add_argument('vendor', type=Path)
    p.add_argument('modem', type=Path)
    args = p.parse_args()
    try:
        print(json.dumps(inventory(args.board, args.vendor, args.modem), sort_keys=True, indent=2))
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        p.exit(1, f'wake-stock: {e}\n')
