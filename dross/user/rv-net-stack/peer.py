#!/usr/bin/env python3
"""Bounded TCP transfer and echo peer for rv-net-client. Checks every byte.

Each connection starts with 16 bytes: b'RVTP', a mode byte, three zero bytes and
two little-endian u32s, seconds then reserved. Mode U: the client sends the
pattern until EOF and the peer replies with the u64 count. Mode D: the peer sends
the pattern for that many seconds and the client replies with the u64 count it
checked. Mode E: echo until EOF. The peer exits after --connections finish, or
when --limit seconds have passed.
"""
import argparse
import socket
import struct
import threading
import time

# Prime, so a lost or repeated run of bytes can't line up with the pattern again.
PERIOD = 65521
PATTERN = bytes(((i * 73) ^ (i >> 8)) & 255 for i in range(PERIOD)) * 3


def receive_exactly(connection, count):
    data = b''
    while len(data) < count:
        chunk = connection.recv(count - len(data))
        if not chunk:
            raise RuntimeError(f'EOF after {len(data)} of {count} bytes')
        data += chunk
    return data


def tcp_state(connection):
    """What Linux knows of the connection: struct tcp_info in linux/tcp.h."""
    try:
        info = connection.getsockopt(socket.IPPROTO_TCP, socket.TCP_INFO, 104)
    except OSError:
        return ''
    rto, rtt, cwnd, retrans = (struct.unpack_from('<I', info, at)[0] for at in (8, 68, 80, 100))
    return f' rtt {rtt / 1000:.2f} ms rto {rto / 1000:.0f} ms cwnd {cwnd} retrans {retrans}'


def report(name, count, began, connection):
    took = time.monotonic() - began
    state = tcp_state(connection)
    print(f'{name} {count} bytes {took:.2f} s {count * 8 / took / 1e6:.1f} Mb/s{state}', flush=True)


def upload(connection):
    pattern = memoryview(PATTERN)
    buffer = bytearray(1 << 16)
    view = memoryview(buffer)
    count = 0
    began = time.monotonic()
    tick = began + 5
    while True:
        n = connection.recv_into(buffer)
        if not n:
            break
        at = count % PERIOD
        if view[:n] != pattern[at:at + n]:
            raise RuntimeError(f'upload mismatch in {n} bytes at {count}')
        count += n
        now = time.monotonic()
        if now >= tick:
            report('upload-progress', count, began, connection)
            tick = now + 5
    report('PASS upload', count, began, connection)
    connection.sendall(struct.pack('<Q', count))


def download(connection, seconds):
    pattern = memoryview(PATTERN)
    count = 0
    began = time.monotonic()
    end = began + seconds
    tick = began + 5
    while True:
        now = time.monotonic()
        if now >= end:
            break
        if now >= tick:
            report('download-progress', count, began, connection)
            tick = now + 5
        at = count % PERIOD
        count += connection.send(pattern[at:at + PERIOD])
    connection.shutdown(socket.SHUT_WR)
    checked = struct.unpack('<Q', receive_exactly(connection, 8))[0]
    if checked != count:
        raise RuntimeError(f'client checked {checked} of {count} bytes')
    report('PASS download', count, began, connection)


def echo(connection):
    count = 0
    while True:
        chunk = connection.recv(1 << 16)
        if not chunk:
            break
        count += len(chunk)
        connection.sendall(chunk)
    connection.shutdown(socket.SHUT_WR)
    print(f'PASS echo {count} bytes', flush=True)


def serve(connection, peer, failures):
    try:
        with connection:
            connection.settimeout(60)
            magic, mode, seconds, _ = struct.unpack('<4sc3xII', receive_exactly(connection, 16))
            print(f'Peer {peer[0]} port {peer[1]} mode {mode.decode()} seconds {seconds}', flush=True)
            if magic != b'RVTP':
                raise RuntimeError('bad header')
            if mode == b'U':
                upload(connection)
            elif mode == b'D':
                download(connection, seconds)
            elif mode == b'E':
                echo(connection)
            else:
                raise RuntimeError('bad mode')
    except Exception as error:
        failures.append(error)
        print(f'FAIL {peer} {error}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True, action='append', help='address, with %%scope for link-local')
    parser.add_argument('--port', type=int, default=34567)
    parser.add_argument('--connections', type=int, default=2)
    parser.add_argument('--limit', type=int, default=1200)
    args = parser.parse_args()
    listeners = []
    for address in args.bind:
        info = socket.getaddrinfo(address, args.port, type=socket.SOCK_STREAM)[0]
        listener = socket.socket(info[0], info[1])
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(info[4])
        listener.listen(4)
        listener.settimeout(1)
        listeners.append(listener)
        print(f'Listening on {address} port {args.port}', flush=True)
    end = time.monotonic() + args.limit
    failures = []
    threads = []
    while len(threads) < args.connections and time.monotonic() < end:
        for listener in listeners:
            try:
                connection, peer = listener.accept()
            except TimeoutError:
                continue
            thread = threading.Thread(target=serve, args=(connection, peer, failures), daemon=True)
            thread.start()
            threads.append(thread)
    for thread in threads:
        thread.join(max(0, end - time.monotonic()))
    if len(threads) < args.connections or any(t.is_alive() for t in threads) or failures:
        raise SystemExit(f'FAIL: {len(threads)} connections, {len(failures)} failures')
    print(f'PASS {len(threads)} connections', flush=True)


if __name__ == '__main__':
    main()
