#!/usr/bin/env python3
"""run.py's interactive guard finds apple-watchdog as a boot module or relocated into the root archive."""
import io
from pathlib import Path
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1].parent / 'rv64'))
from pack import encode, unpack
from root_modules import PREFIX, has_service


def root(*members):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        for name, payload in members:
            info = tarfile.TarInfo(name)
            info.size = len(payload)
            tar.addfile(info, io.BytesIO(payload))
    return data.getvalue()


def bundle(**entries):
    return unpack(encode([(name.replace('_', '-').replace('-tar', '.tar').replace('-conf', '.conf'), data)
                          for name, data in entries.items()]))


start = b'native /' + PREFIX.encode() + b'apple-watchdog @resource/apple-watchdog=resource/mmio\n'
relocated = root((PREFIX + 'apple-watchdog', b'\x7fELF'))
assert has_service(bundle(apple_watchdog=b'\x7fELF', init_conf=b'sleep 1\n'), 'apple-watchdog')
assert has_service(bundle(rootfs_tar=relocated, init_conf=start), 'apple-watchdog')
assert not has_service(bundle(rootfs_tar=relocated, init_conf=b'native oscar-session\n'), 'apple-watchdog')
assert not has_service(bundle(rootfs_tar=root(('etc/x', b'1')), init_conf=start), 'apple-watchdog')
assert not has_service(bundle(rootfs_tar=root((PREFIX + 'apple-watchdog', b'')), init_conf=start), 'apple-watchdog')
assert not has_service(bundle(rootfs_tar=relocated, init_conf=start), 'oscar-session')
print('PASS root service detection: boot module, relocated, and four refusals')
