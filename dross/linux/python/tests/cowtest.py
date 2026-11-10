"""Fork's copy-on-write: isolation after writes on both sides, a fork of a fork, threads writing while the process
forks, and a futex wait whose word's page another thread copies by writing it."""
import os, sys, threading, time

failed = []
def check(ok, what):
    print(f"cowtest: {'ok' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        failed.append(what)

def child(fn):
    """Runs fn in a forked child; its exit status is whether fn returned True."""
    pid = os.fork()
    if pid == 0:
        try:
            os._exit(0 if fn() else 1)
        except BaseException:
            os._exit(2)
    return pid

def waited(pid):
    return os.waitpid(pid, 0)[1] == 0

SIZE = 16 << 20
buf = bytearray(b'a' * SIZE)
r, w = os.pipe()

def in_child():
    os.read(r, 1)  # the parent has written after the fork
    seen = buf[0] == ord('a') and buf[SIZE // 2] == ord('a') and buf[-1] == ord('a')
    buf[1] = ord('c'); buf[SIZE // 2 + 1] = ord('c')
    return seen and buf[1] == ord('c')
pid = child(in_child)
buf[0] = ord('p'); buf[SIZE // 2] = ord('p')
os.write(w, b'x')
check(waited(pid), "the child sees memory as it was at the fork, not the parent's later writes")
check(buf[1] == ord('a') and buf[SIZE // 2 + 1] == ord('a') and buf[0] == ord('p'), "the parent sees none of the child's writes")

def grand():
    buf[2] = ord('g')
    return True
def middle():
    buf[3] = ord('m')
    pid = child(grand)
    ok = waited(pid)
    return ok and buf[2] == ord('a') and buf[3] == ord('m')
check(waited(child(middle)) and buf[2] == ord('a') and buf[3] == ord('a'), "a fork of a fork: each keeps its own writes")

# Kernel copies into user buffers must break sharing too, on both sides of a fork and across several pages.
kbuf = bytearray(b'a' * 16384)
data_r, data_w = os.pipe()
ack_r, ack_w = os.pipe()
go_r, go_w = os.pipe()
def read_into(fd, view):
    done = 0
    while done < len(view):
        n = os.readv(fd, [view[done:]])
        if n <= 0:
            return False
        done += n
    return True
def kernel_child():
    os.close(data_w); os.close(ack_r); os.close(go_w)
    ok = read_into(data_r, memoryview(kbuf)[257:8449])
    os.write(ack_w, b'x')
    os.read(go_r, 1)
    return ok and kbuf[:257] == b'a' * 257 and kbuf[257:8449] == b'c' * 8192 and kbuf[8449:] == b'a' * (16384 - 8449)
pid = child(kernel_child)
os.close(data_r); os.close(ack_w); os.close(go_r)
payload = b'c' * 8192
while payload:
    payload = payload[os.write(data_w, payload):]
os.read(ack_r, 1)
check(kbuf == b'a' * 16384, "kernel readv into the child's shared pages leaves the parent unchanged")
local_r, local_w = os.pipe()
os.write(local_w, b'p' * 1024)
parent_copy = read_into(local_r, memoryview(kbuf)[12000:13024])
os.close(local_r); os.close(local_w)
os.write(go_w, b'x')
check(waited(pid) and parent_copy and kbuf[12000:13024] == b'p' * 1024,
      "kernel readv into the parent's shared pages leaves the child unchanged")
for fd in (data_w, ack_r, go_w):
    os.close(fd)

# Threads keep writing their own counters while the main thread forks; none of their writes may be lost.
counts = bytearray(8 * 64)
stop = False
done = [0] * 8
def writer(i):
    n = 0
    view = memoryview(counts)[i * 64:i * 64 + 8]
    while not stop:
        n += 1
        view[:] = n.to_bytes(8, 'little')
    done[i] = n
threads = [threading.Thread(target=writer, args=(i,)) for i in range(8)]
for t in threads: t.start()
ok = True
for _ in range(30):
    pid = child(lambda: all(int.from_bytes(counts[i * 64:i * 64 + 8], 'little') >= 0 for i in range(8)))
    ok &= waited(pid)
stop = True
for t in threads: t.join()
check(ok and all(int.from_bytes(counts[i * 64:i * 64 + 8], 'little') == done[i] for i in range(8)),
      "threads writing through 30 forks lose no write")

# A thread waits on a condition (a futex word); the fork shares that page; another thread then writes the page and
# signals: the waiter must wake.
cond = threading.Condition()
ready = []
woke = []
def waiter():
    with cond:
        ready.append(1)
        cond.wait(timeout=10)
        woke.append(1)
t = threading.Thread(target=waiter); t.start()
while not ready: time.sleep(0.01)
time.sleep(0.05)
pid = child(lambda: True)
waited(pid)
with cond:
    cond.notify()
t.join(15)
check(bool(woke) and not t.is_alive(), "a futex wait survives the copy-on-write break of its page")

print('cowtest: ' + ('FAILED ' + str(failed) if failed else 'all passed'), flush=True)
sys.exit(1 if failed else 0)
