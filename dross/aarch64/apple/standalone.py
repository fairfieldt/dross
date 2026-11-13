#!/usr/bin/env python3
"""Prepare a native m1n1 payload candidate; never installs or contacts a device."""
import argparse
import gzip
import hashlib
import io
import tarfile
import json
from pathlib import Path
import struct
import re
import sys
import subprocess
from native_elf import inspect
from m1n1_installed import MARKER, CHAINED, VERSION as INSTALLED

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import encode, unpack

M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
INITRAMFS = b'm1n1_initramfs'


def validate_dtb(data):
    if len(data) < 56 or len(data) > 16 * 1024 * 1024:
        raise ValueError('invalid DTB size')
    magic, size, structure, strings, reserved, version, compatible, cpu, string_bytes, struct_bytes = struct.unpack_from('>10I', data)
    if (magic != 0xd00dfeed or size != len(data) or version != 17 or compatible > 17
            or compatible < 16 or structure % 4 or reserved % 8 or min(structure, strings, reserved) < 40
            or structure + struct_bytes > size or strings + string_bytes > size
            or structure < strings + string_bytes and strings < structure + struct_bytes):
        raise ValueError('invalid DTB header or regions')
    r = reserved
    while True:
        if r + 16 > size or r >= min(structure, strings):
            raise ValueError('invalid DTB reserve map')
        address, count = struct.unpack_from('>QQ', data, r);r += 16
        if address == count == 0:break
    at, end, depth, root = structure, structure + struct_bytes, 0, False
    while at < end:
        if at + 4 > end:raise ValueError('truncated DTB token')
        token = struct.unpack_from('>I', data, at)[0];at += 4
        if token == 1:
            nul = data.find(b'\0', at, end)
            if nul < 0 or not root and nul != at or depth >= 128:raise ValueError('invalid DTB node')
            root = True;depth += 1;at = (nul + 4) & ~3
        elif token == 2:
            if depth == 0:raise ValueError('unbalanced DTB node')
            depth -= 1
        elif token == 3:
            if not depth or at + 8 > end:raise ValueError('invalid DTB property')
            length, name = struct.unpack_from('>II', data, at);at += 8
            if name >= string_bytes or data.find(b'\0', strings + name, strings + string_bytes) < 0 or at + length > end:raise ValueError('invalid DTB property extent')
            at = (at + length + 3) & ~3
        elif token == 4:pass
        elif token == 9:
            if depth or not root or at != end:raise ValueError('invalid DTB terminator')
            return
        else:raise ValueError('unknown DTB token')
    raise ValueError('missing DTB terminator')


def module_inventory(modules):
    native = {'init', 'unixd'}
    for line in modules['init.conf'].decode('utf-8').splitlines():
        words = line.split()
        if len(words) >= 2 and words[0] in ('native', 'native-check') and not words[1].startswith('/'):
            if words[1] not in modules:raise ValueError('missing native module: ' + words[1])
            native.add(words[1])
    def loadable(name, data):
        # A driver module: a shared object with no entry that no init line runs (struct: e_type 3, e_entry 0).
        return name not in native and data[16:18] == b'\x03\x00' and not any(data[24:32])
    records = {name: inspect(data, native=name in native, loadable=loadable(name, data))
               for name, data in modules.items() if data.startswith(b'\x7fELF')}
    required = {line.split()[1].lstrip('/') for line in modules['init.conf'].decode('utf-8').splitlines()
                if len(line.split()) >= 2 and line.split()[0] in ('native', 'native-check')
                and line.split()[1].startswith('/usr/lib/dross/modules/')}
    if required:
        if 'rootfs.tar' not in modules:raise ValueError('missing relocated service archive')
        with tarfile.open(fileobj=io.BytesIO(modules['rootfs.tar']), mode='r:') as root:
            found = set()
            for member in root:
                name = member.name.removeprefix('./')
                if name not in required:continue
                if name in found or not member.isfile() or member.size > 64 * 1024 * 1024:
                    raise ValueError('invalid relocated native service')
                found.add(name)
                records['root:/' + name] = inspect(root.extractfile(member).read())
            if found != required:raise ValueError('missing relocated native service')
    return records


def session_dtb(dtb, seconds):
    """RAM test sessions: apple-watchdog feeds the external 60 s timer for this long, then resets."""
    import tempfile
    with tempfile.TemporaryDirectory() as temporary:
        path = Path(temporary) / 'session.dtb'
        path.write_bytes(dtb)
        subprocess.run(['fdtput', '-t', 'x', str(path), '/chosen', 'dross,watchdog-seconds', '0', '%x' % seconds], check=True)
        data = path.read_bytes()
    validate_dtb(data)
    return data


def payload(image, dtb, bundle):
    if len(image) < 64 or image[56:60] != b'ARM\x64':
        raise ValueError('expected Linux AArch64 Image')
    size, flags = struct.unpack_from('<QQ', image, 16)
    # Native decompressor reserves image_size bytes; never let it truncate the Image.
    if size < len(image) or size > 512 * 1024 * 1024 or (flags >> 1 & 3) != 1 or flags & 1:
        raise ValueError('expected bounded little-endian 4 KiB Image')
    validate_dtb(dtb)
    modules = unpack(bundle)
    if 'entropy.seed' in modules:
        raise ValueError('stored entropy is forbidden; require fresh m1n1 rng-seed')
    if not {'init', 'init.conf'} <= modules.keys():
        raise ValueError('missing init bootstrap')
    inspect(modules['init'])
    module_inventory(modules)
    # Packaging UTC is not boot UTC. Without a target RTC implementation the kernel reports zero.
    modules.pop('boot-epoch', None)
    bundle = encode(modules.items())
    if len(bundle) >= 2**32:
        raise ValueError('initramfs exceeds m1n1 uint32 size')
    # A raw Image stops m1n1's scanner; gzip gives it an explicit consumed length.
    return (dtb + INITRAMFS + struct.pack('<I', len(bundle)) + bundle
            + gzip.compress(image, mtime=0) + bytes(64))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, required=True, help='this checkout\'s host-setup.py output')
    parser.add_argument('--desktop', type=Path, required=True, help='this checkout\'s composed desktop')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--installed', action='store_true',
                        help='installed boot object: proxy when a USB host is attached, dross otherwise')
    parser.add_argument('--chained', action='store_true',
                        help='installed boot object that stage 1 chainloads from DROSSBOOT: no gate of its own')
    parser.add_argument('--session-seconds', type=int, default=0,
                        help='RAM test only: watchdog-fed session length before reset')
    args = parser.parse_args()
    if args.installed and args.chained:
        parser.error('--installed and --chained are different boot objects; pick one.')
    if (args.installed or args.chained) and args.session_seconds:
        parser.error('An installed boot has no external watchdog to feed.')
    if not 0 <= args.session_seconds <= 3600:
        parser.error('--session-seconds must be between 0 and 3600')
    for path in (args.tools, args.desktop, args.out):
        if not path.resolve().is_relative_to(ROOT / 'target'):
            parser.error('Inputs and output must be under this checkout\'s target/.')
    manifest = json.loads((args.tools / 'host-tools.json').read_text())
    if (manifest['m1n1_revision'] != M1N1 or manifest['personalized'] is not False
            or manifest.get('dross_initrd_alignment') != 16384
            or manifest.get('dross_native_rtc') != 'smc-clkm-pmic-offset-v1'):
        parser.error('Require pinned m1n1 and an unpersonalized DTB template.')
    boot = (args.tools / 'vendor/m1n1/build/m1n1.bin').read_bytes()
    dtb = (args.tools / 't8112-j413.dtb').read_bytes()
    for data, key in ((boot, 'm1n1_sha256'), (dtb, 'dtb_sha256')):
        if hashlib.sha256(data).hexdigest() != manifest[key]:
            parser.error('Host tools hash mismatch: ' + key)
    image = (args.desktop / 'kernel.Image').read_bytes()
    bundle = (args.desktop / 'desktop.bundle').read_bytes()
    desktop_manifest = json.loads((args.desktop / 'manifest.json').read_text())
    for name, data in [('kernel.Image', image), ('desktop.bundle', bundle)]:
        if hashlib.sha256(data).hexdigest() != desktop_manifest['files'][name]['sha256']:
            parser.error('Desktop hash mismatch: ' + name)
    if not re.fullmatch('[0-9a-f]{40}', desktop_manifest.get('source', '')) or desktop_manifest.get('dirty') is not False:
        parser.error('Desktop source must be an identified clean commit')
    if subprocess.run(['git', '-C', str(ROOT), 'cat-file', '-e', desktop_manifest['source'] + '^{commit}'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        parser.error('Desktop source commit is unavailable')
    if (args.installed or args.chained) and manifest.get('dross_installed_boot') != INSTALLED:
        parser.error('Rebuild host tools with the installed USB gate.')
    if args.session_seconds:
        dtb = session_dtb(dtb, args.session_seconds)
    marker = MARKER if args.installed else CHAINED if args.chained else ''
    candidate = boot + marker.encode() + payload(image, dtb, bundle)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / 'boot.bin').write_bytes(candidate)
    receipt = {'format': 'm1n1-native-payload-v1', 'm1n1_revision': M1N1,
               'inputs': {name: hashlib.sha256(data).hexdigest() for name, data in
                          [('m1n1.bin', boot), ('template.dtb', dtb), ('kernel.Image', image), ('desktop.bundle', bundle)]},
               'desktop_source': desktop_manifest['source'],
               'desktop_manifest_sha256': hashlib.sha256((args.desktop / 'manifest.json').read_bytes()).hexdigest(),
               'builder_source': subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip(),
               'elf_modules': module_inventory(unpack(bundle)),
               'installed': args.installed, 'chained': args.chained, 'session_seconds': args.session_seconds,
               'boot_sha256': hashlib.sha256(candidate).hexdigest(), 'boot_bytes': len(candidate),
               'qualification': 'source-tested candidate; no physical boot qualification',
               'clock': 'native CLKM plus FDT-selected PMIC offset; compiled/injected CPU qualified, physical RTC unqualified'}
    (args.out / 'manifest.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
