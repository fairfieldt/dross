"""cable_dhcp against requests as netd's client (netstack3/dhcp/src/wire.rs `build`) makes them, and its answers
against what that client's `parse` requires: python3 -m unittest vaio.test_cable_dhcp"""
import socket
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cable_dhcp  # noqa: E402

MAC = bytes.fromhex('00500b6c0a01')


def request(kind, ciaddr=b'\0' * 4, requested=None, server=None, xid=0x12345678):
    """The UDP payload netd's client sends: BOOTREQUEST, the broadcast bit before it has an address, options 53, 61,
    50 and 54 when it has them, 12, 55 and 57."""
    p = bytearray(240)
    p[0:4] = b'\x01\x01\x06\x00'
    p[4:8] = struct.pack('!I', xid)
    p[10:12] = struct.pack('!H', 0x8000 if ciaddr == b'\0' * 4 else 0)
    p[12:16] = ciaddr
    p[28:34] = MAC
    p[236:240] = cable_dhcp.MAGIC
    p += bytes([53, 1, kind, 61, 7, 1]) + MAC
    if requested:
        p += bytes([50, 4]) + socket.inet_aton(requested)
    if server:
        p += bytes([54, 4]) + socket.inet_aton(server)
    p += bytes([12, 4]) + b'vaio' + bytes([55, 6, 1, 3, 6, 51, 58, 59, 57, 2, 2, 64, 255])
    return bytes(p)


def parsed(data, xid=0x12345678):
    """What netd's `parse` takes from a reply's UDP payload; AssertionError where it would refuse it."""
    assert len(data) + 28 >= 28 + 240
    assert data[:4] == b'\x02\x01\x06\x00' and data[4:8] == struct.pack('!I', xid) and data[28:34] == MAC
    assert data[236:240] == cable_dhcp.MAGIC
    found = cable_dhcp.options(data)
    assert 53 in found and len(found[53]) == 1 and found[53][0] in (2, 5, 6)
    assert 54 in found and len(found[54]) == 4
    end = 240
    while data[end] != 255:
        end += 2 + data[end + 1] if data[end] else 1
    if 51 in found:
        assert struct.unpack('!I', found[51])[0] > 0
    return found[53][0], socket.inet_ntoa(data[16:20]), found


class CableDhcp(unittest.TestCase):
    def test_discover_gets_xps_address(self):
        kind, data = cable_dhcp.reply(request(cable_dhcp.DISCOVER))
        message, address, found = parsed(data)
        self.assertEqual((kind, message, address), (cable_dhcp.OFFER, 2, '192.168.77.2'))
        self.assertEqual(socket.inet_ntoa(found[54]), '192.168.77.1')
        self.assertEqual(socket.inet_ntoa(found[1]), '255.255.255.0')
        self.assertEqual(struct.unpack('!I', found[51])[0], 24 * 3600)
        self.assertNotIn(3, found)      # no router: the cable is the controller and the VAIO
        self.assertGreaterEqual(len(data), 300)
        self.assertEqual(data[10:12], b'\x80\x00')

    def test_request_for_it_is_acknowledged(self):
        kind, data = cable_dhcp.reply(request(cable_dhcp.REQUEST, requested='192.168.77.2', server='192.168.77.1'))
        self.assertEqual(kind, cable_dhcp.ACK)
        self.assertEqual(parsed(data)[:2], (5, '192.168.77.2'))

    def test_init_reboot_and_renewal(self):
        # INIT-REBOOT: option 50, no server; renewal: ciaddr, neither option.
        for r in (request(cable_dhcp.REQUEST, requested='192.168.77.2'),
                  request(cable_dhcp.REQUEST, ciaddr=socket.inet_aton('192.168.77.2'))):
            kind, data = cable_dhcp.reply(r)
            self.assertEqual(kind, cable_dhcp.ACK)

    def test_another_address_is_refused(self):
        kind, data = cable_dhcp.reply(request(cable_dhcp.REQUEST, requested='10.0.2.15'))
        self.assertEqual(kind, cable_dhcp.NAK)
        self.assertEqual(parsed(data)[:2], (6, '0.0.0.0'))
        self.assertNotIn(51, cable_dhcp.options(data))

    def test_another_servers_offer_and_others_are_left(self):
        self.assertIsNone(cable_dhcp.reply(request(cable_dhcp.REQUEST, requested='192.168.77.2',
                                                   server='192.168.77.9')))
        self.assertIsNone(cable_dhcp.reply(request(cable_dhcp.RELEASE)))
        self.assertIsNone(cable_dhcp.reply(b'\x02' + request(cable_dhcp.DISCOVER)[1:]))   # a reply, not a request
        self.assertIsNone(cable_dhcp.reply(request(cable_dhcp.DISCOVER)[:200]))


class Serving(unittest.TestCase):
    def test_a_send_that_fails_is_logged_and_serving_goes_on(self):
        # Seen on the machine: the VAIO switching off takes en14's link down, and the OFFER's send fails with
        # ENETUNREACH; the client asks again once its adapter's driver is up.
        import threading
        from unittest import mock
        stop = threading.Event()
        requests = [request(cable_dhcp.DISCOVER), request(cable_dhcp.DISCOVER)]
        sent = []

        class Socket:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                pass

            def recvfrom(self, n):
                if not requests:
                    stop.set()
                    raise socket.timeout()
                return requests.pop(0), ('0.0.0.0', 68)

            def sendto(self, data, target):
                if not sent:
                    sent.append(None)
                    raise OSError(51, 'Network is unreachable')
                sent.append(target)

        lines = []
        with mock.patch.object(cable_dhcp, 'open_socket', return_value=Socket()):
            seen = cable_dhcp.serve(stop, lines.append)
        self.assertEqual([s[3] for s in seen], [None, 'OFFER'])
        self.assertIn('not sent', lines[0])
        self.assertEqual(sent[1], ('255.255.255.255', 68))


    def test_only_the_vaios_adapter_is_answered(self):
        import threading
        from unittest import mock
        stop, sent = threading.Event(), []
        stranger = bytearray(request(cable_dhcp.DISCOVER))
        stranger[28:34] = bytes.fromhex('2e44e625268f')
        requests = [bytes(stranger), bytes(stranger), request(cable_dhcp.DISCOVER)]

        class Socket:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                pass

            def recvfrom(self, n):
                if not requests:
                    stop.set()
                    raise socket.timeout()
                return requests.pop(0), ('0.0.0.0', 68)

            def sendto(self, data, target):
                sent.append(data[28:34])

        lines = []
        with mock.patch.object(cable_dhcp, 'open_socket', return_value=Socket()):
            seen = cable_dhcp.serve(stop, lines.append, clients={MAC.hex(':')})
        self.assertEqual(sent, [MAC])
        self.assertEqual([s[3] for s in seen], [None, None, 'OFFER'])
        self.assertEqual(sum('not the VAIO' in line for line in lines), 1)   # said once per stranger


if __name__ == '__main__':
    unittest.main()
