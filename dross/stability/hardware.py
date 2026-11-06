#!/usr/bin/env python3
"""Supervise a leased, finite single-boot churn run on a switched test Mac."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import time
from run import check_memory, memory_samples, write_json

RECOVERY_SHORTCUTS = {
    'indite': ('Quadra Power Off', 'Quadra Power On'),
    # User confirmed the computer1* pair in task 1761, item 1792.
    'enlight': ('computer1poweroff', 'computer1poweron'),
}


def baseline_inputs(base):
    """Verify the complete native cohort and its retained userspace Unix image."""
    report = json.loads((base/'result.json').read_text())
    if report.get('status') != 'pass' or report.get('suite') not in {'qemu', 'full'}:
        raise ValueError('hardware boot requires a passing qemu or full baseline')
    steps = {step['name']: step for step in report['steps']}
    required = {f'native-{kind}-smp{cpus}' for kind in ['normal', 'audit-test', 'soak'] for cpus in [1, 4]}
    required.add('native-soak-log-reader-smp4')
    if any(steps.get(name, {}).get('status') != 'pass' for name in required):
        raise ValueError('baseline must pass native normal, audit and soak checks at SMP 1 and 4, including the active log reader')
    step = steps['native-soak-smp4']
    error = check_memory(step.get('memory', []))
    if error:
        raise ValueError('baseline fails current reclamation gate: '+error)
    artifact_root = base/'native-soak-smp4/artifacts'
    artifacts = {item['path']: item for item in step['artifacts']}
    for relative in ['target/qemu.log', 'target/esp/modules/unixd']:
        if relative not in artifacts:
            raise ValueError('baseline is missing '+relative)
    for relative, item in artifacts.items():
        path = artifact_root/relative
        if hashlib.sha256(path.read_bytes()).hexdigest() != item['sha256']:
            raise ValueError('artifact hash mismatch: '+str(path))
    if hashlib.sha256((base/'source.tar.gz').read_bytes()).hexdigest() != report['source_sha256']:
        raise ValueError('source archive hash mismatch')
    output = (artifact_root/'target/qemu.log').read_text(errors='replace')
    counts = re.findall(r'posixtest: (\d+) passed, 0 failed', output)
    if len(counts) != 1 or int(counts[0]) == 0 or 'dyntest: dyntest passed' not in output:
        raise ValueError('baseline must include complete POSIX and dynamic-linker checks')
    return report, int(counts[0])


def guest_failed(output):
    # Rust's POSIX unwind test deliberately prints "panicked at" and then passes.
    # Native runtime/kernel panics and explicit failed checks are fatal. Missing
    # successful exits and terminal markers are checked independently as well.
    return bool(re.search(r'\w+: panic:|panic on cpu \d+:|checks FAILED|selftest: FAIL|posixtest: FAIL', output))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--ticket', type=int, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    info = json.loads((out/'inputs.json').read_text())
    # This switch mapping has been verified against previous physical recovery.
    if info['machine'] not in RECOVERY_SHORTCUTS:
        parser.error('unattended power recovery supports only indite and enlight')
    duration = info['duration_ms'] / 1000
    if duration <= 0:
        parser.error('stage a timed image with --duration-ms')
    try:
        baseline, posix_checks = baseline_inputs(Path(info['baseline']))
    except (ValueError, OSError, KeyError) as error:
        parser.error(str(error))
    assert baseline['source_sha256'] == info['source_sha256']
    assert posix_checks == info['posix_checks']
    image = out/'image/BOOTX64.EFI'
    assert hashlib.sha256(image.read_bytes()).hexdigest() == info['efi_sha256']
    ticket = args.ticket
    with (out/'controller.lock').open('x') as lock:
        lock.write(str(os.getpid())+'\n')
    host = info['machine']+'.tdf.sh'
    remote = f'/tmp/oscar-stability-{ticket}.efi'
    folder = f'/boot/efi/EFI/oscar-stability-{ticket}'
    state = {'status': 'running', 'phase': 'preflight', 'pid': os.getpid(), 'machine': info['machine'],
             'ticket': ticket, 'duration_seconds': duration, 'started': time.time(), 'samples': 0,
             'coverage': ['process/thread churn', 'IPC/handle ownership', 'account/global memory reclamation',
                          'native/POSIX boot checks', 'real NIC netlog'], 'gpu_workload': False}
    stopped = False
    samples = []
    def interrupt(*_):
        nonlocal stopped
        stopped = True
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    def update(**values):
        old_phase, old_status = state['phase'], state['status']
        state.update(values, updated=time.time())
        write_json(out/'status.json', state)
        if state['phase'] != old_phase or state['status'] != old_status:
            with (out/'events.jsonl').open('a') as events:
                events.write(json.dumps(state)+'\n')
    def call(command, **kwargs):
        return subprocess.run(command, timeout=kwargs.pop('timeout', 30), **kwargs)
    def ssh(command, **kwargs):
        return call(['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=3', host, command], **kwargs)
    def leased(command, **kwargs):
        return ssh(f'gpuq run {ticket} -- '+command, **kwargs)
    def heartbeat(allow_yield=False):
        result = call(['gpuq', '--on', info['machine'], '--json', 'status', str(ticket)], capture_output=True, text=True, check=True)
        record = json.loads(result.stdout)
        with (out/'lease.jsonl').open('a') as log:
            log.write(json.dumps(record)+'\n')
        own = record['you']
        if own['state'] != 'running':
            raise RuntimeError('lease no longer running: '+str(own))
        if not allow_yield and (own.get('yield_requested') or any('YIELD REQUESTED' in n for n in own.get('notices', []))):
            raise InterruptedError('lease yield requested')
    def power_cycle():
        # No mounted writable disks or persistence workload is present in this image.
        # The one-shot EFI and GRUB selections have already been consumed.
        heartbeat(allow_yield=True)
        update(phase='power-recovery')
        for index, shortcut in enumerate(RECOVERY_SHORTCUTS[info['machine']]):
            for attempt in range(2):
                try:
                    call(['shortcuts', 'run', shortcut], timeout=30, check=True)
                    state.setdefault('recovery_commands', []).append({'shortcut': shortcut, 'completed': time.time()})
                    break
                except (subprocess.SubprocessError, OSError):
                    if attempt: raise
            if index == 0: time.sleep(4)
    def linux_return(old_id, seconds):
        deadline = time.monotonic()+seconds
        last_beat = time.monotonic()
        while time.monotonic() < deadline:
            if time.monotonic()-last_beat >= 30:
                heartbeat(allow_yield=True)
                last_beat = time.monotonic()
            result = ssh('hostname; cat /proc/sys/kernel/random/boot_id; uptime; sudo efibootmgr; sudo grub-editenv list', capture_output=True, text=True, timeout=10)
            if result.returncode == 0 and old_id not in result.stdout:
                (out/'linux-return.txt').write_text(result.stdout)
                return True
            time.sleep(3)
        return False
    update()
    controller_sources = []
    for source in [Path(__file__), Path(__file__).with_name('run.py'), Path(__file__).with_name('watch.py'), Path(__file__).with_name('netlog-probe.py')]:
        shutil.copy2(source, out/source.name)
        controller_sources.append({'path': source.name, 'sha256': hashlib.sha256((out/source.name).read_bytes()).hexdigest()})
    write_json(out/'controller-source.json', controller_sources)
    receiver = listener = log = None
    installed = booted = restored = False
    problem = None
    try:
        heartbeat()
        before = ssh('hostname; uptime; uname -r; cat /proc/sys/kernel/random/boot_id; sudo efibootmgr -v; sudo grub-editenv list; grep ^GRUB_DEFAULT /etc/default/grub; findmnt /boot/efi; ip -4 -br addr; cat /sys/class/dmi/id/product_name; nproc', capture_output=True, text=True, check=True).stdout
        (out/'linux-before.txt').write_text(before)
        assert before.splitlines()[0] == info['machine'] and 'MacPro6,1' in before
        assert info['target_ip']+'/24' in before
        assert not re.search(r'^BootNext:|^BootD020|^next_entry=.+', before, re.M)
        order = re.search(r'^BootOrder: (.+)$', before, re.M)[1]
        linux_entry = re.search(r'^GRUB_DEFAULT="(.+)"$', before, re.M)[1]
        old_id = re.search(r'^([0-9a-f]{8}(?:-[0-9a-f]+){4})$', before, re.M)[1]
        receiver_code = f'''import os,socket,time
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,4<<20)
s.bind(({info['receiver_ip']!r},{info['port']}));s.settimeout(1)
print('receiver pid='+str(os.getpid()),flush=True)
end=time.monotonic()+{duration+1800}
while time.monotonic()<end:
 try:data,peer=s.recvfrom(65536)
 except socket.timeout:continue
 if peer[0]!={info['target_ip']!r}:continue
 for line in data.decode(errors='replace').splitlines():print(f'{{time.time():.3f}} {{peer[0]}} {{line}}',flush=True)
'''
        (out/'receiver.py').write_text(receiver_code)
        log = (out/'netlog.txt').open('w')
        receiver_token = f'oscar-netlog-{ticket}'
        listener = subprocess.Popen(['ssh', 'solid.tdf.sh', f'nice -n 19 python3 -u - {receiver_token}'], stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT)
        listener.stdin.write(receiver_code.encode()); listener.stdin.close()
        for _ in range(50):
            text = (out/'netlog.txt').read_text()
            found = re.search(r'receiver pid=(\d+)', text)
            if found: receiver = int(found[1]); break
            if listener.poll() is not None: raise RuntimeError('receiver failed: '+text)
            time.sleep(.1)
        assert receiver
        probe = Path(__file__).with_name('netlog-probe.py').read_text()
        leased('sudo python3 - '+shlex.join([info['target_ip'], info['receiver_ip'], info['receiver_mac'], str(info['port'])]), input=probe, text=True, check=True)
        time.sleep(.5)
        assert 'Oscar-stability-netlog-probe' in (out/'netlog.txt').read_text()
        with image.open('rb') as source:
            leased(f'sh -c "umask 077; cat > {remote}"', stdin=source, check=True)
        install = f'''set -eu
test "$(sha256sum {remote} | cut -d' ' -f1)" = {info['efi_sha256']}
test ! -e {folder}
if efibootmgr | grep -Eq '^BootNext:|^BootD020'; then exit 1; fi
test "$(efibootmgr | sed -n 's/^BootOrder: //p')" = {order}
test -z "$(grub-editenv list | sed -n 's/^next_entry=//p')"
install -d -m 700 {folder}
install -m 600 {remote} {folder}/BOOTX64.EFI
efibootmgr --create-only --bootnum D020 --disk /dev/sda --part 1 --label 'Oscar stability {ticket}' --loader '\\EFI\\oscar-stability-{ticket}\\BOOTX64.EFI'
test "$(efibootmgr | sed -n 's/^BootOrder: //p')" = {order}
grub-reboot {shlex.quote(linux_entry)}
efibootmgr --bootnext D020
sync
efibootmgr -v
grub-editenv list
'''
        (out/'install-one-time.sh').write_text(install)
        installed = True  # Retain the lease on any partial installation error.
        leased('sudo sh -s', input=install, text=True, stdout=(out/'efi-staged.txt').open('w'), stderr=subprocess.STDOUT, check=True)
        heartbeat()
        update(phase='booting')
        booted = True
        with (out/'reboot.txt').open('w') as reboot_log:
            leased('sudo reboot', stdout=reboot_log, stderr=subprocess.STDOUT)
        began = time.monotonic()
        seen = set()
        required = [
            'ipc: owner-funded waiter allocation failures and wait-history footprints passed',
            'init: selftest exited with Ok(0)',
            'recovery: 32 quota, peer-close, timeout and mapping retries reclaim backing',
            'recovery: 8 failed launches preserve bootstrap and successful children reclaim account',
            'recovery: 4 exhausted IPC admission cycles preserve ownership and recover',
            'recovery: event subscribe preparation and rearm failures retry without publication',
            'recovery: all 4 partial ELF preparation failures reclaim account and retry',
            'recovery: all 4 partial thread failures reclaim account and scheduler count',
            'memory: stack table reclamation preserves neighbors and retries all 5 allocation failures',
            'recovery: all 4 page-table allocation failures roll back and retry',
            'race: controlled close/send schedules preserve attachment ownership',
            'race: controlled event-rearm schedules deliver exactly once',
            'race: controlled exit/wait schedules retain exit status',
            f'posixtest: {posix_checks} passed, 0 failed', 'dyntest: dyntest passed']
        recent = ''
        last_sample = last_beat = began
        last_snapshot = 0
        first_sample = None
        final = None
        with (out/'netlog.txt').open() as stream:
            while True:
                if stopped or (out/'STOP').exists(): raise InterruptedError('operator stop requested')
                if listener.poll() is not None: raise RuntimeError('netlog receiver exited')
                now = time.monotonic()
                if now-last_beat >= 30:
                    heartbeat(); last_beat = now
                recent += stream.read()
                lines = recent.splitlines(keepends=True)
                recent = ''
                if lines and not lines[-1].endswith('\n'): recent = lines.pop()
                chunk = ''.join(lines)
                seen.update(marker for marker in required if marker in chunk)
                if guest_failed(chunk):
                    raise RuntimeError('guest failure; first failure retained in netlog.txt')
                new_samples = memory_samples(chunk)
                if new_samples:
                    samples.extend(new_samples); last_sample = now
                    if first_sample is None: first_sample = time.time()
                    error = check_memory(samples, epochs=None) if len(samples) > 1 else None
                    if error: raise RuntimeError(error)
                    with (out/'memory.jsonl').open('a') as measurements:
                        for sample in new_samples: measurements.write(json.dumps(sample)+'\n')
                    if now-last_snapshot >= 600:
                        write_json(out/'memory.json', samples)
                        last_snapshot = now
                    update(phase='soaking', samples=len(samples), last_epoch=samples[-1]['epoch'],
                           soak_started=first_sample, expected_finish=first_sample+duration,
                           expected_finish_utc=datetime.fromtimestamp(first_sample+duration, timezone.utc).isoformat(),
                           startup_checks=sorted(seen), missing_startup_checks=sorted(set(required)-seen))
                match = re.search(r'timed churn passed epochs=(\d+) measured_workers=(\d+) elapsed_ms=(\d+) requested_ms=(\d+)', chunk)
                if match:
                    final = tuple(map(int, match.groups()))
                    break
                if now-began > 180 and not samples: raise TimeoutError('guest did not reach baseline in 180 seconds')
                if samples and now-last_sample > 90: raise TimeoutError('no settled memory sample in 90 seconds')
                if now-began > duration+600: raise TimeoutError('guest completion deadline')
                time.sleep(2)
        assert final[0] == samples[-1]['epoch'] and final[1] == final[0]*32
        assert final[2] >= info['duration_ms'] and final[3] == info['duration_ms']
        assert time.monotonic()-began >= duration*.99, 'guest duration disagrees with host clock'
        assert not (set(required)-seen), 'missing startup evidence: '+str(set(required)-seen)
        assert check_memory(samples, epochs=None) is None
        update(phase='awaiting-linux', final=dict(zip(['epochs','workers','elapsed_ms','requested_ms'], final)))
        assert linux_return(old_id, 240), 'Linux did not return after completion'
        # Only a successful init exit certifies the full boot, including checks
        # before timed churn. This evidence arrives before the firmware reboot.
        text = (out/'netlog.txt').read_text()
        assert 'init: all checks passed' in text and 'system: exit requested by init with code 0' in text
    except BaseException as error:
        problem = error
        update(status='interrupted' if isinstance(error, InterruptedError) else 'fail', error=repr(error))
    finally:
        if samples: write_json(out/'memory.json', samples)
        if booted:
            try:
                if not (out/'linux-return.txt').exists():
                    # First preserve the exact last operation and counters. No
                    # guest stack capture is available on bare metal yet.
                    shutil.copy2(out/'netlog.txt', out/'failure-netlog.txt')
                    # A failed guest may already be booting Linux. Give it the
                    # same return deadline before resorting to physical power.
                    if not linux_return(old_id, 240):
                        power_cycle()
                        if not linux_return(old_id, 240): raise RuntimeError('power recovery did not restore Linux')
                cleanup = f'''set -eu
test "$(sha256sum {folder}/BOOTX64.EFI | cut -d' ' -f1)" = {info['efi_sha256']}
test -z "$(efibootmgr | sed -n 's/^BootNext: //p')"
efibootmgr --bootnum D020 --delete-bootnum
rm {folder}/BOOTX64.EFI
rmdir {folder}
rm -f {remote}
test "$(efibootmgr | sed -n 's/^BootOrder: //p')" = {order}
test -z "$(grub-editenv list | sed -n 's/^next_entry=//p')"
test ! -e {folder}
efibootmgr
grub-editenv list
'''
                (out/'cleanup.sh').write_text(cleanup)
                leased('sudo sh -s', input=cleanup, text=True, stdout=(out/'linux-restored.txt').open('w'), stderr=subprocess.STDOUT, check=True)
                restored = True
            except BaseException as error:
                problem = problem or error
                update(status='fail', recovery_error=repr(error))
        try:
            if receiver:
                cleanup_receiver = f'''import os,signal,pathlib
p=pathlib.Path('/proc/{receiver}/cmdline')
if p.exists():
 assert {receiver_token.encode()!r} in p.read_bytes().split(b'\\0')
 os.kill({receiver},signal.SIGTERM)
'''
                call(['ssh', 'solid.tdf.sh', 'python3 -'], input=cleanup_receiver, text=True, check=True)
            if listener:
                try: listener.wait(timeout=10)
                except subprocess.TimeoutExpired: listener.terminate(); listener.wait(timeout=5)
        except (OSError, subprocess.SubprocessError) as error:
            problem = problem or error
            update(status='fail', receiver_cleanup_error=repr(error))
        if log: log.close()
        if restored or not installed:
            action = 'yield' if isinstance(problem, InterruptedError) and 'yield requested' in str(problem) else 'release'
            command = ['gpuq', '--on', info['machine'], action, str(ticket)]
            if action == 'release': command += ['-r', 'Oscar timed churn '+('PASS; Linux restored' if problem is None else 'failed/interrupted: '+str(problem))]
            call(command, check=True)
            update(lease=action+'d', restoration='verified' if restored else 'not installed')
        else:
            update(lease='retained; manual restoration required')
    update(status='pass' if problem is None else state['status'], phase='finished', finished=time.time())
    write_json(out/'acceptance.json', state)
    return 0 if problem is None else 1


if __name__ == '__main__':
    raise SystemExit(main())
