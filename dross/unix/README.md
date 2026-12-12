# Unix tools and SSH on Oscar

The standalone suite builds an opt-in Unix development image. It builds BusyBox 1.37.0 and Dropbear
2026.94 as static x86-64 musl executables and runs them on dross. Full desktop platform builders also package Unixd, BusyBox and their runtime;
use their separate SSH identities and generated init configurations.

## Build and test

Requires Rust's `x86_64-unknown-none`, `x86_64-unknown-uefi` and
`x86_64-unknown-linux-musl` targets, Zig, a host C compiler, make, Python, QEMU/OVMF
and OpenSSH client tools.
The network service also uses the pinned toolchain in `../netstack3/`;
`build.sh` prepares its sources and builds it separately.

```sh
cd dross/unix
./build.sh
./run-qemu.sh
SMP=1 ./run-qemu.sh
```

### 32-bit x86

`./build.py --arch i586` builds the same root for the 32-bit x86 port ([../i586/README.md](../i586/README.md)), in
`target/i586/`, with nothing in it that needs more than a Pentium: C through `cc` (Zig's `x86-linux-musl` with
`-mcpu=pentium`, and a package's own `-march` dropped), Rust through `i586-unknown-linux-musl`. Alpine's x86 is
built for a later CPU (its musl has FUCOMI, its BusyBox SSE2), so the build compiles musl 1.2.6's dynamic linker,
`/lib/ld-musl-i386.so.1`, from the pinned source (`musl-loader.mk`), and this root has no Alpine BusyBox.
`stage.py` checks every program it stages but the kernel with `../i586/check-instructions.py` and puts the root's
programs in without symbols or debug sections, because the machine has 112 MB: the root is about 3.6 MB. The Go
check (`gocheck`) is x86-64 only. musl's `fenv` uses the SSE control register only where `AT_HWCAP` has SSE, so
the personality must give 32-bit programs the CPU's own CPUID bits there.

Regenerable build output and downloaded source stay under this workspace's
`target/` or ignored `vendor-cache/`. Retain keys in `~/.config/dross/` and copy
images, manifests and test evidence needed later to private `results/` storage. In particular, this does not
replace `dross/target/esp`, modify a mounted ESP, boot a Mac Pro, configure a real
NIC or change the hardware bring-up configuration. Source archives are pinned by
SHA-256 in `build.py`; Cargo dependencies are locked in both workspaces. Upstream
license texts are included in the guest at `/usr/share/licenses`.

The runner binds the host's Tailscale IPv4 address and forwards port 2222 to guest
TCP port 22. It uses loopback only when Tailscale is not installed. `SSH_PORT`
selects a free port when running another guest. It creates dedicated test identities,
uses a known host key with strict verification, ignores the user's SSH config and
agent, and never adds keys to the agent or the user's known_hosts. The test image
contains test private keys and is not an installable production root filesystem.

The suite checks real host OpenSSH connections, remote commands and exit codes,
separate stdout/stderr, binary upload/download with SHA-256 verification, PTY input
and resize, interactive ash with Ctrl-Z, foreground resume and Ctrl-C, rejection of an unauthorized
key, repeated connections, and daemon shutdown. The guest checks process and fd
semantics, writable files, symlinks/scripts, permissions, signals, shared mappings,
quota reclamation and PTYs. The native channel-to-PTY bridge is exercised before
SSH starts. Logs are `target/qemu.log`, `target/ssh-pty.log` and
`target/ssh-interactive.log`.

## Process graph

```text
Unix test init
  ├─ unixd (Linux calls, executable loading, descriptors, files and signals)
  ├─ pcid → unix-nic (QEMU e1000, BAR + private VT-d domain)
  │              ↕ OETH frame channel
  ├─ netd (Netstack3 IPv4/IPv6 TCP/UDP, no PCI or system resource)
  │              ↕ native factory, connection and listener capabilities
  ├─ native-net-test
  │              ↕ socket capability channels
  └─ Linux programs: BusyBox ash, utilities, Dropbear, terminal bridge
                         ↕ PTYs owned by unixd
                    local Oscar terminal / SSH channels
```

The native `unixd` service implements the Linux ABI required by these programs.
The kernel supplies generic process, memory and context mechanisms and forwards
enrolled processes' Linux calls to that service. Both this test image and the
default dross image start `unixd`; there is no kernel compatibility fallback.

`unix-init` is a separate test supervisor copied as `init` only into this suite's
ESP. It uses the normal native process/channel APIs and registers netd with native
`UNIX_NET_REGISTER` (33): `(system resource, channel)`. Only the supervisor receives
the system resource. The private Linux socket RPC contract is in
[ONET v1](../netstack3/netd/ONET.md). The public native interface is described in
[Native networking interfaces](../NETWORKING.md). Both use the same engine and
resource limits; Linux address layouts and errno values stay in the adapter.
Every socket gets its own channel capability; its identity
comes from that endpoint, not a client-supplied socket ID. A fork shares an open
socket description, with serialized bounded RPCs. Ordinary signals are deferred
until an internal RPC response is consumed, so replies cannot become misaligned.

`poll`, `select`, `epoll` and blocked socket calls sleep until a socket's channel
shows the readiness netd publishes on it, with no request per socket. An `epoll` is
a native event queue with one registration per interest, which `epoll_wait` re-arms
for what is level-triggered. It takes up to 1024 interests, and files of every kind
but regular ones, which Linux refuses too. Frames and socket buffers are bounded.
No GPU is used.

## NIC interface and hardware boundary

`oscar-ethernet` is a small `no_std` crate with the shared codec and host tests:

```sh
cargo test -p oscar-ethernet
```

The complete wire contract is documented in [ethernet/PROTOCOL.md](ethernet/PROTOCOL.md).
The QEMU driver runs in its own process, owns its PCI function and DMA domain, and
implements that protocol. The BCM57762/BCM57766 driver can provide the same endpoint
without changing netd or unixd's socket adapter. Physical link state and interrupts
belong to the driver; channel messages wake netd. The existing hardware `ethd
netlog` mode is unaffected.

netd bootstrap handles: `@ethernet` (driver endpoint), `@ready` (one-shot ready
report), and optionally `@service` (unixd's Linux socket factory endpoint).
At least one Linux or native factory must be supplied. Optional values: `ip` (IPv4),
`prefix` (0..32), `gateway` (IPv4). The default QEMU configuration is 10.0.2.15/24
through 10.0.2.2. With an explicit `ip`, no gateway is assumed. Loopback covers
127.0.0.0/8 and the configured local address. Native clients also have IPv6 TCP,
IPv4/IPv6 UDP and a separate A/AAAA resolver. The Linux adapter has IPv4 TCP and UDP.
IPv6 supplies `::1`, a derived link-local address, addresses and routes from
router advertisements, and optional static `ip6`, `prefix6` and `gateway6`. Ethernet
DAD completes before online READY; an offline link still permits loopback. `dhcp 1`
takes the place of `ip` and `prefix`: the service renews the lease for as long as it
runs, and READY waits up to 15 s for a first lease. `gateway` overrides its router.

Optional `@native/connect`, `@native/listen`, `@native/network` and
`@native/datagram` handles seed connect-only, listen-only, combined connect/listen,
and UDP factories. The existing combined grant does not gain UDP implicitly. Each serves one client; `@services`
registers them with the broker for any number.
`@native/resolver` seeds a separate resolver and requires explicit `dns-server`
configuration; `dns-port` defaults to 53 and `dns-scope` selects a link-local scope. Applications receive
the other channel ends explicitly. The test supervisor delegates separate
connect-only and listen-only factories to `native-net-test` before launching
the Unix probe. The fixture also exercises packet metadata, IPv6 streams, DNS
reply validation, CNAME lifetimes, TCP fallback and retained query budgets.
It repeats the native fixture against a second service with a
fake Ethernet link and no Linux factory or registration. Native networking does
not require the compatibility subsystem. The daemon does not discover services
or devices by name.

Hardware integration must supply the real NIC endpoint and addressing, start
`unixd`, provision account/key files, and arrange secure
entropy and persistent configuration. It is separate from the QEMU test image.

## Local graphical terminal

`unix-terminal-bridge` is a static musl program. Its bootstrap contains
`@terminal`, a duplex raw-byte channel, and optional `columns`/`rows` (default
80×24; must match the frontend's grid). It converts that explicitly supplied
channel to a Unix fd, allocates a PTY, starts `/bin/sh -i` as a session leader, and
forwards bytes. Closing the frontend hangs up and reaps the shell.

A desktop supervisor creates a channel pair, gives one endpoint to this bridge
and the other to `oscar-terminal` (or `oscar-session` with `app terminal`). This
uses the same PTY implementation as Dropbear. It requires no change to the window
protocol or terminal parser. Full desktop session/windowd owns the exclusive
display/input handoff; a terminal client does not receive those capabilities.

## Kernel log on disk

Where an image has a writable data disk, `logd` (`probe/logd.c`, an init `service`) appends the kernel log to it
and syncs at most once a second, so a reset loses at most the last second. On hallow (`aarch64/apple/desktop.py
--writable-files-root`) the directory is `/disk/log`:

* `kernel.log`: this boot, as /dev/kmsg records (`6,SEQ,USEC,-;MESSAGE`).
* `kernel.1.log`: the previous boot; `kernel.2.log` and `kernel.3.log` the two before it.

After a reset, read the previous boot's log over SSH: `ssh root@ADDRESS cat /disk/log/kernel.1.log`.
A line `logd: N kernel log records were lost` means the kernel's 1 MiB ring dropped records before logd read
them. Test: `probe/test-logd-vm.py` (two boots on one disk, AArch64 QEMU under HVF).

## Implemented semantics and limits

* Copy-on-write private-memory fork with shared open descriptions, shared mappings, child
  status/reaping and close-on-exec; transactional ELF/shebang exec; empty
  arguments preserved. Kernel writes into a shared page make it private before copying.
* Dynamically linked programs: exec loads the PT_INTERP interpreter beside the
  program. The image stages Alpine 3.24's musl dynamic linker
  (`/lib/ld-musl-x86_64.so.1`) and its dynamically linked BusyBox
  (`/opt/alpine/bin/busybox`), plus `/usr/bin/dyntest` (`../linux/dyntest`),
  which dlopens `/usr/lib/libdrosstest.so`. File mappings in the RAM tree are copies: musl maps
  a library's whole span and then each segment over it, so a library takes about
  twice its size in memory, and libraries are files within
  the RAM filesystem's limits below.
* vfork/`posix_spawn`: the parent waits while the child shares backing pages, then
  detaches on exec or exit. Address-space mutation and nested fork in that child
  are rejected. General process-clone sharing flags are unsupported. Fork from a
  multithreaded process copies only the calling thread, and exec ends the other threads.
* Bounded RAM filesystem: directories, file creation/writes/truncation, unlink,
  rename, symlinks, working directories, mode/ownership checks and timestamps.
  Eight MiB per file, 24 MiB total live file contents, 4096 namespace entries; 64 MiB and 512 MiB with 8 GiB of RAM free at start.
  File descriptions survive unlink. This is volatile storage, not a disk port.
* Named pipes: `mknod` and `mknodat` make FIFOs and regular files, on a disk or in the RAM tree, and no other kind. A FIFO opens
  for reading or for writing, blocking for the other side unless `O_NONBLOCK`, and not for both at once.
* fcntl byte-range locks (`F_GETLK`, `F_SETLK`, `F_SETLKW`, and the `F_OFD_` forms), in unixd, on any file: a
  process's go when it closes any descriptor of the file or ends, an open file description's with its last close. A
  blocking request is refused with EDEADLK if it would close a cycle of processes. `flock` is separate, as on Linux.
* `/proc`: `meminfo`, `stat`, `uptime`, `cpuinfo`, `mounts`, `loadavg` (always zero: nothing samples it), and per
  process `stat`, `status`, `cmdline`, `comm`, `statm`, `exe`, `cwd`, native services included, each made as it is
  opened. CPU time counts as user time: there is no split, here or in `wait4` and `getrusage`. Not a complete `/proc`.
* Real UID/GID changes and privilege-drop checks replace success stubs for this
  personality. Set-id executable transitions, chroot, full
  Linux filesystem semantics and all BusyBox applet behaviors are not provided.
* Signal handlers, per-thread masks and pending signals, `tkill`/`tgkill`, alternate
  stacks, `sigsuspend`, `sigtimedwait`, handler return, XSAVE preservation, process
  groups and terminal signals. A signal sent to a process goes to its first thread,
  or another that doesn't block it if the first does. `SA_SIGINFO` handlers get a
  siginfo and a ucontext that are read-only: changing one doesn't change what the thread resumes with. `alarm`, `ITIMER_REAL`
  and timerfd work; `ITIMER_VIRTUAL` and `ITIMER_PROF` both count all of a process's CPU time. Synchronous
  user faults still end the process, so a handler for one doesn't run.
* A thread killed during a request to fsd or netd waits for the answer, as a Linux
  thread waits for a disk, so killing a process can take as long as its request.
* PTYs: canonical/raw input, erase/kill/EOF, echo and CR/LF output, dimensions,
  controlling terminals, foreground groups, hangup and poll. Full termios timing,
  software flow control and every tty ioctl are not implemented.
* `AF_NETLINK` sockets, `NETLINK_ROUTE` only, answer dumps of links and IPv4 addresses from what netd says (`user/unixd/.../unix/netlink.rs`),
  which is what Go's `net.Interfaces` and `getifaddrs` read. Every other request gets EOPNOTSUPP. A socket can't listen for changes: binding to
  a group fails the same way, and `tailscaled` then looks again every 10 s. `recvmmsg` and `sendmmsg` work on network sockets. `splice` works
  between a pipe and a regular file, and says EINVAL between sockets, which is what lets Go's `io.Copy` between them fall back. Go's own checks are `linux/gocheck`, in the probe.
* Dropbear is built with public-key authentication and without password/PAM auth,
  compression or forwarding. It uses upstream cryptography and static linking;
  there is no custom SSH protocol or crypto implementation. The first guest account
  is root; a general multi-user login policy is a separate task.
* Unix randomness uses ChaCha20 seeded by fresh host entropy in the test image and
  mixes RDRAND when available. Hardware boots require RDRAND or a **fresh,
  one-time** trusted boot seed. There is no time-based fallback in this personality.
  Staged test seeds are regenerated on every run; host keys remain stable.

Native capabilities are not implicitly inherited by Unix fork. Only fd capabilities
are inherited. The only syscall API additions are optional network registration,
secure native random bytes (34), and channel-backed fds through `HANDLE_FD`.

## Validation

Validated on 2026-11-02 using Zig 0.14.1 and QEMU 11.1.0 TCG, in release builds
with both `SMP=4` and `SMP=1`. Each run passed 36 guest checks, the native terminal
bridge, and the complete host OpenSSH suite. The OETH codec's two host tests passed.
The native Unix programs and musl terminal bridge passed Clippy with warnings denied.
With dynamic linking (2026-11-03, `SMP=4` and `SMP=1`) the guest runs 39 checks.

The regular kernel personality also passed its existing native self-test (18 checks),
POSIX test (19 checks), edu DMA and USB checks with:

```sh
cd dross
NO_DRIVERS=1 ./build-linux.sh
SMP=4 PROFILE=release INIT_CONF=unix/regression-init.conf TIMEOUT=120 ./run-qemu.sh
```

The four-CPU and one-CPU acceptance logs are `unix/target/acceptance-smp4.log` and
`unix/target/acceptance-smp1.log`. These are correctness results in QEMU; the Unix
image has not yet been validated on the Mac Pro's physical NIC.

Boot archive regular files borrow their retained module bytes. They can exceed
the writable RAM filesystem's 8 MiB per-file / 24 MiB total limits (for example,
RADV and LLVM). The first write creates a private copy within those limits;
large files must be truncated before becoming writable. Removing a pathname
does not invalidate open references. Kernel audit checks cover large reads,
failed writes, truncation, copy isolation and quota reclamation. The complete
Unix/SSH suite passed with this representation; the Deck's RADV offscreen
pixel checks also passed in `results/deck-20261103/boot42`.
