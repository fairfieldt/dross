#!/usr/bin/env python3
"""Checks that apple-usbd recovers when a run ends without a handoff, on a running hallow desktop.

  test-usb-crash.py --ticket ID --out results/.../usb-crash-ID

Runs under an active hallow lease, with the desktop up and Wi-Fi joined. Everything goes over Wi-Fi, so the wired
link can drop while the test watches it. For each case it ships a fixture build of apple-usbd (DRIVER-RESTART.md:
init restarts it with a handoff), then the normal build, which makes the fixture end in its own way:
  crash:        it panics when asked to stop, leaving the controller running;
  drop-handoff: it turns the PHY off and holds the controller in reset, then exits with nothing handed on.
The next run starts cold. The case passes when the wired address answers SSH again within the limit and the kernel
released the USB DMA group, and fsd serves the same files as before the test (it takes the new window
after ESTALE and mounts again). The kernel log streams to OUT/kmsg.log for the whole test. The disk is never written."""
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
    return throughput.ssh(ticket, script, 60, throughput.WIFI, elf).returncode


def wired(ticket):
    try:
        return throughput.ssh(ticket, 'true', 15).returncode == 0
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


def disk(ticket):
    """Hashes of the files fsd serves under /disk (up to 8, read in full over Wi-Fi). Listings can come from fsd's
    cache; file data must be read. After a cold start the first read gets ESTALE and makes fsd take the new window and
    mount again, so the files are read twice and the second reading counts."""
    hashes = "/bin/busybox find /disk -type f | /bin/busybox sort | /bin/busybox head -8 | /bin/busybox xargs -r /bin/busybox sha256sum"
    try:
        throughput.ssh(ticket, hashes + ' >/dev/null 2>&1; true', 120, throughput.WIFI)
        time.sleep(3)
        result = throughput.ssh(ticket, hashes, 120, throughput.WIFI)
        return {'status': result.returncode, 'sha256': result.stdout.split('\n')[:-1], 'errors': result.stderr[-400:]}
    except subprocess.TimeoutExpired:
        return {'status': None, 'sha256': [], 'errors': 'timed out'}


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
    args.out.mkdir(parents=True)
    stream = subprocess.Popen([sys.executable, HERE / 'kmsg-follow.py', '--host', throughput.WIFI, '--key',
                               throughput.CREDENTIALS / 'test-client', args.out / 'kmsg.log'])
    record = {'cases': {}}
    try:
        time.sleep(3)
        if not wired(args.ticket):
            sys.exit('the wired address does not answer before the test')
        record['disk_before'] = disk(args.ticket)
        for case in args.cases:
            result = {'fixture_shipped': ship(args.ticket, builds[case])}
            # The fixture took over with a handoff; the wired link must come back as after any restart.
            result['fixture_up_seconds'] = back(args.ticket, args.limit)
            result['normal_shipped'] = ship(args.ticket, builds[None])
            result['cold_up_seconds'] = back(args.ticket, args.limit)
            # fsd retries on ESTALE or a new generation; give it the time a mount takes.
            time.sleep(10)
            result['disk'] = disk(args.ticket)
            record['cases'][case] = result
            print(case, json.dumps(result), flush=True)
    finally:
        time.sleep(3)
        stream.send_signal(signal.SIGTERM)
        stream.wait(10)
    log = (args.out / 'kmsg.log').read_text(errors='replace') if (args.out / 'kmsg.log').exists() else ''
    record['released'] = len(re.findall(r'dart: group of stream \d+ at 0x[0-9a-f]+ released', log))
    record['kept'] = len(re.findall(r'stays reserved until reboot', log))
    record['stranded'] = re.findall(r'apple-usbd: .*(?:still held|reboot to use this port).*', log)
    record['stale'] = len(re.findall(r'ESTALE until it asks for the new one', log))
    record['passed'] = all(r['fixture_up_seconds'] is not None and r['cold_up_seconds'] is not None
                           and r['disk']['status'] == 0 and r['disk']['sha256'] == record['disk_before']['sha256']
                           for r in record['cases'].values()) and bool(record['disk_before']['sha256']) and not record['kept'] and not record['stranded']
    (args.out / 'result.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps({k: record[k] for k in ('released', 'kept', 'stranded', 'stale', 'passed')}))
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
