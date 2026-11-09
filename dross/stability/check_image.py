#!/usr/bin/env python3
"""Build a finite check image for Indite's indite-check profile (mac_check.py), in one command.

Run in a dross tree (on Voyage, where the tools are). The init.conf is the image's, with Indite's disk as its root
(a `root` line), its checks and a final `reboot`; this adds a DROSS_SOURCE_SHA line for the network log right after
the root moves. Programs the image needs as boot modules come with --module; files it reads from the Oscar disk, as
/dross-run/NAME, come from the --disk directory. Everything built goes under the tree's target/; --out, a retained
directory outside target (Voyage's /storage), gets BOOTX64.EFI, disk.tar, the init.conf, the module manifest and
image.json, ready for run_manifest.py prepare --target indite --profile indite-check.

  python3 dross/stability/check_image.py --source SHA --init-conf my.conf --disk files/ \\
      --module oscar-session=desktop/target/x86_64-unknown-none/release/oscar-session --out /storage/results/NAME
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

DROSS = Path(__file__).resolve().parents[1]


def run(command, log, **kwargs):
    with log.open('ab') as stream:
        subprocess.run([str(c) for c in command], cwd=DROSS, check=True, stdout=stream, stderr=subprocess.STDOUT, **kwargs)


def digest(path):
    with Path(path).open('rb') as f: return hashlib.file_digest(f, 'sha256').hexdigest()


def marked(conf, source):
    """The init.conf with the source marker once the disk is the root, where /bin/busybox is."""
    lines = conf.splitlines()
    roots = [i for i, line in enumerate(lines) if line.split()[:1] == ['root']]
    if len(roots) != 1: raise ValueError('the init.conf needs one `root` line: indite-check images boot from the Oscar disk')
    if not lines or lines[-1].strip() != 'reboot': raise ValueError('the init.conf must end with `reboot`, so the run returns to Linux')
    if 'DROSS_SOURCE_SHA=' in conf: raise ValueError('the init.conf already has a source marker')
    lines.insert(roots[0]+1, f'check /bin/busybox 0 echo DROSS_SOURCE_SHA={source}')
    return '\n'.join(lines)+'\n'


def disk_archive(directory, out):
    """A flat tar of the directory's regular files, mode 755, without host owners or times."""
    files = sorted(p for p in Path(directory).iterdir())
    for p in files:
        if p.is_symlink() or not p.is_file() or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]*', p.name) or p.name == '.owner':
            raise ValueError('disk files must be regular files with plain names: '+p.name)
    with tarfile.open(out, 'w', format=tarfile.USTAR_FORMAT) as tar:
        for p in files:
            info = tarfile.TarInfo(p.name); info.size = p.stat().st_size; info.mode = 0o755
            with p.open('rb') as stream: tar.addfile(info, stream)
    return {p.name: {'bytes': p.stat().st_size, 'sha256': digest(p)} for p in files}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--source', required=True, help='full commit of this tree')
    p.add_argument('--init-conf', required=True, type=Path)
    p.add_argument('--disk', type=Path, help='directory of files for /dross-run on the Oscar disk')
    p.add_argument('--module', action='append', default=[], metavar='NAME=FILE')
    p.add_argument('--out', required=True, type=Path)
    args = p.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.source): p.error('--source must be a full commit')
    out = args.out.resolve()
    if 'target' in out.parts: p.error('--out must be retained, outside target')
    out.mkdir(parents=True, exist_ok=False)
    work = DROSS/'target/check-image'
    if work.exists(): shutil.rmtree(work)
    work.mkdir(parents=True)
    log = out/'build.log'
    conf = marked(args.init_conf.read_text(), args.source)
    (out/'init.conf').write_text(conf)
    # What an Indite disk-root boot starts besides the core: its filesystem, Ethernet and network services.
    run(['./build-linux.sh'], log)
    run([sys.executable, 'unix/build.py'], log)
    run(['cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none'], log)
    modules = {'fsd': DROSS/'target/x86_64-unknown-none/release/fsd', 'ethd': DROSS/'target/linux/ethd',
               'unix-netd': DROSS/'unix/target/esp/modules/unix-netd'}
    for item in args.module:
        name, _, path = item.partition('=')
        modules[name] = Path(path).resolve()
    empty = work/'empty.tar'
    with tarfile.open(empty, 'w', format=tarfile.USTAR_FORMAT): pass
    run([sys.executable, 'stage-image.py', '--out', work/'image', '--init-conf', out/'init.conf', '--rootfs', empty,
         '--features', 'unix', *[f'--module={n}={f}' for n, f in modules.items()]], log)
    shutil.copy2(work/'image/BOOTX64.EFI', out/'BOOTX64.EFI')
    shutil.copy2(work/'image/manifest.json', out/'modules.json')
    record = {'machine': 'indite', 'profile': 'indite-check', 'source': args.source,
              'efi': {'bytes': (out/'BOOTX64.EFI').stat().st_size, 'sha256': digest(out/'BOOTX64.EFI')},
              'init_conf_sha256': digest(out/'init.conf')}
    if args.disk:
        record['disk_files'] = disk_archive(args.disk, out/'disk.tar')
        record['disk'] = {'bytes': (out/'disk.tar').stat().st_size, 'sha256': digest(out/'disk.tar')}
    (out/'image.json').write_text(json.dumps(record, indent=2)+'\n')
    print(json.dumps(record, indent=2))


if __name__ == '__main__':
    sys.exit(main())
