#!/usr/bin/env python3
"""Client for the two independent native Wi-Fi proof connections; no secrets."""
import hashlib
import json
from pathlib import Path
import socket
import struct
import sys
import time

TOTAL = 8 * 1024 * 1024
PORTS = (37002, 37003)
BARRIER_PORT = 37004
MAX_CONNECT_ERROR_LOGS = 4


def payload(phase, offset, size):
    salt = 0x35 if phase == 0 else 0xA7
    return bytes((((i * 71) & 255) ^ ((i >> 8) & 255) ^ salt)
                 for i in range(offset, offset + size))


def receive(sock, size, deadline):
    data = bytearray()
    while len(data) < size:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("echo receive deadline")
        sock.settimeout(remaining)
        part = sock.recv(size - len(data))
        if not part:
            raise RuntimeError("early EOF")
        data.extend(part)
    return bytes(data)


def connect(host, port, deadline, connections=None):
    # Only establishment is retried. Once a stream exists, no uncertain write
    # or read is replayed on another connection.
    started = time.monotonic()
    record = {"host": host, "port": port, "attempts": 0, "errors": 0,
              "elapsed_seconds": 0, "connected": False,
              "first_error": None, "last_error": None}
    if connections is not None:
        connections.append(record)
    logged = set()
    try:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"connect deadline for port {port}")
            record["attempts"] += 1
            try:
                sock = socket.create_connection((host, port), min(2, remaining))
                record["connected"] = True
                return sock
            except OSError as error:
                detail = {"errno": error.errno, "type": type(error).__name__,
                          "text": str(error)}
                if record["first_error"] is None:
                    record["first_error"] = detail
                record["last_error"] = detail
                record["errors"] += 1
                if error.errno not in logged and len(logged) < MAX_CONNECT_ERROR_LOGS:
                    logged.add(error.errno)
                    try:
                        print(json.dumps({"connect_error": {"host": host, "port": port,
                              "attempt": record["attempts"], **detail}}),
                              file=sys.stderr, flush=True)
                    except (OSError, ValueError):
                        # A broken diagnostics stream must not change retries.
                        pass
                time.sleep(min(0.1, max(0, deadline - time.monotonic())))
    finally:
        record["elapsed_seconds"] = time.monotonic() - started


def phase(host, number, connections=None):
    started = time.monotonic()
    deadline = started + 240
    with connect(host, PORTS[number], deadline, connections) as sock:
        local, peer = sock.getsockname(), sock.getpeername()
        header = receive(sock, 16, deadline)
        if header != b"WFE1" + struct.pack("<IQ", number, TOTAL):
            raise RuntimeError("wrong native echo phase/header")
        sent, echoed = hashlib.sha256(), hashlib.sha256()
        for offset in range(0, TOTAL, 16384):
            block = payload(number, offset, min(16384, TOTAL - offset))
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("echo send deadline")
            sock.settimeout(remaining)
            sock.sendall(block)
            response = receive(sock, len(block), deadline)
            if response != block:
                raise RuntimeError("echo payload mismatch")
            sent.update(block)
            echoed.update(response)
        # All echoes were checked before half-close. The server observes EOF,
        # shuts down its send side and closes both native endpoint objects.
        sock.shutdown(socket.SHUT_WR)
        sock.settimeout(max(0.001, deadline - time.monotonic()))
        if sock.recv(1) != b"":
            raise RuntimeError("extra bytes after exact payload")
        result = {"phase": number, "bytes_each_direction": TOTAL,
                  "sent_sha256": sent.hexdigest(),
                  "echoed_sha256": echoed.hexdigest(),
                  "local": local, "peer": peer,
                  "seconds": time.monotonic() - started, "eof": True}
    return result


def barrier(host, connections=None):
    deadline = time.monotonic() + 30
    with connect(host, BARRIER_PORT, deadline, connections) as sock:
        local, peer = sock.getsockname(), sock.getpeername()
        sock.settimeout(max(0.001, deadline - time.monotonic()))
        sock.sendall(b"WFC1\0\0\0\0")
        sock.shutdown(socket.SHUT_WR)
    return {"sent_bytes": 8, "closed": True, "local": local, "peer": peer}


def main():
    if len(sys.argv) != 3:
        raise SystemExit("usage: pm-echo-client.py DECK_WIFI_HOST OUTPUT_JSON")
    output = Path(sys.argv[2])
    report = {"wifi_host": sys.argv[1], "phases": [], "connections": [], "passed": False}
    try:
        for number in range(2):
            result = phase(sys.argv[1], number, report["connections"])
            report["phases"].append(result)
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(json.dumps(report, indent=2) + "\n")
            print(json.dumps(result), flush=True)
            if number == 0:
                # phase() has left its socket context and verified EOF before
                # this new control connection can authorize the radio pause.
                report["closed_connection_barrier"] = barrier(sys.argv[1], report["connections"])
        report["passed"] = True
    except (Exception, KeyboardInterrupt) as error:
        report["error"] = f"{type(error).__name__}: {error}"
        if isinstance(error, KeyboardInterrupt):
            report["interrupted"] = True
        report["passed"] = False
        raise
    finally:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
