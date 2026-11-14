"""A link that costs something: a TCP proxy that puts a delay on every turn.

This models one thing and one thing only: a round trip. There is no loss, no bandwidth
limit, no reordering and no TLS — the point is not to reproduce a path, it is to make the
difference between *asking twice over one connection* and *asking twice over two* cost
something you can see, on a machine where the real link is a process down the road and
therefore free.

Every chunk that goes either way waits `delay` milliseconds first. So a request and its
answer cost two turns, and a connection that has to be made costs one or more turns on top
— which is what a TCP handshake and a TLS handshake are on a real link. A program that
reuses a connection and one that doesn't differ here by exactly that much, which is the
honest way to measure the difference without a distant server.

It counts the connections it was asked to make, which is the number a client that keeps
connections is supposed to keep small.
"""

from __future__ import annotations

import contextlib
import socket
import threading
import time

# Bytes per read. Bigger than any of the fixtures' answers, so that one answer is one turn
# and a measurement isn't quietly a measurement of bandwidth.
CHUNK = 1 << 20


class Proxy:
    """Forwards one port to another, delaying every chunk it moves."""

    def __init__(self, target: tuple[str, int], delay: float):
        self.target = target
        self.delay = delay
        self.connections = 0
        self._socket = socket.socket()
        self._socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._socket.bind(("127.0.0.1", 0))
        self._socket.listen(16)
        self.port = self._socket.getsockname()[1]
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    @property
    def address(self) -> str:
        return f"127.0.0.1:{self.port}"

    def start(self) -> "Proxy":
        self._thread.start()
        return self

    def _serve(self):
        self._socket.settimeout(0.2)
        while not self._stop.is_set():
            try:
                client, _ = self._socket.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            self.connections += 1
            threading.Thread(target=self._carry, args=(client,), daemon=True).start()

    def _carry(self, client: socket.socket):
        try:
            far = socket.create_connection(self.target)
        except OSError:
            client.close()
            return
        both = [
            threading.Thread(target=_pump, args=(client, far, self.delay), daemon=True),
            threading.Thread(target=_pump, args=(far, client, self.delay), daemon=True),
        ]
        for one in both:
            one.start()
        for one in both:
            one.join()
        for one in (client, far):
            with contextlib.suppress(OSError):
                one.close()

    def stop(self):
        self._stop.set()
        with contextlib.suppress(OSError):
            self._socket.close()


def _pump(src: socket.socket, dst: socket.socket, delay: float):
    while not _closed(src):
        try:
            data = src.recv(CHUNK)
        except OSError:
            break
        if not data:
            break
        if delay:
            time.sleep(delay / 1000)
        try:
            dst.sendall(data)
        except OSError:
            break
    with contextlib.suppress(OSError):
        dst.shutdown(socket.SHUT_WR)


def _closed(sock: socket.socket) -> bool:
    """Whether the other end has gone. A read would do this, but a read blocks."""
    return bool(sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR))


if __name__ == "__main__":
    import argparse

    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("target", help="HOST:PORT to put the delay in front of")
    p.add_argument("--delay", type=float, default=80, help="milliseconds per turn")
    a = p.parse_args()
    host, _, port = a.target.rpartition(":")
    proxy = Proxy((host, int(port)), a.delay).start()
    print(f"delaying {a.delay}ms per turn in front of {a.target}: {proxy.address}", flush=True)
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        proxy.stop()
        print(f"made {proxy.connections} connections", flush=True)
