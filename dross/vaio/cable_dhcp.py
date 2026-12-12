#!/usr/bin/env python3
"""DHCP on the direct cable to the VAIO, from the controller, for Dross's start.

Dross's netd takes its address by DHCP (`dhcp 1`), as on any network, but the cable from the controller's en14 to the
VAIO's USB Ethernet adapter has no server on it: XP has its address there set by hand (HOST, 192.168.77.2), and
en14 is 192.168.77.1/24, also by hand. While `cargo xtask run vaio` waits for Dross to answer on SSH, this answers the
adapter's DHCP with XP's address, so Dross is at the same place XP is: OFFER and ACK, broadcast on en14 only
(IP_BOUND_IF), no router and no DNS, and only to that adapter's MAC (`run` reads it from XP's ipconfig): other
clients ask on en14 too (a virtual machine's interface on the controller, 2e:44:e6:...). The lease is a day, longer than a session, so netd keeps the address after this
has stopped answering (it renews at half the lease and gives the address up only when the lease ends).

An unprivileged process binds port 67 on macOS (since 10.14). Nothing else here serves DHCP: on another server
already bound to the port (Internet Sharing's bootpd), `serve` fails with the bind's error and changes nothing.

Run alone for a test: python3 vaio/cable_dhcp.py [--seconds N]; it prints each request and what it answered."""
import argparse
import socket
import struct
import sys
import threading
import time

INTERFACE = 'en14'
SERVER = '192.168.77.1'
CLIENT = '192.168.77.2'
MASK = '255.255.255.0'
LEASE = 24 * 3600
MAGIC = b'\x63\x82\x53\x63'
IP_BOUND_IF = 25    # macOS <netinet/in.h>: sends and receives only on this interface
DISCOVER, OFFER, REQUEST, DECLINE, ACK, NAK, RELEASE = 1, 2, 3, 4, 5, 6, 7


def options(data):
    """The options of a BOOTP message after the magic cookie, as {tag: bytes}; {} for one that isn't DHCP."""
    if len(data) < 240 or data[236:240] != MAGIC:
        return {}
    found, at = {}, 240
    while at < len(data):
        tag = data[at]
        if tag == 255:
            break
        if tag == 0:
            at += 1
            continue
        if at + 1 >= len(data):
            break
        n = data[at + 1]
        found[tag] = data[at + 2:at + 2 + n]
        at += 2 + n
    return found


def reply(request, client=CLIENT, server=SERVER, mask=MASK, lease=LEASE):
    """The answer to one client message as (DHCP message type, bytes), or None for one this doesn't answer: OFFER for
    DISCOVER; for REQUEST, ACK when it asks for CLIENT (from us, or from no server in particular: INIT-REBOOT and
    renewals), NAK when it asks for another address, nothing when it chose another server."""
    if len(request) < 240 or request[0] != 1 or request[1] != 1 or request[2] != 6:
        return None
    found = options(request)
    kind = found.get(53, b'\0')[0]
    ours = socket.inet_aton(server)
    if kind == DISCOVER:
        answer = OFFER
    elif kind == REQUEST:
        if 54 in found and found[54] != ours:
            return None
        asked = found.get(50) or request[12:16]
        answer = ACK if asked == socket.inet_aton(client) else NAK
    else:
        return None
    out = bytearray(240)
    out[0:4] = b'\x02\x01\x06\x00'
    out[4:8] = request[4:8]                  # xid
    out[10:12] = request[10:12]              # flags: the client's broadcast bit
    out[12:16] = request[12:16]              # ciaddr
    if answer != NAK:
        out[16:20] = socket.inet_aton(client)   # yiaddr
    out[28:44] = request[28:44]              # chaddr
    out[236:240] = MAGIC
    opts = bytes([53, 1, answer, 54, 4]) + ours
    if answer != NAK:
        opts += bytes([1, 4]) + socket.inet_aton(mask) + bytes([51, 4]) + struct.pack('!I', lease)
    data = bytes(out) + opts + b'\xff'
    return answer, data + bytes(max(0, 300 - len(data)))    # BOOTP's 300 bytes at least (RFC 1542)


def mac(request):
    return ':'.join(f'{b:02x}' for b in request[28:34])


def open_socket(interface=INTERFACE):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
    s.setsockopt(socket.IPPROTO_IP, IP_BOUND_IF, socket.if_nametoindex(interface))
    s.bind(('', 67))
    s.settimeout(1)
    return s


NAMES = {DISCOVER: 'DISCOVER', OFFER: 'OFFER', REQUEST: 'REQUEST', DECLINE: 'DECLINE', ACK: 'ACK', NAK: 'NAK',
         RELEASE: 'RELEASE'}


def serve(stop, log=print, interface=INTERFACE, clients=None):
    """Answers on INTERFACE until the threading.Event STOP is set, only the MACs in CLIENTS if it is given (others on
    the link, such as a virtual machine's interface on the controller, are left alone). Returns the list of (time,
    MAC, what was asked, what was answered) it saw."""
    seen, strangers = [], set()
    with open_socket(interface) as s:
        while not stop.is_set():
            try:
                request, _ = s.recvfrom(1500)
            except socket.timeout:
                continue
            asked = NAMES.get(options(request).get(53, b'\0')[0], '?')
            if clients is not None and mac(request) not in clients:
                if mac(request) not in strangers:
                    strangers.add(mac(request))
                    log(f'cable_dhcp: {asked} from {mac(request)}: not the VAIO\'s adapter; left to others')
                seen.append((time.time(), mac(request), asked, None))
                continue
            answered = reply(request)
            if answered is None:
                seen.append((time.time(), mac(request), asked, None))
                log(f'cable_dhcp: {asked} from {mac(request)}: not answered')
                continue
            kind, data = answered
            ciaddr = socket.inet_ntoa(request[12:16])
            # A renewal comes from an address the client has; everything else goes to the link's broadcast address.
            target = ciaddr if ciaddr != '0.0.0.0' else '255.255.255.255'
            try:
                s.sendto(data, (target, 68))
            except OSError as e:
                # The link goes down and up as the machine switches off and on, and the adapter's driver starts: the
                # client asks again.
                seen.append((time.time(), mac(request), asked, None))
                log(f'cable_dhcp: {asked} from {mac(request)}: {NAMES[kind]} not sent ({e})')
                continue
            seen.append((time.time(), mac(request), asked, NAMES[kind]))
            log(f'cable_dhcp: {asked} from {mac(request)}: {NAMES[kind]} {CLIENT if kind != NAK else ""}'.rstrip())
    return seen


class Server:
    """`serve` on a thread, for as long as a `with` block lasts."""
    def __init__(self, log=print, interface=INTERFACE, clients=None):
        self.stop, self.seen, self.error = threading.Event(), [], None
        self.log, self.interface, self.clients = log, interface, clients

    def _run(self):
        try:
            self.seen = serve(self.stop, self.log, self.interface, self.clients)
        except OSError as e:
            self.error = e
            self.log(f'cable_dhcp: not answering DHCP on {self.interface}: {e}')

    def __enter__(self):
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.stop.set()
        self.thread.join(5)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--seconds', type=int, default=600, help='how long to answer (default 600)')
    parser.add_argument('--interface', default=INTERFACE)
    parser.add_argument('--client', action='append', help='answer only this MAC (aa:bb:cc:dd:ee:ff); repeatable')
    args = parser.parse_args()
    clients = {c.lower() for c in args.client} if args.client else None
    with Server(interface=args.interface, clients=clients) as server:
        deadline = time.monotonic() + args.seconds
        while time.monotonic() < deadline and server.thread.is_alive():
            time.sleep(1)
    if server.error:
        sys.exit(1)


if __name__ == '__main__':
    main()
