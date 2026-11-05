# What netd does with many sockets: opening them, using one while the rest sit idle, moving data, and short connections.
# usage: netload.py PAIRS...      each a number of connected pairs over loopback, so two sockets a pair
import errno, os, resource, socket, sys, threading, time

soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
try:
    resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))
except (OSError, ValueError):
    pass


def netd_kib():
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            if "netd" in open(f"/proc/{pid}/comm").read():
                for line in open(f"/proc/{pid}/status"):
                    if line.startswith("VmRSS"):
                        return int(line.split()[1])
        except OSError:
            pass
    return 0


def round_trips(a, b, count):
    start = time.perf_counter()
    for _ in range(count):
        a.sendall(b"x")
        b.recv(1)
        b.sendall(b"y")
        a.recv(1)
    return (time.perf_counter() - start) / count * 1e6


def transfer(a, b, total):
    def receive():
        left = total
        while left > 0:
            left -= len(b.recv(1 << 16))

    thread = threading.Thread(target=receive)
    start = time.perf_counter()
    thread.start()
    block = b"z" * (1 << 16)
    sent = 0
    while sent < total:
        a.sendall(block)
        sent += len(block)
    thread.join()
    return total / (time.perf_counter() - start) / 1e6


def churn(listener, address, count):
    start = time.perf_counter()
    done = failed = 0
    error = None
    for _ in range(count):
        try:
            c = socket.create_connection(address, timeout=5)
            s, _ = listener.accept()
            c.close()
            s.close()
            done += 1
        except OSError as e:
            failed += 1
            error = errno.errorcode.get(e.errno, str(e))
    return done / (time.perf_counter() - start), failed, error


def burst(count):
    """Connections that arrive before the server gets round to accepting any."""
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(128)
    listener.settimeout(5)
    clients = []
    for _ in range(count):
        c = socket.socket()
        c.setblocking(False)
        try:
            c.connect(listener.getsockname())
        except BlockingIOError:
            pass
        clients.append(c)
    time.sleep(1)
    accepted = []
    try:
        while len(accepted) < count:
            accepted.append(listener.accept()[0])
    except OSError:
        pass
    for s in clients + accepted + [listener]:
        s.close()
    print(f"netload: burst of {count}: accepted {len(accepted)}", flush=True)


def measure(pairs):
    before = netd_kib()
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(128)
    address = listener.getsockname()
    listener.settimeout(10)
    opened = []
    error = None
    start = time.perf_counter()
    while len(opened) < pairs:
        try:
            c = socket.create_connection(address, timeout=10)
            try:
                s, _ = listener.accept()
            except OSError:
                c.close()
                raise
            opened.append((c, s))
        except OSError as e:
            error = errno.errorcode.get(e.errno, str(e))
            break
    connect_ms = (time.perf_counter() - start) / max(len(opened), 1) * 1e3
    peak = netd_kib()
    rtt = rate = 0
    if opened:
        rtt = round_trips(*opened[0], 500)
        rate = transfer(*opened[0], 32 << 20)
    for c, s in opened:
        c.close()
        s.close()
    idle_churn, failed, churn_error = churn(listener, address, 200)
    listener.close()
    print(f"netload: pairs={pairs} opened={len(opened)} error={error} connect={connect_ms:.2f}ms rtt={rtt:.0f}us "
          f"transfer={rate:.0f}MB/s netd={before}->{peak}KiB churn={idle_churn:.0f}/s churn_failed={failed} {churn_error}", flush=True)


if __name__ == "__main__":
    for pairs in map(int, sys.argv[1:]):
        measure(pairs)
        # Closing connections hold their slots for up to five seconds.
        time.sleep(6)
    burst(4)
    burst(64)
    burst(128)
    time.sleep(6)
    # A closed connection holds a slot for up to five seconds, which only a long run reaches.
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(128)
    listener.settimeout(10)
    rate, failed, error = churn(listener, listener.getsockname(), 4000)
    listener.close()
    print(f"netload: sustained churn of 4000: {rate:.0f}/s failed={failed} {error}", flush=True)
    print("netload: done", flush=True)
