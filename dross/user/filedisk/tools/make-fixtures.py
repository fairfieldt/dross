#!/usr/bin/env python3
"""Makes the disk filedisk's host tests read, tests/fixtures/xp.img.gz, and what it holds, tests/fixtures/manifest.txt.

  make-fixtures.py HOST DIR    from a machine with mtools (mformat, mcopy, mmd, mdel, mshowfat, minfo): makes the FAT32
                               volume here and the rest on HOST, a Linux machine with mkntfs and libntfs-3g (Debian's
                               ntfs-3g package) where no root is needed, in DIR, a directory of the caller's own there
  make-fixtures.py remote DIR  the part HOST runs, given DIR/fat.vol and DIR/fat.txt

The disk is shaped like the VAIO's: an MBR with partition 1 NTFS at sector 63 (Windows XP's C:), then an extended
partition holding a FAT32 logical drive (5) and a second NTFS one (6), and a little unpartitioned space. NTFS volumes
are made by mkntfs and filled through libntfs-3g's own calls (ctypes), and FAT32 by mtools, so where every file lies
comes from those tools (ntfs_attr_vcn_to_lcn, mshowfat), not from filedisk's parser.

Files hold `pattern(TAG, size)`: each 512-byte sector starts `TAG` and its offset in hex, so a sector read from the
wrong place shows. The tests compute the same pattern.

Most refusals are this disk with a few bytes changed (`case` lines' patches), made here by locating the bytes with a
small parser of this script's own. ntfs-3g is asked about the cases it has an opinion on (its read-write mount refuses
an unclean or 2.0 $LogFile and a hibernated volume), and the run fails if it disagrees with the case (`oracle` lines).

Manifest lines (whitespace separated; byte offsets are of the whole disk):
  disk FILE SECTORS SHA256              the image, its size and the hash of its uncompressed bytes
  file PIN PATH PARTITION TAG SIZE LIST RANGES
                                        PATH (looked up with %partition=PIN, or `-`) is found on PARTITION, holds
                                        pattern(TAG, SIZE) at RANGES (START+LENGTH,...), and LIST is 1 if its data runs
                                        continue in other MFT records
  case NAME PIN PATH EXPECT PATCHES     with PATCHES (OFFSET:HEX,... or `-`) applied, PATH is refused for EXPECT (a
                                        Refusal variant), or found if EXPECT is ok:TAG
  oracle NAME accepts|refuses           what ntfs-3g's read-write mount said of case NAME's NTFS volume
"""
import ctypes
import gzip
import hashlib
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE.parent / 'tests/fixtures'
SECTOR = 512
# Partition 1 at XP's first sector; the volumes' sizes.
P1_START = 63
XP_MIB, FAT_MIB, FRAG_MIB = 24, 34, 16
# Sectors from an extended boot record to its logical partition, and unpartitioned space at the disk's end.
EBR_GAP = 63
TAIL = 2048


def pattern(tag, size):
    assert len(tag) == 6
    out = bytearray()
    for at in range(0, size, SECTOR):
        out += b'%s%09x\n' % (tag.encode(), at) + tag[:1].encode() * 495 + b'\n'
    return bytes(out[:size])


def u16(b, at):
    return struct.unpack_from('<H', b, at)[0]


def u32(b, at):
    return struct.unpack_from('<I', b, at)[0]


def u64(b, at):
    return struct.unpack_from('<Q', b, at)[0]


def merge(ranges):
    """[(start, length)] with neighbours joined."""
    out = []
    for start, length in ranges:
        if out and out[-1][0] + out[-1][1] == start:
            out[-1] = (out[-1][0], out[-1][1] + length)
        else:
            out.append((start, length))
    return out


# ---- FAT32, with mtools (run where they are) ----

def mtools(*command, **arguments):
    return subprocess.run([str(c) for c in command], check=True, text=True, capture_output=True,
                          env={**os.environ, 'MTOOLS_SKIP_CHECK': '1'}, **arguments)


def showfat(volume, path):
    """The clusters of PATH's chain, in order (mshowfat prints runs as <first-last>)."""
    out = mtools('mshowfat', '-i', volume, '::' + path).stdout
    clusters = []
    for first, last in re.findall(r'<(\d+)(?:-(\d+))?>', out):
        clusters += range(int(first), int(last or first) + 1)
    return clusters


def free_bytes(volume):
    return int(re.search(r'([\d ]+) bytes free', mtools('mdir', '-i', volume, '::/').stdout).group(1).replace(' ', ''))


def make_fat(out, start):
    """The FAT32 volume for partition 5 at `start`, with 512-byte clusters, and fat.txt: each file's clusters."""
    volume = out / 'fat.vol'
    sectors = FAT_MIB << 11
    volume.write_bytes(bytes(sectors * SECTOR))
    mtools('mformat', '-i', volume, '-F', '-c', '1', '-T', sectors, '-h', '255', '-s', '63', '-H', start, '-v', 'FATDROSS', '::')
    files = {}
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)

        def put(path, data):
            local = scratch / 'item'
            local.write_bytes(data)
            mtools('mcopy', '-i', volume, local, '::' + path)

        mtools('mmd', '-i', volume, '::/FatDross', '::/FatDross/A Long Folder Name With Spaces', '::/Fill')
        put('/FatDross/Contiguous-Image.Img', pattern('FATCON', 128 << 10))
        put('/FatDross/odd.img', pattern('FATODD', 5000))
        # Fragmentation: a big filler, 400 small ones, a tail filler taking the rest, then every other small one
        # deleted: the only free space is 200 holes of four clusters, which the image must take.
        put('/Fill/BIG.BIN', bytes(free_bytes(volume) - 400 * 2048 - 64 * 1024))
        for i in range(400):
            (scratch / f'F{i:03}.BIN').write_bytes(bytes([i % 251 + 1]) * 2048)
        mtools('mcopy', '-i', volume, *sorted(scratch.glob('F*.BIN')), '::/Fill/')
        put('/Fill/TAIL.BIN', bytes(free_bytes(volume)))
        assert free_bytes(volume) == 0, free_bytes(volume)
        mtools('mdel', '-i', volume, *[f'::/Fill/F{i:03}.BIN' for i in range(1, 400, 2)])
        put('/FatDross/A Long Folder Name With Spaces/Fragmented-Image.img', pattern('FATFRG', 256 << 10))
    for path in ['/FatDross/Contiguous-Image.Img', '/FatDross/A Long Folder Name With Spaces/Fragmented-Image.img',
                 '/FatDross/odd.img', '/Fill/F000.BIN', '/FatDross/A Long Folder Name With Spaces']:
        files[path] = showfat(volume, path)
    frag = files['/FatDross/A Long Folder Name With Spaces/Fragmented-Image.img']
    assert sum(1 for a, b in zip(frag, frag[1:]) if b != a + 1) >= 50, 'the FAT image is not fragmented'
    with open(out / 'fat.txt', 'w') as f:
        f.write('# ' + subprocess.run(['mtools', '--version'], capture_output=True, text=True).stdout.splitlines()[0] + '\n')
        for path, clusters in files.items():
            f.write(f'{",".join(map(str, clusters))}\t{path}\n')


# ---- NTFS, with libntfs-3g (run on the Linux host) ----

class Ntfs3g:
    """A volume mounted read-write through libntfs-3g's own calls: no FUSE, no root."""
    S_IFREG, S_IFDIR = 0o100000, 0o040000

    def __init__(self, path):
        lib = ctypes.CDLL('libntfs-3g.so.89', use_errno=True)
        p = ctypes.c_void_p
        for name, result, arguments in [
            ('ntfs_mount', p, [ctypes.c_char_p, ctypes.c_uint32]), ('ntfs_umount', ctypes.c_int, [p, ctypes.c_int]),
            ('ntfs_pathname_to_inode', p, [p, p, ctypes.c_char_p]), ('ntfs_inode_close', ctypes.c_int, [p]),
            ('ntfs_create', p, [p, ctypes.c_uint32, p, ctypes.c_uint8, ctypes.c_uint32]),
            ('ntfs_attr_open', p, [p, ctypes.c_uint32, p, ctypes.c_uint32]), ('ntfs_attr_close', None, [p]),
            ('ntfs_attr_pwrite', ctypes.c_int64, [p, ctypes.c_int64, ctypes.c_int64, ctypes.c_char_p]),
            ('ntfs_attr_truncate', ctypes.c_int, [p, ctypes.c_int64]),
            ('ntfs_attr_truncate_solid', ctypes.c_int, [p, ctypes.c_int64]),
            ('ntfs_log_set_handler', None, [p]),
            ('ntfs_attr_vcn_to_lcn', ctypes.c_int64, [p, ctypes.c_int64]),
            ('ntfs_set_ntfs_dos_name', ctypes.c_int, [p, p, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_int]),
            ('ntfs_delete', ctypes.c_int, [p, ctypes.c_char_p, p, p, p, ctypes.c_uint8]),
        ]:
            function = getattr(lib, name)
            function.restype, function.argtypes = result, arguments
        self.lib = lib
        # The library's own error lines go to stderr, so a failure says which step refused.
        lib.ntfs_log_set_handler(ctypes.cast(lib.ntfs_log_handler_stderr, p))
        self.unnamed = ctypes.addressof(ctypes.c_uint16.in_dll(lib, 'AT_UNNAMED'))
        self.vol = lib.ntfs_mount(str(path).encode(), 0)
        if not self.vol:
            raise OSError(ctypes.get_errno(), f'ntfs_mount {path}')

    def inode(self, path):
        ni = self.lib.ntfs_pathname_to_inode(self.vol, None, path.encode())
        if not ni:
            raise OSError(ctypes.get_errno(), f'no {path}')
        return ni

    def create(self, path, directory=False, short=None):
        parent, name = path.rsplit('/', 1)
        units = (ctypes.c_uint16 * len(name))(*map(ord, name))
        dir_ni = self.inode(parent or '/')
        ni = self.lib.ntfs_create(dir_ni, 0, units, len(name), self.S_IFDIR if directory else self.S_IFREG)
        if not ni:
            raise OSError(ctypes.get_errno(), f'ntfs_create {path}')
        if short:
            # Like Windows: the long name becomes the Win32 one, beside a DOS 8.3 one. Closes both inodes.
            if self.lib.ntfs_set_ntfs_dos_name(ni, dir_ni, short.encode(), len(short), 0):
                raise OSError(ctypes.get_errno(), f'short name {short} for {path}')
            return
        self.lib.ntfs_inode_close(ni)
        self.lib.ntfs_inode_close(dir_ni)

    def write(self, path, offset, data, size=None, solid=True, step=None):
        """Writes `data` at `offset`. Growing a file allocates its clusters first, as Windows does: left to itself,
        ntfs-3g grows a file as a sparse hole and fills it as written. With `step`, the file grows that many bytes at
        a time: ntfs-3g's allocator takes at most one free range from each 4 KiB of $Bitmap in a pass, so one large
        request into many small holes fails with ENOSPC."""
        ni = self.inode(path)
        na = self.lib.ntfs_attr_open(ni, 0x80, self.unnamed, 0)
        assert na, path
        try:
            step = step or max(len(data), 1)
            for at in range(0, len(data), step):
                piece = data[at:at + step]
                if solid and self.lib.ntfs_attr_truncate_solid(na, offset + at + len(piece)):
                    raise OSError(ctypes.get_errno(), f'allocate {path}')
                if self.lib.ntfs_attr_pwrite(na, offset + at, len(piece), piece) != len(piece):
                    raise OSError(ctypes.get_errno(), f'write {path}')
            if size is not None and self.lib.ntfs_attr_truncate(na, size):
                raise OSError(ctypes.get_errno(), f'truncate {path}')
        finally:
            # Closed whatever happened, so a failed write leaves a file that can be deleted.
            self.lib.ntfs_attr_close(na)
            self.lib.ntfs_inode_close(ni)

    def delete(self, path):
        parent, name = path.rsplit('/', 1)
        units = (ctypes.c_uint16 * len(name))(*map(ord, name))
        # Closes both inodes.
        if self.lib.ntfs_delete(self.vol, path.encode(), self.inode(path), self.inode(parent or '/'), units, len(name)):
            raise OSError(ctypes.get_errno(), f'ntfs_delete {path}')

    def fill(self, path):
        """Appends to `path` until the volume has no cluster left; how many bytes went in."""
        ni = self.inode(path)
        na = self.lib.ntfs_attr_open(ni, 0x80, self.unnamed, 0)
        at = 0
        # Running out of space is the point here: keep the library's error lines for that quiet.
        self.lib.ntfs_log_set_handler(ctypes.cast(self.lib.ntfs_log_handler_null, ctypes.c_void_p))
        for chunk in (1 << 16, 1 << 12, SECTOR):
            data = bytes(chunk)
            while (not self.lib.ntfs_attr_truncate_solid(na, at + chunk)
                   and self.lib.ntfs_attr_pwrite(na, at, chunk, data) == chunk):
                at += chunk
        self.lib.ntfs_log_set_handler(ctypes.cast(self.lib.ntfs_log_handler_stderr, ctypes.c_void_p))
        self.lib.ntfs_attr_close(na)
        self.lib.ntfs_inode_close(ni)
        return at

    def record(self, path):
        ni = self.inode(path)
        number = ctypes.cast(ni, ctypes.POINTER(ctypes.c_uint64))[0]
        self.lib.ntfs_inode_close(ni)
        return number

    def lcns(self, path, clusters):
        ni = self.inode(path)
        na = self.lib.ntfs_attr_open(ni, 0x80, self.unnamed, 0)
        lcns = [self.lib.ntfs_attr_vcn_to_lcn(na, vcn) for vcn in range(clusters)]
        self.lib.ntfs_attr_close(na)
        self.lib.ntfs_inode_close(ni)
        assert all(lcn >= 0 for lcn in lcns), (path, lcns[:8])
        return lcns

    def close(self):
        if self.lib.ntfs_umount(self.vol, 0):
            raise OSError(ctypes.get_errno(), 'ntfs_umount')


def mkntfs(path, mib, cluster, start, label):
    path.write_bytes(bytes(mib << 20))
    subprocess.run(['/usr/sbin/mkntfs', '-F', '-Q', '-q', '-T', '-s', '512', '-c', str(cluster), '-p', str(start),
                    '-H', '255', '-S', '63', '-L', label, str(path)], check=True)


def make_xp(path, start):
    """Partition 1: as XP's C: might hold it. 4 KiB clusters."""
    mkntfs(path, XP_MIB, 4096, start, 'XPDROSS')
    v = Ntfs3g(path)
    files = {}
    v.create('/pagefile.sys')
    v.write('/pagefile.sys', 0, pattern('PAGEFL', 1 << 20))
    v.create('/hiberfil.sys')
    v.write('/hiberfil.sys', 0, bytes(8192))
    v.create('/Dross', directory=True, short='DROSS')
    v.create('/Dross/Data.img', short='DATA.IMG')
    v.write('/Dross/Data.img', 0, pattern('DATA01', 1 << 20))
    files['/Dross/Data.img'] = ('DATA01', 1 << 20)
    v.create('/Dross/Images.For-Testing', directory=True, short='IMAGES~1.FOR')
    # Enough long names that the folder's index needs nodes in $INDEX_ALLOCATION below its root.
    for i in range(150):
        v.create(f'/Dross/Images.For-Testing/Entry-Number-{i:03}-With-A-Name-Long-Enough-To-Fill-Index-Blocks.txt')
    v.create('/Dross/Images.For-Testing/Second-Level_Directory', directory=True, short='SECOND~1')
    nested = '/Dross/Images.For-Testing/Second-Level_Directory/Data-Image.Ext4.IMG'
    v.create(nested, short='DATA-I~1.IMG')
    v.write(nested, 0, pattern('NESTED', 256 << 10))
    files[nested] = ('NESTED', 256 << 10)
    v.create('/Dross/odd.img')
    v.write('/Dross/odd.img', 0, pattern('ODDODD', 5000))
    v.create('/Dross/small.img')
    v.write('/Dross/small.img', 0, pattern('SMALLL', 100))
    v.create('/Dross/empty.img')
    # A hole of 64 KiB, then 64 KiB written: ntfs-3g makes it sparse.
    v.create('/Dross/sparse.img')
    v.write('/Dross/sparse.img', 64 << 10, pattern('SPARSE', 64 << 10), solid=False)
    # Two names that differ only in case, as only a POSIX name (here ntfs-3g's) can.
    v.create('/Dross/Twin.img')
    v.write('/Dross/Twin.img', 0, pattern('TWIN01', 4096))
    v.create('/Dross/TWIN.IMG')
    v.write('/Dross/TWIN.IMG', 0, pattern('TWIN02', 4096))
    v.create('/Common', directory=True)
    v.create('/Common/Same.img')
    v.write('/Common/Same.img', 0, pattern('SAMEXP', 64 << 10))
    files['/Common/Same.img'] = ('SAMEXP', 64 << 10)
    for name in ['/hiberfil.sys', '/Dross/odd.img', '/Dross/small.img', '/Dross/empty.img', '/Dross/sparse.img']:
        files.setdefault(name, (None, None))
    records = {name: v.record(name) for name in files}
    lcns = {name: v.lcns(name, size // 4096) for name, (tag, size) in files.items() if tag}
    lcns['/hiberfil.sys'] = v.lcns('/hiberfil.sys', 2)
    v.close()
    return files, records, lcns


def make_frag(path, start):
    """Partition 6: 512-byte clusters, and an image written after the volume's free space was made into hundreds of
    two-cluster holes (small files, the rest filled, every other small file deleted), so that its runs need
    $ATTRIBUTE_LIST and extension records."""
    mkntfs(path, FRAG_MIB, 512, start, 'FRAGDROSS')
    v = Ntfs3g(path)
    v.create('/Windows', directory=True, short='WINDOWS')
    v.create('/Dross', directory=True, short='DROSS')
    v.create('/Dross/Frag.img', short='FRAG.IMG')
    v.create('/Common', directory=True)
    v.create('/Common/Same.img')
    v.write('/Common/Same.img', 0, pattern('SAMEFR', 64 << 10))
    v.create('/Windows/Big.bin')
    small = 3200
    for i in range(small):
        v.create(f'/Windows/F{i:04}.bin')
        v.write(f'/Windows/F{i:04}.bin', 0, pattern(f'F{i:05}', 1024))
    v.fill('/Windows/Big.bin')
    # Every other small file in disk order, not name order: ntfs-3g moves on 4096 clusters after each allocation,
    # so files made one after another are not neighbours, and deleting by name leaves holes that run together.
    by_place = sorted(range(small), key=lambda i: v.lcns(f'/Windows/F{i:04}.bin', 1)[0])
    for i in by_place[1::2]:
        v.delete(f'/Windows/F{i:04}.bin')
    # 200 holes stay free for the extension records' growth and the attribute list.
    size = (small // 2 - 200) * 1024
    v.write('/Dross/Frag.img', 0, pattern('FRAG01', size), step=1024)
    files = {'/Dross/Frag.img': ('FRAG01', size), '/Common/Same.img': ('SAMEFR', 64 << 10)}
    records = {name: v.record(name) for name in files}
    lcns = {name: v.lcns(name, size // 512) for name, (tag, size) in files.items()}
    v.close()
    return files, records, lcns


class Volume:
    """This script's own reading of an NTFS volume in the disk image: where records, attributes and data bytes are,
    for patches. It reads only what mkntfs and ntfs-3g made here, and asserts what it assumes."""

    def __init__(self, disk, start):
        self.disk, self.start = disk, start
        boot = disk[start:start + SECTOR]
        assert boot[3:11] == b'NTFS    '
        self.cluster = u16(boot, 11) * boot[13]
        self.clusters = u64(boot, 0x28) // boot[13]
        self.mft_lcn, self.mirror_lcn = u64(boot, 0x30), u64(boot, 0x38)
        code = struct.unpack_from('b', boot, 0x40)[0]
        self.record_size = code * self.cluster if code > 0 else 1 << -code
        self.mft = None
        self.mft = self.runs(0, 0x80)

    def fixed(self, at, size):
        b = bytearray(self.disk[at:at + size])
        offset, count = u16(b, 4), u16(b, 6)
        for i in range(1, count):
            b[i * SECTOR - 2:i * SECTOR] = b[offset + 2 * i:offset + 2 * i + 2]
        return b

    def record_at(self, n):
        if self.mft is None:
            return self.start + self.mft_lcn * self.cluster + n * self.record_size
        return self.data_at(self.mft, n * self.record_size, self.record_size)

    def data_at(self, runs, offset, length=1):
        """The disk byte of data byte `offset`, which with `length` must lie in one run."""
        for vcn, lcn, count in runs:
            if vcn * self.cluster <= offset < (vcn + count) * self.cluster:
                assert offset + length <= (vcn + count) * self.cluster, 'spans runs'
                return self.start + lcn * self.cluster + offset - vcn * self.cluster
        raise AssertionError(f'no run holds data byte {offset}')

    def attribute(self, n, kind, name=''):
        """(disk byte of the attribute, its bytes, fixed up) in record n."""
        at = self.record_at(n)
        record = self.fixed(at, self.record_size)
        assert record[:4] == b'FILE', n
        offset = u16(record, 0x14)
        while u32(record, offset) != 0xffffffff:
            length = u32(record, offset + 4)
            a = record[offset:offset + length]
            attr_name = a[u16(a, 10):u16(a, 10) + 2 * a[9]].decode('utf-16-le')
            if u32(a, 0) == kind and attr_name == name:
                return at + offset, bytes(a)
            offset += length
        raise AssertionError(f'record {n} has no attribute {kind:#x} {name!r}')

    def runs(self, n, kind):
        _, a = self.attribute(n, kind)
        assert a[8] == 1, 'resident'
        pairs, vcn, lcn, out = u16(a, 0x20), u64(a, 0x10), 0, []
        while a[pairs]:
            lb, ob = a[pairs] & 15, a[pairs] >> 4
            length = int.from_bytes(a[pairs + 1:pairs + 1 + lb], 'little', signed=True)
            lcn += int.from_bytes(a[pairs + 1 + lb:pairs + 1 + lb + ob], 'little', signed=True)
            assert ob, 'a hole'
            out.append((vcn, lcn, length))
            vcn += length
            pairs += 1 + lb + ob
        return out

    def value_at(self, n, kind, offset):
        """The disk byte of byte `offset` of a resident attribute's value."""
        at, a = self.attribute(n, kind)
        assert a[8] == 0
        return at + u16(a, 0x14) + offset

    def list_extensions(self, n):
        """The records other than n that n's attribute list names for $DATA."""
        _, a = self.attribute(n, 0x20)
        if a[8] == 0:
            value = a[u16(a, 0x14):u16(a, 0x14) + u32(a, 0x10)]
        else:
            value = b''.join(self.disk[self.start + lcn * self.cluster:self.start + (lcn + count) * self.cluster]
                             for _, lcn, count in self.runs(n, 0x20))[:u64(a, 0x30)]
        out, at = [], 0
        while at < len(value):
            if u32(value, at) == 0x80 and u64(value, at + 0x10) & ((1 << 48) - 1) != n:
                out.append(u64(value, at + 0x10) & ((1 << 48) - 1))
            at += u16(value, at + 4)
        return out, a[8] == 0


def patch(offset, data):
    """A patch, which must not touch the last two bytes of a sector (update sequence words) unless it means to."""
    return (offset, bytes(data))


def safe(offset, data):
    assert all((offset + i) % SECTOR < SECTOR - 2 for i in range(len(data))), f'patch at {offset} hits a sector end'
    return patch(offset, data)


def restart_page(log_size, version, in_use, clean, lsn):
    """A $LogFile restart page (4096 bytes, RSTR) with one log client, its fixups applied: what Windows XP leaves at
    the start of $LogFile, with the client in use or not and the volume-is-clean flag set or not."""
    page = bytearray(4096)
    page[:4] = b'RSTR'
    struct.pack_into('<HHQIIHhh', page, 4, 0x1e, 9, 0, 4096, 4096, 0x30, version[1], version[0])
    area = 0x30
    bits = log_size.bit_length()
    struct.pack_into('<QHHHHIHHqIHHI', page, area, lsn, 1, 0xffff if in_use else 0, 0 if in_use else 0xffff,
                     2 if clean else 0, 67 - bits, 0x30 + 0xa0, 0x30, log_size, 0, 0x30, 0x40, 1)
    client = area + 0x30
    struct.pack_into('<QQHHH6xI', page, client, lsn, lsn, 0xffff, 0xffff, 1, 8)
    page[client + 0x20:client + 0x28] = 'NTFS'.encode('utf-16-le')
    usn = b'\x01\x00'
    page[0x1e:0x20] = usn
    for i in range(1, 9):
        page[0x1e + 2 * i:0x20 + 2 * i] = page[i * SECTOR - 2:i * SECTOR]
        page[i * SECTOR - 2:i * SECTOR] = usn
    return bytes(page)


def ntfs3g_mounts(volume_bytes):
    """Whether ntfs-3g mounts this volume read-write (in a child process, on a copy)."""
    with tempfile.NamedTemporaryFile(suffix='.ntfs') as f:
        f.write(volume_bytes)
        f.flush()
        probe = ('import ctypes,sys; lib=ctypes.CDLL("libntfs-3g.so.89"); lib.ntfs_mount.restype=ctypes.c_void_p; '
                 'lib.ntfs_mount.argtypes=[ctypes.c_char_p,ctypes.c_uint32]; lib.ntfs_umount.argtypes=[ctypes.c_void_p,ctypes.c_int]; '
                 'v=lib.ntfs_mount(sys.argv[1].encode(),0); sys.exit(0 if v and lib.ntfs_umount(v,0)==0 else 1)')
        return subprocess.run([sys.executable, '-c', probe, f.name], capture_output=True).returncode == 0


def mbr_entry(status, kind, first, sectors):
    return struct.pack('<B3sB3sII', status, b'\xfe\xff\xff', kind, b'\xfe\xff\xff', first, sectors)


def boot_record(entries):
    b = bytearray(SECTOR)
    for i, e in enumerate(entries):
        b[446 + 16 * i:446 + 16 * (i + 1)] = e
    b[510:512] = b'\x55\xaa'
    return b


def remote(out):
    xp_sectors, fat_sectors, frag_sectors = XP_MIB << 11, FAT_MIB << 11, FRAG_MIB << 11
    ext_start = P1_START + xp_sectors
    p5 = ext_start + EBR_GAP
    ebr2 = p5 + fat_sectors
    p6 = ebr2 + EBR_GAP
    ext_end = p6 + frag_sectors
    total = ext_end + TAIL
    xp_files, xp_records, xp_lcns = make_xp(out / 'xp.ntfs', P1_START)
    frag_files, frag_records, frag_lcns = make_frag(out / 'frag.ntfs', p6)
    disk = bytearray(total * SECTOR)
    # The MBR, as XP's: a boot code area left as zeros, partition 1 active.
    disk[:SECTOR] = boot_record([mbr_entry(0x80, 0x07, P1_START, xp_sectors), mbr_entry(0, 0x0f, ext_start, ext_end - ext_start)])
    disk[ext_start * SECTOR:(ext_start + 1) * SECTOR] = boot_record(
        [mbr_entry(0, 0x0c, p5 - ext_start, fat_sectors), mbr_entry(0, 0x05, ebr2 - ext_start, EBR_GAP + frag_sectors)])
    disk[ebr2 * SECTOR:(ebr2 + 1) * SECTOR] = boot_record([mbr_entry(0, 0x07, p6 - ebr2, frag_sectors)])
    disk[P1_START * SECTOR:(P1_START + xp_sectors) * SECTOR] = (out / 'xp.ntfs').read_bytes()
    disk[p5 * SECTOR:(p5 + fat_sectors) * SECTOR] = (out / 'fat.vol').read_bytes()
    disk[p6 * SECTOR:(p6 + frag_sectors) * SECTOR] = (out / 'frag.ntfs').read_bytes()
    lines = []

    def ntfs_ranges(start, lcns, cluster):
        return merge([(start * SECTOR + lcn * cluster, cluster) for lcn in lcns])

    def file_line(pin, path, partition, tag, size, listed, ranges):
        lines.append(f'file {pin} {path} {partition} {tag} {size} {int(listed)} ' + ','.join(f'{s}+{n}' for s, n in ranges))

    xp, frag = Volume(disk, P1_START * SECTOR), Volume(disk, p6 * SECTOR)
    data_ranges = ntfs_ranges(P1_START, xp_lcns['/Dross/Data.img'], 4096)
    file_line('-', '/dross/data.img', 1, 'DATA01', 1 << 20, False, data_ranges)
    file_line('1', '\\DROSS\\DATA.IMG', 1, 'DATA01', 1 << 20, False, data_ranges)
    nested = ntfs_ranges(P1_START, xp_lcns['/Dross/Images.For-Testing/Second-Level_Directory/Data-Image.Ext4.IMG'], 4096)
    file_line('-', '/dross/images.for-testing/second-level_directory/data-image.ext4.img', 1, 'NESTED', 256 << 10, False, nested)
    file_line('-', '/DROSS/IMAGES~1.FOR/SECOND~1/DATA-I~1.IMG', 1, 'NESTED', 256 << 10, False, nested)
    frag_ranges = ntfs_ranges(p6, frag_lcns['/Dross/Frag.img'], 512)
    extensions, list_resident = frag.list_extensions(frag_records['/Dross/Frag.img'])
    assert len(extensions) >= 2, 'Frag.img should need extension records'
    file_line('-', '/dross/frag.img', 6, 'FRAG01', frag_files['/Dross/Frag.img'][1], True, frag_ranges)
    file_line('1', '/common/same.img', 1, 'SAMEXP', 64 << 10, False, ntfs_ranges(P1_START, xp_lcns['/Common/Same.img'], 4096))
    file_line('6', '/common/same.img', 6, 'SAMEFR', 64 << 10, False, ntfs_ranges(p6, frag_lcns['/Common/Same.img'], 512))
    # FAT32: clusters from mshowfat, at the data area the boot sector says.
    boot = disk[p5 * SECTOR:(p5 + 1) * SECTOR]
    fat_at = p5 * SECTOR + u16(boot, 14) * SECTOR
    fat_bytes = u32(boot, 36) * SECTOR
    data_at = fat_at + boot[16] * fat_bytes
    chains = {}
    for line in (out / 'fat.txt').read_text().splitlines()[1:]:
        clusters, path = line.split('\t')
        chains[path] = [int(c) for c in clusters.split(',')]
    fat_ranges = lambda path: merge([(data_at + (c - 2) * SECTOR, SECTOR) for c in chains[path]])
    contiguous = '/FatDross/Contiguous-Image.Img'
    fragmented = '/FatDross/A Long Folder Name With Spaces/Fragmented-Image.img'
    file_line('-', '/fatdross/contiguous-image.img', 5, 'FATCON', 128 << 10, False, fat_ranges(contiguous))
    file_line('5', '/FATDROSS/CONTIG~1.IMG', 5, 'FATCON', 128 << 10, False, fat_ranges(contiguous))
    file_line('-', fragmented.lower().replace(' ', '%20'), 5, 'FATFRG', 256 << 10, False, fat_ranges(fragmented))

    def case(name, pin, path, expect, patches=()):
        text = ','.join(f'{offset}:{data.hex()}' for offset, data in patches) or '-'
        lines.append(f'case {name} {pin} {path} {expect} {text}')

    def applied(patches, start, sectors):
        copy = bytearray(disk[start * SECTOR:(start + sectors) * SECTOR])
        for offset, data in patches:
            offset -= start * SECTOR
            copy[offset:offset + len(data)] = data
        return bytes(copy)

    def oracle(name, patches, accepts):
        said = ntfs3g_mounts(applied(patches, P1_START, xp_sectors))
        lines.append(f'oracle {name} {"accepts" if said else "refuses"}')
        assert said == accepts, f'ntfs-3g {"accepts" if said else "refuses"} {name}'

    data_record = xp_records['/Dross/Data.img']
    record_at = xp.record_at(data_record)
    # The volume.
    flags_at = xp.value_at(3, 0x70, 10)
    mirror_flags_at = xp.start + xp.mirror_lcn * xp.cluster + 3 * xp.record_size + (flags_at - xp.record_at(3))
    flags = u16(disk, flags_at)
    for name, value in [('ntfs-dirty', flags | 1), ('ntfs-chkdsk-underway', flags | 0x4000)]:
        case(name, '-', '/dross/data.img', 'VolumeDirty', [safe(flags_at, struct.pack('<H', value)), safe(mirror_flags_at, struct.pack('<H', value))])
    case('ntfs-version-3.0', '-', '/dross/data.img', 'NtfsVersion', [safe(flags_at - 1, b'\x00'), safe(mirror_flags_at - 1, b'\x00')])
    case('ntfs-mirror-differs', '-', '/dross/data.img', 'Corrupt', [safe(xp.start + xp.mirror_lcn * xp.cluster + 2 * xp.record_size + 0x60, b'\x5a')])
    case('ntfs-gone-from-mft', '-', '/dross/data.img', 'Corrupt', [safe(record_at + 0x16, b'\x00')])
    # $LogFile: mkntfs leaves it empty (clean); restart pages as Windows writes them, clean and not.
    log_runs = xp.runs(2, 0x80)
    _, log_attr = xp.attribute(2, 0x80)
    log_size = u64(log_attr, 0x30)
    log_pages = lambda **kind: [patch(xp.data_at(log_runs, 0, 4096), restart_page(log_size, lsn=0x1000, **kind)),
                                patch(xp.data_at(log_runs, 4096, 4096), restart_page(log_size, lsn=0x0fff, **kind))]
    clean, unclean = log_pages(version=(1, 1), in_use=True, clean=True), log_pages(version=(1, 1), in_use=True, clean=False)
    closed, cached = log_pages(version=(1, 1), in_use=False, clean=False), log_pages(version=(2, 0), in_use=True, clean=True)
    garbage = [patch(xp.data_at(log_runs, 0, 512), b'RSTR' + bytes(508))]
    case('ntfs-log-clean', '-', '/dross/data.img', 'ok:DATA01', clean)
    case('ntfs-log-closed', '-', '/dross/data.img', 'ok:DATA01', closed)
    case('ntfs-log-unclean', '-', '/dross/data.img', 'LogNotClean', unclean)
    case('ntfs-log-2.0', '-', '/dross/data.img', 'LogCached', cached)
    case('ntfs-log-no-restart-page', '-', '/dross/data.img', 'LogNotClean', garbage)
    oracle('ntfs-good', [], True)
    oracle('ntfs-log-clean', clean, True)
    oracle('ntfs-log-closed', closed, True)
    oracle('ntfs-log-unclean', unclean, False)
    oracle('ntfs-log-2.0', cached, False)
    oracle('ntfs-log-no-restart-page', garbage, False)
    # Hibernation.
    hiber = P1_START * SECTOR + xp_lcns['/hiberfil.sys'][0] * 4096
    hiber_data_at, _ = xp.attribute(xp_records['/hiberfil.sys'], 0x80)
    for name, magic in [('ntfs-hibernated', b'hibr'), ('ntfs-hibernated-upper', b'HIBR')]:
        case(name, '-', '/dross/data.img', 'Hibernated', [safe(hiber, magic)])
        oracle(name, [safe(hiber, magic)], False)
    case('ntfs-awake', '-', '/dross/data.img', 'ok:DATA01', [safe(hiber, b'wake')])
    short = [safe(hiber_data_at + 0x30, struct.pack('<Q', 2048)), safe(hiber_data_at + 0x38, struct.pack('<Q', 2048))]
    case('ntfs-hiberfil-short', '-', '/dross/data.img', 'Hibernated', short)
    oracle('ntfs-hiberfil-short', short, False)
    # The image's own attributes.
    data_attr_at, data_attr = xp.attribute(data_record, 0x80)
    attr_flags = u16(data_attr, 0x0c)
    for name, bit, expect in [('ntfs-compressed', 0x0001, 'Compressed'), ('ntfs-encrypted', 0x4000, 'Encrypted'), ('ntfs-sparse-flag', 0x8000, 'Sparse')]:
        case(name, '-', '/dross/data.img', expect, [safe(data_attr_at + 0x0c, struct.pack('<H', attr_flags | bit))])
    information = xp.value_at(data_record, 0x10, 0x20)
    file_attributes = u32(disk, information)
    for name, bit, expect in [('ntfs-si-compressed', 0x0800, 'Compressed'), ('ntfs-si-encrypted', 0x4000, 'Encrypted'),
                              ('ntfs-si-sparse', 0x0200, 'Sparse'), ('ntfs-reparse-point', 0x0400, 'Elsewhere'), ('ntfs-offline', 0x1000, 'Elsewhere')]:
        case(name, '-', '/dross/data.img', expect, [safe(information, struct.pack('<I', file_attributes | bit))])
    case('ntfs-uninitialized', '-', '/dross/data.img', 'Uninitialized', [safe(data_attr_at + 0x38, struct.pack('<Q', (1 << 20) - 4096))])
    case('ntfs-resident', '-', '/dross/small.img', 'Resident')
    case('ntfs-empty', '-', '/dross/empty.img', 'Resident')
    case('ntfs-not-whole-blocks', '-', '/dross/odd.img', 'NotWholeBlocks')
    case('ntfs-sparse', '-', '/dross/sparse.img', 'Sparse')
    sparse_record = xp_records['/Dross/sparse.img']
    sparse_attr_at, sparse_attr = xp.attribute(sparse_record, 0x80)
    sparse_information = xp.value_at(sparse_record, 0x10, 0x20)
    case('ntfs-holes', '-', '/dross/sparse.img', 'Holes',
         [safe(sparse_attr_at + 0x0c, struct.pack('<H', u16(sparse_attr, 0x0c) & ~0x8000)),
          safe(sparse_information, struct.pack('<I', u32(disk, sparse_information) & ~0x0200))])
    # The first run's LCN: as far as its offset bytes reach, outside the 24 MiB volume; then onto $MFT.
    pairs = data_attr_at + u16(data_attr, 0x20)
    header = disk[pairs]
    lb, ob = header & 15, header >> 4
    assert ob == 2 and xp.mft_lcn < 0x8000, (header, xp.mft_lcn)
    case('ntfs-run-outside', '-', '/dross/data.img', 'OutsidePartition', [safe(pairs + 1 + lb, b'\xff\x7f')])
    case('ntfs-run-on-mft', '-', '/dross/data.img', 'Overlap', [safe(pairs + 1 + lb, struct.pack('<H', xp.mft_lcn))])
    case('ntfs-volume-outside', '1', '/dross/data.img', 'OutsidePartition', [safe(446 + 12, struct.pack('<I', xp_sectors - 4096))])
    bitmap_runs = xp.runs(6, 0x80)
    first = xp_lcns['/Dross/Data.img'][0]
    bit_at = xp.data_at(bitmap_runs, first // 8)
    case('ntfs-unallocated', '-', '/dross/data.img', 'Unallocated', [safe(bit_at, bytes([disk[bit_at] & ~(1 << first % 8)]))])
    case('ntfs-torn-record', '-', '/dross/data.img', 'Corrupt', [patch(record_at + SECTOR - 2, bytes([disk[record_at + SECTOR - 2] ^ 0xff, disk[record_at + SECTOR - 1]]))])
    extension_at = frag.record_at(extensions[len(extensions) // 2])
    case('ntfs-torn-extension', '-', '/dross/frag.img', 'Corrupt', [patch(extension_at + SECTOR - 2, bytes([disk[extension_at + SECTOR - 2] ^ 0xff, disk[extension_at + SECTOR - 1]]))])
    case('ntfs-twin-names', '-', '/dross/twin.img', 'AmbiguousName')
    case('ntfs-folder', '-', '/dross', 'NotAFile')
    case('ntfs-through-a-file', '-', '/dross/data.img/x', 'NotADirectory')
    case('not-found', '-', '/dross/nothing.img', 'NotFound')
    case('two-partitions', '-', '/common/same.img', 'Ambiguous')
    case('pinned-elsewhere', '5', '/dross/data.img', 'NotFound')
    case('pinned-extended', '2', '/dross/data.img', 'NoPartition')
    case('pinned-missing', '9', '/dross/data.img', 'NoPartition')
    case('bad-path', '-', '/dross/../data.img', 'BadPath')
    # The partition table.
    case('no-table', '-', '/dross/data.img', 'NoTable', [patch(510, b'\x00\x00')])
    case('gpt', '-', '/dross/data.img', 'Gpt', [patch(446 + 4, b'\xee')])
    case('overlapping-partitions', '-', '/dross/data.img', 'BadTable', [patch(446 + 16 + 8, struct.pack('<I', ext_start - 8))])
    case('partition-past-the-disk', '-', '/dross/data.img', 'BadTable', [patch(446 + 16 + 12, struct.pack('<I', total))])
    case('chain-loops', '-', '/dross/data.img', 'BadTable', [patch(ebr2 * SECTOR + 446 + 16, mbr_entry(0, 0x05, 0, 1))])
    case('logical-outside', '-', '/dross/data.img', 'BadTable', [patch(ebr2 * SECTOR + 446 + 12, struct.pack('<I', frag_sectors + 64))])
    # FAT32.
    frag_chain = chains[fragmented]
    fat_entry = lambda copy, cluster: fat_at + copy * fat_bytes + 4 * cluster
    both = lambda cluster, value: [safe(fat_entry(c, cluster), struct.pack('<I', value)) for c in (0, 1)]
    state = u32(disk, fat_entry(0, 1))
    assert state & 0x0c000000 == 0x0c000000, hex(state)
    fat_path = fragmented.lower().replace(' ', '%20')
    case('fat-dirty', '-', fat_path, 'FatDirty', both(1, state & ~0x08000000))
    case('fat-boot-dirty', '-', fat_path, 'FatDirty', [safe(p5 * SECTOR + 0x41, bytes([boot[0x41] | 1]))])
    case('fat-hard-error', '-', fat_path, 'FatErrors', both(1, state & ~0x04000000))
    middle = frag_chain[len(frag_chain) // 2]
    case('fat-free-in-chain', '-', fat_path, 'BadChain', both(middle, 0))
    case('fat-bad-in-chain', '-', fat_path, 'BadChain', both(middle, 0x0ffffff7))
    case('fat-reserved-in-chain', '-', fat_path, 'BadChain', both(middle, 0x0ffffff0))
    case('fat-past-the-volume', '-', fat_path, 'BadChain', both(middle, 0x0fff0000))
    case('fat-chain-short', '-', fat_path, 'ChainLength', both(middle, 0x0fffffff))
    case('fat-chain-loops', '-', fat_path, 'ChainLength', both(frag_chain[-1], frag_chain[0]))
    case('fat-chain-long', '-', fat_path, 'ChainLength', both(frag_chain[-1], chains['/Fill/F000.BIN'][0]))
    case('fat-cross-linked', '-', fat_path, 'CrossLinked', both(chains['/Fill/F000.BIN'][-1], frag_chain[3]))
    case('fat-copies-differ', '-', fat_path, 'FatCopiesDiffer', [safe(fat_entry(1, middle), struct.pack('<I', u32(disk, fat_entry(1, middle)) ^ 1))])
    case('fat-not-whole-blocks', '-', '/fatdross/odd.img', 'NotWholeBlocks')
    # The directory entry's size, a cluster more than the chain holds.
    folder = chains['/FatDross/A Long Folder Name With Spaces']
    entry = next(data_at + (c - 2) * SECTOR + i for c in folder for i in range(0, SECTOR, 32)
                 if disk[data_at + (c - 2) * SECTOR + i + 11] & 0x0f != 0x0f
                 and (u16(disk, data_at + (c - 2) * SECTOR + i + 20) << 16 | u16(disk, data_at + (c - 2) * SECTOR + i + 26)) == frag_chain[0])
    case('fat-size-past-chain', '-', fat_path, 'ChainLength', [safe(entry + 28, struct.pack('<I', (256 << 10) + 4096))])
    case('fat-folder', '-', '/fatdross', 'NotAFile')
    image = gzip.compress(bytes(disk), compresslevel=9, mtime=0)
    (out / 'xp.img.gz').write_bytes(image)
    lines.insert(0, f'disk xp.img.gz {total} {hashlib.sha256(disk).hexdigest()}')
    lines.insert(1, f'# Frag.img: {len(frag_ranges)} runs, {len(extensions)} extension records, attribute list '
                    f'{"resident" if list_resident else "non-resident"}; Fragmented-Image.img: '
                    f'{1 + sum(1 for a, b in zip(frag_chain, frag_chain[1:]) if b != a + 1)} pieces')
    ntfs3g = subprocess.run(['dpkg-query', '-W', '-f=${Package} ${Version}', 'libntfs-3g89t64'], capture_output=True,
                            text=True).stdout or 'libntfs-3g (version unknown)'
    tools = f'# NTFS: {ntfs3g}; FAT32: {(out / "fat.txt").read_text().splitlines()[0].lstrip("# ")}'
    (out / 'manifest.txt').write_text('# Made by tools/make-fixtures.py; do not edit.\n' + tools + '\n' + '\n'.join(lines) + '\n')
    print(f'{len(image)} bytes compressed, {total * SECTOR} raw')


def main():
    if len(sys.argv) == 3 and sys.argv[1] == 'remote':
        remote(Path(sys.argv[2]))
        return
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    host, directory = sys.argv[1:]
    with tempfile.TemporaryDirectory() as local:
        local = Path(local)
        ext_start = P1_START + (XP_MIB << 11)
        make_fat(local, ext_start + EBR_GAP)
        subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'mkdir -p {directory}'], check=True)
        subprocess.run(['scp', '-q', __file__, local / 'fat.vol', local / 'fat.txt', f'{host}:{directory}/'], check=True)
        subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'cd {directory} && python3 make-fixtures.py remote .'], check=True)
        FIXTURES.mkdir(parents=True, exist_ok=True)
        subprocess.run(['scp', '-q', f'{host}:{directory}/xp.img.gz', f'{host}:{directory}/manifest.txt', FIXTURES], check=True)
    print(f'wrote {FIXTURES / "xp.img.gz"} and {FIXTURES / "manifest.txt"}')


if __name__ == '__main__':
    main()
