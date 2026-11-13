#!/usr/bin/env python3
"""Checks virtiod's devices end to end on QEMU virt, under HVF: an ext4 disk through fsd, across a reboot; fsd making a
new filesystem on a disk that held other bytes; Ethernet through
Netstack3, by SSH from this host into the guest; and the desktop's terminal on the GPU, typed into from the keyboard and
pointed at with the tablet. Needs aarch64/build.sh virtio and unix/build.py --arch aarch64."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

from guest import Guest, ROOT, UNIX, VIRTIOD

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


def same_subnet(work, accel):
    """Both links on one subnet, as wired and Wi-Fi on a home network: two user networks with the same 10.0.2.0/24.
    Wired is static (10.0.2.206), the second link takes 10.0.2.15 by DHCP once it comes up. The host pulls 3 MB through
    each address, before the second link joins and for a minute after, and every transfer must finish quickly.
    (A QEMU hub joining both NICs to one network stalls even with a separate netd per NIC: it holds every port's
    traffic while any one NIC is behind, so it can't stand for a switch here.)"""
    ports = []
    for _ in range(2):
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            ports.append(probe.getsockname()[1])
    wired_port, wifi_port = ports
    monitor = work / 'monitor.sock'
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/network '
              '%ip=10.0.2.206 %prefix=24 %gateway=10.0.2.2 %dhcp2=1\n'
              'wait netready 60000\n'
              'native two-link-check @network=network %listen=7\n'
              'sleep 3000000\nreboot\n')
    # A switch keeps unicast to its own port: a reply that left by the wrong link reaches a network with no such
    # connection, and its pull fails.
    networks = ['-netdev', f'user,id=wired,hostfwd=tcp:127.0.0.1:{wired_port}-10.0.2.206:7',
                '-netdev', f'user,id=wifi,hostfwd=tcp:127.0.0.1:{wifi_port}-10.0.2.15:7']
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=[*networks,
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    payload = os.urandom(3 << 20)

    def pull(port, what):
        started = time.monotonic()
        with socket.create_connection(('127.0.0.1', port), timeout=30) as s:
            s.settimeout(30)
            back = bytearray()
            sender = threading.Thread(target=s.sendall, args=(payload,), daemon=True)
            sender.start()
            while len(back) < len(payload):
                try:
                    chunk = s.recv(1 << 20)
                except TimeoutError:
                    raise RuntimeError(f'{what}: stalled after {len(back)} of {len(payload)} bytes, '
                                       f'{time.monotonic() - started:.1f} s in; see {guest.log}') from None
                if not chunk:
                    raise RuntimeError(f'{what}: connection ended after {len(back)} bytes; see {guest.log}')
                back += chunk
            sender.join()
        seconds = time.monotonic() - started
        if back != payload:
            raise RuntimeError(f'{what}: echo differs')
        return seconds

    times = {'wired before': [], 'wired after': [], 'second after': []}
    try:
        deadline = time.monotonic() + 10
        while not monitor.exists() and time.monotonic() < deadline:
            time.sleep(.05)
        monitor_command(monitor, 'set_link wifi off')
        guest.wait_for(b'two-link-check: listening on 7', 120)
        for _ in range(3):
            times['wired before'].append(pull(wired_port, 'wired before the second link'))
        monitor_command(monitor, 'set_link wifi on')
        guest.wait_for(b'DHCP bound 10.0.2.15/24', 60)
        end = time.monotonic() + 60
        while time.monotonic() < end:
            times['wired after'].append(pull(wired_port, 'wired with the second link up'))
            times['second after'].append(pull(wifi_port, 'the second link'))
        guest.check()
    finally:
        guest.close()
    summary = {k: f'{len(v)} pulls, {min(v):.2f}-{max(v):.2f} s' for k, v in times.items() if v}
    print(f'ok same subnet: {summary}', flush=True)
    (work / 'times.json').write_text(json.dumps(times))
    slow = max(times['wired before'])
    if max(times['wired after'] + times['second after']) > max(5 * slow, 3):
        raise RuntimeError(f'transfers slowed with both links on one subnet: {times}')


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
             'two-links': two_links, 'wifi-only': wifi_only, 'same-subnet': same_subnet}[name](work, args.accel)
    print('PASS: virtiod', flush=True)


if __name__ == '__main__':
    main()
