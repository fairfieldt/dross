#!/usr/bin/env python3
"""CDC-ECM on usbd's OHCI engine in QEMU (pci-ohci and usb-net), driven through QMP from beside QEMU: i586/run-remote.sh
runs this with RUNNER on the KVM host in place of run-qemu.sh, which it then runs itself with the scenario's devices.

  RUNNER='user/usbd/tests/ohci-ecm-qemu.py SCENARIO' i586/run-remote.sh HOST DIR BUNDLE LOG
  (there: python3 -I ohci-ecm-qemu.py SCENARIO ./run-qemu.sh KERNEL BUNDLE LOG [extra QEMU arguments])

The bundle is user/usbd/tests/ohci-ecm-hub.conf (scenarios `hub` and `root`) or ohci-ecm-two.conf (`two`), with
pcid, usbd, usbd-check, ecm-check and unix-netd. Nothing network-shaped is on the bus at the start: a hub on root port 1
with a keyboard (1.1) and a mouse (1.2) behind it, as the VAIO's AX88179 sits behind its own hub with a flash drive.
Once usbd says `input ready`, this plugs QEMU's usb-net in and, as ecm-check asks (`STEP pull`, `STEP plug`), pulls it
and plugs it again:

The bridge's stand-in has the Raspberry Pi bridge's MAC (02:56:41:49:4f:02, the host side's) and network: a QEMU user
network 192.168.78.0/24 whose router is .1 and whose DHCP leases start at .10 (the Pi's dnsmasq: .10 to .50).

- hub: at hub port 1.3, beside the keyboard and the mouse (the VAIO's Pi in the AX88179's hub).
- root: on root port 2 (the Pi in the VAIO's one port, no cable).
- two: the cable's stand-in at 1.3 on a network of its own (192.168.77.0/24, the guest's fixed .2, the host .1), then
  the bridge's at 1.4: two adapters on one usbd, netd's links 1 and 2.

Beside QEMU it serves what ecm-check reaches at 192.168.78.1 (and 192.168.77.1), QEMU's user network's way to this
host's loopback: TCP on 47011 ('U' and a length: the bytes' FNV-1a back; 'D' and a length: a pattern) and a UDP echo
on 47012. ecm-check's DNS lookup goes to QEMU's DNS server for that network (.3), which asks this host's. Then it
types `a` and `b` on the keyboard behind the hub and moves and clicks the mouse there, which usbd-check must get, so
input still works after it all. Exit status 0 only if the run passed and every expected line came; the numbers are printed.
"""
import json, os, re, socket, socketserver, struct, subprocess, sys, threading, time

TCP_PORT, UDP_PORT = 47011, 47012
OHCI = ['-device', 'pci-ohci,id=ohci,addr=4']
HUB = ['-device', 'usb-hub,bus=ohci.0,port=1,id=hub', '-device', 'usb-kbd,bus=ohci.0,port=1.1,id=kbd',
       '-device', 'usb-mouse,bus=ohci.0,port=1.2,id=mouse']
PLACE = {'hub': '1.3', 'root': '2', 'two': '1.4'}
SEED = 0x5a

failures = []


def check(what, ok):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        failures.append(what)
    return ok


def pattern(start, length, seed):
    return bytes(((at ^ (at >> 8) ^ (at >> 16)) & 0xff) ^ seed for at in range(start, start + length))


def fnv(h, data):
    for b in data:
        h = ((h ^ b) * 0x01000193) & 0xffffffff
    return h


class Transfers(socketserver.BaseRequestHandler):
    """'U' + length: read that many bytes, answer their FNV-1a. 'D' + length: send the pattern ecm-check expects."""
    def handle(self):
        s = self.request
        s.settimeout(300)
        f = s.makefile('rb')
        while True:
            head = f.read(9)
            if len(head) < 9:
                return
            op, length = head[:1], struct.unpack('<Q', head[1:])[0]
            if op == b'U':
                h, left, started = 0x811c9dc5, length, time.monotonic()
                while left:
                    chunk = f.read(min(left, 65536))
                    if not chunk:
                        return
                    h = fnv(h, chunk)
                    left -= len(chunk)
                print(f'host: {length} bytes up in {time.monotonic() - started:.2f} s', flush=True)
                s.sendall(struct.pack('<I', h))
            elif op == b'D':
                started = time.monotonic()
                for at in range(0, length, 65536):
                    s.sendall(pattern(at, min(65536, length - at), SEED ^ 0xff))
                print(f'host: {length} bytes down queued in {time.monotonic() - started:.2f} s', flush=True)
            else:
                return


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        data, s = self.request
        s.sendto(data, self.client_address)


class TcpServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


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

    def wait(self, regex, count=1, timeout=180, what=None):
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
            # The guest ends its run, and QEMU, once it has seen what it waits for: the log decides.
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
        """The mouse behind the hub: a move and a left click, which usbd-check waits for with the keys."""
        self.call('input-send-event', events=[{'type': 'rel', 'data': {'axis': 'x', 'value': 20}},
                                              {'type': 'rel', 'data': {'axis': 'y', 'value': 10}}])
        time.sleep(0.3)
        for down in (True, False):
            self.call('input-send-event', events=[{'type': 'btn', 'data': {'down': down, 'button': 'left'}}])
            time.sleep(0.2)


def plug(q, scenario, place, netdev, id, mac):
    port = place
    q.call('device_add', driver='usb-net', bus='ohci.0', port=port, netdev=netdev, id=id, mac=mac)
    print(f'{time.strftime("%H:%M:%S")} plugged {id} ({mac}) at {port}', flush=True)


def scenario_run(name, log, q):
    log.wait(r'usbd: input ready')
    log.wait(r'usbd: ohci 00:04\.0 port 1\.1: keyboard ready')
    log.wait(r'usbd: ohci 00:04\.0 port 1\.2: mouse ready')
    log.wait(r'usbd: ohci 00:04\.0: Ethernet channels: ethernet')
    time.sleep(2)
    pi_mac = '02:56:41:49:4f:02'
    q.call('netdev_add', type='user', id='pi', net='192.168.78.0/24', host='192.168.78.1', dhcpstart='192.168.78.10')
    if name == 'two':
        q.call('netdev_add', type='user', id='cable', net='192.168.77.0/24', host='192.168.77.1',
               dhcpstart='192.168.77.100')
        plug(q, name, '1.3', 'cable', 'cable', '52:54:00:12:34:56')
        log.wait(r'usbd: ohci 00:04\.0 port 1\.3: CDC-ECM Ethernet on ethernet,', what='the cable stand-in is link 1')
        log.wait(r'netd: first NIC')
        plug(q, name, '1.4', 'pi', 'pi', pi_mac)
        log.wait(r'usbd: ohci 00:04\.0 port 1\.4: CDC-ECM Ethernet on ethernet2,', what='the bridge stand-in is link 2')
        log.wait(r'netd: link 2 NIC')
    else:
        plug(q, name, PLACE[name], 'pi', 'pi', pi_mac)
        place = re.escape(PLACE[name])
        log.wait(rf'usbd: ohci 00:04\.0 port {place}: address \d+, [0-9a-f]{{4}}:[0-9a-f]{{4}}, full speed, 0 supported HID interface\(s\), '
                 r'CDC-ECM Ethernet \(configuration 1\)', what=f'usb-net found late at {PLACE[name]}, its ECM configuration chosen')
        log.wait(rf'usbd: ohci 00:04\.0 port {place}: CDC-ECM Ethernet on ethernet2,')
        log.wait(r'netd: link 2 NIC')
        log.wait(r'ecm-check: STEP pull', timeout=300)
        q.call('device_del', id='pi')
        print(f'{time.strftime("%H:%M:%S")} pulled pi', flush=True)
        log.wait(r'usbd: cdc-ecm on ethernet2: removed', what='usbd let the adapter go')
        log.wait(r'ecm-check: STEP plug', timeout=120)
        time.sleep(1)
        plug(q, name, PLACE[name], 'pi', 'pi', pi_mac)
        log.wait(rf'usbd: ohci 00:04\.0 port {place}: CDC-ECM Ethernet on ethernet2,', count=2,
                 what='the same adapter again on ethernet2')
    log.wait(r'ecm-check (PASS|FAIL)', timeout=600)
    time.sleep(2)
    q.key('a')
    q.key('b')
    q.point()


def numbers(text):
    for pattern_ in [r'ecm-check: [^\n]*', r'ok   [^\n]*', r'FAIL [^\n]*', r'usbd: cdc-ecm on [^\n]*', r'usbd: [^\n]*CDC-ECM[^\n]*',
                     r'netd: (?:first NIC|link 2|NIC|DHCP|lease|DNS)[^\n]*', r'usbd: ohci 00:04\.0[^\n]*(?:removed|root port|QEMU)[^\n]*']:
        for line in re.findall(pattern_, text):
            print(f'  | {line.strip()}')


def main():
    name, command = sys.argv[1], sys.argv[2:]
    if name not in PLACE or len(command) < 4:
        sys.exit(f'usage: ohci-ecm-qemu.py {"|".join(PLACE)} ./run-qemu.sh KERNEL BUNDLE LOG [QEMU arguments]')
    tcp = TcpServer(('127.0.0.1', TCP_PORT), Transfers)
    udp = socketserver.ThreadingUDPServer(('127.0.0.1', UDP_PORT), Echo)
    for server in (tcp, udp):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    log_path = command[3]
    qmp_path = 'ohci-ecm-qmp.sock'
    if os.path.exists(qmp_path):
        os.unlink(qmp_path)
    process = subprocess.Popen(command + ['-nic', 'none'] + OHCI + HUB + ['-qmp', f'unix:{qmp_path},server=on,wait=off'])
    log = Log(log_path, process)
    try:
        q = Qmp(qmp_path, process)
        scenario_run(name, log, q)
        log.wait(r'usbd-check PASS', timeout=120)
    except Exception as e:  # the guest's run decides; a dead QMP socket is reported with the rest
        check(f'scenario {name} ran to its end ({type(e).__name__}: {e})', False)
    status = process.wait()
    text = log.text()
    check(f'run-qemu.sh exited {status}', status == 0)
    check('ecm-check passed', 'ecm-check PASS' in text)
    check('no FAIL line from the guest', not re.search(r'(usbd|ecm)-check: FAIL|^FAIL', text, re.M))
    check('no unrecoverable controller error', 'unrecoverable error' not in text)
    check('no panic', 'panicked' not in text and 'user fault' not in text)
    numbers(text)
    halts = re.findall(r'usbd: (ohci .*halted.*)', text)
    print(f'{len(halts)} endpoint halts logged' + ''.join(f'\n  {h}' for h in halts[:10]))
    print(f"{name}: {'PASS' if not failures else 'FAIL'}" + ''.join(f'\n  failed: {f}' for f in failures), flush=True)
    sys.exit(1 if failures else 0)


main()
