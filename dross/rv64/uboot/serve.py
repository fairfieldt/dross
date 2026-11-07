#!/usr/bin/env python3
"""Serve one board run's images over HTTP and TFTP from a host on the LAN.

Started over SSH by the runner. It reads the files from stdin, holds them in
memory and answers read requests on ports the kernel picks, so runs can't
collide and nothing is left on the host. It exits when stdin closes, which is
when the runner's SSH session ends, or after --lifetime seconds.

stdin: one JSON line, {"files": {NAME: SIZE, ...}}, then the bytes in that order.
stdout: one JSON line, {"http": PORT, "tftp": PORT}, then one per finished transfer.
"""
import argparse
import http.server
import json
import os
import select
import socket
import socketserver
import struct
import sys
import threading
import time

TFTP_RRQ, TFTP_DATA, TFTP_ACK, TFTP_ERROR, TFTP_OACK = 1, 3, 4, 5, 6
TFTP_RETRIES = 20
TFTP_TIMEOUT = 0.1
TFTP_RESEND_GAP = 0.02  # A burst of duplicate ACKs must not resend a window for each.


def report(**fields):
    sys.stdout.write(json.dumps(fields) + "\n")
    sys.stdout.flush()


def read_files(stream):
    # The names are the runner's per-run random tokens, used only as lookup keys.
    files = {}
    for name, size in json.loads(stream.readline())["files"].items():
        data = stream.read(size)
        if len(data) != size:
            raise EOFError("short file on stdin")
        files[name] = data
    return files


def parse_rrq(packet):
    fields = packet[2:].split(b"\0")
    if len(fields) < 3 or fields[-1] != b"" or len(fields) % 2 != 1:
        return None
    options = {fields[i].decode("ascii", "replace").lower(): fields[i + 1].decode("ascii", "replace")
               for i in range(2, len(fields) - 1, 2)}
    return fields[0].decode("ascii", "replace"), fields[1].decode("ascii", "replace").lower(), options


def negotiate(options, size):
    """Return blocksize, windowsize and the OACK options (RFC 2347/2348/2349/7440)."""
    blocksize, windowsize, accepted = 512, 1, {}
    if "blksize" in options:
        blocksize = max(8, min(int(options["blksize"]), 65464))
        accepted["blksize"] = str(blocksize)
    if "windowsize" in options:
        windowsize = max(1, min(int(options["windowsize"]), 64))
        accepted["windowsize"] = str(windowsize)
    if "tsize" in options:
        accepted["tsize"] = str(size)
    return blocksize, windowsize, accepted


def block_count(size, blocksize):
    # A transfer ends with a short block, so an exact multiple needs an empty one.
    return size // blocksize + 1


def send_transfer(sock, data, blocksize, windowsize, accepted):
    """Send data on a socket connected to the client's port. Returns retransmissions."""
    def data_packet(number):
        start = (number - 1) * blocksize
        return struct.pack(">HH", TFTP_DATA, number & 0xffff) + data[start:start + blocksize]

    last = block_count(len(data), blocksize)
    acked, resent, tries = 0, 0, 0
    if accepted:
        oack = struct.pack(">H", TFTP_OACK) + b"".join(
            key.encode() + b"\0" + value.encode() + b"\0" for key, value in accepted.items())
        while True:
            sock.send(oack)
            if select.select([sock], [], [], TFTP_TIMEOUT)[0]:
                reply = sock.recv(65536)
                if struct.unpack(">H", reply[:2])[0] == TFTP_ERROR:
                    raise ConnectionError("client refused the options")
                break
            tries += 1
            if tries > TFTP_RETRIES:
                raise TimeoutError("no answer to OACK")
        tries = 0
    while acked < last:
        for number in range(acked + 1, min(acked + windowsize, last) + 1):
            sock.send(data_packet(number))
        sent_at = time.monotonic()
        window_end = min(acked + windowsize, last)
        while acked < window_end:
            if not select.select([sock], [], [], TFTP_TIMEOUT)[0]:
                tries += 1
                resent += 1
                if tries > TFTP_RETRIES:
                    raise TimeoutError(f"no ACK after block {acked}")
                break
            reply = sock.recv(65536)
            opcode, number = struct.unpack(">HH", reply[:4])
            if opcode == TFTP_ERROR:
                raise ConnectionError("client aborted")
            if opcode != TFTP_ACK:
                continue
            # 16-bit block numbers wrap; a client only ACKs inside the current window.
            advance = (number - acked) & 0xffff
            if 0 < advance <= window_end - acked:
                acked += advance
                tries = 0
            elif number == acked & 0xffff and time.monotonic() - sent_at > TFTP_RESEND_GAP:
                resent += 1
                break  # The client lost a block; resend the window from acked + 1.
    return resent


def serve_tftp(sock, files):
    def transfer(request, client):
        started = time.monotonic()
        name, mode, options = request
        reply = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        reply.bind((sock.getsockname()[0], 0))
        reply.connect(client)
        data = files.get(name)
        if data is None or mode != "octet":
            reply.send(struct.pack(">HH", TFTP_ERROR, 1) + b"not found\0")
            report(tftp=name, error="not found", client=client[0])
            return
        try:
            blocksize, windowsize, accepted = negotiate(options, len(data))
            resent = send_transfer(reply, data, blocksize, windowsize, accepted)
            report(tftp=name, bytes=len(data), blocksize=blocksize, windowsize=windowsize,
                   seconds=round(time.monotonic() - started, 3), resent=resent, client=client[0])
        except (OSError, ValueError, struct.error) as error:
            report(tftp=name, error=str(error), client=client[0])
        finally:
            reply.close()

    while True:
        packet, client = sock.recvfrom(65536)
        if len(packet) < 4 or struct.unpack(">H", packet[:2])[0] != TFTP_RRQ:
            continue
        request = parse_rrq(packet)
        if request is not None:
            threading.Thread(target=transfer, args=(request, client), daemon=True).start()


def http_handler(files):
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            started = time.monotonic()
            data = files.get(self.path.lstrip("/"))
            if data is None:
                self.send_error(404)
                report(http=self.path, error="not found", client=self.client_address[0])
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.wfile.write(data)
            self.wfile.flush()
            report(http=self.path, bytes=len(data), seconds=round(time.monotonic() - started, 3),
                   client=self.client_address[0])

        def log_message(self, *args):
            pass

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", required=True)
    parser.add_argument("--lifetime", type=float, default=1200)
    args = parser.parse_args()
    files = read_files(sys.stdin.buffer)

    class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
        daemon_threads = True

    web = Server((args.bind, 0), http_handler(files))
    tftp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    tftp.bind((args.bind, 0))
    threading.Thread(target=web.serve_forever, daemon=True).start()
    threading.Thread(target=serve_tftp, args=(tftp, files), daemon=True).start()
    report(http=web.server_address[1], tftp=tftp.getsockname()[1])

    # Wait for the runner's SSH session to end, within a hard limit.
    select.select([sys.stdin], [], [], args.lifetime)
    os._exit(0)


if __name__ == "__main__":
    main()
