#!/usr/bin/env python3
"""usbd's OHCI engine in QEMU (pci-ohci), driven through QMP from beside QEMU: i586/run-remote.sh runs this with
RUNNER, on the KVM host, in place of run-qemu.sh, which it then runs itself with the scenario's devices added.

  RUNNER='user/usbd/tests/ohci-qemu.py SCENARIO' i586/run-remote.sh HOST DIR BUNDLE LOG
  (there: python3 -I ohci-qemu.py SCENARIO ./run-qemu.sh KERNEL BUNDLE LOG [extra QEMU arguments])

Each scenario boots one bundle (user/usbd/tests/ohci-SCENARIO.conf; README beside it), types and points through
QMP when usbd says `input ready`, plugs and pulls devices, and checks the guest's log lines; the guest's own checks
(usbd-check) end the run. Exit status 0 only if the run passed, every expected line came, and the disk image on this
host holds what the guest wrote. What it checks is printed as `ok`/`FAIL` lines.

Scenarios: devices (keyboard, mouse and stick on root ports), hub (the same behind a hub, and a keyboard behind two),
hotplug (a keyboard on a root port and the stick behind a hub pulled and plugged again, the stick during reads),
restart (init restarts usbd twice with everything attached behind a hub), shared (an edu device raising interrupts on
the controller's line all the while), two (two controllers on one line, each with its own usbd). All but devices put a
hub between a root port and the stick or an input device.
"""
import json, os, re, socket, subprocess, sys, time

OHCI = ['-device', 'pci-ohci,id=ohci,addr=4']
IMAGE = 'ohci-stick.img'
IMAGE_BYTES = 32 << 20
STICK = ['-blockdev', f'driver=file,node-name=stickfile,filename={IMAGE}',
         '-blockdev', 'driver=raw,node-name=stick,file=stickfile']
# usbd-check's host pattern and round-trip shapes (src/bin/usbd-check.rs).
HOST_LBA, HOST_BLOCKS, HOST_SEED = 4096, 64, 0xa5
# The last is the whole window: src/ohci/storage.rs WINDOW (128 KiB) in blocks.
SHAPES = [1, 8, 24, 240, 241, 256]
# The unplug step's round trip after the stick came back, and the last restart's (two runs before it).
UNPLUG = (36864, 8, 0x3c)
RESTART = (40960, 64, 0x42 + 2)
BLOCK = 512


def pattern(length, seed):
    return bytes(((at ^ (at >> 8) ^ (at >> 16)) & 0xff) ^ seed for at in range(length))


def stick(port, bus='ohci.0'):
    return f'usb-storage,bus={bus},port={port},drive=stick,id=stick'


# The VAIO's network adapter sits behind a hub on an OHCI port, so every scenario but `devices` (which checks devices
# straight on root ports) has a hub between a root port and the stick or an input device.
HUB1 = ['-device', 'usb-hub,bus=ohci.0,port=1,id=hub1']
DEVICES = {
    'devices': OHCI + STICK + ['-device', 'usb-kbd,bus=ohci.0,port=1,id=kbd', '-device', 'usb-mouse,bus=ohci.0,port=2,id=mouse',
                               '-device', stick(3)],
    'hub': OHCI + STICK + HUB1 + ['-device', 'usb-kbd,bus=ohci.0,port=1.1,id=kbd',
                                  '-device', 'usb-mouse,bus=ohci.0,port=1.2,id=mouse', '-device', stick('1.3'),
                                  '-device', 'usb-hub,bus=ohci.0,port=2,id=hub2', '-device', 'usb-hub,bus=ohci.0,port=2.1,id=hub3',
                                  '-device', 'usb-kbd,bus=ohci.0,port=2.1.1,id=kbd2'],
    # The keyboard comes and goes on a root port, the stick on a hub's.
    'hotplug': OHCI + STICK + ['-device', 'usb-kbd,bus=ohci.0,port=1,id=kbd', '-device', 'usb-hub,bus=ohci.0,port=2,id=hub2',
                               '-device', 'usb-mouse,bus=ohci.0,port=2.1,id=mouse', '-device', stick('2.2')],
    'restart': OHCI + STICK + HUB1 + ['-device', 'usb-kbd,bus=ohci.0,port=1.1,id=kbd',
                                      '-device', 'usb-mouse,bus=ohci.0,port=1.2,id=mouse', '-device', stick('1.3')],
    'shared': OHCI + STICK + HUB1 + ['-device', 'edu,addr=8', '-device', 'usb-kbd,bus=ohci.0,port=1.1,id=kbd',
                                     '-device', 'usb-mouse,bus=ohci.0,port=1.2,id=mouse', '-device', stick('1.3')],
    'two': OHCI + STICK + HUB1 + ['-device', 'pci-ohci,id=ohci2,addr=8', '-device', 'usb-kbd,bus=ohci.0,port=1.1,id=kbd',
                                  '-device', stick('1.2'), '-device', 'usb-mouse,bus=ohci2.0,port=1,id=mouse',
                                  '-device', 'usb-kbd,bus=ohci2.0,port=2,id=kbd2'],
}

failures = []


def check(what, ok):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        failures.append(what)
    return ok


class Log:
    def __init__(self, path, process):
        self.path, self.process = path, process

    def text(self):
        try:
            with open(self.path, errors='replace') as f:
                return f.read()
        except OSError:
            return ''

    def count(self, regex):
        return len(re.findall(regex, self.text(), re.M))

    def wait(self, regex, count=1, timeout=120, what=None):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if self.count(regex) >= count:
                return check(what or f'log: {regex!r} x{count}', True)
            if self.process.poll() is not None:
                break
            time.sleep(0.1)
        return check(what or f'log: {regex!r} x{count} (saw {self.count(regex)})', False)


class Qmp:
    def __init__(self, path, process):
        end = time.monotonic() + 30
        while True:
            try:
                self.s = socket.socket(socket.AF_UNIX)
                self.s.connect(path)
                break
            except OSError:
                if time.monotonic() > end or process.poll() is not None:
                    raise
                time.sleep(0.1)
        self.f = self.s.makefile('rw')
        json.loads(self.f.readline())
        self.call('qmp_capabilities')

    def call(self, command, **arguments):
        if self.f is None:
            return None
        try:
            self.f.write(json.dumps({'execute': command, 'arguments': arguments}) + '\n')
            self.f.flush()
            while True:
                line = self.f.readline()
                if not line:
                    raise ConnectionResetError('QMP closed')
                reply = json.loads(line)
                if 'return' in reply:
                    return reply['return']
                if 'error' in reply:
                    check(f'QMP {command} {arguments}: {reply["error"]}', False)
                    return None
        except (BrokenPipeError, ConnectionResetError) as e:
            # The guest ends its run, and QEMU, as soon as it has seen what it waits for, which can come before the
            # last command (a button's release, say). What the log shows decides, as for every other check.
            print(f'QMP {command}: QEMU has gone ({e})', flush=True)
            try:
                self.f.close()
            except OSError:
                pass
            self.f = None
            return None

    def key(self, name):
        self.call('send-key', keys=[{'type': 'qcode', 'data': name}], **{'hold-time': 50})
        time.sleep(0.3)

    def point(self):
        self.call('input-send-event', events=[{'type': 'rel', 'data': {'axis': 'x', 'value': 20}},
                                              {'type': 'rel', 'data': {'axis': 'y', 'value': 10}}])
        time.sleep(0.3)
        for down in (True, False):
            self.call('input-send-event', events=[{'type': 'btn', 'data': {'down': down, 'button': 'left'}}])
            time.sleep(0.2)

    def add(self, driver, **properties):
        self.call('device_add', driver=driver, **properties)

    def remove(self, id):
        self.call('device_del', id=id)


def settle():
    """A keyboard's first 50 ms of reports are drained (Linux usbhid_open); QEMU's key could land in them."""
    time.sleep(1)


def enumerated(log, place, what, timeout=60):
    return log.wait(rf'usbd: ohci 00:0[48]\.0 port {re.escape(place)}: {what}', timeout=timeout)


def devices(log, q):
    log.wait(r'usbd: input ready')
    enumerated(log, '1', r'address \d+, 0627:0001, full speed, 1 supported HID interface')
    enumerated(log, '1', 'keyboard ready')
    enumerated(log, '2', 'mouse ready')
    enumerated(log, '3', r'address \d+, .*mass storage')
    log.wait(r'usbd: disk: \d+ blocks of 512 bytes')
    q.key('a'); q.key('b'); q.point()


def hub(log, q):
    log.wait(r'usbd: input ready')
    enumerated(log, '1', r'address \d+, .*hub$')
    log.wait(r'port (1|2|2\.1): hub with 8 ports ready', count=3)
    enumerated(log, '1.1', 'keyboard ready')
    enumerated(log, '1.2', 'mouse ready')
    enumerated(log, '1.3', r'address \d+, .*mass storage')
    enumerated(log, '2.1.1', 'keyboard ready')
    settle()
    # The keyboard made last takes QEMU's keys: the one behind two hubs. Then it leaves, and the other has them.
    q.key('c')
    log.wait(r'usbd-check: seat 1: run \d+: key c', what='the keyboard behind two hubs typed c')
    q.remove('kbd2')
    enumerated(log, '2.1.1', r'address \d+ removed')
    q.key('a'); q.key('b'); q.point()


def hotplug(log, q):
    log.wait(r'usbd: input ready')
    enumerated(log, '1', 'keyboard ready')
    enumerated(log, '2.1', 'mouse ready')
    enumerated(log, '2.2', r'address \d+, .*mass storage')
    q.remove('kbd')
    enumerated(log, '1', r'address \d+ removed')
    q.add('usb-kbd', bus='ohci.0', port='1', id='kbd')
    log.wait(r'usbd: ohci 00:04\.0 port 1: keyboard ready', count=2, what='the keyboard came back')
    settle()
    q.key('d')
    log.wait(r'usbd-check: unplug: reading', timeout=60)
    time.sleep(1.5)
    q.remove('stick')
    log.wait(r'usbd-check: unplug: a request failed with -?\d+ after \d+ ms', timeout=60)
    log.wait(r'usbd: (disk: removed during a transfer|.*left during a transfer)', what='the stick left with a transfer in flight')
    enumerated(log, '2.2', r'address \d+ removed')
    log.wait(r'usbd: disk: removed; its window is kept for its client')
    q.add('usb-storage', bus='ohci.0', port='2.2', drive='stick', id='stick')
    log.wait(r'usbd-check: unplug: the disk is back', timeout=60)
    q.key('a'); q.key('b'); q.point()


def restart(log, q):
    for run in range(1, 4):
        log.wait(r'usbd: input ready', count=run, timeout=180, what=f'run {run}: input ready')
        log.wait(r'usbd: ohci 00:04\.0 port 1\.1: keyboard ready', count=run, what=f'run {run}: the keyboard is ready')
        settle()
        q.key('a')
        if run == 1:
            q.key('b'); q.point()
    log.wait(r'usbd: ohci 00:04\.0: stopped, reset true, bus mastering off true, memory given back true', count=2,
             timeout=60, what='both runs stopped the controller and gave its memory back')
    log.wait(r'usbd: USB: stopping \(run 2\)', timeout=60)
    log.wait(r'usbd: disk: flushed for the stop: 0', count=2)


def shared(log, q):
    log.wait(r'usbd: input ready')
    lines = re.findall(r'pcid: 00:0([48])\.0 interrupts on line (\d+)', log.text())
    print(f'lines: {lines}')
    check('the controller and the edu device share one interrupt line',
          len({n for _, n in lines}) == 1 and {d for d, _ in lines} == {'4', '8'})
    settle()
    q.key('a'); q.key('b'); q.point()
    log.wait(r'usbd-check: edu: (\d+) of \1 interrupts arrived', timeout=120)


def two(log, q):
    log.wait(r'usbd: input ready', count=2)
    log.wait(r'usbd: ohci 00:04\.0 port 1\.1: keyboard ready')
    log.wait(r'usbd: ohci 00:08\.0 port 2: keyboard ready')
    log.wait(r'usbd: ohci 00:08\.0 port 1: mouse ready')
    settle()
    lines = re.findall(r'pcid: 00:0([48])\.0 interrupts on line (\d+)', log.text())
    print(f'lines: {lines}')
    check('the two controllers share one interrupt line', len({n for _, n in lines}) == 1 and len(lines) == 2)
    q.key('c')
    log.wait(r'usbd-check: seat 2: run \d+: key c', what="the second controller's keyboard typed c")
    q.remove('kbd2')
    log.wait(r'usbd: ohci 00:08\.0 port 2: address \d+ removed')
    q.key('a'); q.key('b'); q.point()


SCENARIOS = {'devices': devices, 'hub': hub, 'hotplug': hotplug, 'restart': restart, 'shared': shared, 'two': two}
# Scenarios whose guest writes the host pattern and round trips (usbd-check's `disk`); `hotplug` reads one the host
# put there.
WRITES = {'devices', 'hub', 'restart', 'shared', 'two'}


def main():
    scenario, command = sys.argv[1], sys.argv[2:]
    if scenario not in SCENARIOS or len(command) < 4:
        sys.exit(f'usage: ohci-qemu.py {"|".join(SCENARIOS)} ./run-qemu.sh KERNEL BUNDLE LOG [QEMU arguments]')
    log_path = command[3]
    with open(IMAGE, 'wb') as f:
        f.truncate(IMAGE_BYTES)
        if scenario == 'hotplug':
            f.seek(HOST_LBA * BLOCK)
            f.write(pattern(HOST_BLOCKS * BLOCK, HOST_SEED))
    qmp_path = 'ohci-qmp.sock'
    if os.path.exists(qmp_path):
        os.unlink(qmp_path)
    process = subprocess.Popen(command + ['-nic', 'none'] + DEVICES[scenario] + ['-qmp', f'unix:{qmp_path},server=on,wait=off'])
    log = Log(log_path, process)
    try:
        q = Qmp(qmp_path, process)
        SCENARIOS[scenario](log, q)
        log.wait(r'usbd-check PASS', timeout=300)
    except Exception as e:  # the guest's run decides; a dead QMP socket is reported with the rest
        check(f'scenario {scenario} ran to its end ({type(e).__name__}: {e})', False)
    status = process.wait()
    check(f'run-qemu.sh exited {status}', status == 0)
    text = log.text()
    check('no FAIL line from the guest', not re.search(r'usbd-check: FAIL', text))
    check('no unrecoverable controller error', 'unrecoverable error' not in text)
    with open(IMAGE, 'rb') as f:
        image = f.read()
    if scenario in WRITES:
        for i, count in enumerate(SHAPES):
            lba = 8192 + 4096 * i
            check(f'the image holds the round trip of {count} blocks at {lba}',
                  image[lba * BLOCK:(lba + count) * BLOCK] == pattern(count * BLOCK, i + 1))
    for name, (lba, count, seed) in {'hotplug': UNPLUG, 'restart': RESTART}.items():
        if scenario == name:
            check(f'the image holds the {name} round trip of {count} blocks at {lba}',
                  image[lba * BLOCK:(lba + count) * BLOCK] == pattern(count * BLOCK, seed))
    check(f'the image holds the host pattern at {HOST_LBA}',
          image[HOST_LBA * BLOCK:(HOST_LBA + HOST_BLOCKS) * BLOCK] == pattern(HOST_BLOCKS * BLOCK, HOST_SEED))
    halts = re.findall(r'usbd: (ohci .*halted.*)', text)
    print(f'{len(halts)} endpoint halts logged' + ''.join(f'\n  {h}' for h in halts[:10]))
    print(f"{scenario}: {'PASS' if not failures else 'FAIL'}" + ''.join(f'\n  failed: {f}' for f in failures), flush=True)
    sys.exit(1 if failures else 0)


main()
