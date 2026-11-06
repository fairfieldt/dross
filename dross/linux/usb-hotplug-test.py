#!/usr/bin/env python3
"""USB hotplug under QEMU KVM: keyboards, mice and hubs leave and come back through QEMU's monitor, on root ports and
behind hubs, while usbd's own accounting must return to where it started and input must work again.

Build with INIT_CONF=linux/qemu-usb-hotplug.conf ./build.sh, then:
  linux/usb-hotplug-test.py ESP_DIR LOG [--cycles N]

With --disk IMAGE (built with INIT_CONF=linux/qemu-usb-hotplug-disk.conf FILETEST=1 and a filetest build) only the
disk leaves and returns, under fsd and filetest's %phase=hotplug: requests must fail rather than hang, and data must
read correctly again afterward.

With --gap (the --cycles config) a mouse moves all the time while other devices attach, and the longest gap between its
reports is measured with the guest's own timestamps: idle, then a disk, a disk that never becomes ready, and a hub.
"""
import argparse, atexit, os, re, select, socket, subprocess, sys, tempfile, threading, time

ap = argparse.ArgumentParser()
ap.add_argument('esp')
ap.add_argument('log')
ap.add_argument('--cycles', type=int, default=30)
ap.add_argument('--disk')
ap.add_argument('--gap', action='store_true')
args = ap.parse_args()

FIRMWARE = next(d for d in ('/usr/share/OVMF', '/usr/share/qemu') if os.path.exists(d + '/OVMF_CODE_4M.fd') or os.path.exists(d + '/OVMF_CODE.fd'))
code = FIRMWARE + ('/OVMF_CODE_4M.fd' if os.path.exists(FIRMWARE + '/OVMF_CODE_4M.fd') else '/OVMF_CODE.fd')
vars_source = code.replace('CODE', 'VARS')
open(args.log, 'w').close()
work = tempfile.mkdtemp(prefix='usb-hotplug-', dir=os.path.dirname(os.path.abspath(args.log)))
monitor = work + '/monitor.sock'
subprocess.check_call(['cp', vars_source, work + '/vars.fd'])
STICK = 'usb-storage,bus=xhci.0,port=1,drive=stick,id=stick'
scratch = args.log + '.stick.img'
if args.gap:
    open(scratch, 'wb').truncate(16 << 20)
devices = (['-device', 'usb-mouse,bus=xhci.0,port=1,id=mouse',
            '-blockdev', f'driver=file,node-name=stickfile,filename={scratch}',
            '-blockdev', 'driver=raw,node-name=stick,file=stickfile'] if args.gap else
           ['-blockdev', f'driver=file,node-name=stickfile,filename={args.disk}',
            '-blockdev', 'driver=raw,node-name=stick,file=stickfile', '-device', STICK] if args.disk else
           ['-device', 'usb-kbd,bus=xhci.0,port=1,id=rootkbd,usb_version=1',
            '-device', 'usb-hub,bus=xhci.0,port=2,id=hub',
            '-device', 'usb-mouse,bus=xhci.0,port=2.1,id=hubmouse',
            '-device', 'usb-kbd,bus=xhci.0,port=2.2,id=hubkbd,usb_version=1'])
qemu = subprocess.Popen(
    ['qemu-system-x86_64', '-device', 'intel-iommu,intremap=off', '-machine', 'q35,i8042=off', '-accel', 'kvm',
     '-cpu', 'IvyBridge,+x2apic', '-smp', '4', '-m', '2G',
     '-device', 'qemu-xhci,id=xhci', *devices,
     '-monitor', f'unix:{monitor},server,nowait',
     '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
     '-drive', f'if=pflash,format=raw,file={work}/vars.fd',
     '-drive', f'format=raw,file=fat:rw:{args.esp}',
     '-serial', f'file:{args.log}', '-display', 'none', '-no-reboot', '-net', 'none'])
atexit.register(qemu.kill)
offset = 0


def text():
    return open(args.log, errors='replace').read()


def fail(why):
    print('FAIL:', why)
    print(''.join(text()[offset:].splitlines(True)[-30:]))
    qemu.kill()
    sys.exit(1)


def until(what, pattern, seconds=30, start=None):
    """Waits for `pattern` in the log after `start`; returns the match."""
    end = time.time() + seconds
    while time.time() < end:
        if qemu.poll() is not None:
            fail(f'QEMU exited waiting for {what}')
        found = re.compile(pattern).search(text(), start if start is not None else offset)
        if found:
            return found
        time.sleep(0.05)
    fail(f'timed out waiting for {what}')


def hmp(command):
    s.sendall(command.encode() + b'\n')
    time.sleep(0.2)
    reply = s.recv(65536).decode(errors='replace')
    if 'rror' in reply:
        fail(f'monitor: {command}: {reply}')


def usage():
    """The driver's last accounting line, as numbers."""
    lines = re.findall(r'USB usage: (\d+) devices, (\d+) input endpoints, (\d+) hubs, (\d+) DMA buffers, (\d+) bytes', text())
    return tuple(map(int, lines[-1])) if lines else None


def mark():
    global offset
    offset = len(text())


def replug(name, add, ready, check):
    """One device away and back: the accounting drops when it leaves and returns; `check` proves it works."""
    before = usage()
    mark()
    hmp(f'device_del {name}')
    until(f'{name} removed', r'USB slot \d+: removed')
    until(f'{name} usage', r'USB usage[^\n]*bytes\n')
    gone = usage()
    if gone[3] >= before[3]:
        fail(f'{name}: DMA buffers {before[3]} -> {gone[3]} on removal')
    mark()
    hmp(f'device_add {add}')
    until(f'{name} ready', ready)
    until(f'{name} usage', r'USB usage[^\n]*bytes\n')
    if usage() != before:
        fail(f'{name}: usage {usage()} after replug, was {before}')
    check()


def key():
    mark()
    hmp('sendkey a')
    until('a key report', r'key a')


def mouse():
    mark()
    hmp('mouse_move 3 2')
    until('a mouse report', r'mouse dx')
    # And a click, press and release.
    mark()
    hmp('mouse_button 1')
    until('a press', r'buttons 0x1')
    hmp('mouse_button 0')
    until('a release', r'buttons 0x0')


until('boot', r'hotplug: round \d+ read Ok\(true\)' if args.disk else r'input ready', 180)
s = socket.socket(socket.AF_UNIX)
s.connect(monitor)
time.sleep(0.5)
s.recv(65536)


def disk():
    """Pulls the disk under a reader and writer, and puts it back."""
    mark()
    for cycle in range(args.cycles):
        before = time.time()
        hmp('device_del stick')
        failed = until('an error from fsd', r'hotplug: round \d+ read (?!Ok\(true\))[^\n]*', 90)
        until('the slot to go', r'USB slot \d+: removed[^\0]*USB usage[^\n]*bytes\n')
        print(f'cycle {cycle}: first error after {time.time() - before:.1f} s: {failed[0]}', flush=True)
        usage_gone = usage()
        mark()
        hmp(f'device_add {STICK}')
        until('the disk', r'disk: \d+ blocks')
        until('its usage', r'USB usage[^\n]*bytes\n')
        back = until('good reads', r'hotplug: round \d+ read Ok\(true\)[^\n]*', 90)
        print(f'cycle {cycle}: {back[0]}; usage gone {usage_gone}, back {usage()}', flush=True)
        if cycle and usage() != first:
            fail(f'usage {usage()}, wanted {first}')
        if not cycle:
            first = usage()
        # Long enough for a write to complete or not, on a different schedule each time.
        time.sleep(0.2 + cycle % 7 * 0.13)
        mark()
    print(f'PASS: {args.cycles} disk cycles, usage {usage()}')
    qemu.kill()
    sys.exit(0)


if args.disk:
    disk()


def gaps():
    """The longest gap between mouse reports while each kind of device attaches."""
    lock = threading.Lock()
    running = True

    def send(command):
        with lock:
            s.sendall(command.encode() + b'\n')

    def mover():
        while running:
            send('mouse_move 1 1')
            with lock:
                if select.select([s], [], [], 0)[0]:
                    s.recv(65536)
            time.sleep(0.005)

    def measure(name, add, ready, remove, rounds=5, seconds=30):
        worst, spans = [], []
        for _ in range(rounds):
            mark()
            begin = len(text())
            for command in add:
                send(command)
            until(name, ready, seconds, begin)
            # Reports held back during the attach land after its last line. Guest timestamps pick the window: from the
            # last accounting before this attach to just after its own.
            time.sleep(0.5)
            window = text()
            usages = [float(t) for t in re.findall(r'\[\s*([\d.]+)\] usbd: USB usage', window)]
            first, last = (usages[-2] if len(usages) > 1 else 0), usages[-1]
            stamps = [t for t in map(float, re.findall(r'\[\s*([\d.]+)\] usbd: mouse dx', window)) if first <= t <= last + 0.3]
            worst.append(max(b - a for a, b in zip(stamps, stamps[1:])) * 1000)
            spans.append((last - first) * 1000)
            begin = len(window)
            for command in remove:
                send(command)
            until(name + ' removal', r'USB slot \d+: removed[^\0]*USB usage[^\n]*bytes\n', seconds, begin)
            time.sleep(0.3)
        print(f'{name}: longest gap per round {[round(w, 1) for w in worst]} ms, worst {max(worst):.1f} ms; window {[round(w) for w in spans]} ms', flush=True)

    threading.Thread(target=mover, daemon=True).start()
    time.sleep(1)
    begin = len(text())
    time.sleep(5)
    stamps = [float(t) for t in re.findall(r'\[\s*([\d.]+)\] usbd: mouse dx', text()[begin:])]
    print(f'idle: {len(stamps)} reports in 5 s, longest gap {max(b - a for a, b in zip(stamps, stamps[1:])) * 1000:.1f} ms', flush=True)
    measure('disk', ['device_add usb-storage,bus=xhci.0,port=2,drive=stick,id=stick'], r'USB usage[^\n]*bytes\n', ['device_del stick'])
    measure('disk never ready', ['device_add usb-bot,bus=xhci.0,port=2,id=bot,attached=false', 'device_add scsi-cd,bus=bot.0,id=cd',
                                 'qom-set bot attached true'], r'USB usage[^\n]*bytes\n', ['device_del bot'], rounds=3)
    measure('hub', ['device_add usb-hub,bus=xhci.0,port=2,id=hub2'], r'USB usage[^\n]*bytes\n', ['device_del hub2'])
    # Removals during an attach wait for it, then tear down: the disk itself, and another device.
    baseline = usage()
    never_ready = ['device_add usb-bot,bus=xhci.0,port=2,id=bot,attached=false', 'device_add scsi-cd,bus=bot.0,id=cd', 'qom-set bot attached true']
    for _ in range(3):
        begin = len(text())
        for command in never_ready:
            send(command)
        time.sleep(1)
        send('device_del bot')
        until('that disk gone', r'USB slot \d+: removed[^\0]*USB usage[^\n]*bytes\n', 30, begin)
        if usage() != baseline:
            fail(f'usage {usage()} after a disk left mid-attach, wanted {baseline}')
        begin = len(text())
        for command in never_ready:
            send(command)
        time.sleep(1)
        send('device_del mouse')
        until('the mouse gone', r'USB slot \d+: removed[^\0]*USB usage[^\n]*bytes\n', 30, begin)
        send('device_del bot')
        send('device_add usb-mouse,bus=xhci.0,port=1,id=mouse')
        time.sleep(1)
        until('all back', r'mouse ready', 30, begin)
        time.sleep(0.5)
        if usage() != baseline:
            fail(f'usage {usage()} after a mouse left during an attach, wanted {baseline}')
    print('removals during an attach: 3 rounds each, accounting exact', flush=True)
    running = False
    if 'panic' in text():
        fail('panic in the log')
    print('PASS')
    qemu.kill()
    sys.exit(0)


if args.gap:
    gaps()
# Removal is the first thing that prints an accounting line.
hmp('device_add usb-mouse,bus=xhci.0,port=3,id=extra')
until('first usage line', r'USB usage[^\n]*bytes\n')
start = usage()
print('baseline', start)

for cycle in range(args.cycles):
    mark()
    replug('rootkbd', 'usb-kbd,bus=xhci.0,port=1,id=rootkbd,usb_version=1', r'keyboard ready', key)
    replug('hubkbd', 'usb-kbd,bus=xhci.0,port=2.2,id=hubkbd,usb_version=1', r'keyboard ready', key)
    replug('hubmouse', 'usb-mouse,bus=xhci.0,port=2.1,id=hubmouse', r'mouse ready', mouse)
    replug('extra', 'usb-mouse,bus=xhci.0,port=3,id=extra', r'mouse ready', mouse)
    # A nested hub leaves with a device behind it, children before the hub.
    mark()
    hmp('device_add usb-hub,bus=xhci.0,port=4,id=hub2')
    until('second hub', r'hub route')
    until('its usage', r'USB usage[^\n]*bytes\n')
    hubbed = usage()
    mark()
    hmp('device_add usb-kbd,bus=xhci.0,port=4.1,id=hub2kbd,usb_version=1')
    until('keyboard behind it', r'keyboard ready')
    until('its usage', r'USB usage[^\n]*bytes\n')
    key()
    mark()
    hmp('device_del hub2')
    # The child's line, then the hub's, complete.
    until('tree removal', r'USB usage[^\n]*\n(?:.*\n)*?.*USB usage[^\n]*bytes\n', 30)
    if usage() != start:
        fail(f'cycle {cycle}: usage {usage()}, wanted {start}')
    print(f'cycle {cycle} ok', usage(), flush=True)

if 'panic' in text():
    fail('panic in the log')
print(f'PASS: {args.cycles} cycles, usage back to {usage()}')
qemu.kill()
