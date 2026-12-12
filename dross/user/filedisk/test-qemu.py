#!/usr/bin/env python3
"""Tests filedisk on the 32-bit x86 kernel in QEMU, on a disk shaped like the VAIO's, and checks the disk afterwards.

  test-qemu.py HOST DIR [CASE...]       from this machine: builds, makes the disk on HOST (which has mkntfs and
                                        libntfs-3g), boots each case there (i586/run-remote.sh) and checks what comes back
  ACCEL=tcg CPU=pentium test-qemu.py HOST DIR    the same on QEMU's own Pentium, which faults on what KVM lets through
  test-qemu.py disk DIR                 on HOST, in DIR: makes vaio.disk around DIR/data.img (what the line above runs)

The disk: an MBR with partition 1 NTFS at sector 63 (XP's C:: boot.ini, pagefile.sys, a clean hiberfil.sys, Windows'
folders and \\dross with the kernel and bundle beside data.img), and an extended partition holding a small NTFS D:.
data.img is an ext4 image (linux/mkroot.py, the files user/filetest expects), copied in by libntfs-3g after the free
space was cut into holes, so that it lies in pieces. ramdiskd serves the disk from a boot module; filedisk-export, a
test relay, passes it on and, when init asks, writes the whole disk out of QEMU's isa-debugcon into a file on HOST.

  serve     filedisk serves data.img writable to fsd. filetest writes through it; filedisk is restarted, fsd is
            restarted (unmounts clean through the new run, checks and mounts again), filedisk is killed (a crash:
            init starts it again) and restarted once more; filetest finds everything it wrote; fsd stops clean. The
            disk comes back, and every byte that changed must be inside data.img's clusters; data.img must pass
            e2fsck and hold what filetest wrote.
  readonly  the same file as \\DROSS\\DATA.IMG pinned to partition 1, without %writable: fsd checks and mounts it read
            only. The disk that comes back must be the disk that went in, byte for byte.
  refuse    the same disk with hiberfil.sys saying Windows is hibernated: filedisk logs why it won't serve and what to
            do from Windows.

Logs and dumps land in target/filedisk/qemu/, named for the case, KVM or TCG and the time.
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
    SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))

# The disk's partitions, in sectors and MiB.
# Small, as the guest has 112 MB and the disk is there twice: the boot module, and ramdiskd's copy.
P1_START, P1_MIB, D_MIB, EBR_GAP, TAIL = 63, 19, 2, 63, 64
DATA_MIB = 12
FILLER = 64 << 10
# Programs by package, and the features their programs need.
PACKAGES = {'ramdiskd': 'ramdiskd', 'filedisk': 'filedisk', 'filedisk-export': 'filedisk', 'fsd': 'fsd', 'filetest': 'filetest',
            'initctl-fixture': 'service-check', 'memory-check': 'service-check'}
FEATURES = ['ramdiskd/native', 'filedisk/native']

COMMON = '''channel disk
channel raw
channel file
channel export
channel exported
channel fsadmin
channel fsready
ioport debugcon 0xe9 1
service ramdiskd @disk=disk @module/vaio.disk=image
service filedisk-export @disk=block @raw=disk @export=export @exported=exported @debugcon=port @module/vaio.disk=original
'''
MEMORY = 'native-check memory-check 0 @boot-log=system %at={0} %least=8'
FSD = 'service fsd @file=block @fsadmin=services @fsready=ready %check=1 %epoch=$boot-epoch'
CONTROL = 'native-check initctl-fixture 0 @{0}=initctl %role=restart %target={1}'
DUMP = '''send export dump
require exported 600000 646f6e65
'''
DATA = r'/dross/data\.img'
SERVING = r'filedisk: run {0}, generation 0x[0-9a-f]+: serving {1} {2}: partition 1 \(NTFS 3\.1, 4096-byte clusters, MFT record [0-9]+\): {3} bytes in [0-9]+ pieces, [0-9]+ on the disk; {4}'
DUMPED = r'filedisk-export: dumped [0-9]+ sectors \([0-9]+ changed\) in [0-9]+ ms, fnv1a64 [0-9a-f]{16}'
CASES = {
    'serve': (COMMON + f'''channel first
channel second
channel c1
channel c2
channel c3
channel c4
channel c5
initctl c1
initctl c2
initctl c3
initctl c4
initctl c5
service filedisk @raw=block @file=disk %file=/dross/data.img %writable=1
broker @fsadmin=admin/files @first=view/first @second=view/second %rules/first=files:files %rules/second=files:files
{FSD} %writable=1 %files-root=/docs
wait fsready 30000
{MEMORY.format('mounted')}
native-check filetest 0 @first=files-view %phase=write
{CONTROL.format('c1', 'filedisk')}
{CONTROL.format('c2', 'fsd')}
{CONTROL.format('c3', 'filedisk')} %op=kill
{CONTROL.format('c4', 'filedisk')}
native-check filetest 0 @second=files-view %phase=verify
{CONTROL.format('c5', 'fsd')} %op=stop
{DUMP}{MEMORY.format('dumped')}
reboot
''', [r'filedisk-export: run 1: passing [0-9]+ sectors through',
      r'filedisk: partition 1: NTFS, holds /dross/data\.img', r'filedisk: partition 5: NTFS, no /dross/data\.img',
      SERVING.format(1, DATA, 'writable', DATA_MIB << 20, 'a new window'),
      'fsd: check: clean', 'fsd: ext4 ready', 'filetest: 0 failed',
      'init: service filedisk: start 2', SERVING.format(2, DATA, 'writable', DATA_MIB << 20, "the last run's window"),
      'fsd: stopping: unmounted clean', 'init: service fsd: start 2',
      # init counts a restart done when the new run starts: fsd's second mount may finish after filedisk's kill
      # (it did under TCG), so its lines are counted below rather than placed.
      'init: service filedisk: start 3', SERVING.format(3, DATA, 'writable', DATA_MIB << 20, 'a new window'),
      'init: service filedisk: start 4', SERVING.format(4, DATA, 'writable', DATA_MIB << 20, "the last run's window"),
      'the large file lasted', 'filetest: 0 failed', 'fsd: stopping: unmounted clean', DUMPED,
      r'require exported 600000 646f6e65: Ok\("done"\)', 'init: all checks passed']),
    'readonly': (COMMON + f'''service filedisk @raw=block @file=disk %file=\\DROSS\\DATA.IMG %partition=1
broker @fsadmin=admin/files
{FSD}
wait fsready 30000
{DUMP}reboot
''', [r'filedisk: partition 1: NTFS, holds \\DROSS\\DATA\.IMG',
      SERVING.format(1, r'\\DROSS\\DATA\.IMG', 'read-only', DATA_MIB << 20, 'a new window'),
      'fsd: check: clean', 'fsd: ext4 ready', DUMPED, r'require exported 600000 646f6e65: Ok\("done"\)',
      'init: all checks passed']),
    'refuse': ('''channel disk
channel file
service ramdiskd @disk=disk @module/vaio.disk=image
service filedisk @disk=block @file=disk %file=/dross/data.img %writable=1
sleep 3000
reboot
''', [r'filedisk: not serving /dross/data\.img: partition 1: Windows is hibernated \(hiberfil\.sys holds a saved session\)\. '
      r'Start Windows \(it resumes\), then shut it down from the Start menu', 'init: all checks passed']),
}
# Lines each case's log must have at least so many of, wherever they fall.
COUNTS = {'serve': {'fsd: check: clean': 2, 'fsd: ext4 ready': 2, 'fsd: stopping: unmounted clean': 2,
                    "fsd: the disk's provider restarted: the same disk, and what its last run lost is sent again": 1}}
FAILURES = re.compile('panic|FAIL|MISMATCH|STALE|not serving|stray answer')
EXPECTED_FAILURES = {'refuse': re.compile('not serving')}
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
    # A whole number of pages: ramdiskd's disk is its module's memory, which is.
    total = ext_end + TAIL + (-(ext_end + TAIL)) % 8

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
    for folder, short in [('/WINDOWS', None), ('/WINDOWS/system32', None), ('/WINDOWS/Temp', None),
                          ('/Documents and Settings', 'DOCUME~1'), ('/Documents and Settings/Owner', None),
                          ('/Documents and Settings/Owner/My Documents', 'MYDOCU~1'), ('/dross', 'DROSS')]:
        v.create(folder, directory=True, short=short)
    for path, size in [('/WINDOWS/system32/ntoskrnl.exe', 512 << 10), ('/WINDOWS/system32/hal.dll', 64 << 10),
                       ('/Documents and Settings/Owner/My Documents/Notes for the trip.txt', 3000),
                       ('/dross/kernel', 300 << 10), ('/dross/bundle', 400 << 10), ('/dross/grub.cfg', 700)]:
        v.create(path)
        v.write(path, 0, mf.pattern('WINXPF', size))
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
    v.write('/readme.txt', 0, b'D: holds no image\r\n')
    v.close()

    disk = bytearray(total * SECTOR)
    disk[:SECTOR] = mf.boot_record([mf.mbr_entry(0x80, 0x07, P1_START, p1_sectors),
                                    mf.mbr_entry(0, 0x0f, ext_start, ext_end - ext_start)])
    disk[ext_start * SECTOR:(ext_start + 1) * SECTOR] = mf.boot_record([mf.mbr_entry(0, 0x07, p5 - ext_start, d_sectors)])
    disk[P1_START * SECTOR:(P1_START + p1_sectors) * SECTOR] = c.read_bytes()
    disk[p5 * SECTOR:(p5 + d_sectors) * SECTOR] = d.read_bytes()
    ranges = mf.merge([(P1_START * SECTOR + lcn * 4096, 4096) for lcn in lcns])
    (directory / 'vaio.disk').write_bytes(disk)
    (directory / 'vaio.json').write_text(json.dumps({
        'sectors': total, 'sha256': hashlib.sha256(disk).hexdigest(), 'data': ranges,
        'hiberfil': P1_START * SECTOR + hiber * 4096, 'fillers': len(fillers), 'kept': len(fillers) - len(gone)}))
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
    return modules, release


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


def remote_disk(host, directory):
    """vaio.disk and vaio.json, made on HOST."""
    image = data_image()
    run('ssh', '-o', 'BatchMode=yes', host, f'mkdir -p {directory}')
    run('scp', '-q', HERE / 'tools/make-fixtures.py', Path(__file__), image, f'{host}:{directory}/')
    run('ssh', '-o', 'BatchMode=yes', host, f'cd {directory} && python3 test-qemu.py disk .')
    run('scp', '-q', f'{host}:{directory}/vaio.disk', f'{host}:{directory}/vaio.json', OUT)
    run('ssh', '-o', 'BatchMode=yes', host, f'cd {directory} && rm -f vaio.disk vaio.json data.img')
    info = json.loads((OUT / 'vaio.json').read_text())
    disk = (OUT / 'vaio.disk').read_bytes()
    assert hashlib.sha256(disk).hexdigest() == info['sha256'], 'vaio.disk did not arrive whole'
    return disk, info


def bundle(case, conf, modules, disk_path):
    programs = {words[1] for words in (line.split() for line in conf.splitlines()) if words and words[0] in ('service', 'native-check')}
    items = [f'{name}={modules / name}' for name in sorted(programs)] + [f'vaio.disk={disk_path}']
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


def fnv(data):
    value = 0xcbf29ce484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return value


def unpack(dump_path, disk):
    """The guest's disk: `disk` with the dump's changed sectors put in, its framing checked; and the hash the guest
    gave all of it. ramdiskd's disk is whole pages: any sectors past `disk` start as zeros."""
    raw = dump_path.read_bytes()
    head = re.match(rb'FILEDISK-DUMP ([0-9]+) changed\n', raw)
    if not head or int(head.group(1)) * SECTOR < len(disk):
        raise ValueError(f'the dump starts {raw[:40]!r}')
    after = bytearray(disk) + bytes(int(head.group(1)) * SECTOR - len(disk))
    at = head.end()
    record = re.compile(rb'@([0-9]+) ([0-9]+)\n')
    while found := record.match(raw, at):
        lba, count = int(found.group(1)), int(found.group(2))
        data = raw[found.end():found.end() + count * SECTOR]
        if len(data) != count * SECTOR or (lba + count) * SECTOR > len(after):
            raise ValueError(f'a record of sectors {lba}+{count} is cut short or past the disk')
        after[lba * SECTOR:(lba + count) * SECTOR] = data
        at = found.end() + len(data)
    end = re.fullmatch(rb'\nFILEDISK-END ([0-9a-f]{16})\n', raw[at:])
    if not end:
        raise ValueError(f'the dump ends {raw[at:at + 40]!r} at byte {at} of {len(raw)}')
    return bytes(after), end.group(1).decode()


def changed_ranges(before, after):
    """(start, length) of every run of bytes that differ, by 512-byte sectors and then exactly."""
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


def check_disk(case, disk, info, dump_path, text):
    """What is wrong with the disk that came back."""
    problems = []
    try:
        after, said = unpack(dump_path, disk)
    except (OSError, ValueError) as error:
        return [f'the dump: {error}'], ''
    logged = re.findall(r'filedisk-export: dumped [0-9]+ sectors \([0-9]+ changed\) in [0-9]+ ms, fnv1a64 ([0-9a-f]{16})', text)
    if not logged or logged[-1] != said or f'{fnv(after):016x}' != said:
        problems.append(f'the dump\'s hash {said} is not the log\'s {logged[-1:]} or its bytes\' {fnv(after):016x}')
    if after[len(disk):].strip(b'\0'):
        problems.append('the sectors past the disk image (ramdiskd\'s page padding) changed')
    after = after[:len(disk)]
    changes = changed_ranges(disk, after)
    inside = [(start, length) for start, length in info['data']]
    outside = [(s, n) for s, n in changes if not any(s >= a and s + n <= a + m for a, m in inside)]
    changed = sum(n for _, n in changes)
    report = f'{changed} bytes changed in {len(changes)} runs, {sum(n for _, n in outside)} of them outside data.img'
    if outside:
        problems.append(f'bytes outside data.img changed: {outside[:8]}')
    if case == 'readonly' and changes:
        problems.append(f'a read-only run changed the disk: {changes[:8]}')
    if case == 'serve':
        image = b''.join(after[start:start + length] for start, length in info['data'])
        extracted = OUT / f'{dump_path.stem}.data.img'
        extracted.write_bytes(image)
        fsck = subprocess.run([SBIN / 'e2fsck', '-fn', extracted], capture_output=True, text=True)
        report += f'; e2fsck -fn: exit {fsck.returncode}'
        if fsck.returncode != 0:
            problems.append(f'e2fsck: {fsck.stdout.strip()[-400:]} {fsck.stderr.strip()[-200:]}')

        def cat(path):
            return subprocess.run([SBIN / 'debugfs', '-R', f'cat {path}', extracted], capture_output=True).stdout
        large = cat('/docs/large.bin')
        stat = subprocess.run([SBIN / 'debugfs', '-R', 'stat /docs/made/script', extracted], capture_output=True, text=True).stdout
        listing = subprocess.run([SBIN / 'debugfs', '-R', 'ls /docs', extracted], capture_output=True, text=True).stdout
        found = {
            'large.bin is filetest\'s 3 MiB pattern': large == filetest_pattern(3 << 20),
            'made/second.txt is "repl"': cat('/docs/made/second.txt') == b'repl',
            'made/script is "#!/bin/sh" with mode 0755': cat('/docs/made/script') == b'#!/bin/sh\n' and 'Mode:  0755' in stat,
            'hello.txt is as it was': cat('/docs/hello.txt') == b'hello\n',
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
    modules, _ = build()
    disk, info = remote_disk(host, directory)
    print(f'vaio.disk: {info["sectors"]} sectors; data.img in {len(info["data"])} pieces on the disk')
    hibernated = bytearray(disk)
    hibernated[info['hiberfil']:info['hiberfil'] + 4] = b'hibr'
    (OUT / 'hibernated.disk').write_bytes(hibernated)
    failed = []
    for case in cases:
        conf, wanted = CASES[case]
        bundle(case, conf, modules, OUT / ('hibernated.disk' if case == 'refuse' else 'vaio.disk'))
        name = f'{case}-{accel}-{stamp}'
        log, dump = OUT / f'{name}.log', OUT / f'{name}.dump'
        extra = [] if case == 'refuse' else ['-chardev', f'file,id=dump,path={case}.dump', '-device', 'isa-debugcon,iobase=0xe9,chardev=dump']
        said = subprocess.run([DROSS / 'i586/run-remote.sh', host, directory, f'filedisk-{case}', log, *extra],
                              stderr=subprocess.PIPE, text=True, env={'TIMEOUT': '900' if accel == 'tcg' else '300', **os.environ}).stderr
        problems, text = judge(case, wanted, said, log)
        report = ''
        if case != 'refuse':
            subprocess.run(['scp', '-q', f'{host}:{directory}/{case}.dump', dump], check=False)
            subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'rm -f {directory}/{case}.dump'], check=False)
            more, report = check_disk(case, disk, info, dump, text)
            problems += more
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
