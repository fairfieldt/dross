#!/usr/bin/env python3
"""vaio/line9-qemu.conf's run, beside QEMU on the KVM host: i586/run-remote.sh runs this with RUNNER in run-qemu.sh's
place, and this runs run-qemu.sh with the devices added: two OHCI controllers where the VAIO has its two, a keyboard on
the first, a hub on the second with a mouse and a 32 MiB stick behind it, and QMP.

  RUNNER='vaio/line9-qemu.py' i586/run-remote.sh HOST DIR line9-qemu LOG
  (there: python3 -I line9-qemu.py ./run-qemu.sh KERNEL BUNDLE LOG)

Once acpid's firmware is ready and usbd-check has timed its reads, it presses the power button three times, two
seconds apart: each is an SCI on line 9, which acpid should find on its interrupt, not on its once-a-second look. Then
it waits for the run's end and judges the log, printing `ok`/`FAIL` lines and the numbers:

- the line set-up: 9 level-triggered, both controllers and the SCI on it;
- the vitals line: line 9's interrupts per second, and no line shut with an answer owed (`unanswered by`);
- usbd-check's one-block reads from the stick behind 00:14.0: the median under 20 ms (usbd's timer is 100 ms);
- acpid: three power buttons, none of them found without an interrupt.
Exit status 0 only if all held.
"""
import json, os, re, socket, subprocess, sys, time

IMAGE = 'line9-stick.img'
IMAGE_BYTES = 32 << 20
DEVICES = ['-nic', 'none',
           '-blockdev', f'driver=file,node-name=stickfile,filename={IMAGE}',
           '-blockdev', 'driver=raw,node-name=stick,file=stickfile',
           '-device', 'pci-ohci,id=ohci0,addr=0x0f', '-device', 'pci-ohci,id=ohci1,addr=0x14',
           '-device', 'usb-kbd,bus=ohci0.0,port=1',
           '-device', 'usb-hub,bus=ohci1.0,port=1',
           '-device', 'usb-mouse,bus=ohci1.0,port=1.1',
           '-device', 'usb-storage,bus=ohci1.0,port=1.2,drive=stick']
PRESSES = 3
MEDIAN_LIMIT_US = 20_000

failures = []


def check(what, ok):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        failures.append(what)
    return ok


def text(path):
    try:
        with open(path, errors='replace') as f:
            return f.read()
    except OSError:
        return ''


def wait(path, process, regex, timeout, count=1):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if len(re.findall(regex, text(path), re.M)) >= count:
            return check(f'log: {regex}' + (f' x{count}' if count > 1 else ''), True)
        if process.poll() is not None:
            break
        time.sleep(0.1)
    return check(f'log: {regex}' + (f' x{count}' if count > 1 else '') + ' (not seen)', False)


def qmp(path, command):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(path)
        f = s.makefile('rw')
        json.loads(f.readline())
        for message in [{'execute': 'qmp_capabilities'}, {'execute': command}]:
            f.write(json.dumps(message) + '\n')
            f.flush()
            while True:
                reply = json.loads(f.readline())
                if 'return' in reply or 'error' in reply:
                    break
        return reply


def main():
    command = sys.argv[1:]
    if len(command) < 4:
        sys.exit('usage: line9-qemu.py ./run-qemu.sh KERNEL BUNDLE LOG [QEMU arguments]')
    log = command[3]
    with open(IMAGE, 'wb') as f:
        f.truncate(IMAGE_BYTES)
    qmp_path = 'line9-qmp.sock'
    if os.path.exists(qmp_path):
        os.unlink(qmp_path)
    process = subprocess.Popen(command + DEVICES + ['-qmp', f'unix:{qmp_path},server=on,wait=off'])
    try:
        wait(log, process, r'acpid: acpid: firmware ready', 60)
        wait(log, process, r'usbd-check: latency: ', 120)
        for press in range(PRESSES):
            time.sleep(2)
            reply = qmp(qmp_path, 'system_powerdown')
            check(f'QMP system_powerdown {press + 1}', 'return' in reply)
        wait(log, process, r'acpid: acpid: power button', 30, count=PRESSES)
    except Exception as e:  # the log decides; a QMP that went away is reported with the rest
        check(f'the presses ran ({type(e).__name__}: {e})', False)
    status = process.wait()
    if os.path.exists(qmp_path):
        os.unlink(qmp_path)
    check(f'run-qemu.sh exited {status}', status == 0)
    t = text(log)
    check('line 9 made level-triggered for the SCI', re.search(r'irq: line 9, ACPI.s event interrupt, made level', t) is not None)
    for function in ['00:0f.0', '00:14.0']:
        check(f'pcid: {function} interrupts on line 9', f'pcid: pcid: {function} interrupts on line 9' in t)
    check('acpid: SCI on line 9, level-triggered', 'SCI on line 9, level-triggered' in t)
    vitals = re.findall(r'vitals: up (\d+) s;.*', t)
    lines = re.findall(r'(vitals: up \d+ s;.*)', t)
    for line in lines:
        print(f'  {line}')
    rates = [float(m) for m in re.findall(r'vitals: .*interrupts/s:.*?, line 9 ([0-9.]+)', t)]
    check(f'the vitals line came ({len(vitals)})', len(vitals) > 0)
    check(f'line 9 counted interrupts on the vitals line ({rates})', bool(rates) and rates[0] >= 0.5)
    shut = re.findall(r'(line \d+ shut [0-9.]+ s, unanswered by [^;]*)', t)
    for s in shut:
        print(f'  {s}')
    check('no line shut with an answer owed', not shut)
    latency = re.search(r'usbd-check: latency: (\d+) one-block reads: min (\d+) us, median (\d+) us, 90th percentile '
                        r'(\d+) us, max (\d+) us', t)
    if latency:
        print(f'  {latency.group(0)}')
    check(f'the median read under {MEDIAN_LIMIT_US} us', latency is not None and int(latency.group(3)) < MEDIAN_LIMIT_US)
    unannounced = re.findall(r'acpid: an ACPI event found without an interrupt \((\d+) so far\)', t)
    check(f'acpid found no event without an interrupt ({unannounced[-1] if unannounced else 0} so far)', not unannounced)
    check(f'acpid: {PRESSES} power buttons', t.count('acpid: acpid: power button') >= PRESSES)
    for line in re.findall(r'(irq: line 9 .*)', t):
        print(f'  {line}')
    print(f"line9-qemu: {'PASS' if not failures else 'FAIL'}" + ''.join(f'\n  failed: {f}' for f in failures), flush=True)
    sys.exit(1 if failures else 0)


main()
