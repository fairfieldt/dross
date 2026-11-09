#!/usr/bin/env python3
"""Freeze an exact captured EFI return target into a loader-only policy module."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import secrets
import struct

GUID = '8be4df61-93ca-11d2-aa0d-00e098032b8c'
MAGIC = b'DRSRP001'
MAX_OPTION = 16384


def key(name):
    return name+'-'+GUID


def option(raw):
    if not 16 <= len(raw) <= MAX_OPTION or raw[:4] != struct.pack('<I', 7):
        raise ValueError('invalid load option attributes or size')
    attrs, length = struct.unpack_from('<IH', raw, 4)
    if not attrs & 1: raise ValueError('inactive load option')
    at = 10
    while at+2 <= len(raw):
        word = raw[at:at+2]; at += 2
        if word == b'\0\0': break
    else: raise ValueError('unterminated description')
    end = at+length
    if length < 4 or end > len(raw): raise ValueError('invalid device path length')
    while at+4 <= end:
        kind, subtype, size = struct.unpack_from('<BBH', raw, at)
        if size < 4 or at+size > end: break
        if kind == 127:
            if subtype == 255 and size == 4 and at+size == end: return raw
            if subtype != 1 or size != 4: break
        at += size
    raise ValueError('invalid device path termination')


def parse_policy(data):
    """Validate the exact versioned module format accepted by the UEFI loader."""
    if len(data)<36 or data[:8]!=MAGIC or not any(data[8:24]):
        raise ValueError('invalid boot.return header')
    current,target,a,b=struct.unpack_from('<HHII',data,24)
    if current==target or a>MAX_OPTION or b>MAX_OPTION or 36+a+b!=len(data):
        raise ValueError('invalid boot.return entries or lengths')
    option(data[36:36+a]);option(data[36+a:])
    token=data[8:24].hex()
    return {'current':f'{current:04X}','target':f'{target:04X}','token':token,
            'sha256':hashlib.sha256(data).hexdigest(),
            'status_marker':f'boot-return-v1 {token} {current:04X} {target:04X} armed'}


def read_policy(path):
    if not path.is_file() or not 36<=path.stat().st_size<=36+2*MAX_OPTION:
        raise ValueError('boot.return must be a bounded regular policy file')
    data=path.read_bytes();parse_policy(data)
    return data


def freeze(snapshot, current, target, token=None):
    for number in (current, target):
        if not re.fullmatch('[0-9A-F]{4}', number): raise ValueError('entry must be four uppercase hex digits')
    if current == target: raise ValueError('current and target must differ')
    raw = snapshot['raw_base64']
    if key('BootNext') in raw: raise ValueError('existing BootNext is unowned')
    # Snapshot is taken in the intended return OS, before the outbound one-shot.
    if base64.b64decode(raw[key('BootCurrent')], validate=True) != struct.pack('<IH', 6, int(target, 16)):
        raise ValueError('snapshot is not booted into the return target')
    a, b = (option(base64.b64decode(raw[key('Boot'+n)], validate=True)) for n in (current, target))
    token = token or secrets.token_hex(16)
    if not re.fullmatch('[0-9a-f]{32}', token) or int(token, 16) == 0: raise ValueError('invalid token')
    policy = MAGIC+bytes.fromhex(token)+struct.pack('<HHII', int(current,16), int(target,16), len(a), len(b))+a+b
    parse_policy(policy)
    config = {'format': 'dross-boot-target-v1', 'token': token, 'dross_entry': current,
              'steamos_entry': target, 'raw_base64': raw, 'snapshot_boot_id': snapshot['boot_id'],
              'policy_sha256': hashlib.sha256(policy).hexdigest(),
              'status_marker': f'boot-return-v1 {token} {current} {target} armed'}
    return policy, config


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('snapshot',type=Path);p.add_argument('--current',required=True);p.add_argument('--target',required=True)
    p.add_argument('--out',type=Path,required=True)
    a=p.parse_args();policy,config=freeze(json.loads(a.snapshot.read_text()),a.current,a.target)
    a.out.mkdir(mode=0o700,parents=True,exist_ok=False)
    (a.out/'boot.return').write_bytes(policy)
    (a.out/'boot-target.json').write_text(json.dumps(config,indent=2)+'\n')

if __name__ == '__main__': main()
