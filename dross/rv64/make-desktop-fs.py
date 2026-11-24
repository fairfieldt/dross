#!/usr/bin/env python3
"""The filesystem the RV64 desktop keeps files on: ext4, with the UUID rv-desktop asks fsd for, and an empty /home, which programs get as `files`.
`DROSS_RV_NVME_MODE=install DROSS_RV_NVME_FIXTURE=OUT ./rv64/build.sh rv-nvme` builds what puts it on the drive, erasing the start of it.
Make it on voyage, not the Mac. --root names a Linux root tar (the retired build-desktop.py's desktop-root.tar was one).
usage: make-desktop-fs.py OUT [GIB] [--root ARCHIVE]"""
import argparse, copy, os, subprocess, tarfile, tempfile
from pathlib import Path, PurePosixPath

UUID = 'd0550000-0000-4000-8000-686f6d650001'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('output', type=Path)
parser.add_argument('gib', nargs='?', type=int, default=32)
parser.add_argument('--root', type=Path)
args = parser.parse_args()
out, gib = args.output, args.gib
if gib < 1:
    parser.error('GIB must be at least one')
if out.exists():
    parser.error('output already exists; choose a new image')
with tempfile.TemporaryDirectory() as tree:
    if args.root:
        with tarfile.open(args.root) as archive:
            # Guest absolute links are made relative before host extraction.
            # data_filter rejects escaping names, links and special files.
            members = []
            for member in archive:
                member = copy.copy(member)
                if member.issym() and member.linkname.startswith('/'):
                    member.linkname = os.path.relpath(member.linkname, '/' + str(PurePosixPath(member.name).parent))
                members.append(member)
            archive.extractall(tree, members=members, filter='data')
    home = Path(tree) / 'home'
    if home.is_symlink():
        parser.error('/home must be a directory')
    home.mkdir(exist_ok=True)
    home.chmod(0o775)
    subprocess.run([sbin / 'mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', '-U', UUID, '-L', 'dross-home', '-J', 'size=128',
                    '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0,lazy_journal_init=0', '-d', tree, out, f'{gib}G'], check=True)
subprocess.run([sbin / 'debugfs', '-w', '-R', 'set_inode_field /home uid 1000', out], check=True, capture_output=True)
subprocess.run([sbin / 'debugfs', '-w', '-R', 'set_inode_field /home gid 1000', out], check=True, capture_output=True)
subprocess.run([sbin / 'e2fsck', '-fn', out], check=True, capture_output=True)
print(out, gib, 'GiB')
