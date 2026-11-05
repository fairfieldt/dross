# What CPython's platform features do on this kernel. Each check is separate: a failure is reported, and the next runs.
# A check that would hang has its own alarm-free bound, by a watchdog thread or a timeout argument.
import faulthandler, os, signal, socket, subprocess, sys, tempfile, threading, time, traceback

results = []


def check(function):
    try:
        note = function()
        results.append((function.__name__, "ok", note or ""))
    except BaseException as e:
        line = traceback.extract_tb(e.__traceback__)[-1].lineno
        results.append((function.__name__, "FAIL", f"line {line}: {type(e).__name__}: {e}"))
    name, state, note = results[-1]
    print(f"probe {state} {name} {note}", flush=True)
    return function


@check
def sigint_is_installed():
    assert signal.getsignal(signal.SIGINT) is signal.default_int_handler


@check
def handler_runs_on_main_thread():
    seen = []
    signal.signal(signal.SIGUSR1, lambda *a: seen.append(a[0]))
    os.kill(os.getpid(), signal.SIGUSR1)
    time.sleep(0.01)
    assert seen == [signal.SIGUSR1], seen


@check
def keyboard_interrupt_from_sigint():
    try:
        os.kill(os.getpid(), signal.SIGINT)
        time.sleep(1)
    except KeyboardInterrupt:
        return
    raise AssertionError("no KeyboardInterrupt")


@check
def faulthandler_enables():
    faulthandler.enable()
    assert faulthandler.is_enabled()
    faulthandler.disable()


@check
def pthread_kill_a_thread():
    seen = threading.Event()
    done = threading.Event()
    signal.signal(signal.SIGUSR2, lambda *a: seen.set())

    def worker():
        done.wait(5)

    thread = threading.Thread(target=worker)
    thread.start()
    try:
        signal.pthread_kill(thread.ident, signal.SIGUSR2)
        # Python runs handlers on the main thread, which has to be running to notice, on any system.
        for _ in range(200):
            if seen.is_set():
                break
            time.sleep(0.01)
        assert seen.is_set(), "the handler didn't run"
    finally:
        done.set()
        thread.join()


@check
def pthread_sigmask():
    old = signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGUSR1])
    try:
        assert signal.SIGUSR1 in signal.pthread_sigmask(signal.SIG_BLOCK, [])
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, old)


@check
def sigwait_returns_pending():
    signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGUSR1])
    try:
        os.kill(os.getpid(), signal.SIGUSR1)
        got = signal.sigtimedwait([signal.SIGUSR1], 2)
        assert got is not None and got.si_signo == signal.SIGUSR1, got
    finally:
        signal.pthread_sigmask(signal.SIG_UNBLOCK, [signal.SIGUSR1])


@check
def alarm():
    seen = []
    signal.signal(signal.SIGALRM, lambda *a: seen.append(1))
    signal.alarm(1)
    time.sleep(1.5)
    assert seen, "no SIGALRM"


@check
def setitimer():
    seen = []
    signal.signal(signal.SIGALRM, lambda *a: seen.append(1))
    signal.setitimer(signal.ITIMER_REAL, 0.05)
    time.sleep(0.5)
    assert seen, "no SIGALRM"


@check
def threads_and_locks():
    total = []
    lock = threading.Lock()

    def worker():
        for _ in range(1000):
            with lock:
                total.append(1)

    threads = [threading.Thread(target=worker) for _ in range(8)]
    [t.start() for t in threads]
    [t.join() for t in threads]
    assert len(total) == 8000


@check
def subprocess_runs():
    out = subprocess.run(["/bin/busybox", "echo", "from a child"], capture_output=True, text=True, timeout=30)
    assert out.stdout == "from a child\n", out


@check
def subprocess_from_a_threaded_program():
    done = threading.Event()
    thread = threading.Thread(target=done.wait)
    thread.start()
    try:
        out = subprocess.run(["/bin/busybox", "echo", "threaded"], capture_output=True, text=True, timeout=30)
        assert out.stdout == "threaded\n", out
    finally:
        done.set()
        thread.join()


@check
def fork_and_wait():
    pid = os.fork()
    if pid == 0:
        os._exit(9)
    assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == 9


@check
def fork_from_a_threaded_program():
    done = threading.Event()
    thread = threading.Thread(target=done.wait)
    thread.start()
    try:
        pid = os.fork()
        if pid == 0:
            os._exit(9)
        assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == 9
    finally:
        done.set()
        thread.join()


@check
def tcp_over_loopback():
    with socket.create_server(("127.0.0.1", 0)) as server:
        with socket.create_connection(server.getsockname(), timeout=10) as client:
            peer, _ = server.accept()
            client.sendall(b"ping")
            assert peer.recv(4) == b"ping"
            peer.close()


@check
def udp_socket():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as a, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as b:
        b.bind(("127.0.0.1", 0))
        a.sendto(b"ping", b.getsockname())
        b.settimeout(5)
        assert b.recv(4) == b"ping"


@check
def udp_details():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as a, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as b, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as c:
        b.bind(("127.0.0.1", 0))
        c.bind(("127.0.0.1", 0))
        b.settimeout(5)
        a.settimeout(5)
        assert b.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) == socket.SOCK_DGRAM
        # Boundaries are kept, the sender is known, and a reply reaches its port.
        a.sendto(b"one", b.getsockname())
        a.sendto(b"second", b.getsockname())
        data, sender = b.recvfrom(100)
        assert data == b"one"
        assert b.recv(100) == b"second"
        b.sendto(b"back", sender)
        assert a.recv(100) == b"back"
        # A connected socket sends to its peer, and hears only that peer.
        a.connect(b.getsockname())
        assert a.getpeername() == b.getsockname()
        a.send(b"connected")
        assert b.recv(100) == b"connected"
        c.sendto(b"stranger", a.getsockname())
        b.sendto(b"peer", a.getsockname())
        assert a.recv(100) == b"peer"
        # A short buffer cuts the datagram, and what's cut is gone.
        a.send(b"0123456789")
        assert b.recv(4) == b"0123"
        a.send(b"next")
        assert b.recv(100) == b"next"
        # recvmsg and sendmsg.
        c.sendmsg([b"via", b"msg"], [], 0, b.getsockname())
        data, _, _, sender = b.recvmsg(100)
        assert data == b"viamsg" and sender == c.getsockname(), (data, sender)
        # Nothing waiting, without blocking.
        b.setblocking(False)
        try:
            b.recv(1)
        except BlockingIOError:
            pass
        else:
            raise AssertionError("no EAGAIN")
        import select

        a.send(b"poll")
        assert select.select([b], [], [], 5)[0] == [b]


@check
def hostname_lookup():
    assert socket.getaddrinfo("localhost", 80, proto=socket.IPPROTO_TCP)


@check
def dns_over_udp():
    # A name server here, for musl's resolver to ask through /etc/resolv.conf.
    server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    server.bind(("127.0.0.1", 53))
    server.settimeout(10)

    def answer():
        for _ in range(2):
            try:
                query, peer = server.recvfrom(512)
            except OSError:
                return
            at = 12
            while query[at]:
                at += query[at] + 1
            question = query[12:at + 5]
            kind = query[at + 2]
            record = b""
            if kind == 1:
                record = b"\xc0\x0c\0\x01\0\x01\0\0\0\x3c\0\x04" + bytes([127, 0, 0, 9])
            server.sendto(query[:2] + b"\x81\x80\0\x01\0" + (b"\x01" if record else b"\0") + b"\0\0\0\0" + question + record, peer)

    thread = threading.Thread(target=answer)
    thread.start()
    try:
        found = socket.getaddrinfo("trashcan.example.test", 80, socket.AF_INET, socket.SOCK_STREAM)
        assert found[0][4][0] == "127.0.0.9", found
    finally:
        thread.join()
        server.close()


@check
def epoll_level_edge_and_oneshot():
    import select

    a, b = socket.socketpair()
    ep = select.epoll()
    ep.register(a.fileno(), select.EPOLLIN)
    assert ep.poll(0) == []
    b.send(b"x")
    # Level: until it is read.
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    a.recv(1)
    assert ep.poll(0) == []
    # Edge: once for each arrival.
    ep.modify(a.fileno(), select.EPOLLIN | select.EPOLLET)
    b.send(b"x")
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    assert ep.poll(0) == []
    b.send(b"y")
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    a.recv(2)
    # One shot: off until modified.
    ep.modify(a.fileno(), select.EPOLLIN | select.EPOLLONESHOT)
    b.send(b"z")
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    b.send(b"z")
    assert ep.poll(0) == []
    ep.modify(a.fileno(), select.EPOLLIN | select.EPOLLONESHOT)
    assert ep.poll(1) == [(a.fileno(), select.EPOLLIN)]
    ep.unregister(a.fileno())
    assert ep.poll(0) == []
    ep.close()


@check
def epoll_across_kinds_of_file():
    import select

    ep = select.epoll()
    r, w = os.pipe()
    ep.register(r, select.EPOLLIN)
    event = os.eventfd(0)
    ep.register(event, select.EPOLLIN)
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    ep.register(listener.fileno(), select.EPOLLIN)
    assert ep.poll(0) == []
    os.write(w, b"x")
    os.eventfd_write(event, 1)
    client = socket.create_connection(listener.getsockname())
    found, deadline = {}, time.monotonic() + 5
    while len(found) < 3 and time.monotonic() < deadline:
        found.update(ep.poll(1))
    assert set(found) == {r, event, listener.fileno()}, found
    conn, _ = listener.accept()
    # A socket over netd: blocks until the data arrives from another thread, and sees its peer close.
    ep2 = select.epoll()
    ep2.register(conn.fileno(), select.EPOLLIN | select.EPOLLRDHUP)
    threading.Timer(0.05, lambda: client.send(b"hello")).start()
    start = time.monotonic()
    assert ep2.poll(5) == [(conn.fileno(), select.EPOLLIN)]
    assert 0.02 < time.monotonic() - start < 4
    assert conn.recv(5) == b"hello"
    client.close()
    assert ep2.poll(5)[0][1] & (select.EPOLLIN | select.EPOLLHUP | select.EPOLLRDHUP)
    assert conn.recv(5) == b""
    # A closed file leaves its epoll by itself.
    os.close(w)
    assert ep.poll(1) != []
    os.read(r, 1)
    ep.unregister(r)
    os.close(r)
    # A file's limits: an epoll can't hold itself or a regular file.
    for bad in [ep.fileno()]:
        try:
            ep.register(bad, select.EPOLLIN)
            raise AssertionError("registered an epoll")
        except OSError:
            pass
    with tempfile.TemporaryFile() as f:
        try:
            ep.register(f.fileno(), select.EPOLLIN)
            raise AssertionError("registered a file")
        except PermissionError:
            pass
    for s in (conn, listener):
        s.close()
    os.close(event)
    ep2.close()
    ep.close()


@check
def large_socket_sends_copy_what_fits():
    # asyncio sends all it has buffered with sendmsg, which can be megabytes.
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    a = socket.create_connection(listener.getsockname())
    b, _ = listener.accept()
    a.setblocking(False)
    big = bytes(48 << 20)
    sent = received = 0
    for send in (a.send, lambda d: a.sendmsg([d]), lambda d: os.write(a.fileno(), d), lambda d: os.writev(a.fileno(), [d, d])):
        n = send(big)
        assert 0 < n <= 60 * 1024, n
        sent += n
        while received < sent:
            received += len(b.recv(1 << 16))
    # What C's stdio does: an empty buffer first. Over a socket, and over a pipe.
    assert os.writev(a.fileno(), [b"", b"after", b"", b"empty"]) == 10
    assert b.recv(10) == b"afterempty"
    r, w = os.pipe()
    assert os.writev(w, [b"", b"after", b"", b"empty"]) == 10
    assert os.read(r, 10) == b"afterempty"
    os.close(r)
    os.close(w)
    for s in (a, b, listener):
        s.close()


@check
def write_end_sees_its_reader_close():
    # asyncio waits on a child's stdin this way: asked only for input, with room to write the whole time.
    import select

    for wait in ("poll", "epoll"):
        r, w = os.pipe()
        if wait == "poll":
            waiter = select.poll()
            waiter.register(w, select.POLLIN)
            ask = lambda: waiter.poll(5000)
        else:
            waiter = select.epoll()
            waiter.register(w, select.EPOLLIN)
            ask = lambda: waiter.poll(5)
        threading.Timer(0.05, lambda: os.close(r)).start()
        start = time.monotonic()
        found = ask()
        assert time.monotonic() - start < 4, wait
        assert found and found[0][1] & select.POLLERR, (wait, found)
        os.close(w)


@check
def poll_blocks_without_spinning():
    # Asleep in poll and in a blocked read: this process takes almost no CPU, and netd too.
    a, b = socket.socketpair()
    p = select_module = __import__("select").poll()
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    c = socket.create_connection(listener.getsockname())
    s, _ = listener.accept()
    p.register(s.fileno(), __import__("select").POLLIN)
    before = time.process_time()
    assert p.poll(500) == []
    used = time.process_time() - before
    assert used < 0.1, used
    threading.Timer(0.05, lambda: c.send(b"x")).start()
    assert p.poll(5000) != []
    s.setblocking(True)
    assert s.recv(1) == b"x"
    threading.Timer(0.05, lambda: c.send(b"y")).start()
    assert s.recv(1) == b"y"
    for x in (a, b, c, s, listener):
        x.close()


@check
def selectors_default():
    import selectors

    return selectors.DefaultSelector.__name__


@check
def pty_spawn_within_a_pty():
    import pty

    pid, fd = pty.fork()
    if pid == pty.CHILD:
        try:
            pty.spawn([sys.executable, "-c", 'print("hi there")'])
        finally:
            os._exit(0)
    output = b""
    try:
        while data := os.read(fd, 1024):
            output += data
    except OSError:
        pass
    os.close(fd)
    assert os.waitpid(pid, 0)[1] == 0 and output == b"hi there\r\n", output


@check
def unix_socket_names():
    with tempfile.TemporaryDirectory() as d:
        path, client_path = os.path.join(d, "server"), os.path.join(d, "client")
        with socket.socket(socket.AF_UNIX) as server, socket.socket(socket.AF_UNIX) as client:
            server.bind(path)
            assert server.getsockname() == path
            server.listen()
            assert server.getsockname() == path
            client.bind(client_path)
            assert client.getsockname() == client_path
            client.connect(server.getsockname())
            server.accept()[0].close()


@check
def unix_socket():
    a, b = socket.socketpair()
    a.sendall(b"x")
    assert b.recv(1) == b"x"
    a.close()
    b.close()


@check
def files_and_directories():
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "f")
        with open(path, "w") as f:
            f.write("text")
        os.rename(path, path + "2")
        assert open(path + "2").read() == "text"
        assert os.listdir(d) == ["f2"]


@check
def files_after_killing_a_process_using_them():
    # A process killed while the disk answers it must not leave its answer for the next request.
    with tempfile.TemporaryDirectory(dir="/root") as d:
        small, large = os.path.join(d, "small"), os.path.join(d, "large")
        open(small, "w").write("x")
        open(large, "w").write("x" * 2)
        for round in range(200):
            pid = os.fork()
            if pid == 0:
                # Changes, as a repeated stat is answered without asking the disk.
                churn = os.path.join(d, "churn")
                while True:
                    open(churn, "w").close()
                    os.unlink(churn)
            time.sleep(0.001 * (round % 5))
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            # What may be in the channel is the child's: a change here makes these ask the disk.
            for _ in range(2):
                open(os.path.join(d, "mark"), "w").close()
                assert os.stat(small).st_size == 1, f"round {round}"
                open(os.path.join(d, "mark"), "w").close()
                assert os.stat(large).st_size == 2, f"round {round}"


@check
def removing_and_shrinking_a_large_sparse_file():
    # Each takes more transactions than the journal holds, and if that fails no file can be used until a reboot.
    with tempfile.TemporaryDirectory(dir="/root") as d:
        path = os.path.join(d, "large")
        for shrink in [False, True]:
            with open(path, "wb") as f:
                f.seek(1 << 31)
                f.write(b"tail")
            if shrink:
                os.truncate(path, 4096)
                assert os.stat(path).st_size == 4096
            os.unlink(path)
        with open(path, "w") as f:
            f.write("after")
        assert open(path).read() == "after"


@check
def mmap_file():
    import mmap

    with tempfile.TemporaryFile() as f:
        f.write(b"x" * 8192)
        f.flush()
        m = mmap.mmap(f.fileno(), 8192)
        m[0] = 65
        assert m[0] == 65
        m.close()


@check
def mmap_file_in_tmp_and_on_disk():
    import mmap

    for directory in ["/tmp", "/root"]:
        with tempfile.NamedTemporaryFile(dir=directory) as f:
            f.write(b"x" * 8192)
            f.flush()
            one = mmap.mmap(f.fileno(), 8192)
            two = mmap.mmap(f.fileno(), 8192)
            one[0] = 65
            assert two[0] == 65, directory
            f.seek(0)
            assert f.read(1) == b"A", directory
            one.close()
            two.close()


@check
def waitid():
    pid = os.fork()
    if pid == 0:
        os._exit(5)
    info = os.waitid(os.P_PID, pid, os.WEXITED)
    assert (info.si_pid, info.si_status, info.si_code) == (pid, 5, os.CLD_EXITED), info


@check
def vectored_io():
    with tempfile.TemporaryFile() as f:
        assert os.pwritev(f.fileno(), [b"ab", b"cd"], 0) == 4
        one, two = bytearray(1), bytearray(3)
        assert os.preadv(f.fileno(), [one, two], 0) == 4
        assert bytes(one + two) == b"abcd"


@check
def mmap_resize():
    import mmap

    m = mmap.mmap(-1, 4096, flags=mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS)
    m[0] = 7
    m.resize(1 << 20)
    assert m[0] == 7
    m[(1 << 20) - 1] = 1
    m.resize(4096)
    assert m[0] == 7
    m.close()


@check
def record_locks():
    import fcntl

    with tempfile.TemporaryFile() as f:
        fcntl.lockf(f, fcntl.LOCK_EX)
        fcntl.lockf(f, fcntl.LOCK_UN)


@check
def sqlite():
    import sqlite3

    with tempfile.TemporaryDirectory() as d:
        db = sqlite3.connect(os.path.join(d, "x.db"))
        db.execute("create table t(a)")
        db.execute("insert into t values (42)")
        db.commit()
        assert db.execute("select a from t").fetchone() == (42,)
        db.close()


@check
def extensions_and_stdlib():
    import asyncio, bz2, ctypes, datetime, decimal, hashlib, json, lzma, multiprocessing, re, ssl, zlib

    assert hashlib.sha256(b"").hexdigest().startswith("e3b0c442")
    assert zlib.decompress(zlib.compress(b"x")) == b"x"
    return ssl.OPENSSL_VERSION


@check
def ctypes_calls_libc():
    import ctypes

    return f"getpid via libffi: {ctypes.CDLL(None).getpid() == os.getpid()}"


@check
def asyncio_runs():
    import asyncio

    async def main():
        await asyncio.sleep(0.01)
        return 5

    assert asyncio.run(main()) == 5


@check
def asyncio_subprocess():
    import asyncio

    async def main():
        child = await asyncio.create_subprocess_exec("/bin/busybox", "true")
        return await child.wait()

    assert asyncio.run(asyncio.wait_for(main(), 30)) == 0


@check
def multiprocessing_pool():
    import multiprocessing

    with multiprocessing.get_context("fork").Pool(2) as pool:
        assert pool.map(abs, [-1, -2]) == [1, 2]


@check
def multiprocessing_lock():
    import multiprocessing

    lock = multiprocessing.get_context("fork").Lock()
    with lock:
        pass


@check
def times_and_limits():
    import resource

    assert os.times().elapsed > 0, os.times()
    assert resource.getrusage(resource.RUSAGE_SELF).ru_utime > 0
    assert os.cpu_count() >= 1
    return f"cpus {os.cpu_count()}, os.sched_getaffinity {len(os.sched_getaffinity(0))}"


failed = [r[0] for r in results if r[1] != "ok"]
print(f"probe summary: {len(results) - len(failed)} ok, {len(failed)} failed: {' '.join(failed)}", flush=True)
sys.exit(1 if failed else 0)
