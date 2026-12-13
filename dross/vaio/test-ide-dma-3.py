#!/usr/bin/env python3
"""Run the scratch kits under KVM against a new synthetic IDE disk, never a host device.

Build the two kits named in ide-dma-3*-scratch.conf, then on an x86 KVM builder with e2fsprogs,
mkntfs and libntfs-3g:
  python3 vaio/test-ide-dma-3.py {pio,dma} BUNDLE-DIR NEW-OUTPUT-DIR
  dma --slow: make the actual read proof take >5 s on every start, with QEMU's disk rate limit
  dma --slow --restart: same binaries, with an initctl restart between the benchmarks
  dma --reject uuid|deadline: reject a different filesystem or a provider slower than the readiness deadline
  dma --existing: refuse both pre-existing file names
Retain serial.log. Check the read/write proofs, exclusive benchmark files, clean unmount and
shutdown; compare every byte not in the scratch file against the original using libntfs-3g's map.
"""
import argparse
import os
import re
import runpy
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
mf = runpy.run_path(str(ROOT / 'user/filedisk/tools/make-fixtures.py'))
FILE = '/dross/dma-test.img'
UUID = '416604dd-3896-49ad-be93-4a5e4baacebe'


def fixture(out, existing, wrong=False):
    # Logical NTFS drive 5, inside the second MBR partition as on XP. The first 64 MiB of the
    # physical disk include known non-constant bytes so a shifted read need not match.
    image = out / 'blank.img'
    tree = out / 'empty'
    tree.mkdir()
    if existing:
        for n in (1, 2):
            (tree / f'file-speed-{n}.bin').write_bytes(f'leave file {n} alone'.encode())
    subprocess.run([sys.executable, ROOT / 'linux/mkroot.py', image, '192', tree], check=True)
    if not wrong:
        subprocess.run(['/usr/sbin/tune2fs', '-U', UUID, image], check=True)
    subprocess.run(['/usr/sbin/e2fsck', '-fn', image], check=True)
    c_start, c_sectors, gap, d_sectors = 63, 8 * 2048, 63, 232 * 2048
    ebr = c_start + c_sectors
    d_start = ebr + gap
    c, d = out / 'c.ntfs', out / 'd.ntfs'
    mf['mkntfs'](c, 8, 4096, c_start, 'TESTC')
    mf['mkntfs'](d, 232, 4096, d_start, 'TESTD')
    v = mf['Ntfs3g'](d)
    try:
        v.create('/dross', directory=True)
        for path in ('/dross/data.img', '/dross/boot.img'):
            v.create(path)
            v.write(path, 0, (path.encode() + bytes(range(256))) * 512)
        v.create(FILE)
        v.write(FILE, 0, image.read_bytes(), step=4 << 20)
        lcns = v.lcns(FILE, image.stat().st_size // 4096)
    finally:
        v.close()
    extents = mf['merge']([(d_start * 512 + lcn * 4096, 4096) for lcn in lcns])
    entry, record = mf['mbr_entry'], mf['boot_record']
    original = out / 'original.disk'
    with original.open('xb') as disk:
        disk.write(record([entry(0x80, 7, c_start, c_sectors), entry(0, 0x0f, ebr, gap + d_sectors)]))
        disk.seek(c_start * 512)
        with c.open('rb') as volume:
            shutil.copyfileobj(volume, disk)
        disk.write(record([entry(0, 7, gap, d_sectors)]))
        disk.seek(d_start * 512)
        with d.open('rb') as volume:
            shutil.copyfileobj(volume, disk)
    return original, extents


def require(ok, what):
    if not ok:
        raise SystemExit(f'FAIL: {what}')


def validate(out, original, changed, extents, dma, existing):
    serial = (out / 'serial.log').read_text()
    require('DMA ends for this run' not in serial, 'fallback')
    require(f'system: exit requested by init with code {int(existing)}' in serial, 'guest exit')
    for mark in (f'serving {FILE} writable: partition 5 (NTFS', 'fsd: check: clean', 'fsd: stopping: unmounted clean',
                 'init: checks FAILED' if existing else 'init: all checks passed', 'atad: run 1 stopped as asked: flushed=1 parked=1 quiet=1'):
        require(mark in serial, mark)
    for n, mib in enumerate((32, 64), 1):
        if existing:
            require(f'failed: creating file-speed-{n}.bin: Exists; nothing written or removed' in serial, 'exclusive create')
            continue
        for mark in (f'file-speed: ok: {mib} MiB written and synced', f'file-speed: ok: {mib} MiB read back the same',
                     f'file-speed: file-speed-{n}.bin removed and the file system synced'):
            require(mark in serial, mark)
    if dma:
        require(re.search(r'Ultra DMA \d+ proven: 131072 sectors by DMA match programmed I/O byte for byte', serial),
                '64 MiB read proof')
        proven = re.search(r'writes proven: (\d+) sectors written by DMA read back as asked in programmed I/O', serial)
        if not existing:
            require(proven and int(proven[1]) >= 32768, '16 MiB write proof')
        end = r'[1-9]\d* by DMA; bus mastering off, DMA memory given back'
    else:
        end = r'0 by DMA'
    require(re.search(r'^atad: run 1 stopped as asked: .*0 sent again, 0 resets, ' + end + '$', serial, re.M), 'DMA counters')
    before, after = original.read_bytes(), changed.read_bytes()
    require(len(before) == len(after), 'disk size')
    at = 0
    for start, length in sorted(extents):
        require(at <= start and before[at:start] == after[at:start], f'bytes outside scratch file before {start}')
        at = start + length
    require(before[at:] == after[at:], 'tail outside scratch file')
    fs = out / 'checked.img'
    with fs.open('xb') as dest:
        for start, length in extents:
            dest.write(after[start:start + length])
    subprocess.run(['/usr/sbin/e2fsck', '-fn', fs], check=True)
    listing = subprocess.check_output(['/usr/sbin/debugfs', '-R', 'ls /', fs], text=True)
    if existing:
        for n in (1, 2):
            data = subprocess.check_output(['/usr/sbin/debugfs', '-R', f'cat /file-speed-{n}.bin', fs])
            require(data == f'leave file {n} alone'.encode(), 'existing file survived byte-for-byte')
        print(f'PASS: disk unchanged outside {len(extents)} extents; clean ext4; both existing names and contents intact')
        return
    require('file-speed-1.bin' not in listing and 'file-speed-2.bin' not in listing, 'benchmark files removed')
    print(f'PASS: disk unchanged outside {len(extents)} extents; clean ext4; neither test file remains', flush=True)


def check_refusal(out, kernel, bundle, drive, original, disk, reason):
    """Stop the synthetic guest after the refusal, before init's intentionally unreachable fsready wait."""
    import time
    log = out / 'serial.log'
    with subprocess.Popen(['qemu-system-i386', '-machine', 'pc,accel=kvm', '-m', '112', '-cpu', 'pentium',
                           '-nic', 'none', '-display', 'none', '-serial', f'file:{log}', '-no-reboot',
                           '-kernel', kernel, '-initrd', bundle, '-drive', drive]) as guest:
        try:
            until = time.monotonic() + 120
            while guest.poll() is None and time.monotonic() < until:
                if log.exists() and reason in log.read_text():
                    break
                time.sleep(0.25)
            else:
                raise SystemExit(f'FAIL: no {reason}')
        finally:
            guest.terminate()
    require('fsd: ext4 ready' not in log.read_text(), 'disk did not mount')
    require(disk.read_bytes() == original.read_bytes(), 'whole disk unchanged at refusal')
    print(f'PASS: {reason}; whole disk unchanged')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('mode', choices=['pio', 'dma'])
    p.add_argument('bundles', type=Path)
    p.add_argument('out', type=Path)
    p.add_argument('--existing', action='store_true', help='both benchmark files already exist: demand refusal and intact contents')
    p.add_argument('--slow', action='store_true', help='bound disk reads at 8 MiB/s to exercise late readiness')
    p.add_argument('--restart', action='store_true', help='restart atad during the slow two-file test')
    p.add_argument('--reject', choices=['uuid', 'deadline'], help='demand the UUID or provider-ready deadline refusal and no writes')
    args = p.parse_args()
    if args.reject and (args.mode != 'dma' or args.existing or args.slow or args.restart):
        p.error('reject is a separate DMA case')
    if (args.slow and args.mode != 'dma') or (args.restart and (not args.slow or args.existing)):
        p.error('slow needs dma; restart needs a slow two-file test')
    out = args.out.resolve()
    out.mkdir()  # refuse existing files/directories, even a previous run
    original, extents = fixture(out, args.existing, args.reject == "uuid")
    disk = out / 'run.disk'
    shutil.copyfile(original, disk)
    dma = args.mode == 'dma'
    kit = 'ide-dma-3-scratch' if dma else 'ide-dma-3-pio-scratch'
    bundle = args.bundles / f'{kit}.bundle'
    if args.restart:
        # Keep every program identical. Exercise lower.reconnect() on the next file-speed request.
        pack = runpy.run_path(str(ROOT / 'rv64/pack.py'))
        entries = pack['unpack'](bundle.read_bytes())
        conf = entries['init.conf'].decode()
        before = 'native-check file-speed 0 @+speed=files %name=file-speed-2'
        require(conf.count(before) == 1 and 'initctl stopfsd' in conf, 'known kit')
        conf = conf.replace('initctl stopfsd', 'initctl stopfsd\nchannel restartata\ninitctl restartata')
        conf = conf.replace(before, 'native-check initctl-fixture 0 @restartata=initctl %role=restart %target=atad\n' + before)
        entries['init.conf'] = conf.encode()
        bundle = out / 'restart.bundle'
        bundle.write_bytes(pack['encode'](entries.items()))
    drive = f'file={disk},format=raw,if=ide,index=0' + (',bps_rd=8388608' if args.slow else '')
    if args.reject:
        if args.reject == 'uuid':
            reason = 'filesystem UUID mismatch'
        else:
            drive += ',bps_rd=1048576'  # qualification takes >60 s
            reason = f"not serving {FILE}: the disk's driver has no disk to give (status -110)"
        return check_refusal(out, args.bundles / f'{kit}.kernel', bundle, drive, original, disk, reason)
    boot = subprocess.run(
        [ROOT / 'i586/run-qemu.sh', args.bundles / f'{kit}.kernel', bundle,
         out / 'serial.log', '-nic', 'none', '-drive', drive],
        env={**os.environ, 'ACCEL': 'kvm', 'TIMEOUT': '900'})
    serial = (out / 'serial.log').read_text()
    if args.slow:
        waits = re.findall(r'^filedisk: .*RESET acknowledged after (\d+) ms', serial, re.M)
        require(len(waits) == (2 if args.restart else 1) and all(int(ms) >= 5000 for ms in waits), 'late RESETs')
    if args.restart:
        require("the file is where it was (the same disk): sending again" in serial, 'reconnected and revalidated file map')
        require(re.search(r'^atad: run 2 stopped as asked: flushed=1 parked=1 quiet=1; .*0 sent again, 0 resets, [1-9]\d* by DMA;', serial, re.M), 'clean second stop')
        require(len(re.findall(r'^atad: master: Ultra DMA \d+ proven: 131072 sectors', serial, re.M)) == 2, 'both read proofs')
        proofs = re.findall(r'^atad: master: Ultra DMA \d+ writes proven: (\d+) sectors', serial, re.M)
        require(len(proofs) == 2 and all(int(n) >= 32768 for n in proofs), 'both write proofs')
    require(boot.returncode == int(args.existing), 'kit exit code')
    validate(out, original, disk, extents, dma, args.existing)


if __name__ == '__main__':
    main()
