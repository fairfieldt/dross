#!/usr/bin/env python3
"""The filesystem the RV64 desktop keeps files on: ext4, with the UUID rv-desktop asks fsd for, and an empty /home, which programs get as `files`.
`DROSS_RV_NVME_MODE=install DROSS_RV_NVME_FIXTURE=OUT ./rv64/build.sh rv-nvme` builds what puts it on the drive, erasing the start of it.
Make it on voyage, not the Mac. usage: make-desktop-fs.py OUT [GIB]"""
import subprocess, sys, tempfile
from pathlib import Path

UUID = 'd0550000-0000-4000-8000-686f6d650001'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
out = Path(sys.argv[1])
gib = int(sys.argv[2]) if len(sys.argv) > 2 else 32
out.unlink(missing_ok=True)
with tempfile.TemporaryDirectory() as tree:
    (Path(tree) / 'home').mkdir()
    subprocess.run([sbin / 'mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', '-U', UUID, '-L', 'dross-home', '-J', 'size=128',
                    '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0,lazy_journal_init=0', '-d', tree, out, f'{gib}G'], check=True)
subprocess.run([sbin / 'e2fsck', '-fn', out], check=True, capture_output=True)
print(out, gib, 'GiB')
