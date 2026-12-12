#!/usr/bin/env python3
"""Stage a complete, architecture-checked Unix image in this suite's private output."""
from pathlib import Path
import argparse
import hashlib
import io
import os
import shutil
import subprocess
import tarfile
import tempfile
from architecture import ARCHITECTURES

HERE = Path(__file__).resolve().parent
BUSYBOX = 'src/busybox-1.37.0'
DROPBEAR = 'src/dropbear-2026.94'


def libc(arch):
    """Where musl's dynamic linker comes from: Alpine's minirootfs, or build.py's own where Alpine has none to use."""
    out = arch.output(HERE)
    return out / 'vendor-cache' / f'alpine-minirootfs-3.24.3-{arch.name}.tar.gz' if arch.alpine_sha256 else out / arch.loader


def stripped(content):
    """An ELF without its symbols and debug sections (llvm-objcopy --strip-all)."""
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    with tempfile.TemporaryDirectory() as scratch:
        given, out = Path(scratch) / 'given', Path(scratch) / 'out'
        given.write_bytes(content)
        subprocess.run([objcopy, '--strip-all', given, out], check=True)
        return out.read_bytes()


def root(arch, archive):
    """Writes the Linux root into the open tar file `archive`, refusing a program for another architecture. Returns
    its programs and libraries as built, by name, for the architecture's check of their instructions."""
    out = arch.output(HERE)
    native = out / 'native'
    busybox = out / BUSYBOX
    dropbear = out / DROPBEAR
    programs = {}
    def data(name, content, mode=0o644):
        arch.check_elf(content, name)
        if content[:4] == b'\x7fELF':
            programs[name] = content
            if arch.strip: content = stripped(content)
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
    if arch.alpine_sha256:
        with tarfile.open(libc(arch)) as upstream:
            data('lib/'+arch.loader,upstream.extractfile('./lib/'+arch.loader).read(),0o755)
            data('opt/alpine/bin/busybox',upstream.extractfile('./bin/busybox').read(),0o755)
    else:
        data('lib/'+arch.loader,libc(arch).read_bytes(),0o755)
    data('usr/share/licenses/musl/COPYRIGHT',(out/'musl-COPYRIGHT').read_bytes())
    data('usr/bin/dyntest',(out/'dyntest').read_bytes(),0o755)
    data('bin/native-run',(native/arch.linux/'release/native-run').read_bytes(),0o755)
    data('usr/lib/libdrosstest.so',(out/'libdrosstest.so').read_bytes(),0o755)
    data('etc/passwd',b'root:x:0:0:root:/root:/bin/sh\n')
    data('etc/group',b'root:x:0:\n')
    data('etc/shells',b'/bin/sh\n/bin/ash\n')
    data('etc/os-release',b'NAME=Oscar\nID=oscar\n')
    return programs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=ARCHITECTURES, default='x86_64')
    args = parser.parse_args()
    arch = ARCHITECTURES[args.arch]
    out = arch.output(HERE)
    kernel = out / 'kernel' / arch.native / 'release'
    native = out / 'native'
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
    busybox = out / BUSYBOX
    dropbear = out / DROPBEAR
    required = [out / 'kernel' / arch.kernel / 'release/dross', *modules.values(), busybox / 'busybox_unstripped', busybox / 'busybox.links',
                busybox / 'LICENSE', dropbear / 'LICENSE', *(dropbear / n for n in ['dropbear','dropbearkey','dropbearconvert','dbclient']),
                out / 'sigwait-check', out / 'teardown-check', out / 'initctl', out / 'test-hostkey', out / 'test-client', out / 'test-stranger', out / 'test-client.pub', out / 'dyntest',
                out / 'libdrosstest.so', out / 'musl-COPYRIGHT', native / arch.linux / 'release/native-run', libc(arch)]
    loader = out / 'kernel/x86_64-unknown-uefi/release/dross-boot.efi'
    if arch.name == 'x86_64': required.append(loader)
    for path in required:
        if not path.is_file(): raise SystemExit(f'Missing staging input: {path}')
    if arch.alpine_sha256 and hashlib.sha256(libc(arch).read_bytes()).hexdigest() != arch.alpine_sha256:
        raise SystemExit(f'Checksum mismatch: {libc(arch)}')
    out.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix='.unix-stage-', dir=out))
    esp = out / 'esp'
    try:
        (stage / 'modules').mkdir()
        def copy(source, destination):
            data = source.read_bytes(); arch.check_elf(data, str(source))
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
            return data
        if arch.name == 'x86_64': copy(loader, stage / 'EFI/BOOT/BOOTX64.EFI')
        copy(out / 'kernel' / arch.kernel / 'release/dross', stage / 'dross.elf')
        # Every program is checked but the kernel, which asks the CPU before it uses what a newer one has.
        programs = {f'modules/{name}': copy(path, stage / 'modules' / name) for name, path in modules.items()}
        (stage / 'modules/entropy.seed').write_bytes(os.urandom(32))
        with tarfile.open(stage / 'modules/rootfs.tar', 'w', format=tarfile.USTAR_FORMAT) as archive:
            programs.update({f'rootfs.tar/{name}': content for name, content in root(arch, archive).items()})
        arch.check_instructions(programs)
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
