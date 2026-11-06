#!/usr/bin/env python3
"""One bounded binary echo/EOF peer for rv-net-client; bind to a tailnet address."""
import argparse
import hashlib
import socket


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True, help='test host tailnet address')
    parser.add_argument('--port', type=int, default=34567)
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error('port must be between 1 and 65535')
    payload = bytes(((i * 73) ^ (i >> 8)) & 255 for i in range(65573))
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind((args.bind, args.port))
        listener.listen(1)
        listener.settimeout(600)
        print(f'Listening on {args.bind}:{args.port}', flush=True)
        connection, peer = listener.accept()
        with connection:
            connection.settimeout(30)
            received = bytearray()
            print(f'Peer {peer}', flush=True)
            while True:
                chunk = connection.recv(8192)
                if not chunk:
                    break
                received.extend(chunk)
                if len(received) > len(payload):
                    raise RuntimeError('oversized payload')
                connection.sendall(chunk)
            if bytes(received) != payload:
                raise RuntimeError('binary payload mismatch')
            connection.shutdown(socket.SHUT_WR)
            print(f'PASS {len(received)} {hashlib.sha256(received).hexdigest()}', flush=True)


if __name__ == '__main__':
    main()
