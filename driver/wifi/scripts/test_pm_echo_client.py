"""CPU-only socketpair tests; no network bind, device or credentials."""
import importlib.util
import io
import json
from pathlib import Path
import socket
import struct
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location(
    "pm_echo", Path(__file__).with_name("pm-echo-client.py"))
echo = importlib.util.module_from_spec(spec)
spec.loader.exec_module(echo)


class ClientTests(unittest.TestCase):
    def exercise(self, server, expected_error=None):
        client, peer = socket.socketpair()
        errors = []

        def run():
            try:
                with peer:
                    peer.settimeout(10)
                    server(peer)
            except Exception as error:
                errors.append(error)

        thread = threading.Thread(target=run)
        thread.start()
        try:
            with mock.patch.object(echo, "connect", return_value=client) as connect:
                if expected_error:
                    with self.assertRaises(expected_error):
                        echo.phase("unused-socketpair", 0)
                    result = None
                else:
                    result = echo.phase("unused-socketpair", 0)
                self.assertEqual(connect.call_count, 1)
        finally:
            client.close()
            thread.join(12)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        return result

    def test_exact_full_payload_and_eof(self):
        def server(sock):
            sock.sendall(b"WFE1" + struct.pack("<IQ", 0, echo.TOTAL))
            total = 0
            while True:
                data = sock.recv(32768)
                if not data:
                    break
                total += len(data)
                sock.sendall(data)
            self.assertEqual(total, echo.TOTAL)
            sock.shutdown(socket.SHUT_WR)

        result = self.exercise(server)
        self.assertEqual(result["bytes_each_direction"], 8388608)
        self.assertEqual(result["sent_sha256"], result["echoed_sha256"])
        self.assertTrue(result["eof"])

    def test_wrong_header_sends_no_payload(self):
        def server(sock):
            sock.sendall(b"BAD!" + struct.pack("<IQ", 0, echo.TOTAL))
            self.assertEqual(sock.recv(1), b"")

        self.exercise(server, RuntimeError)

    def test_partial_echo_is_not_reconnected_or_replayed(self):
        def server(sock):
            sock.sendall(b"WFE1" + struct.pack("<IQ", 0, echo.TOTAL))
            block = bytearray()
            while len(block) < 16384:
                block.extend(sock.recv(16384 - len(block)))
            sock.sendall(block[:-1])
            sock.shutdown(socket.SHUT_WR)

        self.exercise(server, RuntimeError)

    def test_barrier_sends_exact_marker_and_closes(self):
        client, server = socket.socketpair()
        with mock.patch.object(echo, "connect", return_value=client) as connect:
            result = echo.barrier("unused-socketpair")
        with server:
            server.settimeout(2)
            self.assertEqual(server.recv(8), b"WFC1\0\0\0\0")
            self.assertEqual(server.recv(1), b"")
        self.assertEqual(connect.call_count, 1)
        self.assertEqual(result["sent_bytes"], 8)
        self.assertTrue(result["closed"])


class FakeClock:
    def __init__(self):
        self.now = 0
        self.sleeps = []

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.sleeps.append(seconds)
        self.now += seconds


class ConnectDiagnosticsTests(unittest.TestCase):
    def connector(self, clock, outcomes, calls):
        outcomes = iter(outcomes)

        def create(endpoint, timeout):
            calls.append((endpoint, timeout))
            clock.now += 0.01
            outcome = next(outcomes)
            if isinstance(outcome, BaseException):
                raise outcome
            return outcome

        return create

    def test_retries_record_first_last_attempts_elapsed_and_success(self):
        clock, calls, records, stderr, connected = FakeClock(), [], [], io.StringIO(), object()
        create = self.connector(clock, [OSError(65, "first"), OSError(65, "again"),
                                        OSError(13, "last"), connected], calls)
        with mock.patch.object(echo.time, "monotonic", clock.monotonic), \
             mock.patch.object(echo.time, "sleep", clock.sleep), \
             mock.patch.object(echo.socket, "create_connection", create), \
             mock.patch.object(echo.sys, "stderr", stderr):
            self.assertIs(echo.connect("unused", 37002, 10, records), connected)
        record, = records
        self.assertEqual(record["attempts"], 4)
        self.assertEqual(record["errors"], 3)
        self.assertTrue(record["connected"])
        self.assertEqual(record["first_error"], {"errno": 65, "type": "OSError", "text": "[Errno 65] first"})
        self.assertEqual(record["last_error"], {"errno": 13, "type": "PermissionError", "text": "[Errno 13] last"})
        self.assertAlmostEqual(record["elapsed_seconds"], 0.34)
        self.assertEqual(clock.sleeps, [0.1, 0.1, 0.1])
        self.assertEqual(calls, [(("unused", 37002), 2)] * 4)
        self.assertEqual([json.loads(line)["connect_error"]["errno"]
                          for line in stderr.getvalue().splitlines()], [65, 13])

    def test_distinct_errno_logging_is_bounded_but_last_error_kept(self):
        clock, calls, records, stderr, connected = FakeClock(), [], [], io.StringIO(), object()
        errors = [OSError(n, "different") for n in range(1, echo.MAX_CONNECT_ERROR_LOGS + 4)]
        errors.append(OSError(1, "last repeat"))
        create = self.connector(clock, [*errors, connected], calls)
        with mock.patch.object(echo.time, "monotonic", clock.monotonic), \
             mock.patch.object(echo.time, "sleep", clock.sleep), \
             mock.patch.object(echo.socket, "create_connection", create), \
             mock.patch.object(echo.sys, "stderr", stderr):
            echo.connect("unused", 37003, 10, records)
        self.assertEqual(len(stderr.getvalue().splitlines()), echo.MAX_CONNECT_ERROR_LOGS)
        self.assertEqual(records[0]["attempts"], len(errors) + 1)
        self.assertEqual(records[0]["errors"], len(errors))
        self.assertEqual(records[0]["first_error"]["text"], "[Errno 1] different")
        self.assertEqual(records[0]["last_error"]["text"], "[Errno 1] last repeat")

    def test_deadline_keeps_errors_and_original_retry_bounds(self):
        clock, calls, records = FakeClock(), [], []
        create = self.connector(clock, [OSError(65, "unreachable")] * 2, calls)
        with mock.patch.object(echo.time, "monotonic", clock.monotonic), \
             mock.patch.object(echo.time, "sleep", clock.sleep), \
             mock.patch.object(echo.socket, "create_connection", create), \
             mock.patch.object(echo.sys, "stderr", io.StringIO()):
            with self.assertRaises(TimeoutError):
                echo.connect("unused", 37004, 0.21, records)
        self.assertEqual(records[0]["attempts"], 2)
        self.assertFalse(records[0]["connected"])
        self.assertEqual(records[0]["first_error"], records[0]["last_error"])
        self.assertAlmostEqual(records[0]["elapsed_seconds"], 0.21)
        self.assertEqual(len(calls), 2)
        self.assertAlmostEqual(calls[0][1], 0.21)
        self.assertAlmostEqual(calls[1][1], 0.10)
        self.assertAlmostEqual(clock.sleeps[0], 0.10)
        self.assertAlmostEqual(clock.sleeps[1], 0.09)

    def test_keyboard_interrupt_persists_failed_report_and_connect_error(self):
        clock, calls = FakeClock(), []
        create = self.connector(clock, [OSError(65, "unreachable"), KeyboardInterrupt()], calls)
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "report.json"
            with mock.patch.object(echo.time, "monotonic", clock.monotonic), \
                 mock.patch.object(echo.time, "sleep", clock.sleep), \
                 mock.patch.object(echo.socket, "create_connection", create), \
                 mock.patch.object(echo.sys, "argv", ["client", "unused", str(output)]), \
                 mock.patch.object(echo.sys, "stderr", io.StringIO()):
                with self.assertRaises(KeyboardInterrupt):
                    echo.main()
            report = json.loads(output.read_text())
        self.assertFalse(report["passed"])
        self.assertTrue(report["interrupted"])
        self.assertEqual(report["phases"], [])
        self.assertTrue(report["error"].startswith("KeyboardInterrupt:"))
        connection, = report["connections"]
        self.assertEqual((connection["host"], connection["port"]), ("unused", 37002))
        self.assertEqual(connection["attempts"], 2)
        self.assertEqual(connection["errors"], 1)
        self.assertEqual(connection["last_error"]["errno"], 65)
        self.assertAlmostEqual(connection["elapsed_seconds"], 0.12)

    def test_broken_diagnostic_stream_does_not_change_retry(self):
        for failure in (BrokenPipeError(), ValueError("closed")):
            with self.subTest(failure=type(failure).__name__):
                clock, calls, records, connected = FakeClock(), [], [], object()
                stderr = mock.Mock()
                stderr.write.side_effect = failure
                create = self.connector(clock, [OSError(65, "unreachable"), connected], calls)
                with mock.patch.object(echo.time, "monotonic", clock.monotonic), \
                     mock.patch.object(echo.time, "sleep", clock.sleep), \
                     mock.patch.object(echo.socket, "create_connection", create), \
                     mock.patch.object(echo.sys, "stderr", stderr):
                    self.assertIs(echo.connect("unused", 37002, 10, records), connected)
                self.assertEqual(records[0]["attempts"], 2)


if __name__ == "__main__":
    unittest.main()
