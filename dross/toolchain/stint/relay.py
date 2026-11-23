#!/usr/bin/env python3
"""Bridge one QEMU guestfwd stream to its configured controller or model endpoint."""
import os
import select
import socket
import sys


def relay(host, port):
    # guestfwd connects stdin/stdout to one guest TCP stream. In particular, its
    # EOF must release the server connection even if the server would wait forever.
    with socket.create_connection((host, port), timeout=10) as peer:
        while True:
            ready, _, _ = select.select([0, peer], [], [])
            if 0 in ready:
                data = os.read(0, 65536)
                if not data:
                    return
                peer.sendall(data)
            if peer in ready:
                data = peer.recv(65536)
                if not data:
                    return
                output = memoryview(data)
                while output:
                    output = output[os.write(1, output):]


if __name__ == '__main__':
    try:
        relay(sys.argv[1], int(sys.argv[2]))
    except OSError as error:
        print(f'Guest connection closed: {error}', file=sys.stderr)
        sys.exit(1)
