#!/usr/bin/env python3
"""fsd restarted on a running machine, in AArch64 QEMU guests under HVF (user/fsd/README.md, "Restarting").

fsd runs as the one desktop graph renders it (desktop/tools/desktop_graph.py, the phone VM's line), on a disk file
behind virtio-blk. The cases:
  phone: the phone's topology. The disk is a broker service, block/userdata (block-relay in front of virtiod, as
         phone-modemd serves UFS), which fsd reaches through its view. While a writer writes and syncs 64 KiB files
         through open descriptors and a mapper fills a 1 MiB shared mapping and msyncs it, a root script restarts fsd
         with `initctl restart` (a stop: the open files and the mapping go to the next run) and `initctl kill` (a
         crash: nothing goes over) several times. logd writes the kernel log to the disk throughout.
  wired: init's own channel to virtiod (`@disk=block`, as hallow, indite and the Deck have their disks). A restart
         hands the window on and works as above. A kill comes while a loop writes and syncs: the next run sends
         RESET (dross_rt::protocol::block), virtiod answers what the dead run left queued and sends the window again,
         and /disk works again with no reboot. Throughout, files-check holds a `files` directory through its broker
         view, as an app does, and a file open in it: it must connect again after each restart and the kill, and get
         the file back.
  slow:  as wired, with block-relay on init's channel in front of virtiod holding each write 40 ms, so the kill
         lands with a write in flight: the provider must answer it, then the RESET, before the new run reads anything.
Then the machine restarts (the disk is unmounted clean), and on the host e2fsck -fn must find nothing to fix and every
file the guest was told was synced must hold what was written, read with debugfs.

Build first, from dross/:
  python3 unix/build.py --arch aarch64
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p dross-serviced
"""
import argparse
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'aarch64'))
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import guest  # noqa: E402
import desktop_graph  # noqa: E402
import ship  # noqa: E402

SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
UUID = '0f5ca7d1-5c00-4d15-8000-70686f6e6521'
RECORDS, ROUNDS = 500, 160
RECORD, MAPPED = 64 << 10, 1 << 20


def fsd_line(disk):
    """The graph's fsd line for the phone VM, with `disk` for its blocks."""
    values = {'scale': 3, 'cutout': '', 'disk_uuid': UUID, 'keyboard_width': 360, 'keyboard_height': 780,
              'max_width': 348, 'max_height': 752, 'fonts': ''}
    conf = desktop_graph.init_conf('phone-vm', catalog='phone', source_sha='0' * 40, features={'touch'}, values=values,
                                   start='', tailscale=False)
    line = next(line for line in conf.splitlines() if line.startswith('service fsd '))
    if '@disk=block' not in line.split():
        raise SystemExit(f'the graph\'s fsd line has changed: {line}')
    return line.replace('@disk=block', disk)


def conf(case):
    common = 'channel disk\nchannel fsadmin\nchannel fsready\nmount root /disk\n'
    if case == 'phone':
        return (common + 'channel diskadmin\nchannel diskview\n'
                'broker @fsadmin=admin/files @diskadmin=admin/storage @diskview=view/storage '
                '%rules/storage=block/userdata:block\n'
                + guest.VIRTIOD.format(extra='@disk=disk')
                + 'service block-relay @disk=upstream @diskadmin=services %register=block/userdata\n'
                + fsd_line(desktop_graph.platform_data('phone')['disk']) + '\n'
                + 'wait fsready 30000\nservice /usr/bin/logd %unix=1 /disk/log\n'
                'check /bin/busybox 0 sh /fsd-restart-test.sh\nreboot\n')
    relay = ''
    disk = '@disk=block'
    if case == 'slow':
        relay = 'channel relayed\nservice block-relay @disk=upstream @relayed=client %mode=handover %delay-ms=40\n'
        disk = '@relayed=block'
    return (common + 'channel fcview\nbroker @fsadmin=admin/files @fcview=view/fcheck %rules/fcheck=files:files\n'
            + guest.VIRTIOD.format(extra='@disk=disk') + relay
            + fsd_line(disk) + '\n'
            + 'wait fsready 30000\nservice /usr/bin/logd %unix=1 /disk/log\n'
            'native files-check @fcview=files-view %seconds=30\n'
            'check /bin/busybox 0 sh /fsd-restart-test.sh\nreboot\n')


# Restarts and kills while the writer and mapper run, a few seconds apart.
PHONE = f'''say() {{ echo "fsd-restart-test: $*"; }}
mkdir -p /disk/home/t
say started
/usr/bin/restart-check writer /disk/home/t {RECORDS} &
W=$!
/usr/bin/restart-check mapper /disk/home/t/mapped {ROUNDS} &
M=$!
sleep 4
for step in restart kill restart restart kill restart kill restart; do
    say "$step fsd"
    initctl $step fsd
    say "$step exit=$?"
    sleep 4
done
wait $W; say "writer exit=$?"
wait $M; say "mapper exit=$?"
/usr/bin/restart-check verify /disk/home/t {RECORDS} /disk/home/t/mapped {ROUNDS}; say "verify exit=$?"
initctl restart fsd; say "last restart exit=$?"
/usr/bin/restart-check verify /disk/home/t {RECORDS} /disk/home/t/mapped {ROUNDS}; say "verify after restart exit=$?"
# As tools/ship.py --restart fsd does: the build to /tmp/services/fsd, then initctl restart.
mkdir -p /tmp/services && cat /ship/fsd > /tmp/services/.fsd.new && chmod 755 /tmp/services/.fsd.new && mv /tmp/services/.fsd.new /tmp/services/fsd
initctl restart fsd; say "shipped restart exit=$?"
/usr/bin/restart-check verify /disk/home/t {RECORDS} /disk/home/t/mapped {ROUNDS}; say "verify after shipping exit=$?"
say "kernel.log has $(grep -c . /disk/log/kernel.log) lines"
grep -c "logd: kernel.log" /disk/log/kernel.log >/dev/null
initctl list
say done
'''

WIRED = f'''say() {{ echo "fsd-restart-test: $*"; }}
mkdir -p /disk/home/t
say started
/usr/bin/restart-check writer /disk/home/t 20 &
W=$!
/usr/bin/restart-check mapper /disk/home/t/mapped 20 &
M=$!
sleep 2
initctl restart fsd; say "restart exit=$?"
wait $W; say "writer exit=$?"
wait $M; say "mapper exit=$?"
/usr/bin/restart-check verify /disk/home/t 20 /disk/home/t/mapped 20; say "verify exit=$?"
sync
# A crash while a loop writes and syncs: requests may be queued or in flight on init's channel.
( while :; do date >> /disk/home/t/loop 2>/dev/null; sync 2>/dev/null; done ) &
L=$!
sleep 1
initctl kill fsd; say "kill exit=$?"
sleep 3
kill $L
echo after > /disk/home/t/after-kill && sync; say "write after kill exit=$?"
ls /disk/home/t > /dev/null; say "list after kill exit=$?"
# files-check writes "after" in its held file last, then says how it went.
i=0
until grep -q after /disk/home/files-check 2>/dev/null; do i=$((i + 1)); [ $i -gt 120 ] && break; sleep 0.5; done
sleep 1
say done
'''


def pattern(n, seed):
    """restart-check.c's pattern."""
    x = (seed * 0x9e3779b97f4a7c15 + 1) & (2**64 - 1)
    out = bytearray(n)
    for i in range(n):
        x ^= (x << 13) & (2**64 - 1)
        x ^= x >> 7
        x ^= (x << 17) & (2**64 - 1)
        out[i] = x & 0xff
    return bytes(out)


def debugfs_cat(image, path):
    result = subprocess.run([str(SBIN / 'debugfs'), '-R', f'cat {path}', str(image)], capture_output=True)
    # debugfs exits 0 for a name it can't find, and says so on stderr.
    return result.stdout if result.returncode == 0 and b'not found' not in result.stderr else None


def run(case, work):
    work.mkdir(parents=True, exist_ok=False)
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    env = dict(os.environ, DROSS_LINUX_ARCH='aarch64')
    for source, name in [(ROOT / 'user/fsd/tests/restart-check.c', 'restart-check'), (ROOT / 'unix/probe/logd.c', 'logd')]:
        subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(source), '-o', str(work / name)], env=env, check=True)
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        script = (PHONE if case == 'phone' else WIRED).encode()
        # The build ship.py --restart fsd sends (built_service: compacted for this machine's loader).
        shipped = ship.built_service('fsd', 'aarch64')
        for name, data in [('fsd-restart-test.sh', script), ('ship/fsd', shipped), ('usr/bin/restart-check', (work / 'restart-check').read_bytes()),
                           ('usr/bin/logd', (work / 'logd').read_bytes())]:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    disk = work / 'disk.img'
    with disk.open('wb') as f:
        f.truncate(128 << 20)
    text = conf(case)
    modules = [('rootfs.tar', rootfs), ('block-relay', guest.NATIVE / 'block-relay'), ('serviced', guest.NATIVE / 'serviced'),
               ('files-check', guest.NATIVE / 'files-check')]
    machine = guest.Guest(work, text, disk=disk, modules=modules, rootfs=False)
    try:
        machine.finish(420)
    except RuntimeError as error:
        print(f'{case}: {error}', flush=True)
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    failures = []

    def need(marker):
        if marker not in log:
            failures.append(f'missing {marker!r}')

    need('fsd-restart-test: done')
    need('vfs: /disk unmounted')
    if case == 'phone':
        restarts, kills = 5, 3
        for step, count in [('restart', restarts), ('kill', kills)]:
            if log.count(f'fsd-restart-test: {step} exit=0') != count:
                failures.append(f'{step}: {log.count(f"fsd-restart-test: {step} exit=0")} of {count} answered 0')
        if log.count('fsd: stopped: ') < restarts + 1:
            failures.append(f'{log.count("fsd: stopped: ")} handoffs for {restarts + 1} restarts')
        if log.count('fsd: took over ') < restarts + 1:
            failures.append(f'{log.count("fsd: took over ")} runs took a handoff over, for {restarts + 1} restarts')
        if log.count('without the last one\'s handoff') < kills:
            failures.append('the Unix server did not settle after every kill')
        for marker in ['fsd-restart-test: writer exit=0', 'fsd-restart-test: mapper exit=0', 'fsd-restart-test: verify exit=0',
                       'fsd-restart-test: verify after restart exit=0', 'fsd-restart-test: shipped restart exit=0',
                       'fsd-restart-test: verify after shipping exit=0', ', shipped', f'restart-check: writer done {RECORDS}',
                       f'restart-check: mapper done {ROUNDS}']:
            need(marker)
        if 'BAD' in ''.join(line for line in log.splitlines() if 'restart-check: round' in line):
            failures.append('a round read back wrong')
        if 'service logd: start 2' not in log:
            failures.append('logd never started again after a kill')
        records, rounds = RECORDS, ROUNDS
    else:
        for marker in ['fsd-restart-test: restart exit=0', 'fsd-restart-test: writer exit=0', 'fsd-restart-test: mapper exit=0',
                       'fsd-restart-test: verify exit=0', 'fsd-restart-test: kill exit=0',
                       # fsd's line comes only once the provider has answered its RESET; virtiod answers it in
                       # the shared block server (dross_rt::protocol::block), which logs nothing of its own.
                       *(['block-relay: the client started again (RESET)'] if case == 'slow' else []),
                       'answer(s) owed to it and starts this run afresh',
                       'fsd-restart-test: write after kill exit=0', 'fsd-restart-test: list after kill exit=0',
                       'files-check: holding a file', 'files: connected again to a new run of the service']:
            need(marker)
        if case == 'slow' and not re.search(r'its provider settled [1-9]\d* answer', log):
            failures.append('the kill left no answer owed: nothing was in flight')
        if 'this run serves no disk' in log:
            failures.append('a run after the kill left the disk alone')
        summary = re.search(r'files-check: (\d+) answered, (\d+) failed; (.*)', log)
        if not summary:
            failures.append('files-check never finished')
        else:
            answered, failed, held = int(summary[1]), int(summary[2]), summary[3]
            # A call whose answer died with the old run fails once; the next connects again.
            # The slow disk holds every write 40 ms, so fsd answers fewer in the same time.
            if answered < (50 if case == 'slow' else 150) or failed > 4 or 'couldn\'t' in held:
                failures.append(f'files-check: {answered} answered, {failed} failed; {held}')
        records, rounds = 20, 20
    for bad in ['panicked at', 'panic on cpu', 'Synchronous external abort', 'SIGBUS']:
        if bad in log:
            failures.append(f'{bad!r} in the log')
    # The disk, on the host: a clean filesystem, and what was synced is there. The phone case ends unmounted clean;
    # the wired one with a killed run's journal, which is replayed first on a copy, as after a power cut.
    superblock = disk.read_bytes()[1024:2048]
    clean = superblock[56:58] == b'\x53\xef' and int.from_bytes(superblock[58:60], 'little') == 1 \
        and not int.from_bytes(superblock[96:100], 'little') & 4
    if case == 'phone' and not clean:
        failures.append('the disk was not left unmounted clean')
    if not clean:
        replayed = subprocess.run([str(SBIN / 'e2fsck'), '-y', '-E', 'journal_only', str(disk)], capture_output=True, text=True)
        (work / 'e2fsck-journal.txt').write_text(replayed.stdout + replayed.stderr)
    fsck = subprocess.run([str(SBIN / 'e2fsck'), '-fn', str(disk)], capture_output=True, text=True)
    (work / 'e2fsck.txt').write_text(fsck.stdout + fsck.stderr)
    if fsck.returncode != 0:
        failures.append(f'e2fsck -fn exit {fsck.returncode}: see {work / "e2fsck.txt"}')
    acked = {int(n) for n in re.findall(r'restart-check: acked (\d+)', log)}
    wrong = [i for i in sorted(acked) if debugfs_cat(disk, f'/home/t/w-{i}') != pattern(RECORD, i)]
    if wrong:
        failures.append(f'{len(wrong)} of {len(acked)} synced records wrong on the disk: {wrong[:8]}')
    if len(acked) != records:
        failures.append(f'{len(acked)} of {records} records were synced')
    if debugfs_cat(disk, '/home/t/mapped') != pattern(MAPPED, 1000000 + rounds):
        failures.append('the mapped file on the disk does not hold the last round')
    if case != 'phone' and debugfs_cat(disk, '/home/t/after-kill') != b'after\n':
        failures.append('the file written after the kill is not on the disk')
    print(f'{case}: {len(acked)} records synced and checked on the disk; e2fsck exit {fsck.returncode}; log {machine.log}',
          flush=True)
    disk.unlink()
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundles and the guest logs')
    parser.add_argument('--case', choices=['phone', 'wired', 'slow'], action='append', help='run only these (default: all)')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    failed = []
    for case in args.case or ['phone', 'wired', 'slow']:
        failures = run(case, work / case)
        print(f'{case}: ' + ('pass' if not failures else 'FAIL: ' + '; '.join(failures)), flush=True)
        failed += [case] if failures else []
    if failed:
        raise SystemExit(f'fsd restart: {", ".join(failed)} failed')
    print('fsd restarted and killed under writes and a shared mapping: data intact, filesystem clean')


if __name__ == '__main__':
    main()
