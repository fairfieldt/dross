# CPython on the Linux personality

Alpine 3.24's CPython 3.14 (musl, dynamically linked) runs unchanged under the `unix` kernel, on a root on disk.
Its own test package is the measure of the compatibility work.

```sh
linux/python/fetch-alpine.py                     # once: the packages pinned in packages.lock
linux/python/run-test.sh probe.py                # what CPython's platform features do; the log is target/python/probe.py.log
linux/python/run-test.sh regr.py -v test_pty     # CPython's regrtest, on these modules
linux/python/run-test.sh one.py test.test_pty.PtyTest    # unittest by dotted name, with tracebacks
linux/python/summarize.py target/python/regr.py.log      # results, and the commonest errors
linux/python/run-test.sh netload.py 14 256 500   # netd with this many connected pairs
```

`run-test.sh` needs the staged Unix userland (`unix/stage-hw.py`) and the network programs (`unix/build.sh`).

QEMU uses KVM where there is one. To build here and boot on a machine with KVM and no Rust:

```sh
ACCEL=kvm REMOTE=voyage.tdf.sh:/storage/work/dross-qemu linux/python/run-test.sh regr.py -v test_pty
```

`test_threading` takes over 240 s under TCG on a loaded Mac and 18 s this way.

## Results

14 modules, SMP 4, under KVM, in 2 min 45 s: 1,672 tests, 278 skipped, 3 failures, 41 errors, of which 10 modules pass.

| Module | Result | What's left |
|---|---|---|
| `test_threading`, `test_thread`, `test_mmap`, `test_fork1`, `test_select`, `test_selectors`, `test_tempfile`, `test_fcntl`, `test_pty`, `test_time` | pass | |
| `test_subprocess` | 1 failure | Writes 4 MiB + 1 to overflow any pipe; ours hold 8 MiB |
| `test_signal` | 4 errors | `ITIMER_VIRTUAL`, `ITIMER_PROF` |
| `test_shutil` | 8 errors | `copy_file_range`, `mkfifo` |
| `test_os` | 29 errors, 2 failures | timerfd, `sendfile`, `mkfifo`, non-UTF-8 file names, priorities, `sched_setaffinity` |

`test_socket` runs separately, 749 tests in 1 min 51 s: 401 ok, 322 skipped, 17 errors, 13 failures. What's left is
`sendfile`, netlink, `/etc/services` (the root has none), `sethostname`, `SO_REUSEPORT`, `TCP_QUICKACK`, abstract socket
names and `MSG_TRUNC` on `recvmsg`.

`test_epoll` runs separately, with 1 failure: it expects data sent over loopback to have arrived when `send` returns.

`test_asyncio` runs separately, 2,854 tests in 2 min 9 s, of which 23 of 32 modules pass. What's left is `sendfile`, `mkfifo`,
socket options, datagram truncation and Unix socket names. `pidfd_open` is missing, so it watches children from a thread.

`netload.py PAIRS...` measures netd with many sockets: opening them, using one with the rest idle, moving data, a poll
and an epoll server, a burst before any accept, and short connections.

On a Mac Pro 6,1 (`enlight`), the probe passes, and of CPython's `test_select`, `test_selectors`, `test_epoll`, `test_asyncio`
and `test_socket` the same modules fail as under KVM. `results/stability/enlight-cpython-20261105/`

On another (`indite`) with the desktop up, an epoll server with 300 connections over Ethernet has a median round trip of
616 µs and receives 26 MB/s, from one run. Before this server could wait on published readiness, with a poll server, those
were 111 ms and 0.3 MB/s. `results/stability/indite-sweep-20261105/`

Python falls back without `sendfile`, `copy_file_range` or `splice`. `selectors.DefaultSelector` is `EpollSelector`.
