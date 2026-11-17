#!/usr/bin/env python3
"""Stage a complete, architecture-checked Unix image in this suite's private output."""
from pathlib import Path
import argparse
import hashlib
import io
import json
import os
import shutil
import tarfile
import tempfile
from architecture import ARCHITECTURES

HERE = Path(__file__).resolve().parent


def check_busybox(configuration, binary, manifest):
    expected = {
        'configuration_sha256': hashlib.sha256(configuration.read_bytes()).hexdigest(),
        'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
    }
    try:
        recorded = json.loads(manifest.read_text()).get('busybox')
    except (OSError, ValueError):
        recorded = None
    if recorded != expected:
        raise SystemExit('BusyBox build does not match this source; rebuild with unix/build.py --arch ARCH')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=ARCHITECTURES, default='x86_64')
    args = parser.parse_args()
    arch = ARCHITECTURES[args.arch]
    out = arch.output(HERE)
    kernel = out / 'kernel' / arch.native / 'release'
    native = out / 'native'
    sources = out / 'src'
    modules = {
        'init': native / arch.native / 'release/unix-init',
        'unix-probe': out / 'unix-probe',
        'unix-terminal-bridge': native / arch.linux / 'release/unix-terminal-bridge',
        'unix-netd': native / arch.native / 'release/unix-netd',
        'native-net-test': native / arch.native / 'release/native-net-test',
        'unix-nic': native / arch.native / 'release/unix-nic',
        'pcid': kernel / 'pcid', 'serviced': kernel / 'serviced', 'unixd': kernel / 'unixd',
    }
    if (out / 'linux-abi').exists(): modules['linux-abi'] = out / 'linux-abi'
    busybox = sources / 'busybox-1.37.0'
    dropbear = sources / 'dropbear-2026.94'
    alpine = out / 'vendor-cache' / f'alpine-minirootfs-3.24.3-{arch.name}.tar.gz'
    required = [out / 'kernel' / arch.kernel / 'release/dross', *modules.values(), busybox / 'busybox_unstripped', busybox / 'busybox.links',
                busybox / 'LICENSE', dropbear / 'LICENSE', *(dropbear / n for n in ['dropbear','dropbearkey','dropbearconvert','dbclient']),
                out / 'sigwait-check', out / 'teardown-check', out / 'initctl', out / 'test-hostkey', out / 'test-client', out / 'test-stranger', out / 'test-client.pub', out / 'dyntest',
                out / 'libdrosstest.so', out / 'musl-COPYRIGHT', native / arch.linux / 'release/native-run', alpine]
    loader = out / 'kernel/x86_64-unknown-uefi/release/dross-boot.efi'
    if arch.name == 'x86_64': required.append(loader)
    for path in required:
        if not path.is_file(): raise SystemExit(f'Missing staging input: {path}')
    check_busybox(HERE / 'busybox.config', busybox / 'busybox_unstripped', out / 'build-manifest.json')
    if hashlib.sha256(alpine.read_bytes()).hexdigest() != arch.alpine_sha256:
        raise SystemExit(f'Checksum mismatch: {alpine}')
    out.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix='.unix-stage-', dir=out))
    esp = out / 'esp'
    try:
        (stage / 'modules').mkdir()
        def copy(source, destination):
            data = source.read_bytes(); arch.check_elf(data, str(source))
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
        if arch.name == 'x86_64': copy(loader, stage / 'EFI/BOOT/BOOTX64.EFI')
        copy(out / 'kernel' / arch.kernel / 'release/dross', stage / 'dross.elf')
        for name, path in modules.items(): copy(path, stage / 'modules' / name)
        (stage / 'modules/entropy.seed').write_bytes(os.urandom(32))
        with tarfile.open(stage / 'modules/rootfs.tar', 'w', format=tarfile.USTAR_FORMAT) as archive:
            def data(name, content, mode=0o644):
                arch.check_elf(content, name)
                info=tarfile.TarInfo(name);info.size=len(content);info.mode=mode
                archive.addfile(info,io.BytesIO(content))
            data('bin/busybox',(busybox/'busybox_unstripped').read_bytes(),0o755)
            data('bin/unix-probe',(out/'unix-probe').read_bytes(),0o755)
            if arch.name == 'x86_64': data('bin/gocheck',(out/'gocheck').read_bytes(),0o755)
            data('usr/bin/sigwait-check',(out/'sigwait-check').read_bytes(),0o755)
            data('usr/bin/teardown-check',(out/'teardown-check').read_bytes(),0o755)
            # init's control from a root shell (unix/probe/initctl.c, /dev/initctl).
            data('usr/bin/initctl',(out/'initctl').read_bytes(),0o755)
            if (out/'linux-abi').exists(): data('usr/bin/linux-abi',(out/'linux-abi').read_bytes(),0o755)
            data('usr/share/licenses/busybox/LICENSE',(busybox/'LICENSE').read_bytes())
            data('usr/share/licenses/dropbear/LICENSE',(dropbear/'LICENSE').read_bytes())
            for binary in ['dropbear','dropbearkey','dropbearconvert','dbclient']:
                data('usr/sbin/'+binary,(dropbear/binary).read_bytes(),0o755)
            for key in ['test-hostkey','test-client','test-stranger']:
                data('etc/'+key,(out/key).read_bytes(),0o600)
            data('root/.ssh/authorized_keys',(out/'test-client.pub').read_bytes(),0o600)
            for path in (busybox/'busybox.links').read_text().splitlines():
                info=tarfile.TarInfo(path.lstrip('/'));info.type=tarfile.SYMTYPE;info.linkname='/bin/busybox';info.mode=0o777
                archive.addfile(info)
            with tarfile.open(alpine) as upstream:
                name=f'lib/ld-musl-{arch.name}.so.1'
                data(name,upstream.extractfile('./'+name).read(),0o755)
                data('opt/alpine/bin/busybox',upstream.extractfile('./bin/busybox').read(),0o755)
            data('usr/share/licenses/musl/COPYRIGHT',(out/'musl-COPYRIGHT').read_bytes())
            data('usr/bin/dyntest',(out/'dyntest').read_bytes(),0o755)
            data('bin/native-run',(native/arch.linux/'release/native-run').read_bytes(),0o755)
            data('usr/lib/libdrosstest.so',(out/'libdrosstest.so').read_bytes(),0o755)
            data('etc/passwd',b'root:x:0:0:root:/root:/bin/sh\n')
            data('etc/group',b'root:x:0:\n')
            data('etc/shells',b'/bin/sh\n/bin/ash\n')
            data('etc/os-release',b'NAME=Oscar\nID=oscar\n')
        # Publish only a completed image; missing dependencies or an architecture
        # mismatch preserve the previous tested image instead of a partial tar.
        previous = out / '.esp-previous'
        if previous.exists(): shutil.rmtree(previous)
        if esp.exists(): esp.rename(previous)
        try: stage.rename(esp)
        except BaseException:
            if previous.exists(): previous.rename(esp)
            raise
        if previous.exists(): shutil.rmtree(previous)
    finally:
        if stage.exists(): shutil.rmtree(stage)
    print(esp)


if __name__ == '__main__': main()
