#!/usr/bin/env python3
"""The first sessions of hallow's system disk (the system-disk feature: dross-data at /system), under a hallow lease.

Boot 1 (run.py --open-session, the image INPUTS built with --read-only-disk):
  format     the kernel log names the partition apple-ans serves to the system fsd and, before any write, what fsd
             found there (fsd's `format:` lines); /system is mounted, with the private wifi store
  staging    an image staged in /system/.dross-boot/update with a pending line naming another hash: boot-update, on
             `initctl restart boot-update`, copies it to DROSSBOOT's next.bin, finds the hash wrong and installs nothing
             (its result says so); the slots it reports are the same before and after
  refusal    `initctl restart apple-ans` with /system mounted writable: the new run serves nothing (ESTALE), the system
             fsd fails, and a write to /system is refused
  then one `reboot` (an SMC restart if that hangs) and the gate is claimed.
Boot 2, the same image: the system fsd mounts dross-data again (no format), and the refused write is not there.
With --data-uuid (an image built with --format-data-disk): boot 1 also checks the USB data disk was formatted afresh
with that UUID over the filesystem %replace named (fsd's `format:` and `partition` lines) and is mounted writable, and
boot 2 that it mounts again with nothing formatted. Otherwise the data disk is only mounted read-only. The internal
SSD is written only in dross-data and DROSSBOOT.
Usage: system-disk-test.py --ticket T --tools TOOLS --inputs DIR --out results/...
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from hallow_gate import PRIMARY, KEY, claim_when_up, ensure_proxy, restart_dross

ROOT = HERE.parents[1]
args_data_uuid = None
ADDRESSES = ('192.168.0.206', '192.168.0.27', '100.127.3.7')
DATA_GUID = '25F00017-230B-4A7B-8726-AF814DDFAA01'


def ssh(command, timeout=30, stdin=None):
    last = None
    for address in ADDRESSES:
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=3',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + address, command]
        try:
            last = subprocess.run(argv, capture_output=True, timeout=timeout, input=stdin)
        except subprocess.TimeoutExpired:
            continue
        if last.returncode != 255:
            return last
    return last


def text(result):
    return '' if result is None else (result.stdout + result.stderr).decode(errors='replace')


def kmsg():
    return text(ssh('/usr/bin/kmsg /tmp/system-disk-k.log >/dev/null 2>&1; cat /tmp/system-disk-k.log', timeout=60))


def boot(args, out, name):
    """run.py's open session; then waits for SSH. Returns seconds to SSH, or None."""
    with (out / f'{name}-run.log').open('w') as log:
        status = subprocess.run([args.tools / 'venv/bin/python', '-u', HERE / 'run.py', args.inputs / 'kernel.Image',
                                 '--initrd', args.inputs / 'desktop.bundle', '--tools', args.tools, '--ticket',
                                 str(args.ticket), '--open-session', '--no-camera', '--port', PRIMARY,
                                 '--out', out / f'{name}-run'], stdout=log, stderr=subprocess.STDOUT, timeout=600).returncode
    if status != 0:
        raise RuntimeError(f'{name}: run.py failed ({status}); see {out}/{name}-run.log')
    started = time.monotonic()
    while time.monotonic() < started + 180:
        result = ssh('cat /proc/uptime', timeout=10)
        if result is not None and result.returncode == 0:
            return round(time.monotonic() - started, 1)
        time.sleep(3)
    return None


def end(out, name, record):
    record[f'{name}_restart'] = restart_dross()
    # A session end over a stalled link took more than 4 min in #264: give it the silence reset's 600 s and the
    # watchdog's 60 s before giving up on the gate.
    record[f'{name}_claimed'] = claim_when_up(args_tools_proxyclient, time.monotonic() + 720)


def wait_result(path, seconds=90):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        result = ssh(f'cat {path} 2>/dev/null', timeout=15)
        if result is not None and result.returncode == 0 and result.stdout.strip():
            return result.stdout.decode(errors='replace').strip()
        time.sleep(3)
    return None


def status_line(log):
    lines = [line for line in log.splitlines() if 'boot-update: ok Status' in line or 'boot-update: failed' in line]
    return lines[-1] if lines else None


def settled(record, name, seconds=240):
    """The kernel log once both disks' fsds have said what they did, read every 15 s (the wired link is easily
    overloaded): the data disk's format or mount line, if this image formats it, and init's wait for /system. In #264
    the data disk took 31 s to format and checks made before that saw nothing."""
    until = time.monotonic() + seconds
    while True:
        log = kmsg()
        data = not args_data_uuid or any(word in log for word in ("new ext4 filesystem 'DROSSDATA'", 'nothing to format',
                                                                   'not formatting', 'filesystem UUID mismatch'))
        system = 'wait sysready' in log
        if (data and system) or time.monotonic() > until:
            record[f'{name}_settled'] = data and system
            return log
        time.sleep(15)


def first_boot(out, record):
    log = settled(record, 'boot1')
    (out / 'boot1-kmsg-start.txt').write_text(log)
    record['ans_lines'] = [line for line in log.splitlines() if 'ans: ' in line and 'serves partition' in line]
    record['format_lines'] = [line for line in log.splitlines() if 'format:' in line]
    record['data_partition_named'] = any(DATA_GUID in line and 'writable' in line for line in record['ans_lines'])
    listing = text(ssh('mount | grep -i system; ls -la /system; df -k /system', timeout=20))
    (out / 'boot1-system.txt').write_text(listing)
    # The private stores (wifi, bluetooth, settings) are hidden from Linux programs: the mount table says it instead.
    record['system_mounted'] = ssh('mount | grep -q " /system "', timeout=15).returncode == 0
    record['status_before'] = status_line(log)
    if args_data_uuid:
        record['data_lines'] = [line for line in log.splitlines()
                                if 'fsd: partition' in line or 'fsd: format: %replace' in line or "'DROSSDATA'" in line
                                or 'not the filesystem %replace names' in line or 'filesystem UUID mismatch' in line]
        record['data_formatted'] = any("new ext4 filesystem 'DROSSDATA' " + args_data_uuid.replace('-', '') in line
                                       for line in record['data_lines'])
        record['data_disk_writable'] = ssh('touch /disk/home/.format-check && rm /disk/home/.format-check', timeout=20).returncode == 0

    # Staging: a pending image whose hash is wrong. boot-update copies it to next.bin and refuses it.
    image = os.urandom(1 << 20)
    wrong = hashlib.sha256(b'not the staged image').hexdigest()
    update = '/system/.dross-boot/update'
    ssh(f'mkdir -p {update} && rm -f {update}/result {update}/pending {update}/boot.bin', timeout=20)
    put = ssh(f'cat > {update}/boot.bin && sync', timeout=120, stdin=image)
    there = text(ssh(f'sha256sum {update}/boot.bin', timeout=60)).split()
    record['staged_sha_matches'] = bool(there) and there[0] == hashlib.sha256(image).hexdigest() and put.returncode == 0
    ssh(f'echo {wrong} > {update}/pending && sync && initctl restart boot-update', timeout=60)
    record['staging_result'] = wait_result(f'{update}/result')
    record['staging_refused'] = bool(record['staging_result']) and record['staging_result'].startswith('failed ')
    record['staging_cleared'] = ssh(f'test ! -e {update}/pending && test ! -e {update}/boot.bin', timeout=15).returncode == 0
    log = kmsg()
    record['status_after_staging'] = status_line(log)

    # Refusal: apple-ans restarted while /system is mounted writable.
    before = len(log.splitlines())
    restarted = ssh('initctl restart apple-ans', timeout=60)
    record['ans_restart'] = text(restarted).strip()
    time.sleep(8)
    write = ssh('echo after > /system/after-restart && sync', timeout=30)
    record['write_after_restart_refused'] = write is not None and write.returncode != 0
    log = kmsg()
    (out / 'boot1-kmsg-end.txt').write_text(log)
    after = log.splitlines()[before:]
    record['after_restart'] = [line for line in after if any(word in line for word in ('ans', 'fsd', 'boot-update', 'ESTALE'))][:40]
    record['ans_refused'] = any('serves nothing' in line for line in after)


def second_boot(out, record):
    log = settled(record, 'boot2')
    (out / 'boot2-kmsg.txt').write_text(log)
    record['boot2_format_lines'] = [line for line in log.splitlines() if 'format:' in line]
    record['boot2_system_mounted'] = ssh('mount | grep -q " /system "', timeout=15).returncode == 0
    record['boot2_refused_write_absent'] = ssh('test ! -e /system/after-restart', timeout=15).returncode == 0
    record['boot2_status'] = status_line(log)
    if args_data_uuid:
        record['boot2_data_lines'] = [line for line in log.splitlines() if 'fsd: format:' in line or 'fsd: partition' in line]
        record['boot2_data_unformatted'] = any('nothing to format' in line for line in record['boot2_data_lines'])
        record['boot2_data_mounted'] = ssh('test -d /disk/home', timeout=15).returncode == 0
    (out / 'boot2-system.txt').write_text(text(ssh('ls -la /system /system/.dross-boot/update; df -k /system', timeout=20)))


def main():
    global args_tools_proxyclient, args_data_uuid
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--ticket', type=int, required=True)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--inputs', type=Path, required=True, help='kernel.Image and desktop.bundle')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--data-uuid', help='the UUID the image formats the USB data disk with (--format-data-disk)')
    args = p.parse_args()
    # An image built with --format-data-disk says so in its record: then its data disk's checks run too.
    image = json.loads((args.inputs / 'manifest.json').read_text()) if (args.inputs / 'manifest.json').exists() else {}
    args.data_uuid = args.data_uuid or (image.get('usb_filesystem_uuid') if image.get('usb_format_replacing') else None)
    args_data_uuid = args.data_uuid
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    args.out.mkdir(parents=True)
    args_tools_proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(args_tools_proxyclient))
    record = {'inputs': {name: hashlib.sha256((args.inputs / name).read_bytes()).hexdigest()
                         for name in ('kernel.Image', 'desktop.bundle')},
              'image_source': image.get('source_sha') or image.get('application_source'), 'data_uuid': args.data_uuid,
              'data_replacing': image.get('usb_format_replacing')}
    try:
        record['proxy'] = ensure_proxy(args_tools_proxyclient)
        record['boot1_ssh_seconds'] = boot(args, args.out, 'boot1')
        if record['boot1_ssh_seconds'] is None:
            raise RuntimeError('boot 1 never answered SSH')
        first_boot(args.out, record)
        end(args.out, 'boot1', record)
        record['boot2_ssh_seconds'] = boot(args, args.out, 'boot2')
        if record['boot2_ssh_seconds'] is None:
            raise RuntimeError('boot 2 never answered SSH')
        second_boot(args.out, record)
        end(args.out, 'boot2', record)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    checks = ('data_partition_named', 'system_mounted', 'staged_sha_matches', 'staging_refused', 'staging_cleared',
              'ans_refused', 'write_after_restart_refused', 'boot2_system_mounted', 'boot2_refused_write_absent')
    if args.data_uuid:
        checks += ('data_formatted', 'data_disk_writable', 'boot2_data_unformatted', 'boot2_data_mounted')
    record['passed'] = 'stopped' not in record and all(record.get(name) for name in checks)
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps({k: v for k, v in record.items() if k not in ('after_restart', 'ans_lines')}, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
