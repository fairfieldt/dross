#!/usr/bin/env python3
"""Checks virtiod's devices end to end on QEMU virt, under HVF: an ext4 disk through fsd, across a reboot; fsd making a
new filesystem on a disk that held other bytes; Ethernet through
Netstack3, by SSH from this host into the guest; and the desktop's terminal on the GPU, typed into from the keyboard and
pointed at with the tablet. Needs aarch64/build.sh virtio and unix/build.py --arch aarch64."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

from guest import Guest, NATIVE, ROOT, UNIX, VIRTIOD

DESKTOP = ROOT / 'desktop/target/aarch64-unknown-none/release'
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']


def tree(work):
    """The disk's starting contents: scripts for each boot, and a file to read back."""
    root = work / 'disk-root'
    (root / 'test').mkdir(parents=True)
    marker = bytes(range(256)) * 16384
    (root / 'test/marker').write_bytes(marker)
    (root / 'test/write.sh').write_text('''set -e
test "$(sha256sum /disk/test/marker | cut -d' ' -f1)" = "%s"
dd if=/dev/urandom of=/disk/test/random bs=65536 count=256 2>/dev/null
sha256sum /disk/test/random > /disk/test/random.sum
mkdir /disk/test/directory
echo first > /disk/test/directory/file
sync
echo disk: written
''' % hashlib.sha256(marker).hexdigest())
    (root / 'test/verify.sh').write_text('''set -e
test "$(sha256sum /disk/test/random)" = "$(cat /disk/test/random.sum)"
test "$(cat /disk/test/directory/file)" = first
rm -r /disk/test/directory
sync
echo disk: verified
''')
    (root / 'test/sshd.sh').write_text('''mkdir -p /etc/dropbear
/usr/sbin/dropbearconvert openssh dropbear /etc/test-hostkey /etc/dropbear/hostkey
echo sshd: starting
exec /usr/sbin/dropbear -F -r /etc/dropbear/hostkey -p 22
''')
    return root


def disk(work):
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(tree(work))], check=True,
                   stdout=subprocess.DEVNULL)
    return image


def block(work, accel):
    image = disk(work)
    start = 'channel disk\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk') + 'native fsd @disk=block @root=service %writable=1\n'
    for phase in ['write', 'verify']:
        guest = Guest(work, start + f'check /bin/busybox 0 sh /disk/test/{phase}.sh\nreboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        print(f'ok disk {phase}', flush=True)
    # The filesystem as Linux's tools see it, after the guest's journal commits.
    e2fsck = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'e2fsck'
    result = subprocess.run([str(e2fsck), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck: ' + result.stdout + result.stderr)
    print('ok e2fsck on the host', flush=True)


def formatted(work, accel):
    """fsd's %format=1 on a disk that held other bytes, as a new partition does: a new filesystem, written; then the
    same disk read-only by UUID; then %format=1 again, which must keep what is there."""
    image = work / 'blank.img'
    image.write_bytes(os.urandom(256 << 20))
    uuid = '5427c868-97ce-40d8-8ada-0cab94b35737'
    start = 'channel disk\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    fsd = f'native fsd @disk=block @root=service %uuid={uuid}'
    boots = [
        ('format', ' %writable=1 %format=1', ['mkdir /disk/formatted', 'cp /etc/os-release /disk/formatted/os-release']),
        ('read-only', '', ['test -f /disk/formatted/os-release', 'cmp /etc/os-release /disk/formatted/os-release']),
        ('format-again', ' %writable=1 %format=1', ['cmp /etc/os-release /disk/formatted/os-release']),
    ]
    for phase, options, commands in boots:
        checks = ''.join(f'check /bin/busybox 0 {command}\n' for command in commands)
        guest = Guest(work, start + fsd + options + '\n' + checks + 'reboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        made = b'format: new ext4 filesystem' in guest.output
        if made != (phase == 'format'):
            raise RuntimeError(f'{phase}: format ran {made}; see {work / (phase + ".log")}')
        print(f'ok format {phase}', flush=True)
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    subprocess.run([sys.executable, str(ROOT / 'user/fsd/tests/check-recovery.py'), str(image)], check=True,
                   env=dict(os.environ, E2FSCK=str(sbin / 'e2fsck')), stdout=subprocess.DEVNULL)
    header = subprocess.run([str(sbin / 'dumpe2fs'), '-h', str(image)], capture_output=True, text=True).stdout
    if f'Filesystem UUID:          {uuid}' not in header or 'Filesystem volume name:   dross-data' not in header:
        raise RuntimeError('format: label or UUID\n' + header)
    print('ok format: e2fsck, label and UUID on the host', flush=True)


def network(work, accel):
    image = disk(work)
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10,
                                         env={**os.environ, 'TAILSCALE_BE_CLI': '1'}).strip().splitlines()[0]
    with socket.socket() as probe:
        probe.bind((address, 0))
        port = probe.getsockname()[1]
    conf = ('channel disk\nchannel ethernet\nchannel netready\nmount root /disk\n'
            'netservice netservice\n'
            + VIRTIOD.format(extra='@disk=disk @ethernet=ethernet')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'native unix-netd @ethernet=ethernet @netservice=service @netready=ready\n'
            'wait netready 60000\n'
            'start /bin/busybox sh /disk/test/sshd.sh\n'
            'sleep 3000000\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel,
                  modules=[('unix-netd', UNIX / 'esp/modules/unix-netd')],
                  arguments=['-netdev', f'user,id=net,hostfwd=tcp:{address}:{port}-:22',
                             '-device', 'virtio-net-device,netdev=net'])
    try:
        guest.wait_for(b'sshd: starting', 90)
        known = work / 'known_hosts'
        known.write_text(f'[{address}]:{port} ' + (UNIX / 'test-hostkey.pub').read_text())
        ssh = ['ssh', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
               '-o', 'StrictHostKeyChecking=yes', '-o', f'UserKnownHostsFile={known}', '-o', 'ConnectTimeout=30',
               '-i', str(UNIX / 'test-client'), '-p', str(port), f'root@{address}']
        def run(command, data=None):
            result = subprocess.run(ssh + [command], input=data, capture_output=True, timeout=120)
            if result.returncode != 0:
                raise RuntimeError(f'ssh {command}: {result.returncode} {result.stderr.decode(errors="replace")}')
            return result.stdout
        deadline = time.monotonic() + 60
        while True:
            try:
                machine = run('uname -m')
                break
            except (RuntimeError, subprocess.TimeoutExpired):
                guest.check()
                if time.monotonic() > deadline:
                    raise
                time.sleep(1)
        if machine.strip() != b'aarch64':
            raise RuntimeError(machine)
        print('ok SSH through virtio-net: authenticated, uname -m is aarch64', flush=True)
        payload = os.urandom(32 << 20)
        started = time.monotonic()
        result = run('cat > /disk/test/upload; sha256sum /disk/test/upload', payload)
        up = time.monotonic() - started
        if not result.startswith(hashlib.sha256(payload).hexdigest().encode()):
            raise RuntimeError(result)
        started = time.monotonic()
        if run('cat /disk/test/upload') != payload:
            raise RuntimeError('download differs')
        down = time.monotonic() - started
        print(f'ok 32 MiB to the disk and back over SSH: {32 / up:.1f} MiB/s up, {32 / down:.1f} MiB/s down', flush=True)
    finally:
        guest.close()


NETSTACK = ROOT / 'netstack3/target/aarch64-unknown-none/release'


def echo_server():
    """A TCP echo server on this host's tailnet address, which the guest reaches through QEMU's NAT."""
    import socketserver
    import threading
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10,
                                         env={**os.environ, 'TAILSCALE_BE_CLI': '1'}).strip().splitlines()[0]

    class Echo(socketserver.BaseRequestHandler):
        def handle(self):
            while data := self.request.recv(65536):
                self.request.sendall(data)

    socketserver.ThreadingTCPServer.daemon_threads = True
    server = socketserver.ThreadingTCPServer((address, 0), Echo)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def stepper(guest):
    """Waits for one of two-link-check's markers, failing at once if it does."""
    def step(marker):
        deadline = time.monotonic() + 120
        while marker not in guest.output:
            if b'two-link-check: FAILED' in guest.output:
                raise RuntimeError(f'two-link-check failed; see {guest.log}')
            if time.monotonic() > deadline:
                raise RuntimeError(f'no {marker!r} in 120 s; see {guest.log}')
            guest.wait_for(b'', 1)
            time.sleep(.1)
    return step


def two_links(work, accel):
    """One netd with two virtio-net links, wired (10.0.2.0/24) and a second as Wi-Fi (10.0.3.0/24), both by DHCP.
    The harness takes links down and up between the guest's steps (two-link-check): wired down moves new connections
    and DNS to the second link and stops wired connections; wired back is preferred again while a second-link
    connection goes on; second link down stops only its own. Needs netstack3's unix-netd and two-link-check for
    aarch64-unknown-none."""
    server = echo_server()
    address, port = server.server_address
    monitor = work / 'monitor.sock'
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp=1 %dhcp2=1\n'
              'wait netready 60000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} '
              '%wired=10.0.2.15 %wifi=10.0.3.15\n'
              'sleep 3000000\nreboot\n')
    # virtiod gives @ethernet the first network device it finds, at the lowest transport: the last on this line.
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-netdev', 'user,id=wired',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    step = stepper(guest)
    try:
        step(b'two-link-check: STEP wired')
        if b'link 2 NIC [52, 54, 00, 00, 00, 02]' not in guest.output:
            raise RuntimeError(f'the second link is not the second device; see {guest.log}')
        monitor_command(monitor, 'set_link wired off')
        step(b'two-link-check: STEP wifi')
        if b'netd: DNS server 10.0.3.3' not in guest.output:
            raise RuntimeError(f'DNS did not move to the second link\'s lease; see {guest.log}')
        print('ok wired down: new connections and DNS by the second link, wired connection stopped', flush=True)
        monitor_command(monitor, 'set_link wired on')
        step(b'two-link-check: STEP wired-again')
        if b'netd: DNS server 10.0.2.3' not in guest.output.split(b'STEP wifi')[1]:
            raise RuntimeError(f'DNS did not return to wired; see {guest.log}')
        print('ok wired back: preferred again, second-link connection kept', flush=True)
        monitor_command(monitor, 'set_link wifi off')
        step(b'two-link-check: PASS')
        print('ok second link down: its connection stopped, wired went on', flush=True)
    finally:
        guest.close()
        server.shutdown()


def wifi_only(work, accel):
    """No wired NIC: virtiod closes the wired channel, as usbd does with no USB Ethernet, and the second link alone
    carries connections and DNS from its lease, through its link going down and coming back."""
    server = echo_server()
    address, port = server.server_address
    monitor = work / 'monitor.sock'
    # virtiod's own @ethernet is netd's second link; its @ethernet2, netd's wired one, has no device and closes.
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet2=ethernet @ethernet=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp2=1\n'
              'wait netready 60000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} %wifi=10.0.3.15\n'
              'sleep 3000000\nreboot\n')
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02'])
    step = stepper(guest)
    try:
        step(b'two-link-check: STEP wifi-only')
        if b'netd: no Ethernet driver; local sockets until link 2 comes' not in guest.output or b'netd: DNS server 10.0.3.3' not in guest.output:
            raise RuntimeError(f'netd did not start without wired and take DNS from the lease; see {guest.log}')
        print('ok no wired link: the second link carries connections and DNS', flush=True)
        monitor_command(monitor, 'set_link wifi off')
        step(b'two-link-check: STEP wifi-down')
        monitor_command(monitor, 'set_link wifi on')
        step(b'two-link-check: PASS')
        print('ok second link down and back', flush=True)
    finally:
        guest.close()
        server.shutdown()


def monitor_command(path, line):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        client.sendall(line.encode() + b'\n')
        # The monitor echoes the command, then prompts when it's done.
        reply = b''
        while reply.count(b'(qemu)') < 2:
            reply += client.recv(4096)


def tablet(path, x, y):
    """Sends an absolute pointer position through QMP, as HMP's mouse_move can only send relative ones."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        stream = client.makefile('rwb')
        stream.readline()
        def execute(request):
            stream.write(json.dumps(request).encode() + b'\n')
            stream.flush()
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    return
        execute({'execute': 'qmp_capabilities'})
        execute({'execute': 'input-send-event', 'arguments': {'events': [
            {'type': 'abs', 'data': {'axis': 'x', 'value': x}}, {'type': 'abs', 'data': {'axis': 'y', 'value': y}}]}})


def changes_display(socket_path, work, action, what):
    before = screen(socket_path, work, 'before')[2]
    action()
    deadline = time.monotonic() + 15
    while screen(socket_path, work, 'after')[2] == before:
        if time.monotonic() > deadline:
            # Whether it's the one event that was lost, or everything since.
            action()
            time.sleep(2)
            again = screen(socket_path, work, 'after')[2] != before
            raise RuntimeError(f'{what} changed nothing on the display; {"it did on a retry" if again else "nor did a retry"}')
        time.sleep(.2)


def screen(path, work, name):
    """The display, as QEMU has it: width, height and RGB bytes."""
    dump = work / f'{name}.ppm'
    dump.unlink(missing_ok=True)
    monitor_command(path, f'screendump {dump}')
    deadline = time.monotonic() + 10
    while not dump.exists() or dump.stat().st_size < 1000:
        if time.monotonic() > deadline:
            raise RuntimeError('no screen dump')
        time.sleep(.05)
    time.sleep(.2)
    data = dump.read_bytes()
    magic, width, height, maximum, pixels = data.split(maxsplit=4)
    if magic != b'P6' or maximum != b'255':
        raise RuntimeError(f'screen dump header {magic} {maximum}')
    return int(width), int(height), pixels


def typed(text):
    """QEMU's key names for what a US keyboard types as `text`."""
    names = {' ': 'spc', '-': 'minus', '/': 'slash', '.': 'dot', ';': 'semicolon', '\n': 'ret'}
    shifted = {'>': 'dot', '_': 'minus', '"': 'apostrophe', '|': 'backslash'}
    for character in text:
        if character in shifted:
            yield 'shift-' + shifted[character]
        elif character.isupper():
            yield 'shift-' + character.lower()
        else:
            yield names.get(character, character)


def desktop(work, accel):
    image = disk(work)
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    qmp_path = socket_path.with_suffix('.qmp')
    socket_path.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    session = ('%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format')
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    conf = ('channel disk\nchannel seat\nchannel term\nmount root /disk\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'start unix-terminal-bridge @term=terminal %columns=82 %rows=24\n'
            'native oscar-session @module/oscar-windowd=module/oscar-windowd @module/oscar-terminal=module/oscar-terminal '
            f'{fonts} @display=display @seat=input @term=terminal %app=terminal {session}\n'
            'sleep 3000000\nreboot\n')
    modules = [('unix-terminal-bridge', UNIX / 'esp/modules/unix-terminal-bridge'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-terminal']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, disk=image, accel=accel, modules=modules, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-qmp', f'unix:{qmp_path},server,nowait',
                             '-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        guest.wait_for(b'virtiod: display 1280x800', 60)
        guest.wait_for(b'virtiod: virtiod: 3 devices started', 60)
        deadline = time.monotonic() + 60
        while True:
            width, height, pixels = screen(socket_path, work, 'desktop')
            colors = len({pixels[at:at + 3] for at in range(0, len(pixels), 3 * 97)})
            if (width, height) == (1280, 800) and colors >= 3:
                break
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the desktop never drew: {width}x{height}, {colors} colors')
            time.sleep(.5)
        print(f'ok the desktop on virtio-gpu: {width}x{height}, {colors} sampled colors', flush=True)
        # The terminal's shell is up once a key echoes on the display.
        before = pixels
        for name in typed('ec'):
            monitor_command(socket_path, f'sendkey {name}')
        deadline = time.monotonic() + 30
        while True:
            pixels = screen(socket_path, work, 'echoed')[2]
            if pixels != before:
                break
            if time.monotonic() > deadline:
                raise RuntimeError('typing changed nothing on the display')
            time.sleep(.2)
        print('ok keys reach the terminal and change the display', flush=True)
        changes_display(socket_path, work, lambda: monitor_command(socket_path, 'mouse_move 120 90'), 'moving the mouse')
        print('ok the mouse moves the pointer', flush=True)
        changes_display(socket_path, work, lambda: tablet(qmp_path, 3000, 25000), 'moving the tablet')
        print('ok the tablet moves the pointer', flush=True)
        # The rest of a command, with shifted characters, whose result outlives the guest.
        for name in typed('ho Typed_OK > /disk/result; sync; /bin/busybox reboot -f\n'):
            monitor_command(socket_path, f'sendkey {name}')
        guest.finish(60)
    finally:
        guest.close()
        socket_path.unlink(missing_ok=True)
        qmp_path.unlink(missing_ok=True)
    debugfs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'debugfs'
    result = subprocess.run([str(debugfs), '-R', 'cat /result', str(image)], capture_output=True, text=True)
    if 'Typed_OK' not in result.stdout:
        raise RuntimeError(f'the typed command left: {result.stdout!r}')
    print('ok the typed command ran: its file is on the disk', flush=True)


def click(path, x, y, width=1280, height=800):
    """A left click at a display position, through QMP's absolute pointer."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        stream = client.makefile('rwb')
        stream.readline()
        def execute(command, **arguments):
            stream.write(json.dumps({'execute': command, 'arguments': arguments}).encode() + b'\n')
            stream.flush()
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    return
        execute('qmp_capabilities')
        position = [{'type': 'abs', 'data': {'axis': 'x', 'value': x * 32767 // (width - 1)}},
                    {'type': 'abs', 'data': {'axis': 'y', 'value': y * 32767 // (height - 1)}}]
        execute('input-send-event', events=position)
        time.sleep(.2)
        for down in [True, False]:
            execute('input-send-event', events=[{'type': 'btn', 'data': {'button': 'left', 'down': down}}])
            time.sleep(.2)


def png(path, width, height, pixels):
    import struct
    import zlib
    rows = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b''))


def tray(work, accel):
    """The taskbar's status icons on the desktop, with the Wi-Fi fake, a fake battery and netd on a wired virtio NIC:
    each icon appears, each opens its panel, a network is joined with a password from the keyboard, and the wired
    icon follows its cable. Screenshots of each step are left in the work directory (keep them with --keep)."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    qmp_path = socket_path.with_suffix('.qmp')
    socket_path.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    # A disk for the desktop's settings, with the home directory fsd serves as the user's files.
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    # And, for the last session, a build of the tray to put where init looks for a shipped service while the desktop
    # runs, as `desktop/tools/ship.py --restart oscar-tray` does on a real machine (user/init/src/service.rs).
    (home / 'staged').mkdir()
    (home / 'test').mkdir()
    shutil.copy(DESKTOP / 'oscar-tray', home / 'staged/oscar-tray')
    (home / 'test/ship.sh').write_text('sleep 25\nmkdir -p /tmp/services\ncp /disk/staged/oscar-tray /tmp/services/oscar-tray.new\n'
                                       'mv /tmp/services/oscar-tray.new /tmp/services/oscar-tray\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '160', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel wifiadmin\nchannel poweradmin\nchannel netadmin\n'
            'channel ethernet\nchannel netready\nchannel shot\nchannel shotnet\nchannel disk\nchannel fsadmin\nmount root /disk\n'
            'channel audiocontrol\nchannel micadmin\nchannel tray\nchannel trayview\n'
            'broker @wifiadmin=admin/wifi @poweradmin=admin/power @netadmin=admin/net @fsadmin=admin/files @micadmin=admin/microphone '
            '@services=view/desktop %rules/desktop=net/connect:network,files:files '
            '@trayview=view/tray %rules/tray=wifi/control:wifi,power:power,net/connect:network,files:files,microphone/state:microphone\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display @ethernet=ethernet %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services %writable=1 %files-root=/home\n'
            'native wifi-fake @wifiadmin=services\n'
            'native tray-power-fake @poweradmin=services %percent=82 %charging=1\n'
            'native tray-volume-fake @audiocontrol=control\n'
            'native tray-mic-fake @micadmin=services MICROPHONE\n'
            'native unix-netd @ethernet=ethernet @netadmin=services @netready=ready @shotnet=native/listen %dhcp=1\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @tray=tray @shot=screenshot %app=none {session}\n'
            'native oscar-screenshot @shot=windowd @shotnet=network %port=5999\n'
            f'native oscar-launcher @launch=windowd @services=services {fonts}\n'
            f'service oscar-tray @tray=tray @trayview=services @audiocontrol=volume {fonts}\n'
            'SHIP'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('wifi-fake', NATIVE / 'wifi-fake'), 
               # Where netstack3/build-netd.py --arch aarch64 leaves it.
               ('unix-netd', UNIX / 'native/aarch64-unknown-none/release/unix-netd'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-tray',
                                                     'tray-power-fake', 'tray-volume-fake', 'tray-mic-fake', 'oscar-screenshot']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    def boot(microphone='', ship=''):
        # In the first session nothing uses the microphone; in the second something does for a while. In the third
        # the Unix side's shell ships a new tray.
        return Guest(work, conf.replace(' MICROPHONE', microphone).replace('SHIP', ship), accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                     arguments=['-qmp', f'unix:{qmp_path},server,nowait',
                                '-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                                '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device',
                                '-netdev', f'user,id=wired,hostfwd=tcp:127.0.0.1:{port}-:5999',
                                '-device', 'virtio-net-device,netdev=wired'])
    guest = boot()
    shots = []
    def shot(name):
        width, height, pixels = screen(socket_path, work, 'shot')
        path = work / f'{len(shots) + 1:02}-{name}.png'
        png(path, width, height, pixels)
        shots.append(path)
        return pixels
    def icon(pixels, index):
        """The 16 by 16 pixels of the tray's icon at this place from the left."""
        return b''.join(pixels[((768 + 8 + y) * 1280 + 6 + 22 * index) * 3:][:48] for y in range(16))
    def settle(what, changed_from=None, timeout=20):
        """Waits for the display to stop changing, and to differ from `changed_from` if that's given."""
        deadline = time.monotonic() + timeout
        last = None
        while True:
            pixels = screen(socket_path, work, 'settle')[2]
            if pixels == last and (changed_from is None or pixels != changed_from):
                return pixels
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'{what}: the display never showed it; see {guest.log}')
            last = pixels
            time.sleep(.4)
    def keys(text):
        for name in text:
            monitor_command(socket_path, f'sendkey {name}')
            time.sleep(.08)
    WIRED, WIFI, VOLUME, BATTERY = [(14 + 22 * index, 784) for index in range(4)]
    try:
        for marker in [b'tray: started', b'tray: wifi Some(Idle)', b'tray: volume Some(Volume { level: 50, muted: false })',
                       b'tray: battery Some(Battery { percent: 82, power: Charging })', b'tray: wired Some(Wired { up: true']:
            guest.wait_for(marker, 90)
        idle = settle('the icons')
        shot('desktop-with-tray')
        face = bytes([0xaa]) * 3
        for index, name in enumerate(['wired', 'Wi-Fi', 'volume', 'battery']):
            if len(icon(idle, index).replace(face, b'')) < 3 * 16 or icon(idle, index)[:3] != face:
                raise RuntimeError(f'no {name} icon on the taskbar; see {shots[-1]}')
        print('ok four icons: wired, Wi-Fi, volume and battery, each from its service', flush=True)
        # Wi-Fi: the list, then Home with its password, all from the keyboard.
        click(qmp_path, *WIFI)
        settle('the Wi-Fi panel', idle)
        # The panel opens saying it's looking; the networks follow at its next refresh, a second later at most.
        time.sleep(2.5)
        listed = settle('the networks', idle)
        shot('wifi-networks')
        # The pointer chooses a row, which shows its button; Enter then joins it, as the button would.
        click(qmp_path, 60, 493)
        chosen = settle('the chosen network', listed)
        shot('wifi-network-chosen')
        keys(['ret'])
        asked = settle('the password form', chosen)
        shot('wifi-password')
        keys(list('password1') + ['ret'])
        guest.wait_for(b'tray: wifi Some(Bars(4))', 30)
        joined = settle('the joined network', asked)
        shot('wifi-connected')
        if icon(joined, 1) == icon(idle, 1):
            raise RuntimeError('the Wi-Fi icon did not change on joining')
        print('ok Wi-Fi: listed, joined Home with a typed password, four bars on the taskbar', flush=True)
        click(qmp_path, *WIFI)
        closed = settle('the Wi-Fi panel closing', joined)
        # Volume: the slider from the keyboard, then mute, each reaching the service and the icon.
        click(qmp_path, *VOLUME)
        panel = settle('the volume panel', closed)
        shot('volume')
        keys(['right', 'right'])
        guest.wait_for(b'tray-volume-fake: level 60', 20)
        louder = settle('the volume up', panel)
        keys(['tab', 'spc'])
        guest.wait_for(b'tray-volume-fake: level 60, muted', 20)
        muted = settle('mute', louder)
        shot('volume-muted')
        if icon(muted, 2) == icon(idle, 2):
            raise RuntimeError('the volume icon does not show mute')
        click(qmp_path, *VOLUME)
        closed = settle('the volume panel closing', muted)
        print('ok volume: the slider and mute reach the service and the icon', flush=True)
        # Battery.
        click(qmp_path, *BATTERY)
        battery = settle('the battery panel', closed)
        shot('battery')
        click(qmp_path, *BATTERY)
        closed = settle('the battery panel closing', battery)
        print('ok battery: its panel opens and closes', flush=True)
        # The guest's own picture of its screen, as hardware tests take one, is what QEMU shows.
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            own = b''
            while chunk := client.recv(1 << 20):
                own += chunk
        magic, width, height, maximum, own = own.split(maxsplit=4)
        (work / 'screenshot-from-guest.ppm').write_bytes(b'P6\n%s %s\n255\n' % (width, height) + own)
        if (magic, int(width), int(height), maximum) != (b'P6', 1280, 800, b'255') or own != screen(socket_path, work, 'settle')[2]:
            raise RuntimeError('oscar-screenshot does not match the display')
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            client.sendall(b'crop 940 360 340 440\n')
            client.shutdown(socket.SHUT_WR)
            part = b''
            while chunk := client.recv(1 << 20):
                part += chunk
        whole = screen(socket_path, work, 'settle')[2]
        if part != b'P6\n340 440\n255\n' + b''.join(whole[((360 + y) * 1280 + 940) * 3:][:340 * 3] for y in range(440)):
            raise RuntimeError('oscar-screenshot: a cropped picture is not that part of the display')
        # Its click is a click: it closes the battery panel reopened here, as the pointer's would.
        click(qmp_path, *BATTERY)
        reopened = settle('the battery panel again', closed)
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            client.sendall(b'tap %d %d\n' % BATTERY)
            client.shutdown(socket.SHUT_WR)
            if client.recv(16) != b'ok\n':
                raise RuntimeError('oscar-screenshot did not acknowledge a tap')
        closed = settle('the battery panel closing on a remote click', reopened)
        print('ok oscar-screenshot: the guest\'s own picture matches the display, and its click closes a panel', flush=True)
        # Wired: its panel, then the cable out and back.
        click(qmp_path, *WIRED)
        wired = settle('the network panel', closed)
        shot('network')
        monitor_command(socket_path, 'set_link wired off')
        guest.wait_for(b'tray: wired Some(Wired { up: false', 30)
        unplugged = settle('the cable out', wired)
        shot('network-unplugged')
        if icon(unplugged, 0) == icon(wired, 0):
            raise RuntimeError('the wired icon did not change with the cable out')
        monitor_command(socket_path, 'set_link wired on')
        deadline = time.monotonic() + 40
        while guest.output.count(b'tray: wired Some(Wired { up: true') < 2:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the wired icon did not come back; see {guest.log}')
            time.sleep(.2)
        back = settle('the cable back', unplugged)
        if icon(back, 0) != icon(wired, 0):
            raise RuntimeError('the wired icon is not as it was with the cable back')
        # Using another window closes a panel: here, turning Wi-Fi off first, then a click on the desktop.
        click(qmp_path, *WIRED)
        closed = settle('the network panel closing', back)
        click(qmp_path, *WIFI)
        settle('the Wi-Fi panel again', closed)
        time.sleep(2.5)
        panel = settle('the networks again', closed)
        # The switch is the first control; Shift-Tab from the list reaches it, and Space turns Wi-Fi off.
        keys(['shift-tab', 'spc'])
        guest.wait_for(b'tray: wifi Some(Off)', 30)
        off = settle('Wi-Fi off', panel)
        shot('wifi-off')
        if icon(off, 1) in (icon(idle, 1), icon(joined, 1)):
            raise RuntimeError('the Wi-Fi icon does not show the radio off')
        print('ok wired follows its cable; Wi-Fi off shows on the taskbar', flush=True)
        # The clock: a press opens the time zones, typing finds one, Enter sets it, and the clock shows it at once.
        def clock(pixels):
            return b''.join(pixels[((773 + y) * 1280 + 1212) * 3:][:64 * 3] for y in range(24))
        click(qmp_path, 600, 300)
        closed = settle('the Wi-Fi panel closing for another window', off)
        if b'tray: time zone' in guest.output:
            raise RuntimeError('a time zone was set before anyone chose one')
        click(qmp_path, 1244, 784)
        zones = settle('the time zones', closed)
        shot('time-zones')
        keys(list('asia') + ['slash'] + list('kol') + ['ret'])
        guest.wait_for(b'tray: time zone Asia/Kolkata', 30)
        kolkata = settle('the clock in another zone', zones)
        shot('clock-in-kolkata')
        if clock(kolkata) == clock(closed):
            raise RuntimeError('the clock did not change with its time zone')
        if b'tray: time zone Asia/Kolkata, until restart' in guest.output:
            raise RuntimeError('the time zone was not saved')
        print('ok the clock: a press lists the time zones, and the one set shows at once', flush=True)
        guest.close()
        shutil.copy(guest.log, work / 'serial-1.log')
        # The next session starts in that zone: the setting is in the user's files.
        guest = boot(' %start-ms=40000 %for-ms=8000')
        # Every icon is up before this session's pictures: the wired one waits for its address.
        for marker in [b'tray: time zone Asia/Kolkata', b'tray: wired Some(Wired { up: true', b'tray: volume Some', b'tray: battery Some']:
            guest.wait_for(marker, 90)
        quiet = settle('the desktop again')
        shot('next-session')
        print('ok the time zone is kept for the next session', flush=True)
        # The microphone indicator: there only while something captures, between volume and battery.
        if b'tray: microphone\n' not in guest.output.replace(b'\r', b'') or b'tray: microphone in use' in guest.output:
            raise RuntimeError('the microphone service was not reached, or something already captures')
        guest.wait_for(b'tray-mic-fake: capturing', 60)
        guest.wait_for(b'tray: microphone in use', 10)
        live = settle('the microphone indicator', quiet)
        shot('microphone-in-use')
        if icon(live, 3) == icon(quiet, 3) or icon(live, 4) != icon(quiet, 3):
            raise RuntimeError('the microphone indicator is not between volume and battery')
        guest.wait_for(b'tray-mic-fake: stopped', 20)
        guest.wait_for(b'tray: microphone not in use', 10)
        after = settle('the indicator gone', live)
        if [icon(after, index) for index in range(4)] != [icon(quiet, index) for index in range(4)]:
            raise RuntimeError('the microphone indicator stayed after the capture ended')
        print('ok the microphone indicator shows only while something captures', flush=True)
        guest.close()
        shutil.copy(guest.log, work / 'serial-2.log')
        # A new tray shipped to the running desktop takes over without a restart, and its icons come back.
        guest = boot(ship='start /bin/busybox sh /disk/test/ship.sh\n')
        for marker in [b'tray: started', b'tray: battery Some', b'tray: wired Some(Wired { up: true']:
            guest.wait_for(marker, 90)
        first = settle('the desktop a third time')
        for marker in [b'service oscar-tray: a new program was shipped; stopping the old one', b'tray: stopping, as asked',
                       b'service oscar-tray: start 2, shipped', b'tray: started, run 2']:
            guest.wait_for(marker, 120)
        if b'did not stop when asked' in guest.output:
            raise RuntimeError('the tray did not leave when init asked it to')
        deadline = time.monotonic() + 40
        while guest.output.count(b'tray: battery Some') < 2 or guest.output.count(b'tray: wired Some(Wired { up: true') < 2:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the shipped tray did not bring its icons back; see {guest.log}')
            time.sleep(.2)
        again = settle('the shipped tray')
        shot('shipped-tray')
        if [icon(again, index) for index in range(4)] != [icon(first, index) for index in range(4)]:
            raise RuntimeError('the taskbar is not as it was after the tray was replaced')
        click(qmp_path, *BATTERY)
        settle('the shipped tray\'s battery panel', again)
        print('ok a tray shipped to the running desktop replaces the old one through init, icons and panels working', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
        qmp_path.unlink(missing_ok=True)


def recorder(work, accel):
    """The Recorder app against the fake microphone (audiod's mic-fake): Enter presses Record, the microphone state
    goes in use, Enter presses Stop, and `Recording 1.wav` on the disk is a mono 48 kHz WAV of the fake's 1 kHz tone
    as long as the recording ran. A second take becomes `Recording 2.wav`. Needs `cargo build --release --target
    aarch64-unknown-none -p audiod --features native --bin mic-fake` and, in desktop/, the same for oscar-recorder
    (--features app), oscar-launcher and oscar-desktop-native (--features native)."""
    import struct
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    apps = work / 'apps.conf'
    # Recorder has the microphone reach; Notepad, beside it, has files only and gets no microphone handle.
    apps.write_text('recorder oscar-recorder native 320x132 files,microphone Recorder\n')
    conf = ('channel seat\nchannel launch\nchannel services\nchannel micadmin\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            'broker @micadmin=admin/microphone @fsadmin=admin/files @services=view/desktop '
            '%rules/desktop=microphone:microphone,microphone/state:microphone,files:files\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            # The launcher connects a program's services when it starts it: the files must be there by then.
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home\n'
            'require fsready 60000 7265616479\n'
            'native mic-fake @micadmin=services\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            f'native oscar-launcher @launch=windowd @services=services @module/apps.conf=apps '
            f'@module/oscar-recorder=module/oscar-recorder {fonts} %start=recorder\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('mic-fake', NATIVE / 'mic-fake'), ('apps.conf', apps),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-recorder']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, rootfs=False, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    seconds = [3.0, 1.5]
    try:
        guest.wait_for(b'mic-fake: serving microphone and microphone/state', 90)
        guest.wait_for(b'launcher: started oscar-recorder', 90)
        time.sleep(2)
        for take, length in enumerate(seconds, 1):
            # Record is the window's default button: Enter presses it, and Stop after it.
            monitor_command(socket_path, 'sendkey ret')
            guest.wait_for(b'mic-fake: capturing', 20)
            time.sleep(length)
            monitor_command(socket_path, 'sendkey ret')
            guest.wait_for(b'mic-fake: stopped after', 20)
            print(f'ok take {take}: the microphone was in use from Record to Stop', flush=True)
            time.sleep(2)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    tools = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    debugfs = tools / 'debugfs'
    # The guest was stopped without unmounting: each take was synced, so replaying the journal must show it.
    replay = subprocess.run([str(tools / 'e2fsck'), '-fy', str(image)], capture_output=True, text=True)
    if replay.returncode not in (0, 1):
        raise RuntimeError(f'the disk does not check clean after its journal:\n{replay.stdout[-2000:]}')
    listing = subprocess.run([str(debugfs), '-R', 'ls -l /home', str(image)], capture_output=True, text=True).stdout
    if '.saving' in listing:
        raise RuntimeError(f'a temporary file was left behind:\n{listing}')
    for take, length in enumerate(seconds, 1):
        path = work / f'take-{take}.wav'
        subprocess.run([str(debugfs), '-R', f'dump "/home/Recording {take}.wav" {path}', str(image)], capture_output=True)
        data = path.read_bytes() if path.exists() else b''
        path.unlink(missing_ok=True)
        if len(data) < 44 or data[:4] != b'RIFF' or data[8:16] != b'WAVEfmt ':
            raise RuntimeError(f'Recording {take}.wav is not a WAV file ({len(data)} bytes)')
        kind, channels, rate, _, _, bits = struct.unpack_from('<HHIIHH', data, 20)
        size = struct.unpack_from('<I', data, 40)[0]
        if (kind, channels, rate, bits) != (1, 1, 48000, 16) or size != len(data) - 44:
            raise RuntimeError(f'Recording {take}.wav: format {kind}/{channels}/{rate}/{bits}, {size} of {len(data) - 44} bytes')
        samples = struct.unpack(f'<{size // 2}h', data[44:])
        played = len(samples) / 48000
        if not length - .7 <= played <= length + 1.5:
            raise RuntimeError(f'Recording {take}.wav holds {played:.2f} s for a {length} s recording')
        # The fake's wave: peak 3277, 1 kHz, so 2000 zero crossings a second.
        crossings = sum(1 for a, b in zip(samples, samples[1:]) if (a < 0) != (b < 0))
        if not 3200 <= max(samples) <= 3277 or abs(crossings / played - 2000) > 40:
            raise RuntimeError(f'Recording {take}.wav: peak {max(samples)}, {crossings / played:.0f} crossings a second')
        print(f'ok Recording {take}.wav: {played:.2f} s of the 1 kHz tone, mono 16-bit 48 kHz', flush=True)


def shell_mic(work, accel):
    """A program started from a shell asks for the microphone (unix/probe/mic-level.c opens /dev/microphone): the
    launcher asks the user, and the program gets the microphone only by a yes. Four runs against the fake
    microphone: Escape refuses; Allow Once gives levels; Always Allow gives levels and is remembered in the user's
    files; the fourth run is not asked. Needs what `recorder` needs, without the Recorder."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    tool = home / 'mic-level'
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/mic-level.c'), '-o', str(tool), '-lm'],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    tool.chmod(0o755)
    (home / 'run.sh').write_text(''.join(
        f'echo shellmic: asking {n}\n/disk/mic-level 1 > /disk/out{n} 2>&1\necho shellmic: {n} exit=$?\nsync\n'
        for n in range(1, 5)) + 'echo shellmic: all written\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel micadmin\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            'mount root /disk\n'
            'broker @micadmin=admin/microphone @fsadmin=admin/files @services=view/desktop '
            '%rules/desktop=microphone:microphone,microphone/state:microphone,files:files\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home\n'
            'require fsready 60000 7265616479\n'
            'native mic-fake @micadmin=services\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            # The launcher takes the shell's requests: unixd holds the other end of `unix-grants`.
            f'native oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants {fonts}\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('mic-fake', NATIVE / 'mic-fake'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    # What the user does at each prompt, and what the launcher then logs.
    answers = [(['esc'], b'asked for microphone: Deny'), (['tab', 'tab', 'spc'], b'asked for microphone: Once'),
               (['tab', 'tab', 'tab', 'spc'], b'asked for microphone: Always'), ([], b'has microphone by the standing grant')]
    try:
        guest.wait_for(b'mic-fake: serving microphone and microphone/state', 90)
        for run, (keys, logged) in enumerate(answers, 1):
            guest.wait_for(f'shellmic: asking {run}'.encode(), 60)
            if keys:
                # The prompt's window, opened and drawn.
                time.sleep(4)
                for key in keys:
                    monitor_command(socket_path, f'sendkey {key}')
                    time.sleep(.3)
            guest.wait_for(logged, 30)
            guest.wait_for(f'shellmic: {run} exit={0 if run > 1 else 1}'.encode(), 30)
            print(f'ok run {run}: {logged.decode()}', flush=True)
        guest.wait_for(b'shellmic: all written', 30)
        time.sleep(1)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    tools = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    replay = subprocess.run([str(tools / 'e2fsck'), '-fy', str(image)], capture_output=True, text=True)
    if replay.returncode not in (0, 1):
        raise RuntimeError(f'the disk does not check clean after its journal:\n{replay.stdout[-2000:]}')
    def cat(path):
        return subprocess.run([str(tools / 'debugfs'), '-R', f'cat {path}', str(image)], capture_output=True, text=True).stdout
    if 'not allowed to use the microphone' not in cat('/out1'):
        raise RuntimeError(f'the refused run said: {cat("/out1")!r}')
    for run in (2, 3, 4):
        text = cat(f'/out{run}')
        # The fake's triangle wave peaks at a tenth of full scale: -20.0 dBFS, and -24.8 dBFS RMS.
        if '48000 frames at 48000 Hz, 3 microphones' not in text or text.count('rms -24.8 dBFS, peak -20.0 dBFS') != 3:
            raise RuntimeError(f'run {run} measured: {text!r}')
    if cat('/home/.oscar/permissions') != 'shell microphone allow\n':
        raise RuntimeError(f'the standing grant file holds: {cat("/home/.oscar/permissions")!r}')
    print('ok levels of the fake tone in runs 2 to 4; the standing grant is in the user\'s files', flush=True)


def shell_open(work, accel):
    """The shell's `open APP` (desktop/oscar/open.sh): unixd's /dev/open/APP asks the launcher on `unix-grants`, and the
    launcher starts the app in the session as a click would. `open notepad` starts Notepad and exits 0; an app not in
    the list exits 1. Needs oscar-notepad built for aarch64-unknown-none beside the session and launcher."""
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    shutil.copy(ROOT / 'desktop/oscar/open.sh', home / 'open')
    (home / 'open').chmod(0o755)
    (home / 'run.sh').write_text('echo shellopen: asking\n'
                                 'sh /disk/open notepad; echo shellopen: notepad exit=$?\n'
                                 'sh /disk/open nosuchapp; echo shellopen: nosuchapp exit=$?\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            'mount root /disk\n'
            'broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home\n'
            'require fsready 60000 7265616479\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            f'native oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants @module/oscar-notepad=module/oscar-notepad {fonts}\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-notepad']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image,
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        for line in [b'shellopen: asking', b'launcher: open notepad from a shell', b'launcher: started oscar-notepad',
                     b'shellopen: notepad exit=0', b'launcher: open nosuchapp from a shell', b'no such app',
                     b'shellopen: nosuchapp exit=1']:
            guest.wait_for(line, 90)
            print(f'ok {line.decode()}', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')


def layout(work, accel):
    """Hallow's USB disk moving to the layout every data disk shares (desktop/APPS.md), on a copy of its folders, with
    hallow's own fsd words (desktop/oscar/platforms/hallow.toml). Inode numbers and contents, read on the host with
    debugfs before and after, show each folder renamed and nothing copied, the Wi-Fi store too (hidden from Linux).
    A second boot moves nothing. A disk with one move that can't be made (NEW there already) and one that isn't a
    folder (a link) moves nothing at all, and the log says why."""
    sys.path.insert(0, str(ROOT / 'desktop/tools'))
    import desktop_graph
    words = desktop_graph.platform_data('hallow')['base']['fsd'].split()
    move = next(word for word in words if word.startswith('%move='))
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))

    def debugfs(image, request, write=False):
        result = subprocess.run([str(sbin / 'debugfs'), *(['-w'] if write else []), '-R', request, str(image)],
                                capture_output=True)
        return result.stdout

    def inode(image, path):
        found = re.search(rb'Inode: (\d+)', debugfs(image, f'stat {path}'))
        return int(found[1]) if found else None

    files = {'home/notes.txt': b'the user\'s own notes\n', 'home/Quake/id1/pak0.pak': os.urandom(1 << 20),
             'home/.dross-boot/bootstrap.state': b'state\n', 'oscar/bin/3/oscar-notepad': os.urandom(4096),
             'oscar/apps.conf': b'notepad oscar-notepad native 640x480 files Notepad\n',
             'log/kernel.1.log': b'6,1,0,-;the boot before\n', 'wifi/networks': b'saved network\n'}

    def hallow_disk(name, extra=()):
        tree = work / f'{name}-tree'
        for path, data in files.items():
            target = tree / 'dross-m2' / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        (tree / '.tailscale').mkdir(parents=True)
        (tree / '.tailscale/tailscaled.state').write_text('{}')
        for path in extra:
            (tree / path).mkdir(parents=True)
        image = work / f'{name}.img'
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(tree)], check=True,
                       stdout=subprocess.DEVNULL)
        return image

    def boot(image, phase, checks=''):
        conf = ('channel disk\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
                + f'native fsd @disk=block @root=service %writable=1 %files-root=/home %programs-root=/oscar {move} '
                  '%wifi-root=/wifi\n' + checks + 'reboot\n')
        guest = Guest(work, conf, disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        return bytes(guest.output)

    image = hallow_disk('hallow')
    folders = ['home', 'oscar', 'log', 'wifi']
    before = {path: inode(image, f'/dross-m2/{path}') for path in [*folders, *files]}
    output = boot(image, 'move', 'check /bin/busybox 0 cmp /disk/home/notes.txt /disk/home/notes.txt\n'
                                 'check /bin/busybox 0 test -f /disk/oscar/bin/3/oscar-notepad\n'
                                 'check /bin/busybox 0 test -f /disk/log/kernel.1.log\n'
                                 'check /bin/busybox 0 test ! -e /disk/dross-m2/home\n')
    for folder in folders:
        if f'fsd: layout: renamed /dross-m2/{folder} to /{folder}'.encode() not in output:
            raise RuntimeError(f'move: {folder} was not renamed; see {work / "move.log"}')
    if b'unexpected' in output:
        raise RuntimeError(f'move: unexpected; see {work / "move.log"}')
    after = {path: inode(image, f'/{path}') for path in [*folders, *files]}
    if before != after or None in after.values():
        raise RuntimeError(f'move: inode numbers changed: {before} -> {after}')
    for path, data in files.items():
        if debugfs(image, f'cat /{path}') != data:
            raise RuntimeError(f'move: /{path} differs')
    if inode(image, '/dross-m2/home') is not None or inode(image, '/.tailscale/tailscaled.state') is None:
        raise RuntimeError('move: the old folders remain, or .tailscale moved')
    result = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck: ' + result.stdout + result.stderr)
    print('ok layout: each folder renamed (same inodes and contents), the Wi-Fi store too; e2fsck clean', flush=True)

    output = boot(image, 'again')
    if b'fsd: layout:' in output:
        raise RuntimeError(f'again: the layout step did something; see {work / "again.log"}')
    print('ok layout: a second boot moves nothing', flush=True)

    image = hallow_disk('conflict', extra=['oscar'])
    debugfs(image, 'rm /dross-m2/log/kernel.1.log', write=True)
    debugfs(image, 'rmdir /dross-m2/log', write=True)
    debugfs(image, 'symlink /dross-m2/log /dross-m2/home', write=True)
    # fsd needs its files root to start; it is there, so /dross-m2/home can't move either.
    debugfs(image, 'mkdir /home', write=True)
    before = {path: inode(image, f'/dross-m2/{path}') for path in ['home', 'oscar', 'log', 'wifi']}
    output = boot(image, 'conflict')
    for line in [b'fsd: layout: /dross-m2/home and /home both exist', b'fsd: layout: /dross-m2/oscar and /oscar both exist',
                 b'fsd: layout: /dross-m2/log is not a directory',
                 b'fsd: layout: 3 unexpected; nothing moved, everything is where it was']:
        if line not in output:
            raise RuntimeError(f'conflict: no {line!r}; see {work / "conflict.log"}')
    if b'renamed' in output or before != {path: inode(image, f'/dross-m2/{path}') for path in before}:
        raise RuntimeError(f'conflict: something moved; see {work / "conflict.log"}')
    print('ok layout: with a folder already there and a link, nothing moves and the log says why', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--keep', type=Path, help='a directory for logs and images, kept afterwards')
    parser.add_argument('tests', nargs='*', default=['block', 'network', 'desktop'])
    args = parser.parse_args()
    for name in args.tests:
        with tempfile.TemporaryDirectory(prefix=f'virtio-{name}-') as temporary:
            work = Path(temporary)
            if args.keep:
                work = args.keep / name
                shutil.rmtree(work, ignore_errors=True)
                work.mkdir(parents=True)
            {'block': block, 'format': formatted, 'network': network, 'desktop': desktop,
             'two-links': two_links, 'wifi-only': wifi_only, 'tray': tray, 'recorder': recorder, 'shell-mic': shell_mic, 'shell-open': shell_open, 'layout': layout}[name](work, args.accel)
    print('PASS: virtiod', flush=True)


if __name__ == '__main__':
    main()
