#!/usr/bin/env python3
"""Tests filedisk on the 32-bit x86 kernel in QEMU, on a disk shaped like the VAIO's, and checks the disk afterwards.

  test-qemu.py HOST DIR [CASE...]       from this machine: builds, makes the disk on HOST (which has mkntfs and
                                        libntfs-3g), boots each case there (i586/run-remote.sh) and checks the disk
                                        image QEMU wrote
  ACCEL=tcg CPU=pentium test-qemu.py HOST DIR    the same on QEMU's own Pentium, which faults on what KVM lets through
  test-qemu.py disk DIR                 on HOST, in DIR: makes vaio.disk around DIR/data.img (what the line above runs)

The disk: an MBR with partition 1 NTFS at sector 63 (XP's C:: boot.ini, pagefile.sys, a clean hiberfil.sys, Windows'
folders and \\dross with the kernel and bundle beside data.img), and an extended partition holding a small NTFS D:.
data.img is an ext4 image (linux/mkroot.py, the files user/filetest expects), copied in by libntfs-3g after the free
space was cut into holes, so that it lies in pieces. It is the primary master of QEMU's PIIX IDE, which atad drives
as it will the VAIO's disk; after the run the image file is the disk as the guest left it.

  serve     filedisk serves data.img writable to fsd. filetest writes through it. Then, each time with fsd restarted
            after it so that its unmount and mount go through what changed: filedisk restarted, filedisk killed (a
            crash: init starts it again) and restarted, atad restarted and atad killed under filedisk (filedisk
            reconnects, finds the file again and sends the request again). After each fsd restart filetest finds
            everything it wrote; fsd stops clean. Every byte of the disk that changed must be inside data.img's clusters; data.img must pass
            e2fsck and hold what filetest wrote.
  readonly  the same file as \\DROSS\\DATA.IMG pinned to partition 1, without %writable (atad's line has it): fsd
            checks and mounts it read only. The disk must be the disk that went in, byte for byte.
  refuse    the same disk with hiberfil.sys saying Windows is hibernated: filedisk logs why it won't serve and what to
            do from Windows.
  two       one filedisk serves three files of the disk, as on the VAIO: data.img on C: to fsd, D:'s \\dross\\boot.img
            (a boot-slots FAT image, made with boot-slots-host) to boot-update, and \\DROSS\\DATA.IMG again, which
            shares data.img's clusters and so isn't served. boot-update writes and reads back through it before and
            after filedisk's restart (its three windows handed over), atad's (every file found again) and fsd's. Bytes
            may change only inside data.img's and boot.img's clusters; data.img must pass e2fsck and boot.img still
            hold its slot.
  views     read-only views, both ways, on a line as the VAIO's: D:'s boot.img served writable to boot-update,
            \\WINDOWS\\system32\\drivers\\FIRMWARE.DAT on C: (171,392 bytes of a pattern, the size of the VAIO
            camera's microcode, not a whole number of 4 KiB) copied whole (`copy2`), C:'s data.img served to fsd, and
            boot.img again as a block view (`view4`), every cluster shared with the writable one. mb86393d's
            `%stage=0` asks for the copy and says the size and SHA-256 it got, which must be the disk's; boot-update
            writes through boot.img and reads the slots through the view, whose one write is refused. The rollback
            marker set and cleared through boot.img shows through the view at once. All of it again after
            filedisk's restart (three windows handed over around the copy) and atad's (every file found again).
            Bytes may change only inside data.img's and boot.img's clusters.
  dma       vaio/ide-dma-3.conf's line on QEMU's PIIX3: atad reads and writes by DMA (`%dma=udma`), its first 2048
            sectors read both ways and the first 2048 written by DMA read back in programmed I/O; file-speed writes
            and reads back two files through filedisk and fsd and removes them. Bytes may change only inside
            data.img's clusters; data.img must pass e2fsck, without the files.

Logs and disks land in target/filedisk/qemu/, named for the case, KVM or TCG and the time.
"""
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SECTOR = 512

if __name__ == '__main__' and sys.argv[1:2] == ['disk']:
    DROSS = None
else:
    DROSS = HERE.parents[1]
    sys.path[:0] = [str(DROSS / 'desktop/tools'), str(DROSS / 'rv64')]
    OUT = DROSS / 'target/filedisk/qemu'
    BOOT_SLOTS_HOST = DROSS / 'target/debug/boot-slots-host'
    SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))

# The disk's partitions, in sectors and MiB.
P1_START, P1_MIB, D_MIB, EBR_GAP, TAIL = 63, 19, 8, 63, 64
DATA_MIB = 12
# D:'s \dross\boot.img: a FAT of 4 KiB blocks, with an image in its boot slot and one in its previous slot.
BOOT_BLOCKS, BOOT_IMAGE, PREVIOUS_IMAGE = 1024, 300 << 10, 200 << 10
FILLER = 64 << 10
# Programs by package, and the features their programs need.
PACKAGES = {'atad': 'atad', 'filedisk': 'filedisk', 'fsd': 'fsd', 'filetest': 'filetest', 'initctl-fixture': 'service-check',
            'memory-check': 'service-check', 'boot-update': 'boot-slots', 'mb86393d': 'mb86393', 'pcid': 'pcid',
            'file-speed': 'filetest'}
# The `views` case's copied file: a driver's firmware where XP keeps drivers, as big as the VAIO camera's microcode.
COPY_PATH, COPY_BYTES = '/WINDOWS/system32/drivers/FIRMWARE.DAT', 171392
FEATURES = ['filedisk/native', 'boot-slots/native']

COMMON = '''ioport ata-command 0x1f0 8
ioport ata-control 0x3f6 1
gsi ata-irq 14 1
channel disk
channel file
channel fsadmin
channel fsready
service atad @ata-command=command %command=0x1f0 @ata-control=control %control=0x3f6 @ata-irq=irq %irq=14 @disk=block %writable=1 %stop-ms=15000 %end-stop=1
'''
MEMORY = 'native-check memory-check 0 @boot-log=system %at={0} %least=16'
FSD = 'service fsd @file=block @fsadmin=services @fsready=ready %check=1 %epoch=$boot-epoch'
CONTROL = 'native-check initctl-fixture 0 @c{0}=initctl %role=restart %target={1}'
DATA = r'/dross/data\.img'
SERVING = r'filedisk: run {0}, generation 0x[0-9a-f]+: serving {1} {2}: partition 1 \(NTFS 3\.1, 4096-byte clusters, MFT record [0-9]+\): {3} bytes in [0-9]+ pieces, [0-9]+ on the disk; {4}'
SIZE = DATA_MIB << 20
# Restarts in the serve case, in order: (target, op). fsd's restart after each one makes its unmount (writes) and
# mount (reads) go through what was restarted. filetest's verify after each fsd restart reads everything it wrote, and
# waits for fsd's mount to do so, so that the next restart or kill below fsd comes under a mounted file system (init
# calls a restart done once the new run starts). It only reads.
STEPS = [('filedisk', ''), ('fsd', ''), ('filedisk', ' %op=kill'), ('fsd', ''), ('filedisk', ''), ('fsd', ''),
         ('atad', ''), ('fsd', ''), ('atad', ' %op=kill'), ('fsd', '')]
VERIFY = 'native-check filetest 0 @{0}=files-view %phase=verify'
VIEWS = ['first'] + [f'v{i}' for i, (target, _) in enumerate(STEPS) if target == 'fsd']
SERVE_CONF = COMMON + ''.join(f'channel c{i}\ninitctl c{i}\n' for i in range(len(STEPS) + 1)) + ''.join(
    f'channel {view}\n' for view in VIEWS) + f'''service filedisk @disk=block @file=disk %file=/dross/data.img %writable=1
broker @fsadmin=admin/files {' '.join(f'@{view}=view/{view}' for view in VIEWS)} {' '.join(f'%rules/{view}=files:files' for view in VIEWS)}
{FSD} %writable=1 %files-root=/docs
wait fsready 30000
{MEMORY.format('mounted')}
native-check filetest 0 @first=files-view %phase=write
''' + ''.join(CONTROL.format(i, target) + op + '\n' + (VERIFY.format(f'v{i}') + '\n' if target == 'fsd' else '')
             for i, (target, op) in enumerate(STEPS)) + f'''{CONTROL.format(len(STEPS), 'fsd')} %op=stop
{MEMORY.format('stopped')}
reboot
'''
# filetest's verify, after each fsd restart.
LASTED = ['the large file lasted', 'filetest: 0 failed']
# filedisk's kill, as fsd sees it at its unmount: the unasked ESTALE, then the same disk.
FSD_SAME = "fsd: the disk's provider restarted: the same disk, and what its last run lost is sent again"
# atad's restart and kill, as filedisk sees them: fsd's unmount is the first request after each.
SENDING_AGAIN = r"filedisk: /dross/data\.img: the disk's server restarted; the file is where it was \(the same disk\): sending again"
# boot-update's check through filedisk, and the slots it reports after it.
CHECK_WRITE = 'native-check boot-update 0 @+boot=block %command=check-write'
BOOT_STATUS = r'boot-update: ok Status \{{ boot: Some\({0}\), previous: Some\({1}\), next: None, rollback: {2}, trial: false'
SLOTS = BOOT_STATUS.format(BOOT_IMAGE, PREVIOUS_IMAGE, 'false')
TWO_STEPS = [('filedisk', ''), ('atad', ''), ('fsd', '')]
# Leave position 2 empty: later channels must still work and survive a restart.
TWO_CONF = COMMON + 'channel boot\nchannel same\n' + ''.join(f'channel c{i}\ninitctl c{i}\n' for i in range(len(TWO_STEPS) + 1)) + \
    f'''service filedisk @disk=block @file=disk %file=/dross/data.img %writable=1 @boot=disk3 %file3=/dross/boot.img %partition3=5 %writable3=1 @same=disk4 %file4=\\DROSS\\DATA.IMG %partition4=1
broker @fsadmin=admin/files
{FSD} %writable=1
wait fsready 30000
{CHECK_WRITE}
''' + ''.join(CONTROL.format(i, target) + op + '\n' + CHECK_WRITE + '\n' for i, (target, op) in enumerate(TWO_STEPS)) + \
    f'''{CONTROL.format(len(TWO_STEPS), 'fsd')} %op=stop
reboot
'''
# The views case: the VAIO's line, a served file of D: and one of C: with a copy between them, and a block view of
# the D: file after them. The copy is asked for (mb86393d %stage=0), boot.img written through and its view read
# (boot-update) through a 64 KiB window (`%window4`, as the VAIO's boot-image view), after filedisk's restart and
# atad's too. Before the restarts, a write through the view is refused, and the rollback marker, set and cleared
# through boot.img, shows through the view each time.
VIEWS_STEPS = [('filedisk', ''), ('atad', '')]
FETCH = 'native-check mb86393d 0 @+microcode=microcode %stage=0'
VIEW_STATUS = 'native-check boot-update 0 @+bootview=block %command=status'
VIEW_WRITE = 'native-check boot-update 1 @+bootview=block %command=check-write'
SLOT_COMMAND = 'native-check boot-update 0 @+boot=block %command={0}'
VIEWS_CONF = COMMON + 'channel boot\nchannel microcode\nchannel bootview\n' + \
    ''.join(f'channel c{i}\ninitctl c{i}\n' for i in range(len(VIEWS_STEPS) + 1)) + \
    f'''service filedisk @disk=block @boot=disk %file=/dross/boot.img %partition=5 %writable=1 @microcode=copy2 %file2={COPY_PATH} %partition2=1 @file=disk3 %file3=/dross/data.img %partition3=1 %writable3=1 @bootview=view4 %file4=/dross/boot.img %partition4=5 %window4=65536
broker @fsadmin=admin/files
{FSD} %writable=1
wait fsready 30000
{FETCH}
{CHECK_WRITE}
{VIEW_STATUS}
{VIEW_WRITE}
{SLOT_COMMAND.format('rollback')}
{VIEW_STATUS}
{SLOT_COMMAND.format('clear')}
{VIEW_STATUS}
''' + ''.join(CONTROL.format(i, target) + op + '\n' + FETCH + '\n' + CHECK_WRITE + '\n' + VIEW_STATUS + '\n'
              for i, (target, op) in enumerate(VIEWS_STEPS)) + \
    f'''{CONTROL.format(len(VIEWS_STEPS), 'fsd')} %op=stop
reboot
'''
COPIED = r'mb86393: stage 0: filedisk copied 171392 bytes, SHA-256 {copy_sha256}: not the microcode this driver knows'
VIEW_SERVING = r"filedisk: run {0}, generation 0x[0-9a-f]+: serving /dross/boot\.img as a read-only view: partition 5 .*; {1} of 64 KiB"
ROLLBACK = BOOT_STATUS.format(BOOT_IMAGE, PREVIOUS_IMAGE, 'true')
VIEWS_WANTED = [
    r'filedisk: partition 5: NTFS, holds /dross/boot\.img',
    r'filedisk: run 1, generation 0x[0-9a-f]+: serving /dross/boot\.img writable: partition 5 .*; a new window',
    r'filedisk: copying /WINDOWS/system32/drivers/FIRMWARE\.DAT on request: partition 1 \(NTFS 3\.1, 4096-byte clusters, '
    r'MFT record [0-9]+\): 171392 bytes in [0-9]+ pieces',
    SERVING.format(1, DATA, 'writable', SIZE, 'a new window'),
    VIEW_SERVING.format(1, 'a new window'),
    COPIED, SLOTS, SLOTS, r'boot-update: failed: ', r'init: boot-update exited with Ok\(1\)',
    ROLLBACK, ROLLBACK, SLOTS, SLOTS,
    'init: service filedisk: start 2',
    r"filedisk: run 2, generation 0x[0-9a-f]+: serving /dross/boot\.img writable: .*; the last run's window",
    r'filedisk: copying /WINDOWS/system32/drivers/FIRMWARE\.DAT on request',
    SERVING.format(2, DATA, 'writable', SIZE, "the last run's window"),
    VIEW_SERVING.format(2, "the last run's window"),
    COPIED, SLOTS, SLOTS,
    'init: service atad: start 2', COPIED, SLOTS, SLOTS,
    'init: initctl: Stop fsd: done', 'init: all checks passed']
# The dma case: vaio/ide-dma-3.conf's lines but for the disk's layout (data.img on C:) and the file sizes, which a
# DATA_MIB file system holds.
DMA_ATAD = '%end-stop=1 %dma=udma %dma-proof=2048 %dma-write-proof=2048 @resource/dma-physical=resource/dma-physical\n'
DMA_CONF = COMMON.replace('%end-stop=1\n', DMA_ATAD) + f'''channel speed
channel c0
initctl c0
service filedisk @disk=block @file=disk %file=/dross/data.img %writable=1
broker @fsadmin=admin/files
{FSD} %writable=1 @speed=files %stop-ms=20000
wait fsready 30000
native-check file-speed 0 @+speed=files %name=file-speed-1.bin %mib=2 @boot-log=system
native-check file-speed 0 @+speed=files %name=file-speed-2.bin %mib=3 @boot-log=system
{CONTROL.format(0, 'fsd')} %op=stop
reboot
'''
FILE_SPEED = [r'file-speed: ok: [0-9]+ MiB written and synced in [0-9]+ ms: [0-9]+ kB/s, processors [0-9]+% busy',
              r'file-speed: ok: [0-9]+ MiB read back the same in [0-9]+ ms: [0-9]+ kB/s, processors [0-9]+% busy',
              r'file-speed: file-speed-[12]\.bin removed and the file system synced', 'file-speed: passed']
CASES = {
    # init calls a restart done once the new run starts, so what a run does after its start may come after init's
    # next step: only what must come before the next step is placed in order, and the rest is counted (COUNTS).
    'serve': (SERVE_CONF, [
        r'filedisk: partition 1: NTFS, holds /dross/data\.img', r'filedisk: partition 5: NTFS, no /dross/data\.img',
        SERVING.format(1, DATA, 'writable', SIZE, 'a new window'), 'filetest: 0 failed',
        'init: service filedisk: start 2', SERVING.format(2, DATA, 'writable', SIZE, "the last run's window"),
        'init: service fsd: start 2', *LASTED,
        'init: service filedisk: start 3', SERVING.format(3, DATA, 'writable', SIZE, 'a new window'), FSD_SAME,
        'init: service fsd: start 3', *LASTED,
        'init: service filedisk: start 4', SERVING.format(4, DATA, 'writable', SIZE, "the last run's window"),
        'init: service fsd: start 4', *LASTED,
        'init: service atad: start 2', SENDING_AGAIN, 'init: service fsd: start 5', *LASTED,
        'init: service atad: start 3', SENDING_AGAIN, 'init: service fsd: start 6', *LASTED,
        'init: initctl: Stop fsd: done', 'init: all checks passed']),
    'two': (TWO_CONF, [
        r'filedisk: partition 1: NTFS, holds /dross/data\.img', SERVING.format(1, DATA, 'writable', SIZE, 'a new window'),
        r'filedisk: partition 5: NTFS, holds /dross/boot\.img',
        r'filedisk: run 1, generation 0x[0-9a-f]+: serving /dross/boot\.img writable: partition 5 \(NTFS 3\.1, 512-byte clusters, '
        rf'MFT record [0-9]+\): {BOOT_BLOCKS * 4096} bytes in [0-9]+ pieces, [0-9]+ on the disk; a new window',
        r"filedisk: not serving \\DROSS\\DATA\.IMG: partition 1: the file's clusters are also /dross/data\.img's",
        SLOTS,
        'init: service filedisk: start 2', SERVING.format(2, DATA, 'writable', SIZE, "the last run's window"),
        r"filedisk: run 2, generation 0x[0-9a-f]+: serving /dross/boot\.img writable: .*; the last run's window",
        SLOTS,
        'init: service atad: start 2',
        r"filedisk: /dross/boot\.img: the disk's server restarted; the file is where it was \(the same disk\): sending again",
        SLOTS,
        'init: service fsd: start 2', SLOTS,
        'init: initctl: Stop fsd: done', 'init: all checks passed']),
    'readonly': (COMMON + f'''service filedisk @disk=block @file=disk %file=\\DROSS\\DATA.IMG %partition=1
broker @fsadmin=admin/files
{FSD}
wait fsready 30000
reboot
''', [r'filedisk: partition 1: NTFS, holds \\DROSS\\DATA\.IMG',
      SERVING.format(1, r'\\DROSS\\DATA\.IMG', 'read-only', SIZE, 'a new window'),
      'fsd: check: clean', 'fsd: ext4 ready', 'init: all checks passed']),
    'refuse': (COMMON + '''service filedisk @disk=block @file=disk %file=/dross/data.img %writable=1
sleep 3000
reboot
''', [r'filedisk: not serving /dross/data\.img: partition 1: Windows is hibernated \(hiberfil\.sys holds a saved session\)\. '
      r'Start Windows \(it resumes\), then shut it down from the Start menu', 'init: all checks passed']),
    'views': (VIEWS_CONF, VIEWS_WANTED),
    'dma': (DMA_CONF, [
        r'atad: DMA on 00:01\.1 ', r'atad: master: Ultra DMA [0-9] proven: 2048 sectors by DMA match programmed I/O byte for byte',
        'atad: master: writes by DMA next: the first 2048 sectors each read back in programmed I/O before the request is answered',
        SERVING.format(1, DATA, 'writable', SIZE, 'a new window'), 'fsd: check: clean', 'fsd: ext4 ready',
        r'atad: master: Ultra DMA [0-9] writes proven: [0-9]+ sectors written by DMA read back as asked in programmed I/O; '
        r'writing [0-9]+ us \([0-9]+ kB/s\), reading back [0-9]+ us \([0-9]+ kB/s\); writes by DMA unchecked from now on',
        *FILE_SPEED, *FILE_SPEED, 'fsd: stopping: unmounted clean',
        r'atad: run 1 stopped as asked: flushed=1 parked=1 quiet=1; [0-9]+ commands, [0-9]+ interrupts, [0-9]+ waits no '
        r'interrupt ended, 0 sent again, 0 resets, [0-9]+ by DMA; bus mastering off, DMA memory given back']),
}
# Lines each case's log must have at least so many of, wherever they fall.
COUNTS = {'serve': {'fsd: check: clean': 6, 'fsd: ext4 ready': 6, 'fsd: stopping: unmounted clean': 6,
                    'filetest: 0 failed': 6},
          'two': {'fsd: check: clean': 2, 'fsd: stopping: unmounted clean': 2, 'boot-update: ok Status': 4,
                  "the disk's server restarted; the file is where it was": 2},
          # filedisk says so once the answer is sent, which may be after its client has read it.
          'views': {'filedisk: copied /WINDOWS/system32/drivers/FIRMWARE.DAT (171392 bytes, status 0)': 3,
                    'boot-update: ok Status': 10, 'boot-update: failed: ': 1}}
# A program that ended with an error, other than a kill the test asked for, is a failure too.
FAILURES = re.compile(r'panic|FAIL|MISMATCH|STALE|PROBLEMS|not serving|stray answer|exited with (?!(0|Ok\(0\)|-9)\s*$)'
                      r'|file-speed: failed|DMA ends for this run')
EXPECTED_FAILURES = {'refuse': re.compile('not serving'),
                     'two': re.compile(r"not serving \\DROSS\\DATA\.IMG: partition 1: the file's clusters are also /dross/data\.img's"),
                     # The one write through the view, refused as it must be.
                     'views': re.compile(r'init: boot-update exited with Ok\(1\)\s*$')}
PASSED = 'run-qemu.sh: passed'


# ---- on HOST: the disk ----

def make_disk(directory):
    spec = importlib.util.spec_from_file_location('fixtures', directory / 'make-fixtures.py')
    mf = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mf)
    data = (directory / 'data.img').read_bytes()
    p1_sectors, d_sectors = P1_MIB << 11, D_MIB << 11
    ext_start = P1_START + p1_sectors
    p5 = ext_start + EBR_GAP
    ext_end = p5 + d_sectors
    # Not a whole number of 4 KiB blocks, as a real disk's size need not be.
    total = ext_end + TAIL

    c = directory / 'c.ntfs'
    mf.mkntfs(c, P1_MIB, 4096, P1_START, 'VAIOXP')
    v = mf.Ntfs3g(c)
    small = {'/boot.ini': b'[boot loader]\r\ntimeout=30\r\ndefault=multi(0)disk(0)rdisk(0)partition(1)\\WINDOWS\r\n',
             '/ntldr': bytes(range(256)) * 1024, '/NTDETECT.COM': bytes(47564)}
    for path, content in small.items():
        v.create(path)
        v.write(path, 0, content)
    v.create('/pagefile.sys')
    v.write('/pagefile.sys', 0, b'\0' * (512 << 10))
    # A hiberfil.sys as XP leaves it after a clean start: its first page zeros.
    v.create('/hiberfil.sys')
    v.write('/hiberfil.sys', 0, bytes(8192))
    for folder, short in [('/WINDOWS', None), ('/WINDOWS/system32', None), ('/WINDOWS/system32/drivers', None), ('/WINDOWS/Temp', None),
                          ('/Documents and Settings', 'DOCUME~1'), ('/Documents and Settings/Owner', None),
                          ('/Documents and Settings/Owner/My Documents', 'MYDOCU~1'), ('/dross', 'DROSS')]:
        v.create(folder, directory=True, short=short)
    for path, size in [('/WINDOWS/system32/ntoskrnl.exe', 512 << 10), ('/WINDOWS/system32/hal.dll', 64 << 10),
                       ('/Documents and Settings/Owner/My Documents/Notes for the trip.txt', 3000),
                       ('/dross/kernel', 300 << 10), ('/dross/bundle', 400 << 10), ('/dross/grub.cfg', 700)]:
        v.create(path)
        v.write(path, 0, mf.pattern('WINXPF', size))
    firmware = mf.pattern('FIRMWR', COPY_BYTES)
    v.create(COPY_PATH)
    v.write(COPY_PATH, 0, firmware)
    # The free space cut into holes: 64 KiB fillers until the volume is full, then all but every k-th in disk order
    # deleted, k the smallest that leaves room for data.img (and some for the MFT to grow): the most pieces.
    fillers = []
    while True:
        name = f'/WINDOWS/Temp/~DF{len(fillers):04X}.tmp'
        v.create(name)
        try:
            v.write(name, 0, bytes(FILLER))
        except OSError:
            v.delete(name)
            break
        fillers.append(name)
    need = len(data) + (256 << 10)
    by_place = sorted(fillers, key=lambda name: v.lcns(name, 1)[0])
    for k in range(2, len(by_place) + 1):
        gone = [name for i, name in enumerate(by_place) if i % k]
        if len(gone) * FILLER >= need:
            break
    else:
        raise SystemExit(f'{len(fillers)} fillers of {FILLER} bytes free too little for data.img')
    for name in gone:
        v.delete(name)
    v.create('/dross/data.img', short='DATA.IMG')
    v.write('/dross/data.img', 0, data, step=FILLER)
    lcns = v.lcns('/dross/data.img', len(data) // 4096)
    hiber = v.lcns('/hiberfil.sys', 1)[0]
    v.close()

    d = directory / 'd.ntfs'
    mf.mkntfs(d, D_MIB, 512, p5, 'VAIOD')
    v = mf.Ntfs3g(d)
    v.create('/readme.txt')
    v.write('/readme.txt', 0, b'D: holds a boot image\r\n')
    boot = (directory / 'boot.img').read_bytes()
    v.create('/dross', directory=True, short='DROSS')
    v.create('/dross/boot.img', short='BOOT.IMG')
    v.write('/dross/boot.img', 0, boot, step=FILLER)
    boot_lcns = v.lcns('/dross/boot.img', len(boot) // 512)
    v.close()

    disk = bytearray(total * SECTOR)
    disk[:SECTOR] = mf.boot_record([mf.mbr_entry(0x80, 0x07, P1_START, p1_sectors),
                                    mf.mbr_entry(0, 0x0f, ext_start, ext_end - ext_start)])
    disk[ext_start * SECTOR:(ext_start + 1) * SECTOR] = mf.boot_record([mf.mbr_entry(0, 0x07, p5 - ext_start, d_sectors)])
    disk[P1_START * SECTOR:(P1_START + p1_sectors) * SECTOR] = c.read_bytes()
    disk[p5 * SECTOR:(p5 + d_sectors) * SECTOR] = d.read_bytes()
    ranges = mf.merge([(P1_START * SECTOR + lcn * 4096, 4096) for lcn in lcns])
    boot_ranges = mf.merge([(p5 * SECTOR + lcn * 512, 512) for lcn in boot_lcns])
    (directory / 'vaio.disk').write_bytes(disk)
    (directory / 'vaio.json').write_text(json.dumps({
        'sectors': total, 'sha256': hashlib.sha256(disk).hexdigest(), 'data': ranges, 'boot': boot_ranges,
        'hiberfil': P1_START * SECTOR + hiber * 4096, 'fillers': len(fillers), 'kept': len(fillers) - len(gone),
        'copy_sha256': hashlib.sha256(firmware).hexdigest()}))
    for scratch in (c, d):
        scratch.unlink()
    print(f'vaio.disk: {total} sectors; data.img in {len(ranges)} pieces; {len(fillers)} fillers, every {k}th kept')


# ---- here ----

def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], cwd=DROSS, check=True, **arguments)


def build():
    import app_catalog
    from module import compact
    packages = sorted(set(PACKAGES.values()))
    run('cargo', 'build', '--locked', '--release', *app_catalog.native_target('i586'),
        *[word for package in packages for word in ('-p', package)], '--features', ','.join(FEATURES),
        env={**os.environ, **app_catalog.native_environment('i586')})
    release = DROSS / 'target' / app_catalog.NATIVE_TARGET['i586'] / 'release'
    run(sys.executable, 'i586/check-instructions.py', *[release / name for name in PACKAGES], stdout=subprocess.DEVNULL)
    modules = OUT / 'modules'
    modules.mkdir(parents=True, exist_ok=True)
    for name in PACKAGES:
        (modules / name).write_bytes(compact((release / name).read_bytes()))
    return modules


def data_image():
    """The ext4 image user/filetest expects (as i586/test-native.py makes it), DATA_MIB MiB."""
    image = OUT / 'data.img'
    image.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'docs/sub').mkdir(parents=True)
        (tree / 'secret.txt').write_text('secret\n')
        (tree / 'docs/hello.txt').write_text('hello\n')
        (tree / 'docs/sub/note.txt').write_text('note\n')
        run(sys.executable, 'linux/mkroot.py', image, DATA_MIB, tree, stdout=subprocess.DEVNULL)
    for link, target in [('/docs/link', '/secret.txt'), ('/docs/inside', 'hello.txt'), ('/docs/up', '/'), ('/docs/sub/back', '..')]:
        run(SBIN / 'debugfs', '-w', '-R', f'symlink {link} {target}', image, capture_output=True)
    return image


def boot_image():
    """D:'s boot.img: a boot-slots FAT made by boot-slots-host, with an image in its boot slot and the one installed
    before it in its previous slot (so that a rollback can be asked for)."""
    image, slot = OUT / 'boot.img', OUT / 'boot.bin'
    image.unlink(missing_ok=True)
    run('cargo', 'build', '--locked', '-q', '-p', 'boot-slots', '--features', 'host', '--bin', 'boot-slots-host')
    run(BOOT_SLOTS_HOST, image, 0, BOOT_BLOCKS, 'format', stdout=subprocess.DEVNULL)
    for size in (PREVIOUS_IMAGE, BOOT_IMAGE):
        slot.write_bytes(filetest_pattern(size)[::-1] if size == PREVIOUS_IMAGE else filetest_pattern(size))
        run(BOOT_SLOTS_HOST, image, 0, BOOT_BLOCKS, 'install', slot, stdout=subprocess.DEVNULL)
    return image


def remote_disk(host, directory):
    """vaio.disk and vaio.json, made on HOST."""
    image = data_image()
    boot = boot_image()
    run('ssh', '-o', 'BatchMode=yes', host, f'mkdir -p {directory}')
    run('scp', '-q', HERE / 'tools/make-fixtures.py', Path(__file__), image, boot, f'{host}:{directory}/')
    run('ssh', '-o', 'BatchMode=yes', host, f'cd {directory} && python3 test-qemu.py disk .')
    run('scp', '-q', f'{host}:{directory}/vaio.disk', f'{host}:{directory}/vaio.json', OUT)
    run('ssh', '-o', 'BatchMode=yes', host, f'cd {directory} && rm -f vaio.disk vaio.json data.img boot.img')
    info = json.loads((OUT / 'vaio.json').read_text())
    disk = (OUT / 'vaio.disk').read_bytes()
    assert hashlib.sha256(disk).hexdigest() == info['sha256'], 'vaio.disk did not arrive whole'
    return disk, info


def bundle(case, conf, modules):
    programs = {words[1] for words in (line.split() for line in conf.splitlines()) if words and words[0] in ('service', 'native-check')}
    # init gives every line its `pci` connection from pcid, which a line with `%dma` needs.
    programs |= {'pcid'} if '%dma=' in conf else set()
    items = [f'{name}={modules / name}' for name in sorted(programs)]
    script = OUT / f'{case}.conf'
    script.write_text(conf)
    run('i586/build.sh', 'bundle', f'filedisk-{case}', script, *items, stdout=subprocess.DEVNULL)
    run(sys.executable, 'i586/check-instructions.py', DROSS / 'target/i586-unknown-none/release/init',
        DROSS / 'target/i586-unknown-none/release/serviced', stdout=subprocess.DEVNULL)


def judge(case, wanted, said, log):
    text = log.read_text(errors='replace')
    problems = [] if PASSED in said else [f'no `{PASSED}`: {" ".join(said.split()[-8:])}']
    allowed = EXPECTED_FAILURES.get(case)
    problems += [f'the log has `{line.strip()[:200]}`' for line in text.splitlines()
                 if FAILURES.search(line) and not (allowed and allowed.search(line))]
    for line, least in COUNTS.get(case, {}).items():
        if text.count(line) < least:
            problems.append(f'the log has `{line}` {text.count(line)} times, not {least}')
    at = 0
    for pattern in wanted:
        found = re.compile(pattern).search(text, at)
        if not found:
            problems.append(f'the log lacks `{pattern}` after what came before it')
            break
        at = found.end()
    return problems, text


def changed_ranges(before, after):
    """[start, length] of every run of bytes that differ, found by 512-byte sectors and then exactly."""
    out = []
    for sector in range(len(before) // SECTOR):
        a, b = before[sector * SECTOR:(sector + 1) * SECTOR], after[sector * SECTOR:(sector + 1) * SECTOR]
        if a == b:
            continue
        for i in range(SECTOR):
            if a[i] != b[i]:
                at = sector * SECTOR + i
                if out and out[-1][0] + out[-1][1] == at:
                    out[-1][1] += 1
                else:
                    out.append([at, 1])
    return out


def filetest_pattern(length):
    return bytes((at ^ (at >> 8) ^ (at >> 16)) & 0xff for at in range(length))


def check_disk(case, disk, info, after_path):
    """What is wrong with the disk image QEMU wrote, and a line saying what it holds."""
    problems = []
    after = after_path.read_bytes() if after_path.exists() else b''
    if len(after) != len(disk):
        return [f'the disk that came back is {len(after)} bytes, not {len(disk)}'], ''
    changes = changed_ranges(disk, after)
    inside = info['data']
    # The two and views cases' boot-update writes boot.img too.
    allowed = inside + info['boot'] if case in ('two', 'views') else inside
    outside = [(s, n) for s, n in changes if not any(s >= a and s + n <= a + m for a, m in allowed)]
    files = 'data.img and boot.img' if case in ('two', 'views') else 'data.img'
    report = f'{sum(n for _, n in changes)} bytes changed in {len(changes)} runs, {sum(n for _, n in outside)} of them outside {files}'
    if outside:
        problems.append(f'bytes outside {files} changed: {outside[:8]}')
    if case == 'readonly' and changes:
        problems.append(f'a read-only run changed the disk: {changes[:8]}')
    if case in ('two', 'views'):
        data, boot = OUT / f'{after_path.stem}.data.img', OUT / f'{after_path.stem}.boot.img'
        data.write_bytes(b''.join(after[start:start + length] for start, length in inside))
        boot.write_bytes(b''.join(after[start:start + length] for start, length in info['boot']))
        status = subprocess.run([BOOT_SLOTS_HOST, boot, '0', str(BOOT_BLOCKS), 'status'], capture_output=True, text=True).stdout
        fsck = subprocess.run([SBIN / 'e2fsck', '-fn', data], capture_output=True, text=True)
        held = all(f in status for f in (f'boot: Some({BOOT_IMAGE})', f'previous: Some({PREVIOUS_IMAGE})', 'rollback: false',
                                         'trial: false'))
        report += f'; boot.img holds its slot: {"yes" if held else "NO"}; data.img e2fsck -fn: exit {fsck.returncode}'
        if not held:
            problems.append(f'boot.img after the run: {status.strip()[:300]}')
        if fsck.returncode != 0:
            problems.append(f'e2fsck: {fsck.stdout.strip()[-400:]}')
    if case == 'dma':
        extracted = OUT / f'{after_path.stem}.data.img'
        extracted.write_bytes(b''.join(after[start:start + length] for start, length in inside))
        fsck = subprocess.run([SBIN / 'e2fsck', '-fn', extracted], capture_output=True, text=True)
        listing = subprocess.run([SBIN / 'debugfs', '-R', 'ls /', extracted], capture_output=True, text=True).stdout
        left = [name for name in ('file-speed-1.bin', 'file-speed-2.bin') if name in listing]
        report += f'; e2fsck -fn: exit {fsck.returncode}; file-speed\'s files left: {left or "none"}'
        if fsck.returncode != 0:
            problems.append(f'e2fsck: {fsck.stdout.strip()[-400:]} {fsck.stderr.strip()[-200:]}')
        if left:
            problems.append(f'data.img still holds {left}')
    if case == 'serve':
        extracted = OUT / f'{after_path.stem}.data.img'
        extracted.write_bytes(b''.join(after[start:start + length] for start, length in inside))
        fsck = subprocess.run([SBIN / 'e2fsck', '-fn', extracted], capture_output=True, text=True)
        report += f'; e2fsck -fn: exit {fsck.returncode}'
        if fsck.returncode != 0:
            problems.append(f'e2fsck: {fsck.stdout.strip()[-400:]} {fsck.stderr.strip()[-200:]}')

        def debugfs(request, text=False):
            return subprocess.run([SBIN / 'debugfs', '-R', request, extracted], capture_output=True, text=text).stdout
        listing = debugfs('ls /docs', True)
        found = {
            "large.bin is filetest's 3 MiB pattern": debugfs('cat /docs/large.bin') == filetest_pattern(3 << 20),
            'made/second.txt is "repl"': debugfs('cat /docs/made/second.txt') == b'repl',
            'made/script is "#!/bin/sh" with mode 0755': debugfs('cat /docs/made/script') == b'#!/bin/sh\n'
                and 'Mode:  0755' in debugfs('stat /docs/made/script', True),
            'hello.txt is as it was': debugfs('cat /docs/hello.txt') == b'hello\n',
            'gone.txt and many/ are gone': ' gone.txt ' not in listing and ' many ' not in listing,
        }
        report += '; ' + ', '.join(f'{what}: {"yes" if ok else "NO"}' for what, ok in found.items())
        problems += [f'data.img: not so that {what}' for what, ok in found.items() if not ok]
    return problems, report


def main():
    if sys.argv[1:2] == ['disk'] and len(sys.argv) == 3:
        return make_disk(Path(sys.argv[2]))
    if len(sys.argv) < 3 or any(case not in CASES for case in sys.argv[3:]):
        raise SystemExit(__doc__)
    host, directory, cases = sys.argv[1], sys.argv[2], sys.argv[3:] or list(CASES)
    accel = os.environ.get('ACCEL', 'kvm')
    stamp = time.strftime('%Y%m%d-%H%M%S')
    OUT.mkdir(parents=True, exist_ok=True)
    modules = build()
    disk, info = remote_disk(host, directory)
    print(f'vaio.disk: {info["sectors"]} sectors; data.img in {len(info["data"])} pieces on the disk')
    hibernated = bytearray(disk)
    hibernated[info['hiberfil']:info['hiberfil'] + 4] = b'hibr'
    (OUT / 'hibernated.disk').write_bytes(hibernated)
    failed = []
    for case in cases:
        conf, wanted = CASES[case]
        wanted = [line.replace('{copy_sha256}', info['copy_sha256']) for line in wanted]
        bundle(case, conf, modules)
        name = f'{case}-{accel}-{stamp}'
        log = OUT / f'{name}.log'
        image = 'hibernated.disk' if case == 'refuse' else 'vaio.disk'
        said = subprocess.run([DROSS / 'i586/run-remote.sh', host, directory, f'filedisk-{case}', log,
                               '-drive', f'file={image},if=ide,index=0,format=raw'], stderr=subprocess.PIPE, text=True,
                              env={**os.environ, 'FILES': str(OUT / image), 'TIMEOUT': '900' if accel == 'tcg' else '300'}).stderr
        problems, text = judge(case, wanted, said, log)
        report = ''
        if case != 'refuse':
            after = OUT / f'{name}.disk'
            subprocess.run(['scp', '-q', f'{host}:{directory}/{image}', after], check=False)
            more, report = check_disk(case, disk, info, after)
            problems += more
        subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'rm -f {directory}/{image}'], check=False)
        memory = re.findall(r'memory-check: (\S+: [0-9]+ MiB free of [0-9]+)', text)
        print(f'{case}: {"FAILED" if problems else "passed"}; {report}; {"; ".join(memory)}; {log.relative_to(DROSS)}')
        for problem in problems:
            print(f'  {problem}')
        if problems:
            failed.append(case)
    if failed:
        raise SystemExit(f'failed: {" ".join(failed)}')


if __name__ == '__main__':
    main()
