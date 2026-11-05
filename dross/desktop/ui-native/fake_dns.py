"""A name server for test-qemu.py: one name, at 10.0.2.2, the guest's address for this machine. It doesn't answer for
silent.test."""
import socket, struct, threading


class NameServer:
    def __init__(self, name):
        self.name = name
        self.names = []
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(('127.0.0.1', 0))
        threading.Thread(target=self.answer, daemon=True).start()

    @property
    def port(self):
        return self.socket.getsockname()[1]

    def answer(self):
        """An A record for the name; no data for its other questions, and no such name for others."""
        while True:
            query, peer = self.socket.recvfrom(512)
            labels, at = [], 12
            while query[at]:
                labels.append(query[at + 1:at + 1 + query[at]].decode())
                at += query[at] + 1
            kind = struct.unpack('>H', query[at + 1:at + 3])[0]
            question = query[12:at + 5]
            name = '.'.join(labels)
            self.names.append((name, kind))
            if name == 'silent.test':
                continue
            answer = b''
            if name == self.name and kind == 1:
                answer = b'\xc0\x0c' + struct.pack('>HHIH', 1, 1, 60, 4) + bytes([10, 0, 2, 2])
            code = 0 if name == self.name else 3
            header = query[:2] + struct.pack('>HHHHH', 0x8180 | code, 1, 1 if answer else 0, 0, 0)
            self.socket.sendto(header + question + answer, peer)
