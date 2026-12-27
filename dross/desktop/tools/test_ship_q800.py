#!/usr/bin/env python3
"""q800 serial B hostlink transport tests: frames, records, restart verification and reconnect, with no VM."""
import contextlib
import hashlib
import io
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

import ship


def record(status, last, kind, state, shipped, number, pid, starts, code, name):
    data = bytearray(96)
    data[:4] = b'ICP1'
    struct.pack_into('<i', data, 4, status)
    data[8] = 2 if last else 1
    data[9], data[10], data[11] = kind, state, int(shipped)
    struct.pack_into('<I', data, 12, number)
    struct.pack_into('<Q', data, 16, pid)
    struct.pack_into('<Q', data, 24, starts)
    struct.pack_into('<q', data, 32, code if code is not None else -(1 << 63))
    name_bytes = name.encode()
    data[40:40 + len(name_bytes)] = name_bytes
    return bytes(data)


def m68k_elf(payload=b''):
    data = bytearray(64)
    data[:4] = b'\x7fELF'
    data[4], data[5] = 1, 2
    data[16:18] = (2).to_bytes(2, 'big')
    data[18:20] = (4).to_bytes(2, 'big')
    return bytes(data) + payload


class FakeGuest:
    def __init__(self, directory):
        self.path = str(Path(directory) / 'host.sock')
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(self.path)
        self.server.listen(4)
        self.server.settimeout(0.05)
        self.stop = False
        self.files = {}
        self.starts = 1
        self.shipped = False
        self.next_shipped = True
        self.drop_after_restart = False
        self.restarts = 0
        self.thread = threading.Thread(target=self.accept, daemon=True)
        self.thread.start()

    def accept(self):
        while not self.stop:
            try:
                conn, _ = self.server.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            threading.Thread(target=self.serve, args=(conn,), daemon=True).start()

    def recv_exact(self, conn, n):
        data = bytearray()
        while len(data) < n:
            part = conn.recv(n - len(data))
            if not part:
                raise ConnectionError
            data += part
        return bytes(data)

    def serve(self, conn):
        try:
            while not self.stop:
                conn.settimeout(1.0)
                try:
                    header = self.recv_exact(conn, ship.Q800_HEADER)
                except (socket.timeout, ConnectionError, OSError):
                    return
                magic, version, op, flags, req, path_len, record_len, image_len = struct.unpack_from('<4sBBHIHHI', header)
                sha = header[20:52]
                if magic != ship.Q800_MAGIC or version != 1:
                    return
                path = self.recv_exact(conn, path_len).decode() if path_len else ''
                rec = self.recv_exact(conn, record_len) if record_len else b''
                image = self.recv_exact(conn, image_len) if image_len else b''
                status, payload = self.handle(op, path, rec, image, sha)
                reply = struct.pack('<4sBBHIiI', ship.Q800_REPLY, 1, 0, 0, req, status, len(payload))
                conn.sendall(reply + payload)
                if op == ship.Q800_OP['restart'] and self.drop_after_restart:
                    self.drop_after_restart = False
                    return
        finally:
            try:
                conn.close()
            except OSError:
                pass

    def handle(self, op, path, rec, image, sha):
        if op == ship.Q800_OP['hello']:
            return 0, f'dross-q800-host 1 m68k {ship.Q800_MAX_IMAGE} {48 << 20} 16\n'.encode()
        if op == ship.Q800_OP['put']:
            if not path.startswith(('/tmp/services/', '/oscar/')) or '..' in path or path.endswith('.source'):
                return -1, b''
            if len(image) > ship.Q800_MAX_IMAGE:
                return -2, b''
            if hashlib.sha256(image).digest() != sha:
                return -3, b''
            old = self.files.get(path)
            if old and old[0] == image:
                if rec:
                    self.files[path] = (old[0], rec, old[2], old[3])
                return 0, b'\x00'
            self.files[path] = (image, rec, old[0] if old else None, old[1] if old else None)
            return 0, b'\x01'
        if op == ship.Q800_OP['rollback']:
            old = self.files.get(path)
            if not old or old[2] is None:
                return -4, b''
            image, rec, prev, prev_rec = old
            self.files[path] = (prev, prev_rec, None, None)
            return 0, b'\x01'
        if op == ship.Q800_OP['remove']:
            existed = self.files.pop(path, None) is not None
            return 0, bytes([existed])
        if op == ship.Q800_OP['list']:
            payload = record(0, False, 1, 1, self.shipped, 0, 7, self.starts, -9223372036854775808, 'q800-console')
            payload += record(0, True, 0, 0, False, 0, 0, 0, -9223372036854775808, '')
            return 0, payload
        if op == ship.Q800_OP['restart']:
            if path != 'q800-console':
                return -4, b''
            self.restarts += 1
            self.starts += 1
            self.shipped = self.next_shipped and '/tmp/services/q800-console' in self.files
            return 0, b''
        return -1, b''

    def close(self):
        self.stop = True
        try:
            self.server.close()
        except OSError:
            pass
        self.thread.join(timeout=2)


class HostlinkTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.guest = FakeGuest(self.tmp.name)
        self.host = ship.Q800Host(self.guest.path)
        ship.Q800 = self.host

    def tearDown(self):
        if ship.Q800 is not None and ship.Q800 is not self.host:
            ship.Q800.close()
        ship.Q800 = None
        self.host.close()
        self.guest.close()
        self.tmp.cleanup()

    def test_frames_put_idempotence_record_rollback_remove_and_list(self):
        self.assertEqual(self.host.machine, 'm68k')
        old = m68k_elf(b'old')
        new = m68k_elf(b'new')
        path = '/tmp/services/q800-console'
        self.assertTrue(self.host.put(path, old, b'abc 1\n'))
        self.assertFalse(self.host.put(path, old, b'abc 1\n'))
        self.assertTrue(self.host.put(path, new, b'def 2\n'))
        self.assertEqual(self.guest.files[path][:2], (new, b'def 2\n'))
        records = self.host.list_records()
        self.assertEqual(records[0]['name'], 'q800-console')
        self.assertEqual((records[0]['starts'], records[0]['shipped'], records[0]['state']), (1, False, 1))
        self.assertTrue(records[-1]['last'])
        self.assertTrue(self.host.rollback(path))
        self.assertEqual(self.guest.files[path][:2], (old, b'abc 1\n'))
        self.assertEqual(ship.service_starts('fixture', 'q800-console', 'm68k'), [(1, False)])
        self.assertTrue(self.host.remove(path))
        self.assertNotIn(path, self.guest.files)
        with self.assertRaises(ship.Q800Error):
            self.host.put('/tmp/services/' + 'x' * 256, old, b'abc 1\n')
        with self.assertRaises(ship.Q800Error):
            self.host.put('/etc/passwd', old, b'abc 1\n')

    def test_restart_service_verifies_new_shipped_run(self):
        with tempfile.NamedTemporaryFile(suffix='.elf') as f:
            f.write(m68k_elf(b'version2'))
            f.flush()
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                ship.restart_service(self.guest.path, 'q800-console', Path(f.name))
            self.assertIn('restarted: run 2', out.getvalue())
            self.assertEqual(self.guest.restarts, 1)
            self.assertEqual(self.guest.files['/tmp/services/q800-console'][0], m68k_elf(b'version2'))
            record = self.guest.files['/tmp/services/q800-console'][1]
            self.assertEqual(len(record.split()), 2)
            self.assertGreater(int(record.split()[1]), 0)

    def test_restart_reconnects_when_guest_drops_socket(self):
        with tempfile.NamedTemporaryFile(suffix='.elf') as f:
            f.write(m68k_elf(b'version3'))
            f.flush()
            self.guest.drop_after_restart = True
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                ship.restart_service(self.guest.path, 'q800-console', Path(f.name))
            self.assertIn('restarted: run 2', out.getvalue())

    def test_restart_reports_builtin_fallback(self):
        with tempfile.NamedTemporaryFile(suffix='.elf') as f:
            f.write(m68k_elf(b'version4'))
            f.flush()
            self.guest.next_shipped = False
            with self.assertRaisesRegex(SystemExit, 'built-in instead of the shipped build'):
                ship.restart_service(self.guest.path, 'q800-console', Path(f.name))

    def test_main_accepts_socket_host_for_service_restart_and_app_rollback(self):
        import unittest.mock as mock
        try:
            with tempfile.NamedTemporaryFile(suffix='.elf') as f:
                f.write(m68k_elf(b'version5'))
                f.flush()
                out = io.StringIO()
                with mock.patch.object(sys, 'argv', ['ship.py', '--host', self.guest.path, '--restart', 'q800-console', '--file', f.name]), \
                     contextlib.redirect_stdout(out):
                    ship.main()
                self.assertIn('restarted: run 2', out.getvalue())
                self.assertEqual(self.guest.restarts, 1)
            path = f'/oscar/bin/{ship.protocol_version()}/oscar-launcher'
            self.host.put(path, m68k_elf(b'old-app'), b'abc 1\n')
            self.host.put(path, m68k_elf(b'new-app'), b'def 2\n')
            out = io.StringIO()
            with mock.patch.object(sys, 'argv', ['ship.py', '--host', self.guest.path, 'oscar-launcher', '--rollback']), \
                 contextlib.redirect_stdout(out):
                ship.main()
            self.assertIn('oscar-launcher rolled back', out.getvalue())
            self.assertEqual(self.guest.files[path][0], m68k_elf(b'old-app'))
            out = io.StringIO()
            with mock.patch.object(sys, 'argv', ['ship.py', '--host', self.guest.path, 'oscar-launcher', '--remove']), \
                 contextlib.redirect_stdout(out):
                ship.main()
            self.assertIn('oscar-launcher removed', out.getvalue())
            self.assertNotIn(path, self.guest.files)
        finally:
            ship.use_architecture('x86_64')

    def test_service_rollback_and_remove_cli(self):
        import unittest.mock as mock
        path = '/tmp/services/q800-console'
        old, new = m68k_elf(b'v1'), m68k_elf(b'v2')
        self.assertTrue(self.host.put(path, old, b'abc 1\n'))
        self.assertTrue(self.host.put(path, new, b'def 2\n'))
        out = io.StringIO()
        with mock.patch.object(sys, 'argv', ['ship.py', '--host', self.guest.path, '--restart', 'q800-console', '--rollback']), \
             contextlib.redirect_stdout(out):
            ship.main()
        self.assertIn('rolled back', out.getvalue())
        self.assertIn('restarted: run 2', out.getvalue())
        self.assertEqual(self.guest.files[path][0], old)
        out = io.StringIO()
        with mock.patch.object(sys, 'argv', ['ship.py', '--host', self.guest.path, '--restart', 'q800-console', '--remove']), \
             contextlib.redirect_stdout(out):
            ship.main()
        self.assertIn('(built-in)', out.getvalue())
        self.assertNotIn(path, self.guest.files)

    def test_bad_elf_refused(self):
        with tempfile.NamedTemporaryFile(suffix='.elf') as f:
            f.write(b'\x7fELF' + b'\0' * 60)
            f.flush()
            with self.assertRaisesRegex(SystemExit, 'not a 68040 m68k ELF'):
                ship.restart_service(self.guest.path, 'q800-console', Path(f.name))


if __name__ == '__main__':
    unittest.main()
