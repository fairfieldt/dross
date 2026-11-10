"""A disk for QEMU, over NBD on a Unix socket, with a volatile write cache: writes stay in memory until a flush, so
killing the machine loses them, or keeps any subset. Every operation goes in order to a log, with the guest's serial
lines between them, so a later check can rebuild the disk at any moment of the run."""
import mmap, os, socket, struct, threading, time

NBD_MAGIC = 0x4e42444d41474943
OPTS_MAGIC = 0x49484156454F5054
REP_MAGIC = 0x3e889045565a9
REQ_MAGIC = 0x25609513
SIMPLE_REPLY = 0x67446698
FLAG_HAS_FLAGS, FLAG_SEND_FLUSH = 1, 4
LOG_WRITE, LOG_FLUSH, LOG_LINE = 1, 2, 3
SECTOR = 512


class Log:
    """Records: u8 kind, u64 offset, u32 length, then the bytes."""
    def __init__(self, path):
        self.file = open(path, 'wb', buffering=1 << 20)
        self.position = 0
        self.lock = threading.Lock()

    def add(self, kind, offset=0, data=b''):
        with self.lock:
            self.file.write(struct.pack('<BQI', kind, offset, len(data)))
            self.file.write(data)
            self.position += 13 + len(data)

    def close(self):
        with self.lock:
            self.file.close()


def read_log(path):
    with open(path, 'rb') as f:
        while True:
            head = f.read(13)
            if not head:
                return
            if len(head) < 13:
                raise ValueError('truncated NBD log header')
            kind, offset, length = struct.unpack('<BQI', head)
            data = f.read(length)
            if len(data) < length:
                raise ValueError('truncated NBD log payload')
            if kind not in (LOG_WRITE, LOG_FLUSH, LOG_LINE) or (kind == LOG_FLUSH and (offset or length)):
                raise ValueError(f'invalid NBD log record kind {kind}')
            yield kind, offset, data


class Disk:
    def __init__(self, image, socket_path, log=None, flush_delay=0.0):
        self.fd = os.open(image, os.O_RDWR)
        self.size = os.fstat(self.fd).st_size
        self.map = mmap.mmap(self.fd, self.size)
        self.pending = []
        self.overlay = {}
        self.log = log
        self.flush_delay = flush_delay
        # When each flush began and ended (time.monotonic()), for a test to place them among the guest's lines.
        self.flush_times = []
        self.lock = threading.Lock()
        self.writes = self.flushes = self.written = self.read_bytes = 0
        # What costs a flash stick or a disk: a write not following the last, and how many places a flush covers.
        self.jumps = self.regions = 0
        self.next_write = None
        self.touched = set()
        self.socket_path = socket_path
        self.server = socket.socket(socket.AF_UNIX)
        try:
            os.unlink(socket_path)
        except FileNotFoundError:
            pass
        self.server.bind(socket_path)
        self.server.listen(4)
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            try:
                conn, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self.client, args=(conn,), daemon=True).start()

    def client(self, c):
        try:
            self.negotiate(c)
            self.transmit(c)
        except (ConnectionError, EOFError, OSError):
            pass
        finally:
            c.close()

    @staticmethod
    def exact(c, n):
        out = bytearray()
        while len(out) < n:
            part = c.recv(min(n - len(out), 1 << 20))
            if not part:
                raise EOFError
            out += part
        return bytes(out)

    def negotiate(self, c):
        c.sendall(struct.pack('>QQH', NBD_MAGIC, OPTS_MAGIC, 3))
        self.exact(c, 4)
        flags = FLAG_HAS_FLAGS | FLAG_SEND_FLUSH
        while True:
            magic, opt, length = struct.unpack('>QII', self.exact(c, 16))
            assert magic == OPTS_MAGIC
            self.exact(c, length)
            if opt in (1, 6, 7):  # EXPORT_NAME, INFO, GO
                info = struct.pack('>HQH', 0, self.size, flags)
                if opt == 1:
                    c.sendall(struct.pack('>QH', self.size, flags) + b'\0' * 124)
                    return
                c.sendall(struct.pack('>QIII', REP_MAGIC, opt, 3, len(info)) + info)
                c.sendall(struct.pack('>QIII', REP_MAGIC, opt, 1, 0))
                if opt == 7:
                    return
            elif opt == 2:  # ABORT
                raise EOFError
            else:
                c.sendall(struct.pack('>QIII', REP_MAGIC, opt, (1 << 31) | 1, 0))

    def read(self, offset, length):
        with self.lock:
            out = bytearray(self.map[offset:offset + length])
            if self.overlay:
                for s in range(offset // SECTOR, (offset + length) // SECTOR):
                    hit = self.overlay.get(s)
                    if hit is not None:
                        data, at = hit
                        out[s * SECTOR - offset:s * SECTOR - offset + SECTOR] = data[at:at + SECTOR]
        return bytes(out)

    def write(self, offset, data):
        with self.lock:
            self.pending.append((offset, data))
            for i in range(len(data) // SECTOR):
                self.overlay[offset // SECTOR + i] = (data, i * SECTOR)
            self.writes += 1
            self.written += len(data)
            if offset != self.next_write:
                self.jumps += 1
            self.next_write = offset + len(data)
            self.touched.add(offset >> 20)
            if self.log:
                self.log.add(LOG_WRITE, offset, data)

    def flush(self):
        began = time.monotonic()
        if self.flush_delay >= 0.1:
            # A slow disk: a sleep, which loads nothing.
            time.sleep(self.flush_delay)
        elif self.flush_delay:
            # time.sleep(0.002) takes 12 ms here: macOS stretches a background process's timers.
            end = time.perf_counter() + self.flush_delay
            while time.perf_counter() < end:
                time.sleep(0)
        with self.lock:
            for offset, data in self.pending:
                self.map[offset:offset + len(data)] = data
            self.pending = []
            self.overlay = {}
            self.flushes += 1
            self.flush_times.append((began, time.monotonic()))
            self.regions += len(self.touched)
            self.touched = set()
            if self.log:
                self.log.add(LOG_FLUSH)

    def transmit(self, c):
        while True:
            magic, flags, kind, handle, offset, length = struct.unpack('>IHHQQI', self.exact(c, 28))
            assert magic == REQ_MAGIC
            reply = struct.pack('>IIQ', SIMPLE_REPLY, 0, handle)
            if kind == 0:
                self.read_bytes += length
                c.sendall(reply + self.read(offset, length))
            elif kind == 1:
                data = self.exact(c, length)
                self.write(offset, data)
                c.sendall(reply)
            elif kind == 3:
                self.flush()
                c.sendall(reply)
            elif kind == 2:
                return
            else:
                c.sendall(struct.pack('>IIQ', SIMPLE_REPLY, 22, handle))

    def crash(self, keep):
        """The power goes: `keep(pending)` chooses which unflushed writes reached the medium, in the order given."""
        with self.lock:
            for offset, data in keep(self.pending):
                self.map[offset:offset + len(data)] = data
            self.pending = []
            self.overlay = {}
            self.map.flush()

    def close(self):
        self.server.close()
        try:
            os.unlink(self.socket_path)
        except FileNotFoundError:
            pass
        self.map.close()
        os.close(self.fd)
