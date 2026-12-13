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
           0x0c01: 'Set_Event_Mask', 0x0c45: 'Write_Inquiry_Mode', 0x1002: 'Read_Local_Supported_Commands',
           0x0405: 'Create_Connection', 0x0406: 'Disconnect', 0x0409: 'Accept_Connection_Request',
           0x040a: 'Reject_Connection_Request', 0x040b: 'Link_Key_Request_Reply',
           0x040c: 'Link_Key_Request_Negative_Reply', 0x040d: 'PIN_Code_Request_Reply',
           0x040e: 'PIN_Code_Request_Negative_Reply', 0x0411: 'Authentication_Requested',
           0x0413: 'Set_Connection_Encryption', 0x0c1a: 'Write_Scan_Enable'}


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
        # What the made-up devices remember across the module's power cycles, as a real keyboard does: the link key
        # each paired with (address -> key), not the PIN.
        self.bonds = {}
        self.pair_test = False
        self.counts = {}        # classic events for the verdict: pin_ok, key_ok, encrypted, boot, reports...
        self.reset_state()

    def reset_state(self):
        self.events = []        # 16-byte interrupt pieces waiting for the guest to poll
        self.receiving = False
        self.bulk_in = {}       # id -> (endpoint, length): none is held (see `packet`)
        self.timers = []
        self.inquiring = False
        self.links = {}         # handle -> Link
        self.acl_out = []       # pieces of ACL packets for the host, each one bulk IN packet
        self.scan = 0           # Write_Scan_Enable: bit 1 page scan
        self.paging = set()     # bonded devices asking to connect
        self.next_handle = 0x0b

    # The wire.
    def send(self, kind, packet_id, payload=b''):
        self.conn.sendall(struct.pack('<III', kind, len(payload), packet_id & 0xffffffff) + payload)

    def plug(self):
        self.orders.put('plug')

    def pull(self):
        self.orders.put('pull')

    def count(self, what, n=1):
        self.counts[what] = self.counts.get(what, 0) + n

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
                # QEMU's OHCI has one transfer in flight for the whole controller: a read held here would stop its
                # events and commands too. What is waiting goes now; with nothing, an empty packet ends the read.
                piece = self.acl_out.pop(0) if self.acl_out else b''
                self.send(BULK_PACKET, packet_id, struct.pack('<BBHI', endpoint, SUCCESS, len(piece), 0) + piece)
            else:
                self.send(BULK_PACKET, packet_id, struct.pack('<BBHI', endpoint, SUCCESS, length, 0))
                self.acl_from_host(p[8:8 + length])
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
            if self.pair_test:
                # A different device asks without user consent while discovery is in progress.
                self.event(0x04, FOUND[1][0] + bytes([0x80, 0x05, 0, 1]))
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
        elif opcode == 0x0c1a:
            self.scan = params[0]
            self.complete(opcode, bytes([0]))
            self.page_host()
        elif opcode in (0x0c24, 0x0c13, 0x0c18, 0x0c20, 0x0c05, 0x0c16):
            self.complete(opcode, bytes([0]))
        elif opcode in CLASSIC:
            self.classic(opcode, params)
        else:
            # What a 1.1 controller says to every command it doesn't have: LE's, Set_Event_Mask's mask bits aside.
            self.complete(opcode, bytes([0x01]))

    def inquiry_complete(self):
        if self.inquiring:
            self.inquiring = False
            self.event(0x01, bytes([0]))

    # Connections to the made-up devices, as a 1.1 controller and a legacy keyboard or mouse make them.
    def link_to(self, address):
        return next((l for l in self.links.values() if l.peer == address), None)

    def connection_complete(self, address, incoming):
        handle, self.next_handle = self.next_handle, self.next_handle + 1
        link = self.links[handle] = Link(handle, address, incoming)
        self.event(0x03, struct.pack('<BH', 0, handle) + address + bytes([1, 0]))
        if incoming:
            # The device authenticates: its controller asks this host for the key.
            self.later(0.2, lambda: link.handle in self.links and not link.host_auth and self.event(0x17, address))
        return link

    def classic(self, opcode, p):
        address = p[:6]
        peer = next((f for f in FOUND if f[0] == address), None)
        if opcode == 0x0405:                                     # Create_Connection
            self.status(opcode)
            if peer is None:
                self.later(1.0, lambda: self.event(0x03, struct.pack('<BH', 0x04, 0) + address + bytes([1, 0])))
            else:
                self.later(0.2, lambda: self.connection_complete(address, False))
        elif opcode == 0x0409:                                   # Accept_Connection_Request
            self.status(opcode)
            self.paging.discard(address)
            self.count('accepted')
            self.later(0.1, lambda: self.connection_complete(address, True))
        elif opcode == 0x040a:                                   # Reject_Connection_Request
            self.status(opcode)
            self.paging.discard(address)
            self.count('rejected')
            self.later(0.1, lambda: self.event(0x03, struct.pack('<BH', p[6], 0) + address + bytes([1, 0])))
        elif opcode == 0x0411:                                   # Authentication_Requested
            handle = struct.unpack_from('<H', p)[0] & 0x0fff
            self.status(opcode)
            link = self.links.get(handle)
            if link:
                link.host_auth = True
                self.later(0.05, lambda: self.event(0x17, link.peer))
        elif opcode == 0x040b:                                   # Link_Key_Request_Reply
            key = p[6:22]
            self.complete(opcode, bytes([0]) + address)
            link = self.link_to(address)
            good = self.bonds.get(address) == key
            self.count('key_ok' if good else 'key_bad')
            if link and link.host_auth:
                self.later(0.05, lambda: self.event(0x06, struct.pack('<BH', 0 if good else 0x06, link.handle)))
            elif link and good:
                # The device's own authentication passed; it turns encryption on.
                self.later(0.1, lambda: self.encryption(link, True))
            elif link:
                self.later(0.1, lambda: self.disconnect(link, 0x05))
        elif opcode == 0x040c:                                   # Link_Key_Request_Negative_Reply
            self.complete(opcode, bytes([0]) + address)
            link = self.link_to(address)
            if link and link.host_auth:
                self.later(0.05, lambda: self.event(0x16, address))
            elif link:
                self.later(0.1, lambda: self.disconnect(link, 0x06))
        elif opcode == 0x040d:                                   # PIN_Code_Request_Reply
            pin = p[7:7 + p[6]]
            self.complete(opcode, bytes([0]) + address)
            self.later(0.05, lambda: self.check_pin(address, pin))
        elif opcode == 0x040e:                                   # PIN_Code_Request_Negative_Reply
            self.complete(opcode, bytes([0]) + address)
            link = self.link_to(address)
            if link:
                self.later(0.05, lambda: self.event(0x06, struct.pack('<BH', 0x05, link.handle)))
        elif opcode == 0x0413:                                   # Set_Connection_Encryption
            handle, enable = struct.unpack_from('<HB', p)
            self.status(opcode)
            link = self.links.get(handle & 0x0fff)
            if link:
                self.later(0.05, lambda: self.encryption(link, bool(enable)))
        elif opcode == 0x0406:                                   # Disconnect
            handle = struct.unpack_from('<H', p)[0] & 0x0fff
            self.status(opcode)
            link = self.links.get(handle)
            if link:
                self.later(0.05, lambda: self.disconnect(link, 0x16))

    def check_pin(self, address, pin):
        """Refuse the first attempt. A fresh six-digit PIN can be entered on this synthetic keyboard."""
        link = self.link_to(address)
        if link is None:
            return
        keyboard = address == FOUND[0][0]
        if not self.counts.get("pin_refused"):
            self.count("pin_refused")
            self.l2cap_send(link, 0x41, bytes([0xa1,1,0,0,0x1d,0,0,0,0,0]))
            self.event(0x06, struct.pack('<BH', 0x05, link.handle))
        elif keyboard and len(pin) == 6 and pin.isdigit():
            self.count('pin_ok')
            key = os.urandom(16)
            self.bonds[address] = key
            self.event(0x18, address + key + bytes([0]))
            self.event(0x06, struct.pack('<BH', 0, link.handle))
        else:
            self.count('pin_bad')
            self.event(0x06, struct.pack('<BH', 0x05, link.handle))

    def encryption(self, link, on):
        link.encrypted = on
        self.count('encrypted')
        self.event(0x08, struct.pack('<BHB', 0, link.handle, int(on)))
        if on and link.incoming and not link.channels:
            # Back by itself: the device opens its control channel, then its interrupt channel.
            self.later(0.2, lambda: self.l2cap_open(link, 0x11))

    def disconnect(self, link, reason):
        if self.links.pop(link.handle, None):
            self.event(0x05, struct.pack('<BHB', 0, link.handle, reason))

    def page_host(self):
        """A bonded device that lost its host pages it once the host scans for pages again."""
        if not self.scan & 2:
            return
        for address, cls, _ in FOUND:
            if address in self.bonds and self.link_to(address) is None and address not in self.paging:
                self.paging.add(address)
                self.count('paged')
                self.later(1.0, lambda a=address, c=cls: self.event(0x04, a + c.to_bytes(3, 'little') + bytes([1])))

    # ACL and L2CAP: the host's packets come whole or in pieces (packet boundary 2 starts, 1 continues).
    def acl_from_host(self, data):
        if len(data) < 4:
            return
        word, length = struct.unpack_from('<HH', data)
        handle, boundary = word & 0x0fff, (word >> 12) & 3
        self.event(0x13, struct.pack('<BHH', 1, handle, 1))     # Number_Of_Completed_Packets: the buffer is free
        link = self.links.get(handle)
        if link is None:
            return
        link.rx = (link.rx if boundary == 1 else b'') + data[4:4 + length]
        while len(link.rx) >= 4:
            size, cid = struct.unpack_from('<HH', link.rx)
            if len(link.rx) < 4 + size:
                break
            frame, link.rx = link.rx[4:4 + size], link.rx[4 + size:]
            if cid == 1:
                self.signalling(link, frame)
            else:
                self.channel_data(link, cid, frame)

    def l2cap_send(self, link, cid, payload):
        frame = struct.pack('<HH', len(payload), cid) + payload
        packet = struct.pack('<HH', link.handle | 0x2000, len(frame)) + frame
        self.acl_out += [packet[at:at + 64] for at in range(0, len(packet), 64)]

    def signal(self, link, code, data, ident=None):
        if ident is None:
            ident, link.ident = link.ident, link.ident % 255 + 1
        self.l2cap_send(link, 1, struct.pack('<BBH', code, ident, len(data)) + data)

    def l2cap_open(self, link, psm):
        local = link.new_cid()
        link.channels[local] = {'psm': psm, 'remote': None, 'in': False, 'out': False}
        self.signal(link, 0x02, struct.pack('<HH', psm, local))

    def configure(self, link, local):
        channel = link.channels[local]
        self.signal(link, 0x04, struct.pack('<HHBBH', channel['remote'], 0, 0x01, 2, 672))

    def signalling(self, link, frame):
        while len(frame) >= 4:
            code, ident, size = struct.unpack_from('<BBH', frame)
            data, frame = frame[4:4 + size], frame[4 + size:]
            if code == 0x02:                                     # Connection_Request from the host
                psm, remote = struct.unpack_from('<HH', data)
                local = link.new_cid()
                link.channels[local] = {'psm': psm, 'remote': remote, 'in': False, 'out': False}
                self.count(f'host_opened_{psm:#x}')
                self.signal(link, 0x03, struct.pack('<HHHH', local, remote, 0, 0), ident)
                self.configure(link, local)
            elif code == 0x03:                                   # Connection_Response to ours
                remote, local, result, _ = struct.unpack_from('<HHHH', data)
                if local in link.channels and result == 0:
                    link.channels[local]['remote'] = remote
                    self.count(f'host_accepted_{link.channels[local]["psm"]:#x}')
                    self.configure(link, local)
                elif local in link.channels and result != 1:
                    self.count('host_refused')
                    del link.channels[local]
            elif code == 0x04:                                   # Configure_Request
                local, _ = struct.unpack_from('<HH', data)
                channel = link.channels.get(local)
                if channel:
                    self.signal(link, 0x05, struct.pack('<HHH', channel['remote'], 0, 0), ident)
                    channel['in'] = True
                    self.opened(link, local)
            elif code == 0x05:                                   # Configure_Response
                local, _, result = struct.unpack_from('<HHH', data)
                channel = link.channels.get(local)
                if channel and result == 0:
                    channel['out'] = True
                    self.opened(link, local)
            elif code == 0x06:                                   # Disconnection_Request
                local, remote = struct.unpack_from('<HH', data)
                link.channels.pop(local, None)
                self.signal(link, 0x07, struct.pack('<HH', local, remote), ident)
            elif code == 0x08:                                   # Echo_Request
                self.signal(link, 0x09, data, ident)
            elif code == 0x0a:                                   # Information_Request: nothing extra
                self.signal(link, 0x0b, struct.pack('<HH', struct.unpack_from('<H', data)[0], 1), ident)

    def opened(self, link, local):
        channel = link.channels[local]
        if not (channel['in'] and channel['out']):
            return
        if channel['psm'] == 0x11 and link.incoming and not any(c['psm'] == 0x13 for c in link.channels.values()):
            self.l2cap_open(link, 0x13)
        ready = {c['psm'] for c in link.channels.values() if c['in'] and c['out']}
        if {0x11, 0x13} <= ready and not link.hid:
            link.hid = True
            self.count('hid_up')
            self.later(1.0, lambda: self.report(link, 0))
            if self.pair_test and self.counts.get('hid_up') == 3:
                control = next(c['remote'] for c in link.channels.values() if c['psm'] == 0x11)
                self.later(2.0, lambda: self.l2cap_send(link, control, bytes([0x15])))

    def channel_data(self, link, local, frame):
        channel = link.channels.get(local)
        if channel is None or not frame:
            return
        if channel['psm'] == 0x11:
            kind, param = frame[0] >> 4, frame[0] & 0x0f
            if kind == 0x7:                                      # SET_PROTOCOL
                self.count('boot' if param == 0 else 'report_protocol')
                self.l2cap_send(link, channel['remote'], bytes([0x00]))
            elif kind in (0x5, 0x9):                             # SET_REPORT, SET_IDLE
                self.l2cap_send(link, channel['remote'], bytes([0x00]))
            elif kind in (0x4, 0x6, 0x8):                        # GET_*: unsupported here
                self.l2cap_send(link, channel['remote'], bytes([0x03]))
            elif kind == 0x1:
                self.count(f'hid_control_{param}')

    def report(self, link, n):
        """Keys pressed and let go, again and again, while the link is up: the guest's seat reader waits for them.
        The mouse moves and clicks."""
        if link.handle not in self.links or n >= 80:
            return
        interrupt = next((c['remote'] for c in link.channels.values() if c['psm'] == 0x13), None)
        if interrupt is None:
            return
        if link.peer == FOUND[0][0]:
            # a and b on the link Pair made, c and d on the one the keyboard makes itself after the power cycle.
            # Hold a key until the owner loses the radio or Forgets: only the owner can release it.
            key = 6 if link.incoming else 4
            payload = bytes([0xa1, 0x01, 0, 0, key, 0, 0, 0, 0, 0])
        else:
            payload = bytes([0xa1, 0x02, 1 if n % 2 == 0 else 0, 5, 3])
        self.l2cap_send(link, interrupt, payload)
        self.count('reports')
        self.later(0.5, lambda: self.report(link, n + 1))


CLASSIC = (0x0405, 0x0409, 0x040a, 0x0411, 0x040b, 0x040c, 0x040d, 0x040e, 0x0413, 0x0406)


class Link:
    """One ACL link to a made-up device."""

    def __init__(self, handle, peer, incoming):
        self.handle, self.peer, self.incoming = handle, peer, incoming
        self.host_auth = False
        self.encrypted = False
        self.channels = {}      # this side's CID -> psm, the host's CID, configured each way
        self.cid = 0x40
        self.ident = 1
        self.rx = b''
        self.hid = False

    def new_cid(self):
        self.cid += 1
        return self.cid - 1


def main():
    global VERBOSE
    command = sys.argv[1:]
    debug = 0
    scenario = 'power'
    while command and command[0].startswith('--'):
        option, _, value = command.pop(0).partition('=')
        if option == '--redir-debug':
            debug = int(value)
            VERBOSE = debug >= 4
        elif option == '--scenario' and value in ('power', 'pair'):
            scenario = value
        else:
            sys.exit(f'bluetooth-qemu.py: unknown option {option}')
    if len(command) < 4:
        sys.exit('usage: bluetooth-qemu.py [--redir-debug=N] [--scenario=power|pair] ./run-qemu.sh KERNEL BUNDLE LOG '
                 '[QEMU arguments]')
    if scenario == 'pair' and debug:
        sys.exit("packet tracing disabled in pairing tests")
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
    csr.pair_test = scenario == "pair"
    worker = threading.Thread(target=csr.run, daemon=True)
    worker.start()
    process = subprocess.Popen(command + [word.format(debug=debug) for word in DEVICES])
    seen = 0
    switches = []
    pins = []
    while process.poll() is None:
        t = text(log)
        found = re.findall(r'bluetooth-switch-fake: power (on|off)\b', t)
        for state in found[seen:]:
            switches.append(state)
            time.sleep(0.5)
            (csr.plug if state == 'on' else csr.pull)()
        seen = len(found)
        # The authorized BTCT test client confirms only that a display PIN was shown, not its value.
        pins = re.findall(r'keyboard PIN displayed', t)
        time.sleep(0.1)
    status = process.returncode
    if os.path.exists(SOCKET):
        os.unlink(SOCKET)
    check(f'run-qemu.sh exited {status}', status == 0)
    t = text(log)
    if scenario == 'pair':
        pair_verdict(csr, t, switches, pins)
    else:
        power_verdict(csr, t, switches)
    print(f"bluetooth-qemu: {'PASS' if not failures else 'FAIL'}" + ''.join(f'\n  failed: {f}' for f in failures),
          flush=True)
    sys.exit(1 if failures else 0)


def pair_verdict(csr, t, switches, pins):
    """vaio/bluetooth-pair-qemu.conf: one pairing with a typed PIN, then the keyboard back by itself after the power
    cycle and btd's restart, with the key from the store; keys on the seat from both links."""
    check(f'the fake switch went on, off and on ({switches})', switches[:3] == ['on', 'off', 'on'])
    print(f'  csr: packets from QEMU by type: {dict(sorted(csr.received.items()))}', flush=True)
    for n, session in enumerate(csr.sessions):
        print(f'  csr: connection {n + 1}: {", ".join(session)}', flush=True)
    print(f'  csr: counts: {dict(sorted(csr.counts.items()))}', flush=True)
    check(f'the module was plugged twice ({len(csr.sessions)})', len(csr.sessions) >= 2)
    first, second = (csr.sessions + [[], []])[:2]
    check('client saw all explicit display-PIN states', len(pins) == 3)
    for what, session, wanted in [
        ('first: the host connects, authenticates with a PIN and encrypts', first,
         ['Create_Connection', 'Authentication_Requested', 'Link_Key_Request_Negative_Reply', 'PIN_Code_Request_Reply',
          'Set_Connection_Encryption']),
        ('second: page scan on, the keyboard accepted, its key given', second,
         ['Write_Scan_Enable', 'Accept_Connection_Request', 'Link_Key_Request_Reply']),
    ]:
        check(f'{what} ({", ".join(c for c in wanted if c not in session) or "all sent"})',
              all(c in session for c in wanted))
    counts = csr.counts
    for what, ok in [
        ('simulated keyboard accepted both new PINs', counts.get('pin_ok', 0) == 2 and 'pin_bad' not in counts),
        ('the keyboard came back with the key it was paired with', counts.get('key_ok', 0) >= 1 and 'key_bad' not in counts),
        ('the keyboard paged the host after the power cycle and was accepted', counts.get('paged', 0) >= 1 and counts.get('accepted', 0) >= 1),
        ('refused unknown inbound peer', counts.get('rejected') == 2),
        ('encryption on all successful links', counts.get('encrypted', 0) == 3),
        ('the host opened HID control and interrupt on the first link',
         counts.get('host_opened_0x11', 0) + counts.get('host_accepted_0x11', 0) >= 1),
        ('the host accepted the keyboard\'s channels on the second', counts.get('host_accepted_0x13', 0) >= 1),
        ('boot protocol asked on both links', counts.get('boot', 0) >= 2 and 'report_protocol' not in counts),
        ('HID up twice', counts.get('hid_up', 0) >= 2),
        ('reports sent', counts.get('reports', 0) >= 2),
    ]:
        check(what, ok)
    for what, regex, count in [
        ('btd serves, with the switch', r"btd: serving bluetooth/control \(run 1\); power through acpid's switch", 1),
        ('btd: the second run serves', r'btd: serving bluetooth/control \(run 2\)', 1),
        ('btd: start-ups', r'btd: HCI start-up done', 2),
        ('the check: pairing a keyboard', r'pairing a keyboard', 1),
        ('the check: paired and connected', r'paired: connected', 1),
        ('the check: btd restarted', r'btd restarted', 1),
        ('the check: the keyboard came back', r'back after \d+ s, paired true', 1),
        ('the check: PASS', r'(^|: )PASS\r?$', 1),
        ('held key cleared on power off', r'held key cleared when radio switched off', 1),
        ('virtual-cable unplug persisted the revocation', r'virtual cable unplug released input and removed the stored bond', 1),
        ('input and revocation on new run', r'Forget released held key and revoked connection', 1),
        ('failed pairing retained nothing', r'authentication failure left no bond', 1),
        ('init: all checks passed', r'all checks passed', 1),
    ]:
        n = len(re.findall(regex, t, re.M))
        check(f'{what}: {n} of {count}', n >= count)
    check('no LE command, no Set_Event_Mask',
          not any(c.startswith('LE ') or c == 'Set_Event_Mask' for s in csr.sessions for c in s))
    for regex in LEAKS:
        check(f'not in the log: {regex}', re.search(regex, t) is None)
    for key in csr.bonds.values():
        forms = [key.hex(), key[::-1].hex(), ' '.join(f'{b:02x}' for b in key), ' '.join(f'{b:02x}' for b in key[::-1])]
        check('no link key in the log', not any(f in t.lower() for f in forms + [f[:8] for f in forms[:2]]))
    for line in re.findall(r'^.*(?:btd: failed|FAIL|did not finish).*$', t, re.M):
        print(f'  {line}')


def power_verdict(csr, t, switches):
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


if __name__ == '__main__':
    main()
