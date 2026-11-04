# What CPython's platform features do on this kernel. Each check is separate: a failure is reported, and the next runs.
# A check that would hang has its own alarm-free bound, by a watchdog thread or a timeout argument.
import faulthandler, os, signal, socket, subprocess, sys, tempfile, threading, time, traceback

results = []


def check(function):
    try:
        note = function()
        results.append((function.__name__, "ok", note or ""))
    except BaseException as e:
        results.append((function.__name__, "FAIL", f"{type(e).__name__}: {e}"))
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
def hostname_lookup():
    assert socket.getaddrinfo("localhost", 80, proto=socket.IPPROTO_TCP)


@check
def selectors_default():
    import selectors

    return selectors.DefaultSelector.__name__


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
