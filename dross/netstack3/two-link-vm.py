#!/usr/bin/env python3
"""One netd with two links on x86_64 QEMU (KVM where /dev/kvm is usable): two e1000s on separate user networks,
wired (10.0.2.0/24) and a second link standing in for Wi-Fi (10.0.3.0/24), both by DHCP. The harness takes links
down and up between two-link-check's steps:

- two-links: wired down moves new connections and DNS to the second link and stops wired connections; wired back is
  preferred again while a second-link connection goes on; second link down stops only its own.
- wifi-only: no wired NIC (its driver finds no device and exits), so the second link carries everything, through
  its link going down and coming back.

The aarch64 equivalents are `aarch64/test-virtio.py two-links wifi-only`. Run from anywhere; logs go to
results/two-link-vm/CASE/ at the repository root.
"""
import argparse, os, shutil, socket, socketserver, subprocess, sys, tarfile, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DROSS = ROOT / 'dross'
HERE = DROSS / 'netstack3'
NATIVE = HERE / 'target/x86_64-unknown-none/release'
NIC = DROSS / 'unix/target/x86_64-unknown-none/release/unix-nic'
# Images and their build: regenerable, shared by the cases.
STAGE = HERE / 'target/two-link-vm'
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
WIRED = ['-netdev', 'user,id=wired', '-device', 'e1000,netdev=wired,mac=52:54:00:00:00:01']
WIFI = ['-netdev', 'user,id=wifi,net=10.0.3.0/24', '-device', 'e1000,netdev=wifi,mac=52:54:00:00:00:02']


def run(*command, **kwargs):
    subprocess.run([str(c) for c in command], check=True, **kwargs)


def build():
    run('cargo', 'build', '--locked', '--release', '--target', 'x86_64-unknown-none', '-p', 'oscar-netd',
        '--bin', 'unix-netd', '--bin', 'two-link-check', cwd=HERE)
    run('cargo', 'build', '--release', '--target', 'x86_64-unknown-none', '-p', 'unix-nic', cwd=DROSS / 'unix')


def firmware():
    for directory in ['/opt/homebrew/share/qemu', '/usr/local/share/qemu', '/usr/share/qemu', '/usr/share/OVMF']:
        for code, variables in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                                ('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd')]:
            if (Path(directory) / code).exists():
                return Path(directory) / code, Path(directory) / variables
    raise SystemExit('OVMF not found')


def echo_server():
    """An echo server on this host's tailnet address, which the guest reaches through QEMU's NAT."""
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10).strip().splitlines()[0]

    class Echo(socketserver.BaseRequestHandler):
        def handle(self):
            while data := self.request.recv(65536):
                self.request.sendall(data)

    socketserver.ThreadingTCPServer.daemon_threads = True
    server = socketserver.ThreadingTCPServer((address, 0), Echo)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Machine:
    def __init__(self, work, conf, devices):
        self.work = work
        (work / 'init.conf').write_text(conf)
        STAGE.mkdir(parents=True, exist_ok=True)
        rootfs = STAGE / 'empty.tar'
        with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
            pass
        seed = STAGE / 'entropy.seed'
        seed.write_bytes(os.urandom(32))
        modules = {'unix-nic': NIC, 'unix-netd': NATIVE / 'unix-netd', 'two-link-check': NATIVE / 'two-link-check',
                   'entropy.seed': seed}
        run(sys.executable, DROSS / 'stage-image.py', '--out', STAGE, '--init-conf', work / 'init.conf', '--rootfs', rootfs,
            '--native-only', '--features', '', *[f'--module={n}={p}' for n, p in modules.items()], cwd=DROSS,
            stdout=subprocess.DEVNULL)
        esp = STAGE / 'esp'
        shutil.rmtree(esp, ignore_errors=True)
        (esp / 'EFI/BOOT').mkdir(parents=True)
        shutil.copy2(STAGE / 'BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
        code, variables = firmware()
        shutil.copy2(variables, STAGE / 'vars.fd')
        self.log = work / 'qemu.log'
        self.monitor = work / 'monitor.sock'
        self.monitor.unlink(missing_ok=True)
        command = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic',
                   '-smp', '4', '-m', '2G', '-device', 'intel-iommu,intremap=off',
                   '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={STAGE}/vars.fd',
                   '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', *devices,
                   '-monitor', f'unix:{self.monitor},server,nowait', '-serial', f'file:{self.log}', '-display', 'none',
                   '-no-reboot']
        (work / 'command.txt').write_text(' '.join(command))
        self.qemu = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def text(self):
        return self.log.read_text(errors='replace') if self.log.exists() else ''

    def step(self, marker, timeout=150):
        deadline = time.monotonic() + timeout
        while marker not in self.text():
            # wifi-only's wired driver is meant to find no e1000 and stop.
            panics = [l for l in self.text().splitlines() if 'panicked at' in l and 'QEMU e1000: NotFound' not in l]
            if 'two-link-check: FAILED' in self.text() or panics:
                raise SystemExit(f'failed before {marker!r}; see {self.log}')
            if self.qemu.poll() is not None:
                raise SystemExit(f'QEMU ended before {marker!r}; see {self.log}')
            if time.monotonic() > deadline:
                raise SystemExit(f'no {marker!r} in {timeout} s; see {self.log}')
            time.sleep(.2)

    def set_link(self, name, up):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(10)
            client.connect(str(self.monitor))
            client.sendall(f'set_link {name} {"on" if up else "off"}\n'.encode())
            reply = b''
            while reply.count(b'(qemu)') < 2:
                reply += client.recv(4096)

    def close(self):
        if self.qemu.poll() is None:
            self.qemu.kill()
            self.qemu.wait()
        self.monitor.unlink(missing_ok=True)


def checks(server, extra):
    address, port = server.server_address
    return (f'native two-link-check @network=network @resolver=resolver %target={address}:{port} %wifi=10.0.3.15'
            + extra + '\n')


def two_links(work, server):
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            'native unix-nic @ethernet=ethernet %index=0\n'
            'native unix-nic @ethernet2=ethernet %index=1\n'
            'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
            '@resolver=native/resolver %dhcp=1 %dhcp2=1\n'
            'wait netready 60000\n' + checks(server, ' %wired=10.0.2.15') + 'sleep 3000000\nreboot\n')
    machine = Machine(work, conf, WIRED + WIFI)
    try:
        machine.step('two-link-check: STEP wired')
        if 'link 2 NIC [52, 54, 00, 00, 00, 02]' not in machine.text():
            raise SystemExit(f'the second link is not the second e1000; see {machine.log}')
        machine.set_link('wired', False)
        machine.step('two-link-check: STEP wifi')
        if 'netd: DNS server 10.0.3.3' not in machine.text():
            raise SystemExit(f'DNS did not move to the second link\'s lease; see {machine.log}')
        print('ok wired down: new connections and DNS by the second link, wired connection stopped', flush=True)
        machine.set_link('wired', True)
        machine.step('two-link-check: STEP wired-again')
        if 'netd: DNS server 10.0.2.3' not in machine.text().split('STEP wifi')[1]:
            raise SystemExit(f'DNS did not return to wired; see {machine.log}')
        print('ok wired back: preferred again, second-link connection kept', flush=True)
        machine.set_link('wifi', False)
        machine.step('two-link-check: PASS')
        print('ok second link down: its connection stopped, wired went on', flush=True)
    finally:
        machine.close()


def wifi_only(work, server):
    # The wired driver looks for a second e1000, finds none and exits, closing netd's wired channel.
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            'native unix-nic @ethernet=ethernet %index=1\n'
            'native unix-nic @ethernet2=ethernet %index=0\n'
            'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
            '@resolver=native/resolver %dhcp2=1\n'
            'wait netready 60000\n' + checks(server, '') + 'sleep 3000000\nreboot\n')
    machine = Machine(work, conf, WIFI)
    try:
        machine.step('two-link-check: STEP wifi-only')
        text = machine.text()
        if 'netd: no Ethernet driver; local sockets until link 2 comes' not in text or 'netd: DNS server 10.0.3.3' not in text:
            raise SystemExit(f'netd did not start without wired and take DNS from the lease; see {machine.log}')
        print('ok no wired link: the second link carries connections and DNS', flush=True)
        machine.set_link('wifi', False)
        machine.step('two-link-check: STEP wifi-down')
        machine.set_link('wifi', True)
        machine.step('two-link-check: PASS')
        print('ok second link down and back', flush=True)
    finally:
        machine.close()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('cases', nargs='*', default=['two-links', 'wifi-only'])
    p.add_argument('--no-build', action='store_true')
    p.add_argument('--out', type=Path, default=ROOT / 'results/two-link-vm')
    a = p.parse_args()
    if not set(a.cases) <= {'two-links', 'wifi-only'}:
        p.error('cases are two-links and wifi-only')
    a.out = a.out.resolve()
    if not a.no_build:
        build()
    server = echo_server()
    try:
        for case in a.cases:
            work = a.out / case
            shutil.rmtree(work, ignore_errors=True)
            work.mkdir(parents=True)
            print(f'{case} ({ACCEL}):', flush=True)
            {'two-links': two_links, 'wifi-only': wifi_only}[case](work, server)
    finally:
        server.shutdown()
    print('PASS: two links', flush=True)


if __name__ == '__main__':
    main()
