#!/usr/bin/env python3
"""Checks that apple-usbd recovers when a run ends without a handoff, on a running hallow desktop.

  test-usb-crash.py --ticket ID --out results/.../usb-crash-ID

Runs under an active hallow lease, with the desktop up and Wi-Fi joined. Everything goes over Wi-Fi, so the wired
link can drop while the test watches it. For each case it ships a fixture build of apple-usbd (DRIVER-RESTART.md:
init restarts it with a handoff), then the normal build, which makes the fixture end in its own way:
  crash:        it panics when asked to stop, leaving the controller running;
  drop-handoff: it turns the PHY off and holds the controller in reset, then exits with nothing handed on.
The next run starts cold. The case passes when the wired address answers SSH again within the limit and the kernel
released the USB DMA group, and a file nobody had read reads after it, with fsd logging that it took the new window
and mounted again; read again at the end, each file hashes the same. The kernel log streams to OUT/kmsg.log for the whole test. The disk is never written."""
import argparse, json, re, signal, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / 'rv64'))
import importlib
throughput = importlib.import_module('usb-throughput')
from module import compact

CASES = ('crash', 'drop-handoff')
# hallow's wired and Wi-Fi addresses, read from it at the start (both come by DHCP).
ADDRESS = {}


def build(feature):
    command = ['cargo', 'build', '-q', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config',
               'profile.release.debug=0', '-p', 'apple-usbd']
    if feature:
        command += ['--features', f'fixture-{feature}']
    subprocess.run(command, cwd=ROOT, check=True)
    return compact((ROOT / 'target/aarch64-unknown-none/release/apple-usbd').read_bytes())


def ship(ticket, elf):
    """Puts ELF where init starts apple-usbd from and restarts it, over Wi-Fi."""
    script = ('/bin/busybox mkdir -p /tmp/services && /bin/busybox cat > /tmp/services/apple-usbd.new && '
              '/bin/busybox mv /tmp/services/apple-usbd.new /tmp/services/apple-usbd && /usr/bin/initctl restart apple-usbd')
    return throughput.ssh(ticket, script, 60, ADDRESS['wifi'], elf).returncode


def wired(ticket):
    try:
        return throughput.ssh(ticket, 'true', 15, ADDRESS['wired']).returncode == 0
    except subprocess.TimeoutExpired:
        return False


def back(ticket, limit):
    """Seconds until the wired address answers again, or None."""
    start = time.time()
    while time.time() - start < limit:
        if wired(ticket):
            return time.time() - start
        time.sleep(2)
    return None


def files(ticket):
    """The regular files under /disk, listed only: their data stays unread, out of fsd's cache."""
    result = throughput.ssh(ticket, '/bin/busybox find /disk -type f | /bin/busybox sort', 60, ADDRESS['wifi'])
    return [line for line in result.stdout.split('\n') if line]


def sha256(ticket, path):
    """A file's hash, read in full over Wi-Fi. After a cold start its first read gets ESTALE, which makes fsd take the
    new window and mount again; the second attempt is the one that counts."""
    for attempt in range(2):
        try:
            result = throughput.ssh(ticket, f"/bin/busybox sha256sum '{path}'", 120, ADDRESS['wifi'])
        except subprocess.TimeoutExpired:
            continue
        if result.returncode == 0 and result.stdout.split():
            return result.stdout.split()[0]
        time.sleep(3)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--cases', nargs='+', choices=CASES, default=list(CASES),
                        help='drop-handoff needs a kernel that counts a controller held in reset as stopped')
    parser.add_argument('--limit', type=int, default=90, help='seconds the wired link may take to come back')
    args = parser.parse_args()
    if args.out.exists() or 'results' not in args.out.resolve().parts:
        parser.error('--out must be a new directory under results/')
    builds = {None: build(None), **{case: build(case) for case in args.cases}}
    ADDRESS.update(wired=throughput.address(args.ticket), wifi=throughput.address(args.ticket, wifi=True))
    args.out.mkdir(parents=True)
    stream = subprocess.Popen([sys.executable, HERE / 'kmsg-follow.py', '--host', ADDRESS['wifi'], '--key',
                               throughput.CREDENTIALS / 'test-client', args.out / 'kmsg.log'])
    record = {'cases': {}}
    try:
        time.sleep(3)
        if not wired(args.ticket):
            sys.exit('the wired address does not answer before the test')
        # One file per cold start, unread until then: only a read that misses fsd's cache reaches the new window.
        unread = files(args.ticket)
        if len(unread) < len(args.cases):
            sys.exit(f'/disk holds {len(unread)} files; each case needs one nobody has read')
        for case in args.cases:
            result = {'fixture_shipped': ship(args.ticket, builds[case])}
            # The fixture took over with a handoff; the wired link must come back as after any restart.
            result['fixture_up_seconds'] = back(args.ticket, args.limit)
            result['normal_shipped'] = ship(args.ticket, builds[None])
            result['cold_up_seconds'] = back(args.ticket, args.limit)
            result['file'] = unread.pop(0)
            result['sha256'] = sha256(args.ticket, result['file'])
            record['cases'][case] = result
            print(case, json.dumps(result), flush=True)
        # fsd dropped its cache with each remount: every file read again comes through the last run's window.
        record['again'] = {r['file']: sha256(args.ticket, r['file']) for r in record['cases'].values()}
    finally:
        time.sleep(3)
        stream.send_signal(signal.SIGTERM)
        stream.wait(10)
    log = (args.out / 'kmsg.log').read_text(errors='replace') if (args.out / 'kmsg.log').exists() else ''
    record['released'] = len(re.findall(r'dart: group of stream \d+ at 0x[0-9a-f]+ released', log))
    record['kept'] = len(re.findall(r'stays reserved until reboot', log))
    record['stranded'] = re.findall(r'apple-usbd: .*(?:still held|reboot to use this port).*', log)
    record['stale'] = len(re.findall(r'ESTALE until it asks for the new one', log))
    record['remounted'] = len(re.findall(r'fsd: the disk came back \(generation .*?\): window asked for again, mounted again', log))
    record['passed'] = all(r['fixture_up_seconds'] is not None and r['cold_up_seconds'] is not None
                           and r['sha256'] is not None and record.get('again', {}).get(r['file']) == r['sha256']
                           for r in record['cases'].values()) and record['remounted'] == len(record['cases']) and not record['kept'] and not record['stranded']
    (args.out / 'result.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps({k: record[k] for k in ('released', 'kept', 'stranded', 'stale', 'remounted', 'passed')}))
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
