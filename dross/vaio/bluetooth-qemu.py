#!/usr/bin/env python3
"""vaio/bluetooth-qemu.conf's run, beside QEMU on the KVM host: i586/run-remote.sh runs this with RUNNER in
run-qemu.sh's place, and this runs run-qemu.sh with the VAIO's two OHCI controllers (00:0f.0 and 00:14.0), a keyboard
on 00:0f.0's root port 1 (where the VAIO has its Memory Stick reader) and a usb-redir device on its root port 2, whose
other end is this script: a CSR Bluetooth 1.1 controller, USB 044e:3001 as the VAIO's module, spoken over the usbredir
protocol (usbredirproto.h, 0.7). QEMU has no Bluetooth of its own.

  RUNNER='vaio/bluetooth-qemu.py' TIMEOUT=300 i586/run-remote.sh HOST DIR bt-qemu LOG
  (there: python3 -I bluetooth-qemu.py [--redir-debug=N] ./run-qemu.sh KERNEL BUNDLE LOG)

--redir-debug=N sets usb-redir's own log level (QEMU's stderr; 4 shows every packet) and has this script note every
control request it is sent.

The module is on the bus only while its supply is: the script plugs it half a second after the guest's
bluetooth-switch-fake logs `power on` and pulls it half a second after `power off`, as the VAIO's root port 2 shows it.
It answers HCI as a CSR 1.1 controller does (version 1.1, manufacturer 10, no LE: LE commands and anything it doesn't
know get "unknown command"); an inquiry finds two made-up devices, a keyboard and a mouse, without RSSI, and a name
request names them. Then it judges the log: two arrivals, two start-ups, two discoveries of two devices, two
departures, the check's PASS; no LE command and no Set_Event_Mask sent to the controller; neither device's address
nor name in the log; and it prints btd's and usbd-0f's resident size from the kernel's memory census, with the radio
on and off. `ok`/`FAIL` lines; exit status 0 only if all held.
"""
import os, queue, re, select, socket, struct, subprocess, sys, threading, time

SOCKET = 'bt-csr.sock'
DEVICES = ['-nic', 'none',
           '-device', 'pci-ohci,id=ohci0,addr=0x0f', '-device', 'pci-ohci,id=ohci1,addr=0x14',
           '-device', 'usb-kbd,bus=ohci0.0,port=1',
           '-chardev', f'socket,id=csr,path={SOCKET}',
           '-device', 'usb-redir,chardev=csr,id=csr,bus=ohci0.0,port=2,debug={debug}']
VERBOSE = False
CYCLES = 2
# The module's own address (OUI 00:02:5B, CSR's) and the made-up devices', least significant byte first, as HCI has
# them. None of them may reach the log but the OUI.
OWN = bytes([0xa0, 0xb2, 0xc3, 0x5b, 0x02, 0x00])
FOUND = [
    # (address, class of device, name): a keyboard and a mouse (major class peripheral).
    (bytes([0x01, 0xa1, 0xb2, 0xc3, 0xd4, 0x5a]), 0x002540, b'Script Keyboard 7Q'),
    (bytes([0x02, 0xa1, 0xb2, 0xc3, 0xd4, 0x5a]), 0x002580, b'Script Mouse 7Q'),
]
LEAKS = [r'(?i)c3[:\- ]?b2', r'(?i)b2[:\- ]?c3', r'(?i)d4[:\- ]?c3', r'Script (Keyboard|Mouse)']

failures = []


def check(what, ok):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        failures.append(what)
    return ok


def text(path):
    """The guest's log as its programs wrote it: without log-pages' second showing of it (vaio/bluetooth.conf's)."""
    try:
        with open(path, errors='replace') as f:
            return ''.join(line for line in f if not line.startswith('log-pages: '))
    except OSError:
        return ''


# usbredir (usbredirproto.h). This side is the "host" (usbredirhost's role), QEMU the guest. No 64-bit ids, no bulk
# streams and no 32-bit bulk lengths are offered, so every header is 12 bytes and a bulk packet's 8.
HELLO, CONNECT, DISCONNECT, RESET, INTERFACE_INFO, EP_INFO = 0, 1, 2, 3, 4, 5
SET_CONFIGURATION, GET_CONFIGURATION, CONFIGURATION_STATUS = 6, 7, 8
SET_ALT_SETTING, GET_ALT_SETTING, ALT_SETTING_STATUS = 9, 10, 11
START_INTERRUPT, STOP_INTERRUPT, INTERRUPT_STATUS = 15, 16, 17
CANCEL_DATA, DISCONNECT_ACK = 21, 24
CONTROL_PACKET, BULK_PACKET, INTERRUPT_PACKET = 100, 101, 103
SUCCESS, CANCELLED, STALL = 0, 1, 4
CAPS = (1 << 1) | (1 << 3) | (1 << 4)  # connect_device_version, device_disconnect_ack, ep_info_max_packet_size

DEVICE = bytes([18, 1, 0x10, 0x01, 0xe0, 0x01, 0x01, 64, 0x4e, 0x04, 0x01, 0x30, 0x25, 0x05, 1, 2, 0, 1])
INTERFACES = [
    bytes([9, 4, 0, 0, 3, 0xe0, 0x01, 0x01, 0]),
    bytes([7, 5, 0x81, 3, 16, 0, 1]), bytes([7, 5, 0x82, 2, 64, 0, 0]), bytes([7, 5, 0x02, 2, 64, 0, 0]),
    bytes([9, 4, 1, 0, 2, 0xe0, 0x01, 0x01, 0]),
    bytes([7, 5, 0x83, 1, 0, 0, 1]), bytes([7, 5, 0x03, 1, 0, 0, 1]),
    bytes([9, 4, 1, 1, 2, 0xe0, 0x01, 0x01, 0]),
    bytes([7, 5, 0x83, 1, 9, 0, 1]), bytes([7, 5, 0x03, 1, 9, 0, 1]),
    bytes([9, 4, 2, 0, 0, 0xfe, 0x01, 0x00, 0]),
    bytes([7, 0x21, 0x07, 0x88, 0x13, 0x00, 0x04]),
]
_body = b''.join(INTERFACES)
CONFIG = bytes([9, 2]) + struct.pack('<H', 9 + len(_body)) + bytes([3, 1, 0, 0x80, 50]) + _body
STRINGS = {0: bytes([4, 3, 0x09, 0x04]), 1: 'Script'.encode('utf-16-le'), 2: 'CSR module (usbredir)'.encode('utf-16-le')}


def interface_info():
    count = 3
    numbers = bytes([0, 1, 2]) + bytes(29)
    classes = bytes([0xe0, 0xe0, 0xfe]) + bytes(29)
    subclasses = bytes([1, 1, 1]) + bytes(29)
    protocols = bytes([1, 1, 0]) + bytes(29)
    return struct.pack('<I', count) + numbers + classes + subclasses + protocols


def ep_info():
    types, intervals, interfaces, sizes = [255] * 32, [0] * 32, [0] * 32, [0] * 32
    types[0] = types[16] = 0
    sizes[0] = sizes[16] = 64
    for address, kind, interval, interface, size in [(0x81, 3, 1, 0, 16), (0x82, 2, 0, 0, 64), (0x02, 2, 0, 0, 64),
                                                     (0x83, 1, 1, 1, 0), (0x03, 1, 1, 1, 0)]:
        i = ((address & 0x80) >> 3) | (address & 0x0f)
        types[i], intervals[i], interfaces[i], sizes[i] = kind, interval, interface, size
    return bytes(types) + bytes(intervals) + bytes(interfaces) + struct.pack('<32H', *sizes)


OPCODES = {0x0c03: 'Reset', 0x1001: 'Read_Local_Version_Information', 0x1009: 'Read_BD_ADDR',
           0x1005: 'Read_Buffer_Size', 0x1003: 'Read_Local_Supported_Features', 0x0401: 'Inquiry',
           0x0402: 'Inquiry_Cancel', 0x0419: 'Remote_Name_Request', 0x041a: 'Remote_Name_Request_Cancel',
           0x0c01: 'Set_Event_Mask', 0x0c45: 'Write_Inquiry_Mode', 0x1002: 'Read_Local_Supported_Commands'}


def opname(opcode):
    if opcode >> 10 == 0x08:
        return f'LE 0x{opcode:04x}'
    return OPCODES.get(opcode, f'0x{opcode:04x}')


class Csr:
    """The module on the far end of usb-redir: the USB device and its HCI controller."""

    def __init__(self, listener):
        self.listener = listener
        self.conn = None
        self.inbox = b''
        self.orders = queue.Queue()
        self.connected = False
        self.lock = threading.Lock()
        self.log = []           # what happened, for the verdict
        self.sessions = []      # per connection: the HCI commands, by name
        self.timers = []        # (when, function)
        self.received = {}      # packet type -> count
        self.reset_state()

    def reset_state(self):
        self.events = []        # 16-byte interrupt pieces waiting for the guest to poll
        self.receiving = False
        self.bulk_in = {}       # id -> (endpoint, length), held: this controller sends no ACL data
        self.timers = []
        self.inquiring = False

    # The wire.
    def send(self, kind, packet_id, payload=b''):
        self.conn.sendall(struct.pack('<III', kind, len(payload), packet_id & 0xffffffff) + payload)

    def plug(self):
        self.orders.put('plug')

    def pull(self):
        self.orders.put('pull')

    def run(self):
        self.conn, _ = self.listener.accept()
        version = b'dross vaio/bluetooth-qemu.py'.ljust(64, b'\0')
        self.send(HELLO, 0, version + struct.pack('<I', CAPS))
        while True:
            while not self.orders.empty():
                order = self.orders.get()
                if order == 'plug' and not self.connected:
                    self.reset_state()
                    self.sessions.append([])
                    self.send(INTERFACE_INFO, 0, interface_info())
                    self.send(EP_INFO, 0, ep_info())
                    self.send(CONNECT, 0, struct.pack('<BBBBHHH', 1, 0xe0, 0x01, 0x01, 0x044e, 0x3001, 0x0525))
                    self.connected = True
                    self.note('plugged')
                elif order == 'pull' and self.connected:
                    self.send(DISCONNECT, 0)
                    self.connected = False
                    self.reset_state()
                    self.note('pulled')
            now = time.monotonic()
            due = [t for t in self.timers if t[0] <= now]
            self.timers = [t for t in self.timers if t[0] > now]
            for _, action in due:
                if self.connected:
                    action()
            self.flush()
            ready, _, _ = select.select([self.conn], [], [], 0.01)
            if not ready:
                continue
            data = self.conn.recv(65536)
            if not data:
                self.note('QEMU closed the connection')
                return
            self.inbox += data
            while len(self.inbox) >= 12:
                kind, length, packet_id = struct.unpack_from('<III', self.inbox)
                if len(self.inbox) < 12 + length:
                    break
                payload = self.inbox[12:12 + length]
                self.inbox = self.inbox[12 + length:]
                self.packet(kind, packet_id, payload)

    def note(self, what):
        with self.lock:
            self.log.append(what)
        print(f'  csr: {what}', flush=True)

    def packet(self, kind, packet_id, p):
        self.received[kind] = self.received.get(kind, 0) + 1
        if kind == HELLO:
            self.note(f"QEMU's hello: {p[:64].rstrip(bytes(1)).decode(errors='replace')}")
        elif kind == RESET:
            pass
        elif kind == SET_CONFIGURATION:
            self.send(CONFIGURATION_STATUS, packet_id, bytes([SUCCESS, p[0]]))
            if self.connected:
                self.send(INTERFACE_INFO, 0, interface_info())
                self.send(EP_INFO, 0, ep_info())
        elif kind == GET_CONFIGURATION:
            self.send(CONFIGURATION_STATUS, packet_id, bytes([SUCCESS, 1]))
        elif kind == SET_ALT_SETTING:
            self.send(ALT_SETTING_STATUS, packet_id, bytes([SUCCESS, p[0], p[1]]))
        elif kind == GET_ALT_SETTING:
            self.send(ALT_SETTING_STATUS, packet_id, bytes([SUCCESS, p[0], 0]))
        elif kind == START_INTERRUPT:
            self.receiving = True
            self.send(INTERRUPT_STATUS, packet_id, bytes([SUCCESS, p[0]]))
        elif kind == STOP_INTERRUPT:
            self.receiving = False
            self.send(INTERRUPT_STATUS, packet_id, bytes([SUCCESS, p[0]]))
        elif kind == CANCEL_DATA:
            if packet_id in self.bulk_in:
                endpoint, _ = self.bulk_in.pop(packet_id)
                self.send(BULK_PACKET, packet_id, struct.pack('<BBHI', endpoint, CANCELLED, 0, 0))
        elif kind == DISCONNECT_ACK:
            pass
        elif kind == CONTROL_PACKET:
            self.control(packet_id, p)
        elif kind == BULK_PACKET:
            endpoint, _, length, _ = struct.unpack_from('<BBHI', p)
            if endpoint & 0x80:
                self.bulk_in[packet_id] = (endpoint, length)
            else:
                self.note(f'ACL data of {length} bytes (none expected)')
                self.send(BULK_PACKET, packet_id, struct.pack('<BBHI', endpoint, SUCCESS, length, 0))
        elif kind == INTERRUPT_PACKET:
            endpoint = p[0]
            self.send(INTERRUPT_PACKET, packet_id, struct.pack('<BBH', endpoint, STALL, 0))
        else:
            self.note(f'packet type {kind} ignored')

    def control(self, packet_id, p):
        endpoint, request, requesttype, _, value, index, length = struct.unpack_from('<BBBBHHH', p)
        data = p[10:]
        if VERBOSE:
            self.note(f'control {requesttype:#04x} {request:#04x} value {value:#06x} index {index} length {length}')

        def answer(status, reply=b''):
            reply = reply[:length]
            self.send(CONTROL_PACKET, packet_id,
                      struct.pack('<BBBBHHH', endpoint, request, requesttype, status, value, index,
                                  len(reply) if requesttype & 0x80 else (length if status == SUCCESS else 0)) + reply)

        if requesttype == 0x80 and request == 6:
            kind, number = value >> 8, value & 0xff
            if kind == 1:
                return answer(SUCCESS, DEVICE)
            if kind == 2 and number == 0:
                return answer(SUCCESS, CONFIG)
            if kind == 3 and number in STRINGS:
                s = STRINGS[number]
                return answer(SUCCESS, s if number == 0 else bytes([2 + len(s), 3]) + s)
            return answer(STALL)
        if requesttype in (0x80, 0x81, 0x82) and request == 0:
            return answer(SUCCESS, bytes(2))
        if requesttype == 0x20 and request == 0:
            answer(SUCCESS)
            return self.command(data)
        self.note(f'control {requesttype:#04x} {request:#04x} {value:#06x} stalled')
        return answer(STALL)

    # HCI, as a CSR 1.1 controller.
    def event(self, code, params):
        packet = bytes([code, len(params)]) + params
        self.events += [packet[at:at + 16] for at in range(0, len(packet), 16)]

    def flush(self):
        if not (self.connected and self.receiving):
            return
        while self.events:
            piece = self.events.pop(0)
            self.send(INTERRUPT_PACKET, 0, struct.pack('<BBH', 0x81, SUCCESS, len(piece)) + piece)

    def complete(self, opcode, params):
        self.event(0x0e, bytes([1]) + struct.pack('<H', opcode) + params)

    def status(self, opcode, status=0):
        self.event(0x0f, bytes([status, 1]) + struct.pack('<H', opcode))

    def later(self, seconds, action):
        self.timers.append((time.monotonic() + seconds, action))

    def command(self, data):
        if len(data) < 3:
            self.note(f'a command of {len(data)} bytes')
            return
        opcode, plen = struct.unpack_from('<HB', data)
        params = data[3:3 + plen]
        if self.sessions:
            self.sessions[-1].append(opname(opcode))
        if opcode == 0x0c03:
            self.timers, self.inquiring = [], False
            self.complete(opcode, bytes([0]))
        elif opcode == 0x1001:
            self.complete(opcode, bytes([0, 1]) + struct.pack('<HBHH', 0x01bb, 1, 10, 0x01bb))
        elif opcode == 0x1009:
            self.complete(opcode, bytes([0]) + OWN)
        elif opcode == 0x1005:
            self.complete(opcode, bytes([0]) + struct.pack('<HBHH', 192, 64, 8, 8))
        elif opcode == 0x1003:
            self.complete(opcode, bytes([0, 0xff, 0xff, 0x0f, 0, 0, 0, 0, 0]))
        elif opcode == 0x0401:
            self.status(opcode)
            self.inquiring = True
            for n, (address, cod, _) in enumerate(FOUND):
                result = bytes([1]) + address + bytes([1, 0, 0]) + cod.to_bytes(3, 'little') + struct.pack('<H', 0x1234 + n)
                self.later(0.4 * (n + 1), lambda r=result: self.inquiring and self.event(0x02, r))
            self.later(0.4 * (len(FOUND) + 1), self.inquiry_complete)
        elif opcode == 0x0402:
            self.inquiring = False
            self.complete(opcode, bytes([0]))
        elif opcode == 0x0419:
            self.status(opcode)
            address = params[:6]
            name = next((n for a, _, n in FOUND if a == address), None)
            if name is None:
                self.later(1.0, lambda: self.event(0x07, bytes([0x04]) + address + bytes(248)))
            else:
                self.later(0.2, lambda: self.event(0x07, bytes([0]) + address + name.ljust(248, b'\0')))
        elif opcode == 0x041a:
            self.complete(opcode, bytes([0x12]) + params[:6])
        elif opcode in (0x0c1a, 0x0c24, 0x0c13, 0x0c18, 0x0c20, 0x0c05, 0x0c16):
            self.complete(opcode, bytes([0]))
        else:
            # What a 1.1 controller says to every command it doesn't have: LE's, Set_Event_Mask's mask bits aside.
            self.complete(opcode, bytes([0x01]))

    def inquiry_complete(self):
        if self.inquiring:
            self.inquiring = False
            self.event(0x01, bytes([0]))


def main():
    global VERBOSE
    command = sys.argv[1:]
    debug = 1
    while command and command[0].startswith('--redir-debug='):
        debug = int(command.pop(0).split('=', 1)[1])
        VERBOSE = debug >= 4
    if len(command) < 4:
        sys.exit('usage: bluetooth-qemu.py [--redir-debug=N] ./run-qemu.sh KERNEL BUNDLE LOG [QEMU arguments]')
    log = command[3]
    # A log left by an earlier run in this directory would be read as this run's until QEMU starts it afresh.
    if os.path.exists(log):
        os.rename(log, f'{log}.before-{int(time.time())}')
    if os.path.exists(SOCKET):
        os.unlink(SOCKET)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(SOCKET)
    listener.listen(1)
    csr = Csr(listener)
    worker = threading.Thread(target=csr.run, daemon=True)
    worker.start()
    process = subprocess.Popen(command + [word.format(debug=debug) for word in DEVICES])
    seen = 0
    switches = []
    while process.poll() is None:
        found = re.findall(r'bluetooth-switch-fake: power (on|off)\b', text(log))
        for state in found[seen:]:
            switches.append(state)
            time.sleep(0.5)
            (csr.plug if state == 'on' else csr.pull)()
        seen = len(found)
        time.sleep(0.1)
    status = process.returncode
    if os.path.exists(SOCKET):
        os.unlink(SOCKET)
    check(f'run-qemu.sh exited {status}', status == 0)
    t = text(log)
    check(f'the fake switch went on and off {CYCLES} times ({switches})', switches == ['on', 'off'] * CYCLES)
    print(f'  csr: packets from QEMU by type: {dict(sorted(csr.received.items()))}', flush=True)
    for n, session in enumerate(csr.sessions):
        print(f'  csr: connection {n + 1}: {", ".join(session)}', flush=True)
    check(f'the module was plugged {CYCLES} times ({len(csr.sessions)})', len(csr.sessions) == CYCLES)
    startup = ['Reset', 'Read_Local_Version_Information', 'Read_BD_ADDR', 'Read_Buffer_Size',
               'Read_Local_Supported_Features']
    for n, session in enumerate(csr.sessions):
        check(f'connection {n + 1}: start-up in order', session[:len(startup)] == startup)
        check(f'connection {n + 1}: one inquiry', session.count('Inquiry') == 1)
        check(f'connection {n + 1}: a name asked of each device', session.count('Remote_Name_Request') == len(FOUND))
        check(f'connection {n + 1}: no LE command, no Set_Event_Mask',
              not any(c.startswith('LE ') or c == 'Set_Event_Mask' for c in session))
    for what, regex, count in [
        ('usbd-0f serves hci', r'hci channel: Bluetooth controllers \(class e0/01/01\)', 1),
        ('btd serves, with the switch', r"btd: serving bluetooth/control \(run 1\); power through acpid's switch", 1),
        ('btd hears the supply is off at start', r"btd: acpid says the module's power is off", 1),
        ('usbd-0f takes the HCI function', r'Bluetooth HCI on hci: 044e:3001 release 5\.25, interface 0, events 0x81', CYCLES),
        ('btd: arrivals', r'btd: controller arrived: 044e:3001 release 5\.25, USB full speed', CYCLES),
        ('btd: start-ups', r'btd: HCI start-up done: Reset, Read_Local_Version_Information, Read_BD_ADDR, '
                           r'Read_Buffer_Size, Read_Local_Supported_Features', CYCLES),
        ('btd: version', r'btd: version: HCI 1\.1 \(revision 0x01bb\), LMP 1\.1 \(subversion 0x01bb\), '
                         r'manufacturer 10 \(Cambridge Silicon Radio\)', CYCLES),
        ('btd: features', r'btd: features ff ff 0f 00 00 00 00 00: .*LE no', CYCLES),
        ('btd: buffers', r'btd: buffers: ACL 192 bytes x 8, SCO 64 bytes x 8', CYCLES),
        ('btd: own address by OUI only', r'btd: own address present, OUI 00:02:5B\r?$', CYCLES),
        ('btd: on', r'btd: Bluetooth on \(BR/EDR only\)', CYCLES),
        ('btd: discoveries', r'btd: discovery done: 2 devices answered \(2 BR/EDR, 0 LE\)', CYCLES),
        ('the check: scans', r'scan \d+ ms: 0 LE, 2 BR/EDR devices', CYCLES),
        ('the check: refusals', r'pair and connect refused: ', CYCLES),
        ('usbd-0f: departures', r'bluetooth on hci: 044e:3001 removed.*Gone sent', CYCLES),
        ('btd: departures', r'btd: controller left', CYCLES),
        ('btd: the new run serves', r'btd: serving bluetooth/control \(run 2\)', 1),
        ('the check: new broker connection', r'reconnected to btd after its restart', 1),
        ('the check: cycle 2', r'cycle 2 of 2', 1),
        ('the check: PASS', r'(^|: )PASS\r?$', 1),
        ('init: all checks passed', r'all checks passed', 1),
    ]:
        n = len(re.findall(regex, t, re.M))
        check(f'{what}: {n} of {count}', n >= count)
    for regex in LEAKS:
        check(f'not in the log: {regex}', re.search(regex, t) is None)
    for line in re.findall(r'^.*(?:btd: failed|btd: no controller|did not finish|FAIL at).*$', t, re.M):
        print(f'  {line}')
    # Resident sizes: each census follows its label.
    for label, block in re.findall(r'memory census: (radio on, after a discovery|radio off)(.*?)memory: census: \d+ '
                                   r'processes', t, re.S):
        for name in ['btd', 'usbd']:
            for m in re.findall(rf'memory: census: \d+ ({name}[^:]*): private (\d+) KiB, shared (\d+), bundle (\d+), '
                                rf'page tables (\d+), kernel stacks (\d+)', block):
                print(f'  census ({label}): {m[0]}: private {m[1]} KiB, shared {m[2]}, bundle {m[3]}, '
                      f'page tables {m[4]}, kernel stacks {m[5]}', flush=True)
    print(f"bluetooth-qemu: {'PASS' if not failures else 'FAIL'}" + ''.join(f'\n  failed: {f}' for f in failures),
          flush=True)
    sys.exit(1 if failures else 0)


main()
