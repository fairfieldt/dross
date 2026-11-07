#!/usr/bin/env python3
"""Add RV64 Mesa and oscar-glcheck to a Unix rootfs.tar. Usage: BASE MESA GLCHECK OUT"""
import io
from pathlib import Path
import sys
import tarfile


def main():
    base, mesa, glcheck, out = map(Path, sys.argv[1:5])
    with tarfile.open(base) as source, tarfile.open(out, 'w', format=tarfile.USTAR_FORMAT) as target:
        for member in source.getmembers():
            target.addfile(member, source.extractfile(member) if member.isfile() else None)
        lib = mesa / 'usr/lib'
        for path in sorted(lib.rglob('*')):
            name = path.relative_to(mesa).as_posix()
            # Mesa's winsys uses libdrm directly; nothing loads libdrm_radeon.
            if path.is_dir() or 'libdrm_radeon' in name or name.endswith('.a') or path.suffix == '.pc':
                continue
            info = tarfile.TarInfo(name)
            info.mode = 0o755
            if path.is_symlink():
                info.type = tarfile.SYMTYPE
                info.linkname = path.readlink().as_posix()
                target.addfile(info)
            else:
                data = path.read_bytes()
                info.size = len(data)
                target.addfile(info, io.BytesIO(data))
        data = glcheck.read_bytes()
        info = tarfile.TarInfo('usr/bin/oscar-glcheck')
        info.size = len(data)
        info.mode = 0o755
        target.addfile(info, io.BytesIO(data))


if __name__ == '__main__':
    main()
