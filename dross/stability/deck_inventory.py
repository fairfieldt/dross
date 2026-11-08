#!/usr/bin/env python3
"""Read-only Deck removable-disk and boot inventory, for execution under its locks."""
import json
import re
from pathlib import Path
import subprocess

# This is the removable USB identified by the current Deck controller. Never
# select another disk, even if it happens to have a compatible filesystem.
USB_SERIAL = '4C530000270104204405'
USB_GPT = '95b256e6-feb7-4700-8160-7c749cec8add'
ESP_PART = 'a18e208f-09c6-4660-87ad-0ae514519654'
DATA_PART = '4af6b755-568b-42d8-9e92-8788be01e5a5'


def mounts(source, run=subprocess.run):
    """Return actual mount targets. findmnt's exit 1 with no output means none."""
    result = run(['findmnt', '-rn', '-o', 'TARGET', '-S', source],
                 capture_output=True, text=True, timeout=15)
    if result.returncode == 1 and not result.stdout.strip() and not result.stderr.strip():
        return []
    if result.returncode != 0:
        raise RuntimeError(f'findmnt failed ({result.returncode}): {result.stderr.strip()}')
    targets = result.stdout.splitlines()
    if not targets or any(not line.startswith('/') for line in targets):
        raise RuntimeError('findmnt returned invalid targets')
    return targets


def inventory(run=subprocess.run, boot_id=None):
    def checked(args):
        result = run(args, capture_output=True, text=True, timeout=30)
        if result.returncode:
            raise RuntimeError(f'{args[0]} failed ({result.returncode}): {result.stderr.strip()}')
        return result.stdout
    hostname = Path('/etc/hostname').read_text().strip()
    if not hostname:
        raise ValueError('missing host identity')
    boot = checked(['efibootmgr', '-v'])
    if any(line.startswith('BootNext:') for line in boot.splitlines()):
        raise ValueError('existing BootNext belongs to another run')
    current = re.search(r'^BootCurrent: ([0-9A-Fa-f]{4})$', boot, re.M)
    order = re.search(r'^BootOrder: ([0-9A-Fa-f,]+)$', boot, re.M)
    if not current or not order or order.group(1).split(',')[0].upper() != current.group(1).upper():
        raise ValueError('current SteamOS boot entry is not the normal first boot')
    if not re.search(r'^Boot'+re.escape(current.group(1))+r'[ *]', boot, re.M | re.I):
        raise ValueError('current boot entry missing from firmware inventory')
    blocks = json.loads(checked(['lsblk', '--bytes', '--json', '--tree', '-o',
        'PATH,TYPE,SIZE,SERIAL,TRAN,PTTYPE,PTUUID,PARTUUID,FSTYPE,UUID,MOUNTPOINTS']))['blockdevices']
    disks = [d for d in blocks if d.get('serial') == USB_SERIAL]
    if len(disks) != 1:
        raise ValueError('expected exactly one known Deck removable USB')
    disk = disks[0]
    if (disk.get('type'), disk.get('tran'), disk.get('pttype'), disk.get('ptuuid'), disk.get('size')) != (
            'disk', 'usb', 'gpt', USB_GPT, 128000000000):
        raise ValueError('removable USB identity mismatch')
    parts = disk.get('children', [])
    if len(parts) != 2:
        raise ValueError('unexpected removable USB partition layout')
    selected = {}
    for name, partuuid, filesystem, uuid, size in (
            ('esp', ESP_PART, 'vfat', '1E41-5AEB', 8589934592),
            ('data', DATA_PART, 'ext4', '5427c868-97ce-40d8-8ada-0cab94b35735', 119408689152)):
        matches = [p for p in parts if p.get('partuuid') == partuuid]
        if len(matches) != 1:
            raise ValueError(f'{name} partition identity mismatch')
        part = matches[0]
        if (part.get('type'), part.get('fstype'), part.get('uuid'), part.get('size')) != ('part', filesystem, uuid, size):
            raise ValueError(f'{name} filesystem identity mismatch')
        if not str(part.get('path', '')).startswith('/dev/'):
            raise ValueError('invalid partition path')
        selected[name] = {'path': part['path'], 'partuuid': partuuid,
                          'mounts': mounts(part['path'], run)}
    return {'hostname': hostname, 'boot_id': boot_id or Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
            'efibootmgr': boot, 'usb_serial': USB_SERIAL, 'usb_ptuuid': USB_GPT, **selected}


if __name__ == '__main__':
    print(json.dumps(inventory(), indent=2))
