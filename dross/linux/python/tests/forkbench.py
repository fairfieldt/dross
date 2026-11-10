"""Fork cost against the parent's resident memory: os.fork + _exit, subprocess.run(['/bin/true']), os.posix_spawn."""
import os, subprocess, sys, time

def bench(label, fn, n):
    start = time.monotonic()
    for _ in range(n):
        fn()
    each = (time.monotonic() - start) * 1000 / n
    print(f"forkbench {label} n={n} ms_each={each:.3f}", flush=True)

def fork_exit():
    pid = os.fork()
    if pid == 0:
        os._exit(0)
    os.waitpid(pid, 0)

def fork_exec():
    pid = os.fork()
    if pid == 0:
        os.execv('/bin/true', ['true'])
    os.waitpid(pid, 0)

def spawn():
    pid = os.posix_spawn('/bin/true', ['true'], os.environ)
    os.waitpid(pid, 0)

def run():
    subprocess.run(['/bin/true'])

print('forkbench subprocess vfork:', getattr(subprocess, '_USE_VFORK', None), 'posix_spawn:', getattr(subprocess, '_USE_POSIX_SPAWN', None), flush=True)
for mib in [0, 64, 256]:
    buf = bytearray(mib << 20)
    for i in range(0, len(buf), 4096):
        buf[i] = 1
    n = 20
    bench(f'heap={mib}MiB fork+exit', fork_exit, n)
    bench(f'heap={mib}MiB fork+exec', fork_exec, n)
    bench(f'heap={mib}MiB posix_spawn', spawn, n)
    bench(f'heap={mib}MiB subprocess.run', run, n)
    del buf
print('forkbench done', flush=True)
