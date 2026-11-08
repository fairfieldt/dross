#!/usr/bin/env python3
"""Build a finite LCD Deck wgpu check image from a retained, hash-verified desktop image.

Never stages USB or selects a boot. The base supplies captured firmware, pinned
Mesa and the development SSH identity; keep the output private like the base.
Fresh native core modules use this checkout's kernel/syscall ABI.
"""
import argparse
import hashlib
import io
import json
import os
import re
from pathlib import Path
import struct
import tarfile
from build import ROOT, package, run


def read_bundle(image, manifest):
    data = image.read_bytes()
    expected = manifest.get('DROSS.EFI', {}).get('sha256')
    if not expected or hashlib.sha256(data).hexdigest() != expected:
        raise ValueError('base image hash does not match its retained manifest')
    start = data.find(b'DROSSBND')
    if start < 0 or data.find(b'DROSSBND', start + 1) >= 0:
        raise ValueError('base image must contain exactly one bundle')
    at = start + 8
    files = {}
    while True:
        if at + 2 > len(data):
            raise ValueError('truncated bundle')
        count = struct.unpack_from('<H', data, at)[0]
        at += 2
        if not count:
            break
        if count > 256 or at + count + 8 > len(data):
            raise ValueError('invalid bundle name')
        name = data[at:at + count].decode('utf8')
        at += count
        size = struct.unpack_from('<Q', data, at)[0]
        at += 8
        if size > len(data) - at or name in files or '/' in name or name in ('.', '..'):
            raise ValueError('invalid bundle entry')
        value = data[at:at + size]
        at += size
        record = manifest.get(name, {})
        if record.get('bytes') != size or record.get('sha256') != hashlib.sha256(value).hexdigest():
            raise ValueError('base module hash mismatch: ' + name)
        files[name] = value
    if set(files) != set(manifest) - {'DROSS.EFI'}:
        raise ValueError('manifest and bundle disagree')
    return files


def replace_rootfs(source, preload):
    out = io.BytesIO()
    with tarfile.open(fileobj=io.BytesIO(source)) as old, tarfile.open(fileobj=out, mode='w', format=tarfile.USTAR_FORMAT) as new:
        for member in old:
            if member.name.lstrip('./') == 'usr/lib/libgpud_drm.so':
                continue
            new.addfile(member, old.extractfile(member) if member.isfile() else None)
        entry = tarfile.TarInfo('usr/lib/libgpud_drm.so')
        entry.mode = 0o755
        entry.size = len(preload)
        new.addfile(entry, io.BytesIO(preload))
    return out.getvalue()


def fixture_config(base):
    lines = base.decode().splitlines()
    # Preserve the established ACPI, dock, network and GPU startup. This fixture
    # never mounts a data disk and never installs an application into SteamOS.
    if any(line.startswith(('mount ', 'root ', 'native fsd ')) for line in lines):
        raise ValueError('base must be a RAM-root, disk-free desktop check image')
    gpu = next((i for i, line in enumerate(lines) if line.startswith('start gpud ')), None)
    if gpu is None:
        raise ValueError('base has no GPU service')
    lines = lines[:gpu + 1]
    # gpud serves the fixture a channel of its own, not a socket (an older base names one).
    lines[gpu] = re.sub(r' --socket \S+', '', lines[gpu]).replace('start gpud ', 'start gpud @gpu-wgpurun=client ', 1)
    lines.insert(1, 'channel gpu-wgpurun')
    lines = [line for line in lines if not line.startswith('native deck-watchdog ')]
    lines.insert(-1, 'native deck-watchdog @watchdog=resource/physical %seconds=90')
    graphics = ('%LD_LIBRARY_PATH=/usr/lib:/lib %LD_PRELOAD=/usr/lib/libgpud_drm.so '
                '%VK_DRIVER_FILES=/usr/share/vulkan/icd.d/radeon_icd.x86_64.json')
    geometry = ('%width=$display-width %height=$display-height %stride=$display-stride '
                '%format=$display-format %offset=0 %rotation=90 %gpu-bus=4')
    lines += ['sleep 1500',
              'check oscar-wgpurun 0 @module/oscar-wgpucheck=oscar-wgpucheck '
              '@module/oscar-wgpuaccept=oscar-wgpuaccept @module/oscar-windowd-gpu=windowd @gpu-wgpurun=gpu '
              f'@display=display @scanout=scanout {geometry} {graphics}',
              'sleep 15000', 'reboot']
    lines[0] = 'check-timeout 130000'
    return ('\n'.join(lines) + '\n').encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base-image', type=Path, required=True)
    parser.add_argument('--base-manifest', type=Path, required=True)
    parser.add_argument('--wgpu-bin-dir', type=Path, required=True)
    parser.add_argument('--windowd', type=Path, required=True)
    parser.add_argument('--gpud', type=Path, required=True)
    parser.add_argument('--preload', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.out.resolve()
    if out.is_symlink():
        parser.error('output must not be a symlink')
    out.mkdir(parents=True, exist_ok=True, mode=0o700)
    out.chmod(0o700)
    manifest = json.loads(args.base_manifest.read_text())
    try:
        files = read_bundle(args.base_image, manifest)
        conf = fixture_config(files['init.conf'])
    except (ValueError, KeyError) as error:
        parser.error(str(error))
    target = out / 'cargo'
    run(['cargo', 'build', '-p', 'dross', '--features', 'unix', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'deck-watchdog', '-p', 'dross-unixd',
         '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    native = target / 'x86_64-unknown-none/release'
    for name in ('init', 'pcid', 'usbd', 'deck-watchdog', 'unixd'):
        files[name] = (native / name).read_bytes()
    files['dross.elf'] = (native / 'dross').read_bytes()
    for name in ('oscar-wgpucheck', 'oscar-wgpuaccept', 'oscar-wgpurun'):
        files[name] = (args.wgpu_bin_dir / name).read_bytes()
    files['oscar-windowd-gpu'] = args.windowd.read_bytes()
    files['gpud'] = args.gpud.read_bytes()
    files['rootfs.tar'] = replace_rootfs(files['rootfs.tar'], args.preload.read_bytes())
    files['init.conf'] = conf
    files['entropy.seed'] = os.urandom(32)
    for name in ('selftest', 'oscar-scanoutcheck', 'oscar-windowpowercheck'):
        files.pop(name, None)
    (out / 'init.conf').write_bytes(conf)
    (out / 'base.json').write_text(json.dumps({'image': str(args.base_image.resolve()),
        'image_sha256': manifest['DROSS.EFI']['sha256'], 'manifest': str(args.base_manifest.resolve())}, indent=2) + '\n')
    package(files, target, out)
    # The rootfs includes the dedicated development host key.
    for name in ('DROSS.EFI', 'bundle'):
        (out / name).chmod(0o600)


if __name__ == '__main__':
    main()
